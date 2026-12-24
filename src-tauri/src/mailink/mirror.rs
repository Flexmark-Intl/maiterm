//! SSH transcript mirror — real per-turn chat for SSH Claude tabs (maiLink v2).
//!
//! An SSH tab's Claude session writes its JSONL on the REMOTE host, so the local transcript
//! distiller can't see it and maiLink falls back to a PTY scrape. This module mirrors the
//! remote file into a local *shadow file* and changes nothing downstream: `locate_jsonl`
//! searches [`shadow_dir`] alongside `~/.claude/projects`, so the distiller, the WS message
//! streamer's mtime gate, the context gauge, and last-turn recency all light up unmodified.
//!
//! How the pieces line up:
//! * **What to fetch** — every Claude hook payload carries `transcript_path` verbatim;
//!   `hooks_handler` captures it onto the session and calls [`schedule_fetch`] per event
//!   (a hook event IS the "something appended" signal). Where the maiterm-tab mod runs on the
//!   host, it also reports the rows the session stores ([`on_appended`], `GET /hooks/appended`),
//!   about a second after each burst, which covers what a long turn writes between hooks — its
//!   prose before a slow tool call, the rows after Stop. While a phone WS is connected,
//!   `ws_event_loop` also calls [`refresh_tabs`] on a slow tick, for hosts without the mod; a resting agent is
//!   mostly skipped ([`tick_due`]).
//! * **How to fetch** — `tail -c +<offset+1>` over ssh, mux'd through the bridge tunnel's
//!   maiTerm-owned ControlMaster socket (`cm_socket_path`): no re-auth, tens of ms. The
//!   tunnel is alive exactly when remote hooks flow, so a working mirror and a working
//!   trigger have the same lifetime. Socket dead → BatchMode direct attempt → on failure a
//!   short backoff and the tab simply stays on the snapshot fallback (today's floor).
//! * **Offset tracking** — the shadow file's byte length IS the offset (crash-safe, no
//!   sidecar state). Each fetch also gets the remote size (`wc -c`) in the same round trip;
//!   remote-shorter-than-shadow means the file was replaced → shadow resets and refetches.
//!
//! Two consumers, not one. maiLink reads shadows to render a phone chat; **Overlord** reads
//! them for its per-tab facts (context gauge, last-turn recency, commit/todo edges) through
//! the same `locate_jsonl` fallback. So the gate is "does anything want this" — see
//! [`shadow_is_wanted`] — not "is the phone bridge up". Overlord needs no equivalent of the
//! phone's slow tick: every fact it reads changes at a turn boundary, which is exactly when
//! a hook fires, and a poll-driven refresh would scale with the fleet instead of with
//! activity.
//!
//! Scope: Claude and Antigravity (`agy`) runtimes (Codex keeps the snapshot). Neither feature
//! enabled — no ssh traffic.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::state::app_state::{AgentSessionState, RemoteMirrorEntry};
use crate::state::AppState;

/// Where shadow files live: `<data_dir>/<slug>/remote-transcripts/<session_id>.jsonl`.
/// Session ids are globally unique, so files are flat and unambiguous.
pub fn shadow_dir() -> Option<PathBuf> {
    Some(crate::state::persistence::app_data_dir()?.join("remote-transcripts"))
}

/// Backoff after a failed fetch. Long enough not to hammer a dead tunnel from the hook
/// stream, short enough that a recovered bridge resumes mirroring within a turn or two.
const FAILURE_BACKOFF_MS: u64 = 30_000;

/// How many fetches run at once: per host, and in all. A tick over a fleet of remote tabs used to
/// start one ssh for each at the same moment; starting a process is slow on a busy Mac and blocks
/// a runtime worker, so those bursts held up the phone's own requests. The per-host share is
/// taken FIRST, so a dead host (20 s a try) ties up its own share and no more; it takes four of
/// them at once to use every place.
const MAX_FETCHES_PER_HOST: usize = 3;
const MAX_FETCHES: usize = 12;

/// The slow tick's floor between two fetches of one session (several phones each tick), from
/// start to start and well under the tick: near it, a slow fetch cost the next tick its turn.
const TICK_MIN_GAP_MS: u64 = 2_000;
/// How long the tick keeps following an agent after the last sign of life (`follow`).
const FOLLOW_MS: u64 = 30_000;
/// How often the tick looks at an agent at rest. Some turns announce themselves with no hook (one
/// woken by a background task, text after a denied permission), so this is how late their
/// opening words can be.
const TICK_REST_MS: u64 = 20_000;

/// Shadow files whose sessions haven't appended in this long are pruned at startup.
const PRUNE_AFTER_SECS: u64 = 30 * 24 * 3600;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether anything on this machine consumes shadowed transcripts right now.
///
/// The mirror used to be maiLink's alone, so this was `mailink_info.is_some()`. That made
/// Overlord blind to every SSH tab for a reason nothing in Overlord could see: its facts all
/// resolve through `locate_jsonl`, which already searches the shadow dir, so the shadow file
/// simply never existed unless a phone bridge happened to be switched on.
///
/// It stays a gate rather than becoming unconditional — mirroring is ssh traffic against the
/// user's hosts, and neither feature being on means nobody would read the result.
fn shadow_is_wanted(app: &Arc<AppState>) -> bool {
    if app.mailink_info.read().is_some() {
        return true;
    }
    app.app_data.read().preferences.overlord_enabled
}

/// Fetch the remote transcript delta for one session, coalesced: one ssh in flight per
/// session, events landing mid-fetch fold into a single follow-up pass. No-ops unless
/// something wants shadowed transcripts (see [`shadow_is_wanted`]) AND the tab rides a live
/// SSH bridge tunnel (local tabs and bridge-down tabs fall through to the existing snapshot
/// path untouched).
///
/// For an event that says something happened: the slow tick then follows the session for a while.
pub fn schedule_fetch(app: &Arc<AppState>, tab_id: &str, session_id: &str, transcript_path: &str) {
    start_fetch(app, tab_id, session_id, transcript_path, true);
}

/// Keep the slow tick on this session for `FOLLOW_MS` from `at`. On every hook (rows reach the
/// file a beat AFTER the hook that announces them, so the fetch it starts can find nothing, and
/// Stop's is the turn's last), on new rows, on a tick that sees the agent working (an interrupt
/// ends a turn with no hook), and past a failure's backoff, so what it missed is retried.
fn follow(entry: &mut RemoteMirrorEntry, at: u64) {
    entry.follow_until_ms = entry.follow_until_ms.max(at + FOLLOW_MS);
}

fn start_fetch(app: &Arc<AppState>, tab_id: &str, session_id: &str, transcript_path: &str, event: bool) {
    if !shadow_is_wanted(app) {
        return;
    }
    // The tab's tunnel gives the ssh destination; its absence is the "not an SSH tab" gate.
    let Some((host_key, ssh_args)) = ({
        let tunnels = app.ssh_tunnels.read();
        tunnels
            .values()
            .find(|t| t.tab_ids.contains(tab_id))
            .map(|t| (t.host_key.clone(), t.ssh_args.clone()))
    }) else {
        return;
    };

    // The slots are awaited inside the task: a queued session counts as in flight.
    {
        let mut mirrors = app.remote_mirrors.write();
        let entry = mirrors.entry(session_id.to_string()).or_insert_with(RemoteMirrorEntry::default);
        let now = now_ms();
        if event {
            follow(entry, now.max(entry.backoff_until_ms));
        }
        if now < entry.backoff_until_ms {
            return;
        }
        if entry.in_flight {
            entry.dirty = true;
            return;
        }
        entry.in_flight = true;
    }

    let app = app.clone();
    let session_id = session_id.to_string();
    let transcript_path = transcript_path.to_string();
    tauri::async_runtime::spawn(async move {
        loop {
            let slot = fetch_slot(&host_key).await;
            // Whatever landed while this was queued, the fetch about to start reads.
            if let Some(entry) = app.remote_mirrors.write().get_mut(&session_id) {
                entry.dirty = false;
                entry.started_at_ms = now_ms();
            }
            let grew = fetch_once(&host_key, &ssh_args, &session_id, &transcript_path).await;
            drop(slot);
            let mut mirrors = app.remote_mirrors.write();
            let entry = mirrors.entry(session_id.clone()).or_insert_with(RemoteMirrorEntry::default);
            let Some(grew) = grew else {
                entry.backoff_until_ms = now_ms() + FAILURE_BACKOFF_MS;
                follow(entry, entry.backoff_until_ms);
                entry.in_flight = false;
                entry.dirty = false;
                return;
            };
            if grew {
                follow(entry, now_ms());
            }
            if entry.dirty {
                entry.dirty = false;
                continue; // another hook landed mid-fetch — pull its delta too
            }
            entry.in_flight = false;
            return;
        }
    });
}

/// A place to run one fetch to `host_key`, held until dropped (see `MAX_FETCHES`).
async fn fetch_slot(host_key: &str) -> (OwnedSemaphorePermit, OwnedSemaphorePermit) {
    static ALL: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(MAX_FETCHES)));
    static HOSTS: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> = LazyLock::new(Default::default);
    let host = HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(host_key.to_string())
        .or_insert_with(|| Arc::new(Semaphore::new(MAX_FETCHES_PER_HOST)))
        .clone();
    let host = host.acquire_owned().await.expect("never closed");
    (host, ALL.clone().acquire_owned().await.expect("never closed"))
}

/// Whether the slow tick should fetch this session now: every tick while its agent works and for
/// a while after (`follow`), then every `TICK_REST_MS`. Never while a fetch runs or waits its
/// turn: unlike a hook, a tick says nothing about new rows, so it must not queue another pass.
/// `working` includes waiting on a permission, which ends without a hook when it is denied.
fn tick_due(entry: Option<&mut RemoteMirrorEntry>, working: bool, now: u64) -> bool {
    let Some(e) = entry else { return true };
    if working {
        follow(e, now);
    }
    if e.in_flight || now < e.backoff_until_ms {
        return false;
    }
    let gap = now.saturating_sub(e.started_at_ms);
    gap >= if now < e.follow_until_ms { TICK_MIN_GAP_MS } else { TICK_REST_MS }
}

/// The maiterm-tab mod on the host says this session's transcript just grew (it stored a row:
/// `session.append`), which in a long turn is the only word between its hooks. Fetches the
/// delta like a hook does. `false` when the tab rides no bridge tunnel (a local tab, whose file
/// is read in place): the mod then stops saying so for that session.
pub fn on_appended(app: &Arc<AppState>, tab_id: &str, session_id: &str) -> bool {
    if !app.ssh_tunnels.read().values().any(|t| t.tab_ids.contains(tab_id)) {
        return false;
    }
    let path = app.agent_sessions.read().get(session_id).and_then(|s| s.transcript_path.clone());
    log::debug!("transcript mirror: the mod reports {} grew", &session_id[..session_id.len().min(8)]);
    if let Some(path) = path {
        schedule_fetch(app, tab_id, session_id, &path);
    }
    true
}

/// Schedule a fetch for every given tab that has a live Claude or Antigravity (`agy`) session
/// with a known transcript path and is due one ([`tick_due`]). Called from the maiLink WS
/// loop on a slow tick (phone connected) so appends between hook events still stream.
pub fn refresh_tabs(app: &Arc<AppState>, tab_ids: &[String]) {
    let targets: Vec<(String, String, String)> = {
        let sessions = app.agent_sessions.read();
        let mut mirrors = app.remote_mirrors.write();
        let now = now_ms();
        tab_ids
            .iter()
            .filter_map(|tab| {
                sessions
                    .iter()
                    .find(|(_, s)| {
                        s.tab_id == *tab
                            && matches!(
                                s.runtime,
                                crate::state::AgentRuntime::Claude | crate::state::AgentRuntime::Gemini
                            )
                            && s.transcript_path.is_some()
                    })
                    .filter(|(sid, s)| {
                        let working = matches!(s.state, AgentSessionState::Active | AgentSessionState::WaitingPermission);
                        tick_due(mirrors.get_mut(*sid), working, now)
                    })
                    .map(|(sid, s)| (tab.clone(), sid.clone(), s.transcript_path.clone().unwrap()))
            })
            .collect()
    };
    for (tab, sid, path) in targets {
        start_fetch(app, &tab, &sid, &path, false);
    }
}

/// One ssh round trip: remote size + the byte delta past our shadow length, appended to the
/// shadow file. Whether anything new came, or None on any failure (caller applies backoff).
async fn fetch_once(host_key: &str, ssh_args: &str, session_id: &str, transcript_path: &str) -> Option<bool> {
    let Some(dir) = shadow_dir() else { return None };
    let shadow = dir.join(format!("{session_id}.jsonl"));
    let offset = std::fs::metadata(&shadow).map(|m| m.len()).unwrap_or(0);

    // POSIX-quote the remote path; `tail -c +N` is 1-based. `wc -c` rides the same round
    // trip so a replaced/shorter remote file is detected instead of stalling the mirror.
    //
    // Line 2 snapshots the session's remote Claude task board (~/.claude/tasks/<sid>/*.json)
    // as one base64 line — exactly one line even when the dir is absent (the trailing `echo`),
    // so the newline framing stays: line 1 wc, line 2 board, remainder tail delta. `find` (not
    // a glob — zsh's nomatch would abort the whole command line) + base64 are POSIX-universal;
    // a host missing base64 just yields an empty line ⇒ no board. Session ids are UUIDs, so
    // the unquoted (tilde-expanding) dir path is injection-safe.
    let quoted = format!("'{}'", transcript_path.replace('\'', "'\\''"));
    let tasks_dir = format!("~/.claude/tasks/{session_id}");
    let script = format!(
        "wc -c < {quoted}\n[ -d {tasks_dir} ] && find {tasks_dir} -maxdepth 1 -name '*.json' -exec cat {{}} + 2>/dev/null | base64 | tr -d '\\n'; echo\ntail -c +{} {quoted}",
        offset + 1
    );

    // Mux over the bridge tunnel's master — never become one (a dead socket falls
    // through to a plain BatchMode connection, which key-auth hosts still satisfy).
    let cmd_args = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, script);

    let output = match tokio::time::timeout(
        tokio::time::Duration::from_secs(20),
        // Killed when the timeout drops it: its place is given up then, so it must be gone.
        tokio::process::Command::new(crate::util::proc::program("ssh"))
            .args(&cmd_args)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output(),
    )
    .await
    {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => {
            log::debug!("transcript mirror: ssh spawn failed for {}: {}", session_id_short(session_id), e);
            return None;
        }
        Err(_) => {
            log::debug!("transcript mirror: fetch timed out for {}", session_id_short(session_id));
            return None;
        }
    };
    if !output.status.success() {
        log::debug!(
            "transcript mirror: fetch failed for {} (exit {:?}): {}",
            session_id_short(session_id),
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return None;
    }

    let Some((remote_size, tasks_b64, delta)) = split_fetch_output(&output.stdout) else {
        log::debug!("transcript mirror: unparseable fetch output for {}", session_id_short(session_id));
        return None;
    };

    // Which host this session lives on, beside its shadow: the transcript alone doesn't say, and
    // a path in it means a file on THAT host — not whichever host the tab is ssh'd into later
    // (`inline_image`). Written on a successful fetch, so it names the host the turns came from.
    record_host(&dir, session_id, host_key);

    // Board shadow first — independent of the transcript delta (a subagent can rewrite board
    // files without the main transcript growing). Never fails the fetch.
    update_tasks_shadow(session_id, tasks_b64);

    if remote_size < offset {
        // Remote file replaced/shorter than our shadow (shouldn't happen for append-only
        // JSONL, but never stall): reset and refetch from zero on the next pass.
        log::info!(
            "transcript mirror: remote transcript shrank for {} ({} < {}), resetting shadow",
            session_id_short(session_id), remote_size, offset
        );
        let _ = std::fs::remove_file(&shadow);
        return Some(true);
    }
    if delta.is_empty() {
        return Some(false);
    }

    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    use std::io::Write;
    let appended = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&shadow)
        .and_then(|mut f| f.write_all(delta));
    match appended {
        Ok(()) => {
            // This is the one place a transcript can come into existence after we looked for it
            // and failed, so it owns clearing that memory — see `forget_locate_miss`.
            super::transcript::forget_locate_miss(session_id);
            log::debug!(
                "transcript mirror: +{} bytes for {} (shadow now {})",
                delta.len(), session_id_short(session_id), offset + delta.len() as u64
            );
            Some(true)
        }
        Err(e) => {
            log::warn!("transcript mirror: shadow append failed for {}: {}", session_id_short(session_id), e);
            None
        }
    }
}

fn session_id_short(sid: &str) -> &str {
    &sid[..sid.len().min(8)]
}

/// Split the fetch script's stdout into (remote file size, base64 task-board line, transcript
/// delta bytes). Line 1 is `wc -c` output (whitespace-padded on some hosts); line 2 is the
/// board dump (empty ⇒ no board); everything after the second newline is the raw `tail`
/// payload, which may itself contain newlines.
fn split_fetch_output(stdout: &[u8]) -> Option<(u64, &[u8], &[u8])> {
    let nl1 = stdout.iter().position(|&b| b == b'\n')?;
    let size = String::from_utf8_lossy(&stdout[..nl1]).trim().parse::<u64>().ok()?;
    let rest = &stdout[nl1 + 1..];
    let nl2 = rest.iter().position(|&b| b == b'\n')?;
    Some((size, &rest[..nl2], &rest[nl2 + 1..]))
}

/// Materialize the remote board dump into the local shadow (`tasks::shadow_path`) that
/// `tasks_for_session` falls back to for sessions with no local board. Content-compared before
/// writing — an unchanged board must not bump the shadow's mtime, or the WS change key would
/// fire a spurious `tasks` event per fetch. Empty/absent board ⇒ shadow removed (the WS diff
/// then emits one clearing `[]`, matching local semantics).
fn update_tasks_shadow(session_id: &str, tasks_b64: &[u8]) {
    use base64::Engine as _;
    let Some(path) = super::tasks::shadow_path(session_id) else { return };
    let board = base64::engine::general_purpose::STANDARD
        .decode(tasks_b64)
        .map(|bytes| super::tasks::parse_concatenated(&bytes))
        .unwrap_or_default();
    if board.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Ok(json) = serde_json::to_vec(&board) else { return };
    if std::fs::read(&path).is_ok_and(|prev| prev == json) {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&path, &json) {
        log::warn!("transcript mirror: task shadow write failed for {}: {}", session_id_short(session_id), e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slow_tick_follows_working_agents_and_mostly_leaves_resting_ones() {
        const NOW: u64 = 1_000_000_000;
        let started = |ago: u64| RemoteMirrorEntry { started_at_ms: NOW - ago, ..Default::default() };
        let due = |mut e: RemoteMirrorEntry, working| tick_due(Some(&mut e), working, NOW);
        assert!(tick_due(None, false, NOW), "never fetched");
        assert!(due(RemoteMirrorEntry::default(), false), "never fetched");
        assert!(due(started(5_000), true), "working");
        assert!(!due(started(1_000), true), "another phone's tick just did");
        assert!(!due(started(5_000), false), "at rest");
        assert!(due(started(TICK_REST_MS), false), "at rest, looked in on");
        assert!(!due(RemoteMirrorEntry { in_flight: true, ..started(90_000) }, true), "running or queued already");
    }

    #[test]
    fn the_slow_tick_keeps_following_after_a_turn_ends() {
        const STOP: u64 = 1_000_000_000;
        // A long quiet answer: nothing new for ages, and Stop's own fetch came back empty.
        let mut e = RemoteMirrorEntry { started_at_ms: STOP, ..Default::default() };
        follow(&mut e, STOP);
        assert!(tick_due(Some(&mut e), false, STOP + 5_000), "the last row lands a beat after Stop");
        e.started_at_ms = STOP + FOLLOW_MS;
        assert!(!tick_due(Some(&mut e), false, STOP + FOLLOW_MS + 5_000), "then at rest");

        // An interrupt fires no hook: the last tick that saw it working is what counts.
        let mut e = RemoteMirrorEntry { started_at_ms: STOP - 5_000, ..Default::default() };
        assert!(tick_due(Some(&mut e), true, STOP));
        e.started_at_ms = STOP;
        assert!(tick_due(Some(&mut e), false, STOP + 5_000));

        // A failed fetch: nothing until the backoff ends, then the next tick.
        let retry = STOP + FAILURE_BACKOFF_MS;
        let mut e = RemoteMirrorEntry { started_at_ms: retry - 5_000, backoff_until_ms: retry, ..Default::default() };
        follow(&mut e, retry);
        assert!(!tick_due(Some(&mut e), true, retry - 1));
        assert!(tick_due(Some(&mut e), false, retry));
    }

    #[tokio::test]
    async fn a_stuck_host_leaves_room_for_the_others() {
        let soon = std::time::Duration::from_millis(100);
        let mut stuck = Vec::new();
        for _ in 0..MAX_FETCHES_PER_HOST {
            stuck.push(fetch_slot("me@stuck").await);
        }
        let queued = tokio::spawn(fetch_slot("me@stuck"));
        tokio::time::sleep(soon).await;
        assert!(!queued.is_finished(), "past the host's share");
        let mut others = Vec::new();
        for i in 0..MAX_FETCHES - MAX_FETCHES_PER_HOST {
            others.push(tokio::time::timeout(soon, fetch_slot(&format!("me@h{i}"))).await.expect("room"));
        }
        assert!(tokio::time::timeout(soon, fetch_slot("me@one-more")).await.is_err(), "past the total");
        others.clear();
        stuck.pop();
        drop(tokio::time::timeout(soon * 10, queued).await.expect("its turn").unwrap());
    }

    #[test]
    fn splits_wc_board_and_delta() {
        // BSD wc pads with spaces; the delta itself contains newlines.
        let out = b"   1234\nQkFTRTY0\n{\"a\":1}\n{\"b\":2}\n";
        let (size, board, delta) = split_fetch_output(out).expect("parses");
        assert_eq!(size, 1234);
        assert_eq!(board, b"QkFTRTY0");
        assert_eq!(delta, b"{\"a\":1}\n{\"b\":2}\n");
    }

    #[test]
    fn empty_board_and_empty_delta_are_valid() {
        // No remote board (bare echo line) and an up-to-date shadow (tail emits nothing).
        let (size, board, delta) = split_fetch_output(b"98\n\n").expect("parses");
        assert_eq!(size, 98);
        assert!(board.is_empty());
        assert!(delta.is_empty());
    }

    #[test]
    fn garbage_and_missing_newlines_are_rejected() {
        assert!(split_fetch_output(b"").is_none());
        assert!(split_fetch_output(b"1234").is_none(), "no newline → can't split");
        assert!(split_fetch_output(b"1234\nB64NOEOL").is_none(), "board line must terminate");
        assert!(split_fetch_output(b"wc: no such file\n\n").is_none());
    }
}

/// Record which host a session's transcript is fetched from (`<sid>.host` beside its shadow).
fn record_host(dir: &std::path::Path, session_id: &str, host_key: &str) {
    let path = dir.join(format!("{session_id}.host"));
    if std::fs::read_to_string(&path).ok().as_deref() != Some(host_key) {
        let _ = std::fs::write(&path, host_key);
    }
}

/// The host (`user@host`) a mirrored session's transcript was fetched from, if known.
pub fn session_host(session_id: &str) -> Option<String> {
    let path = shadow_dir()?.join(format!("{session_id}.host"));
    std::fs::read_to_string(path).ok().filter(|h| !h.is_empty())
}

/// Delete shadow files whose transcript hasn't grown in [`PRUNE_AFTER_SECS`] — and their
/// sessions' task-board and host records on the same clock. Called once at startup; keeps the
/// shadow dirs from accumulating one file per remote session forever.
pub fn prune_stale_shadows() {
    let Some(dir) = shadow_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let now = std::time::SystemTime::now();
    let mut pruned = 0u32;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age.as_secs() > PRUNE_AFTER_SECS);
        if stale && std::fs::remove_file(&path).is_ok() {
            pruned += 1;
            // The board shadow is only ever a companion to a mirrored transcript — an
            // orphaned one has no session left to serve, so it goes on the same sweep.
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if let Some(tasks) = super::tasks::shadow_path(stem) {
                    let _ = std::fs::remove_file(tasks);
                }
                let _ = std::fs::remove_file(dir.join(format!("{stem}.host")));
            }
        }
    }
    if pruned > 0 {
        log::info!("transcript mirror: pruned {} stale shadow transcript(s)", pruned);
    }
}
