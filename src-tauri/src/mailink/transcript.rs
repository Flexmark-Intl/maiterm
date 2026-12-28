//! Per-turn source-markdown distillation for the maiLink chat surface (docs/mailink-protocol.md).
//!
//! The old transcript was `recent_text()` — a flattened scrape of the TUI frame (box-drawing,
//! the `❯` prompt, footer; the agent's markdown already rendered-then-ANSI-stripped). That reads
//! as terminal chrome in the phone's GFM renderer. Instead we read each turn's **source markdown**
//! straight from the agent's session transcript (the actual output, pre-TUI-render).
//!
//! Three sources, dispatched by runtime (`turns_for` / `meta_for` / `mtime_for` /
//! `last_turn_ts_for`):
//!   * **Claude** — `~/.claude/projects/*/<session_id>.jsonl`, located by the unique session id.
//!   * **Codex** — `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<ts>-<session_id>.jsonl` (codex-rs
//!     appends to the same rollout on resume, so the path is stable per session id).
//!   * **Antigravity (`agy`, `AgentRuntime::Gemini`)** —
//!     `~/.gemini/antigravity-cli/brain/<session_id>/.system_generated/logs/transcript_full.jsonl`
//!     (falling back to `transcript.jsonl`, or the SSH mirror shadow).
//!
//! Each maiLink message is `{msg_id, role, text, ts}` where role is the frozen contract set
//! `agent | user | system | tool`:
//!   - assistant text            → role "agent" (the markdown that lights up code fences/lists)
//!   - tool calls                → role "tool", a slim one-line marker (e.g. `Bash(rm …)`)
//!   - genuine human messages    → role "user"
//! Thinking/reasoning blocks and tool outputs are skipped (private / noisy). Callers fall back to
//! `recent_text()` when nothing resolves.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::state::AgentRuntime;

// ─── runtime dispatchers ────────────────────────────────────────────────────────────────

/// The last `limit` maiLink messages for a session, per the tab's runtime. `None` when
/// the transcript file can't be located/read.
pub fn turns_for(rt: AgentRuntime, session_id: &str, limit: usize, tools: ToolRender) -> Option<Vec<Value>> {
    match rt {
        AgentRuntime::Claude => turns_for_session(session_id, limit, tools),
        AgentRuntime::Codex => codex_turns_for_session(session_id, limit, tools),
        AgentRuntime::Gemini => agy_turns_for_session(session_id, limit, tools),
    }
}

/// Per-agent telemetry (model + context gauge) for a session, per runtime.
pub fn meta_for(rt: AgentRuntime, session_id: &str) -> Option<SessionMeta> {
    match rt {
        AgentRuntime::Claude => session_meta(session_id),
        AgentRuntime::Codex => codex_session_meta(session_id),
        AgentRuntime::Gemini => agy_session_meta(session_id),
    }
}

/// Millis-since-epoch mtime of the session's transcript file, if locatable. A cheap change-gate
/// for WS streaming: an unchanged mtime means no new turns, so the tail isn't re-parsed.
pub fn mtime_for(rt: AgentRuntime, session_id: &str) -> Option<u64> {
    let path = match rt {
        AgentRuntime::Claude => locate_jsonl(session_id)?,
        AgentRuntime::Codex => locate_codex_jsonl(session_id)?,
        AgentRuntime::Gemini => locate_agy_jsonl(session_id)?,
    };
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// Unix-ms timestamp of the session's last REAL turn, per runtime — see
/// `session_last_turn_ts` for why this is distinct from the file mtime.
pub fn last_turn_ts_for(rt: AgentRuntime, session_id: &str) -> Option<u64> {
    match rt {
        AgentRuntime::Claude => session_last_turn_ts(session_id),
        AgentRuntime::Codex => codex_session_last_turn_ts(session_id),
        AgentRuntime::Gemini => agy_session_last_turn_ts(session_id),
    }
}

/// How tool calls render in the transcript. (b) is the default — assistant prose plus a slim
/// one-line tool marker; raw tool_result dumps are always skipped.
#[derive(Clone, Copy, PartialEq)]
pub enum ToolRender {
    /// (a) assistant + user text only — no tool turns at all.
    None,
    /// (b) a compact one-line `role:"tool"` marker per tool call (default).
    Marker,
}

/// Byte cap for a transcript tail read. The distiller keeps only the last ~40 turns, so it never
/// needs the whole file — real sessions here reach 155 MB, and reading + line-splitting that on
/// every `GET /chats/{tab}` (re-polled every 2 s while a thread is open) was a 10–25 s open. 8 MiB
/// comfortably holds ≥40 distilled turns even for heavy sessions while capping the read regardless
/// of file size. A pathological session whose last 40 turns exceed 8 MiB renders slightly fewer
/// turns — acceptable versus a 25 s open, and tunable here.
const TRANSCRIPT_TAIL_BYTES: u64 = 8 * 1024 * 1024;

// ─── tail-facts cache ───────────────────────────────────────────────────────────────────
//
// The two per-tab list facts — last REAL turn ts and session meta (model/context/effort) — both
// come from the same bounded tail of the same file, and chat-list recomputes them for EVERY
// designated tab on every call while the file is unchanged for almost all of them. Gate on
// (mtime, len) and cache the parsed pair per path: steady-state cost per tab drops from two
// 256 KB read+parses to one stat. Transcripts are append-only, so (mtime, len) is a sound
// change key; a miss re-reads and replaces the entry.

/// Bytes first scanned for the last-turn / meta facts. The newest usage line and the last real
/// turn usually sit near EOF, but not always: a resume can append hundreds of KB of attachment
/// rows past them (seen: 251 KB on one session), and since 2.1.300 Claude Code also stores each
/// request's system prompt and tools (up to 178 KB a row). So a tail that answers neither fact is
/// read again at twice the size, up to [`FACTS_TAIL_MAX_BYTES`].
const FACTS_TAIL_BYTES: u64 = 256 * 1024;
const FACTS_TAIL_MAX_BYTES: u64 = TRANSCRIPT_TAIL_BYTES;

#[derive(Clone, Default)]
struct TailFacts {
    last_turn_ts: Option<u64>,
    meta: Option<SessionMeta>,
    /// Unix-ms of the newest confirmed `git commit` across all runtimes.
    last_commit_ts: Option<u64>,
    /// The newest runtime checklist array (`TodoWrite`, `update_steps`, or `update_plan`), + its timestamp.
    todos: Option<Value>,
    todos_ts: Option<u64>,
    /// Unix-ms of the newest compaction boundary (`isCompactSummary` / `compact_boundary` on
    /// Claude, `compacted` on Codex, `CHECKPOINT` on Antigravity `agy`). Lets the checkpoint ritual's `context_below`
    /// gate resolve immediately — a fresh usage line only appears on the NEXT turn after /compact.
    last_compact_ts: Option<u64>,
    /// Current byte length of the append-only transcript file (`md.len()`). Lets Overlord anchor
    /// `agy` reply searches past existing turns even when a new turn lands in the same whole second.
    transcript_bytes: Option<u64>,
}

static TAIL_FACTS: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, (u64, u64, TailFacts)>>> =
    std::sync::OnceLock::new();

/// The cached (or freshly parsed) facts for `path`, where `parse` distills a raw tail into the
/// pair. `parse` is keyed per runtime by the caller; a given path always belongs to one runtime,
/// so entries never mix parsers.
fn tail_facts(path: &PathBuf, parse: fn(&str) -> TailFacts) -> TailFacts {
    let Ok(md) = std::fs::metadata(path) else { return TailFacts::default() };
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let len = md.len();
    let cache = TAIL_FACTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some((m, l, facts)) = c.get(path) {
            if *m == mtime_ms && *l == len {
                return facts.clone();
            }
        }
    }
    let mut window = FACTS_TAIL_BYTES;
    let mut facts = loop {
        let facts = read_tail(path, window).map(|tail| parse(&tail)).unwrap_or_default();
        let answered = facts.meta.is_some() && facts.last_turn_ts.is_some();
        if answered || window >= len || window >= FACTS_TAIL_MAX_BYTES {
            break facts;
        }
        window = (window * 2).min(FACTS_TAIL_MAX_BYTES);
    };
    facts.transcript_bytes = Some(len);
    if let Ok(mut c) = cache.lock() {
        c.insert(path.clone(), (mtime_ms, len, facts.clone()));
    }
    facts
}

/// Build the last `limit` maiLink messages for a Claude session, or `None` if its transcript
/// can't be found/read (caller falls back to the terminal scrape).
/// Messages currently sitting in a Claude session's input queue — typed while the agent was busy
/// and not yet consumed. `(text, enqueued_at_ms)`, oldest first.
///
/// Claude Code writes four `queue-operation` kinds. Only `enqueue` and `popAll` carry `content`
/// at all — `remove` and `dequeue` are bare, so which entry left has to be recovered from what
/// the transcript records next:
///   * `enqueue` — a message went into the queue (carries its text).
///   * `remove`  — DRAINED mid-turn. The `queued_command` attachment that follows names the exact
///                 prompt, so we match on that rather than guess a position.
///   * `dequeue` — also a DRAIN, at a turn boundary, becoming a normal user turn. Nothing in the
///                 record identifies the entry, so we take the oldest.
///   * `popAll`  — the whole queue was cleared.
///
/// `dequeue` is NOT the arrow-up recall it looks like: 1042 of 1229 in the local corpus are
/// immediately followed by a normal user turn. Nothing in a transcript marks a genuine recall, so
/// don't try to infer one from these ops — an earlier attempt read "the newest entry was still
/// outstanding afterwards" as "the op took the newest", which a FIFO drain produces exactly.
/// Re-measured by identifying the CONSUMED text, both ops lean oldest-first (remove 61:28,
/// dequeue 18:6), which is why both drain in order here.
///
/// A queue that outlives the scanned tail simply reports what the tail can prove.
pub fn pending_queue(session_id: &str, max_bytes: u64) -> Vec<(String, u64)> {
    let Some(lines) = claude_lines(session_id, max_bytes) else { return Vec::new() };
    replay_queue(&lines)
}

/// The queue replay itself, over already-parsed lines (unit-tested; `pending_queue` reads them).
fn replay_queue(lines: &[Value]) -> Vec<(String, u64)> {
    let mut queue: Vec<(String, u64)> = Vec::new();
    for (i, v) in lines.iter().enumerate() {
        if v.get("type").and_then(|t| t.as_str()) != Some("queue-operation") {
            continue;
        }
        let content = v.get("content").and_then(|c| c.as_str()).unwrap_or("");
        match v.get("operation").and_then(|o| o.as_str()) {
            Some("enqueue") if !content.is_empty() => {
                let ts = v
                    .get("timestamp")
                    .and_then(|t| t.as_str())
                    .map(rfc3339_to_ms)
                    .unwrap_or(0)
                    .max(0) as u64;
                queue.push((content.to_string(), ts));
            }
            // Both drain one entry. `remove` names its prompt in the attachment that follows, so
            // resolve it exactly; `dequeue` names nothing, so take the head.
            Some("remove") => {
                let drained = drained_prompt(&lines[i + 1..])
                    .and_then(|p| queue.iter().position(|(t, _)| texts_match(t, &p)))
                    .unwrap_or(0);
                if drained < queue.len() {
                    queue.remove(drained);
                }
            }
            Some("dequeue") => {
                if !queue.is_empty() {
                    queue.remove(0);
                }
            }
            Some("popAll") => queue.clear(),
            _ => {}
        }
    }
    queue
}

/// The prompt named by the `queued_command` attachment that follows a `remove`, if it's close
/// enough to belong to it. The op record itself carries no text — this is the only thing that
/// says WHICH queued message was just consumed.
fn drained_prompt(after: &[Value]) -> Option<String> {
    after.iter().take(4).find_map(|w| {
        let a = w.get("attachment")?;
        (a.get("type").and_then(|t| t.as_str()) == Some("queued_command"))
            .then(|| a.get("prompt").and_then(|p| p.as_str()).map(str::to_string))
            .flatten()
    })
}

/// Whether a drained prompt refers to a queued entry. The attachment may carry `[Image #N]` chips
/// the enqueued text didn't, so compare on the bare caption too.
fn texts_match(queued: &str, drained: &str) -> bool {
    queued == drained || strip_leading_image_refs(drained) == strip_leading_image_refs(queued)
}

// ─── /goal ──────────────────────────────────────────────────────────────────────────────

/// Bytes scanned for `goal_status` records. A goal's set record can sit a long way back — the
/// judge only evaluates at turn end, and a first turn under a goal ran 65 minutes in the local
/// corpus — so this matches the transcript window rather than the smaller facts one: if the phone
/// can see the turns, it can see the goal that produced them. Only lines that actually mention
/// `goal_status` are parsed, so the cost is the read plus a substring scan.
const GOAL_SCAN_BYTES: u64 = 8 * 1024 * 1024;

/// A `/goal` condition the session is being held to. `/goal <condition>` installs a session-scoped
/// Stop hook: the agent cannot end its turn until a judge decides the condition holds, and each
/// attempt that falls short sends it back to work with a written explanation of what's missing.
///
/// The transcript is the only place this state lives — no state file, no hook event, no process to
/// interrogate — which also means it costs nothing extra on SSH tabs, where the mirrored JSONL
/// already carries it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalStatus {
    /// The condition as the operator typed it. Present on every record, so it survives even when
    /// the set record itself has scrolled out of the scan window.
    pub condition: String,
    /// `active` — being enforced right now (freshly set, or evaluated and sent back).
    /// `met` — the judge accepted it; the hook auto-cleared. `failed` — the judge ruled it
    /// impossible; the goal was dropped. `cleared` — the operator removed it by hand.
    /// The three terminal states are reported only until the conversation moves on (see
    /// `read_goal`), so "goal finished" and "no goal" stay distinguishable.
    pub state: &'static str,
    /// Evaluations of THIS goal so far, counted from its set record — 0 before the first turn
    /// ends. Deliberately not the record's own `iterations` field: that counter lives in process
    /// memory and restarts at 0 every time a resume re-arms the hook, so on a resumed session it
    /// under-reports. It also appears only on terminal records, so it can't be shown while a goal
    /// is still running, which is exactly when the operator wants it.
    pub attempts: usize,
    /// The judge's most recent verdict prose — what's done and what's still outstanding. Absent
    /// until the first evaluation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the goal was set. From the sentinel's own timestamp, so it's the real wall-clock start
    /// rather than the in-memory `setAt`, which a resume also restarts. Absent if the set record
    /// is older than the scan window (an evaluation still names the condition).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_at: Option<u64>,
    /// When the judge last ran. Absent until the first evaluation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<u64>,
    /// Wall-clock and token cost of the goal, as Claude Code measured it. Emitted only on a
    /// terminal evaluation (met/failed) — a blocked one carries neither — so both stay absent for
    /// the whole life of a running goal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
}

/// The goal a Claude session is currently under, or `None` if there isn't one.
///
/// Scoped to whichever session id is passed in, which is the point: the Stop hook is session-scoped,
/// so a goal read off some other session is not being enforced anywhere. Resume keeps the same
/// session id and re-arms the hook from this same transcript (`restoreGoalFromTranscript` in Claude
/// Code 2.1.220), so a resumed session correctly still reports its goal. A fork gets a new session
/// id, and this reports a goal for it only if the forked transcript carried the records across.
pub fn goal_for_session(session_id: &str) -> Option<GoalStatus> {
    let path = locate_jsonl(session_id)?;
    let tail = read_tail(&path, GOAL_SCAN_BYTES)?;
    read_goal(&tail, session_last_turn_ts(session_id).unwrap_or(0))
}

/// Whether a `goal_status` attachment is a sentinel — a record written by the operator setting or
/// clearing the goal, as opposed to a verdict from the judge.
fn goal_is_sentinel(a: &Value) -> bool {
    a.get("sentinel").and_then(|s| s.as_bool()) == Some(true)
}

/// The goal state from a transcript tail, given when the session last had a real turn.
///
/// Five record shapes, and the flags have to be read TOGETHER — neither identifies a record alone:
///   * `sentinel:true, met:false`  — the goal was SET.
///   * `sentinel:true, met:true`   — the goal was CLEARED by hand. A sentinel meaning the exact
///                                   opposite of the one above, which is why `sentinel` can't be
///                                   the discriminator on its own.
///   * `met:false`                 — evaluated and BLOCKED; `reason` says what's missing and the
///                                   agent is sent back. Carries no metrics, ever.
///   * `met:false, failed:true`    — evaluated as IMPOSSIBLE. Terminal; the goal is dropped.
///   * `met:true`                  — evaluated as SATISFIED. Terminal; the hook auto-clears.
///
/// Claude Code decides whether a goal is live by walking back to the newest `goal_status` and
/// treating `met || failed` as "no" (`findGoalToRestore`, 2.1.220). That function is what re-arms
/// the Stop hook on resume, so it IS the definition of "actually being enforced" — hence the same
/// rule here, rather than anything inferred from the shape of the records.
///
/// A terminal goal is reported until the conversation moves past it (`last_turn_ts` newer than the
/// record). Without that, "the goal was met" and "there was never a goal" arrive as the same
/// absence — no clear record follows a met evaluation — and a finished goal would vanish unseen
/// from a phone that happened not to be polling at that moment.
fn read_goal(tail: &str, last_turn_ts: u64) -> Option<GoalStatus> {
    // Parsing every line of an 8 MiB tail to find a handful of records would cost more than the
    // rest of the detail build put together; a `goal_status` record always names itself.
    let recs: Vec<(Value, u64)> = tail
        .lines()
        .filter(|l| l.contains("\"goal_status\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let ts = v
                .get("timestamp")
                .and_then(|t| t.as_str())
                .map(rfc3339_to_ms)
                .unwrap_or(0)
                .max(0) as u64;
            let a = v.get("attachment")?;
            (a.get("type").and_then(|t| t.as_str()) == Some("goal_status")).then(|| (a.clone(), ts))
        })
        .collect();

    let (last, last_ts) = recs.last()?;
    let met = last.get("met").and_then(|m| m.as_bool()) == Some(true);
    let failed = last.get("failed").and_then(|f| f.as_bool()) == Some(true);
    let state = if goal_is_sentinel(last) {
        if met {
            "cleared"
        } else {
            "active"
        }
    } else if failed {
        "failed"
    } else if met {
        "met"
    } else {
        // Blocked: the judge refused this turn, so the goal is still very much live.
        "active"
    };
    if state != "active" && last_turn_ts > *last_ts {
        return None;
    }

    // The run this record belongs to starts at the newest set sentinel before it — a session can
    // hold several goals over its life, and only the current one's attempts and start time count.
    let set_idx = recs.iter().rposition(|(a, _)| goal_is_sentinel(a) && a.get("met").and_then(|m| m.as_bool()) != Some(true));
    let first_eval = set_idx.map_or(0, |i| i + 1);
    let evals: Vec<&(Value, u64)> =
        recs[first_eval..].iter().filter(|(a, _)| !goal_is_sentinel(a)).collect();
    let newest_eval = evals.last();

    let num = |a: &Value, k: &str| a.get(k).and_then(|x| x.as_u64());
    Some(GoalStatus {
        condition: last
            .get("condition")
            .and_then(|c| c.as_str())
            .filter(|c| !c.trim().is_empty())
            .or_else(|| set_idx.and_then(|i| recs[i].0.get("condition")).and_then(|c| c.as_str()))
            .unwrap_or_default()
            .to_string(),
        state,
        attempts: evals.len(),
        reason: newest_eval
            .and_then(|(a, _)| a.get("reason"))
            .and_then(|r| r.as_str())
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty()),
        set_at: set_idx.map(|i| recs[i].1).filter(|&t| t > 0),
        last_checked_at: newest_eval.map(|(_, t)| *t).filter(|&t| t > 0),
        duration_ms: newest_eval.and_then(|(a, _)| num(a, "durationMs")),
        tokens: newest_eval.and_then(|(a, _)| num(a, "tokens")),
    })
}

/// Where a Claude session's transcript is, for consumers that need the PATH rather than its
/// contents — the delegation roster derives its per-subagent sidecar dir from it (subagents.rs).
/// Same cached lookup every other consumer resolves through, so a mirrored SSH tab answers with
/// its shadow file exactly as it does everywhere else.
pub(crate) fn claude_transcript_path(session_id: &str) -> Option<PathBuf> {
    locate_jsonl(session_id)
}

/// Does this session's transcript live on THIS machine? A session id recorded over ssh names a
/// remote session, and resuming it in a local shell would be the wrong machine
/// (docs/follow-ups.md §6.2). A mirrored remote transcript doesn't count: it is a local copy of a
/// remote session.
pub(crate) fn session_is_local(runtime: &str, session_id: &str) -> bool {
    match runtime {
        "claude" => locate_jsonl(session_id)
            .is_some_and(|p| super::mirror::shadow_dir().is_none_or(|shadow| !p.starts_with(shadow))),
        "codex" => locate_codex_jsonl(session_id).is_some(),
        "gemini" => locate_agy_jsonl(session_id)
            .is_some_and(|p| super::mirror::shadow_dir().is_none_or(|shadow| !p.starts_with(shadow))),
        _ => false,
    }
}

/// Parsed transcript lines from the last `max_bytes` of a Claude session's JSONL, oldest first.
/// For consumers that need the raw entries rather than distilled turns (the background-shell
/// roster and delegation roster). A truncated leading line simply fails to parse and is skipped,
/// as everywhere else.
pub(crate) fn claude_lines(session_id: &str, max_bytes: u64) -> Option<Vec<Value>> {
    let path = locate_jsonl(session_id)?;
    let body = read_tail(&path, max_bytes)?;
    Some(body.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect())
}

/// Whether a line is Claude Code's own record of an API request (`api-request-blob`), which holds a
/// COPY of earlier messages: same blocks, no timestamp, written long after the original. A reader
/// that goes by a line's blocks rather than its `type` must skip these, or it takes an old event
/// for a new one with no date (Darryl, 2026-12-27: a helper resumed and finished in October read
/// as running from then on, because the copy of its `SendMessage` came after its last notice).
pub(crate) fn is_request_copy(v: &Value) -> bool {
    v.get("type").and_then(|t| t.as_str()) == Some("api-request-blob")
}

/// `claude_lines`, parsing only the lines that contain one of `markers`. Parsing is what costs:
/// 32 MiB of a busy session is thousands of tool results, of which a roster reads a few hundred
/// lines, and each roster parsed all of it again whenever the transcript moved.
///
/// Matched against the raw JSON, so a marker must be text JSON never escapes (no quote inside a
/// string, no newline). Keep markers loose: an extra line costs its parse, a missed one silently
/// drops a row.
pub(crate) fn claude_lines_marked(session_id: &str, max_bytes: u64, markers: &[&str]) -> Option<Vec<Value>> {
    marked_lines(&locate_jsonl(session_id)?, max_bytes, markers)
}

fn marked_lines(path: &std::path::Path, max_bytes: u64, markers: &[&str]) -> Option<Vec<Value>> {
    let (body, _) = read_tail_bytes(path, max_bytes)?;
    let finders: Vec<_> = markers.iter().map(|m| memchr::memmem::Finder::new(m)).collect();
    Some(
        body.split(|b| *b == b'\n')
            .filter(|l| finders.iter().any(|f| f.find(l).is_some()))
            // Lossy as `read_tail` is, so a stray byte costs a character and not the line.
            .filter_map(|l| serde_json::from_str::<Value>(&String::from_utf8_lossy(l)).ok())
            .collect(),
    )
}

/// `lines` as `marked_lines` would hand them on, for the rosters' own tests.
#[cfg(test)]
pub(crate) fn marked_for_test(lines: &[Value], markers: &[&str]) -> Vec<Value> {
    let path = std::env::temp_dir().join(format!("maiterm-marked-{}.jsonl", uuid::Uuid::new_v4()));
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&path, body).unwrap();
    let kept = marked_lines(&path, u64::MAX, markers).unwrap();
    let _ = std::fs::remove_file(&path);
    kept
}

/// Derive a roster from every `*/*.jsonl` under `$MAILINK_TRANSCRIPTS` both ways and compare,
/// printing what each way took on the files past 32 MiB.
#[cfg(test)]
pub(crate) fn compare_marked_on_disk(max: u64, markers: &[&str], derive: impl Fn(&[Value]) -> Vec<Value>) {
    let root = PathBuf::from(std::env::var("MAILINK_TRANSCRIPTS").expect("set MAILINK_TRANSCRIPTS"));
    let (mut files, mut rows) = (0, 0);
    for dir in std::fs::read_dir(root).unwrap().flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let path = f.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            // A copy, so a session writing while this runs can't differ between the two reads.
            let Some((bytes, _)) = read_tail_bytes(&path, max) else { continue };
            let copy = std::env::temp_dir().join(format!("maiterm-marked-{}.jsonl", uuid::Uuid::new_v4()));
            std::fs::write(&copy, &bytes).unwrap();
            let t = std::time::Instant::now();
            let body = read_tail(&copy, max).unwrap();
            let full: Vec<Value> = body.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            let want = derive(&full);
            let ms_full = t.elapsed().as_millis();
            let t = std::time::Instant::now();
            let got = derive(&marked_lines(&copy, max, markers).unwrap());
            let ms_marked = t.elapsed().as_millis();
            let _ = std::fs::remove_file(&copy);
            assert_eq!(got, want, "{}", path.display());
            files += 1;
            rows += want.len();
            if bytes.len() as u64 >= max {
                println!("{ms_full} ms in full, {ms_marked} ms marked, {} rows", want.len());
            }
        }
    }
    println!("{files} transcripts, {rows} rows, all the same");
}

/// Parsed transcript lines from the last `max_bytes` of an Antigravity (`agy`) session's JSONL,
/// oldest first.
pub(crate) fn agy_lines(session_id: &str, max_bytes: u64) -> Option<Vec<Value>> {
    let path = locate_agy_jsonl(session_id)?;
    let body = read_tail(&path, max_bytes)?;
    Some(body.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect())
}

/// Located Antigravity (`agy`) transcript path (local brain or SSH mirror shadow).
pub(crate) fn agy_transcript_path(session_id: &str) -> Option<PathBuf> {
    locate_agy_jsonl(session_id)
}

fn turns_for_session(session_id: &str, limit: usize, tools: ToolRender) -> Option<Vec<Value>> {
    let path = locate_jsonl(session_id)?;
    turns_from_path(&path, limit, tools)
}

// ─── incremental turns cache ────────────────────────────────────────────────────────────
//
// Every thread open, every 2 s re-poll of an open thread, the Loom's 3 s poll and each WS tick a
// transcript moved used to re-read and re-parse its last 8 MiB (100–400 ms each on real
// sessions, logged as `slow chat_detail`). Transcripts only ever grow at the end, so a session's
// distilled turns are kept here with the byte offset they were read up to, and a later call
// distills only the complete lines appended since — through the same `push_line_messages`, fed
// the same running list a single forward read would have built.

/// Counted turns kept per cached session; callers ask for 40.
const TURNS_KEEP: usize = 200;
/// Sessions kept; the least recently read goes first.
const TURNS_CACHE_SESSIONS: usize = 32;

struct TurnsCache {
    /// Bytes consumed: up to the end of the last complete line read.
    consumed: u64,
    /// The file the bytes came from (device, inode). Another file at the path starts over.
    file_id: (u64, u64),
    msgs: Vec<Value>,
    used: std::time::Instant,
}

static TURNS: std::sync::OnceLock<std::sync::Mutex<HashMap<(PathBuf, bool), TurnsCache>>> = std::sync::OnceLock::new();

/// A Claude transcript's last `limit` turns, from a path the caller resolved (a session id's own
/// lookup, or a retired Hive worker's recorded sessions, `hive::retire`).
pub(crate) fn turns_from_path(path: &std::path::Path, limit: usize, tools: ToolRender) -> Option<Vec<Value>> {
    let md = std::fs::metadata(path).ok()?;
    let (len, file_id) = (md.len(), file_id(&md));
    let key = (path.to_path_buf(), tools == ToolRender::Marker);
    let cache = TURNS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    // Taken out while it is read, so no file IO happens under the lock; a concurrent caller for
    // the same session just builds its own.
    let held = cache.lock().ok().and_then(|mut c| c.remove(&key));
    let mut entry = match held {
        // Grown by a bounded amount (a cache idle across a long run reads fresh, as the
        // first read does), and still the same file, never shorter.
        Some(e) if e.file_id == file_id && e.consumed <= len && len - e.consumed <= TRANSCRIPT_TAIL_BYTES => {
            let mut e = e;
            if len > e.consumed {
                let (bytes, _) = read_range(path, e.consumed, len)?;
                // Only complete lines: a row Claude is still writing is read next time, whole.
                if let Some(end) = bytes.iter().rposition(|&b| b == b'\n') {
                    for line in bytes[..end].split(|&b| b == b'\n') {
                        if let Ok(v) = serde_json::from_slice::<Value>(line) {
                            push_line_messages(&v, tools, &mut e.msgs);
                        }
                    }
                    e.consumed += end as u64 + 1;
                    e.msgs = keep_last_turns(std::mem::take(&mut e.msgs), TURNS_KEEP);
                }
            }
            e
        }
        _ => fresh_turns(path, tools, file_id)?,
    };
    entry.used = std::time::Instant::now();
    let mut out = keep_last_turns(entry.msgs.clone(), limit);
    // A full window starts at its oldest message, as a read that walked back only `limit` turns
    // did: the tool calls ahead of it belong to an older one, now cut off.
    if out.iter().filter(|m| counts_toward_limit(m)).count() == limit {
        let lead = out.iter().take_while(|m| !counts_toward_limit(m)).count();
        out.drain(..lead);
    }
    if let Ok(mut c) = cache.lock() {
        if c.len() >= TURNS_CACHE_SESSIONS {
            if let Some(oldest) = c.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) {
                c.remove(&oldest);
            }
        }
        c.insert(key, entry);
    }
    Some(out)
}

/// Which file a path names (device, inode), so one replaced at the path is read afresh. Elsewhere
/// only a shorter file is caught (as `relocate::same_file` falls back).
#[cfg(unix)]
fn file_id(md: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (md.dev(), md.ino())
}

#[cfg(not(unix))]
fn file_id(_: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

/// A session's turns read from scratch, from the tail only.
fn fresh_turns(path: &std::path::Path, tools: ToolRender, file_id: (u64, u64)) -> Option<TurnsCache> {
    // Only the tail can hold the last turns; bound the read regardless of file size (a 155 MB
    // session would otherwise be read + UTF-8-validated + line-split in full). A truncated first
    // line just fails to parse and is skipped, same as every other tail scan here. Claude msg_ids
    // are the per-turn uuids from the JSON, so a tail window (vs the whole file) can't shift them.
    let (bytes, base) = read_tail_bytes(path, TRANSCRIPT_TAIL_BYTES)?;
    // Up to the last complete line: the incremental reads pick up from there.
    let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    // Walked from the newest line back only to find where to start: until `TURNS_KEEP` turns
    // that count are in hand (see `counts_toward_limit`), since a stretch of tool calls is a line
    // or two once folded and must not use up the window. The old forward read took a fixed 12
    // lines per turn, which a tool-heavy stretch also outran. The lines are then distilled FORWARD
    // into one list: `push_line_messages` reads the previous row (a message typed mid-turn takes
    // its place after the work it waited on), so distilling each line alone mis-dated those.
    let mut kept: Vec<Value> = Vec::new();
    let mut counted = 0;
    for line in bytes[..end].split(|&b| b == b'\n').rev() {
        let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
        let mut probe = Vec::new();
        push_line_messages(&v, tools, &mut probe);
        counted += probe.iter().filter(|m| counts_toward_limit(m)).count();
        kept.push(v);
        if counted >= TURNS_KEEP {
            break;
        }
    }
    let mut msgs: Vec<Value> = Vec::new();
    for v in kept.iter().rev() {
        push_line_messages(v, tools, &mut msgs);
    }
    Some(TurnsCache {
        consumed: base + end as u64,
        file_id,
        msgs: keep_last_turns(msgs, TURNS_KEEP),
        used: std::time::Instant::now(),
    })
}

/// What a consumer derived from a session's transcript, kept per file with the (length, mtime)
/// it was derived at. The shell and subagent rosters each parse a 32 MiB tail; a thread re-polled
/// every 2 s paid that each time for a file that hadn't changed.
pub(crate) type FileMemo<T> = std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, (u64, u64, std::time::Instant, T)>>>;

/// How long a derived value is served after its transcript moved on. A working agent appends to
/// its transcript several times a second, so a (length, mtime) key alone re-parsed a 32 MiB tail
/// twice per busy tab on every 400 ms WS tick — 2026-10-08, the phone socket's loop sat in
/// `claude_lines` for most of a sample and the whole runtime slowed with it (chat-list reads of
/// 35–49 s). A shell or delegation starting shows up to this much later; the strips' live parts
/// (shell liveness, subagent progress) are settled outside the memo on every call.
const MEMO_REPARSE_MIN: std::time::Duration = std::time::Duration::from_secs(5);
const MEMO_MAX_FILES: usize = 1024;

/// `compute()` for this session's transcript, or the value kept from a call that saw the file as
/// it is now. Transcripts are append-only, so (length, mtime) is a sound change key (as
/// `tail_facts`); a changed file is re-derived at most once per `MEMO_REPARSE_MIN`, and callers
/// must keep asking (never cache "the file hasn't moved since") so the late re-derive reaches
/// them. `exact` skips that allowance, for a caller that ACTS on the value rather than showing it
/// (stopping a shell: one started since would be missing and read as already ended). `None` (no transcript, or `compute` found nothing) is not kept.
pub(crate) fn memo_by_transcript<T: Clone>(
    memo: &FileMemo<T>,
    session_id: &str,
    exact: bool,
    compute: impl FnOnce() -> Option<T>,
) -> Option<T> {
    memo_by_transcript_for(memo, AgentRuntime::Claude, session_id, exact, compute)
}

pub(crate) fn memo_by_transcript_for<T: Clone>(
    memo: &FileMemo<T>,
    rt: AgentRuntime,
    session_id: &str,
    exact: bool,
    compute: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let path = match rt {
        AgentRuntime::Claude => locate_jsonl(session_id),
        AgentRuntime::Codex => locate_codex_jsonl(session_id),
        AgentRuntime::Gemini => locate_agy_jsonl(session_id),
    };
    let Some(path) = path else { return compute() };
    let Ok(md) = std::fs::metadata(&path) else { return compute() };
    let mtime = md.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    let key = (md.len(), mtime);
    if let Some((l, m, at, v)) = memo.lock().ok().and_then(|c| c.get(&path).cloned()) {
        if (l, m) == key || (!exact && at.elapsed() < MEMO_REPARSE_MIN) {
            return Some(v);
        }
    }
    let v = compute()?;
    if let Ok(mut c) = memo.lock() {
        // A bound, not a working-set size: there are hundreds of designated tabs, and a cap of
        // 64 (cleared wholesale) wiped the memo every pass over them, so most tabs re-parsed cold
        // on every tick. An entry is a few rows, so a thousand is cheap. At the bound the OLDEST
        // goes, never the lot: a wholesale clear made every warm tab parse in the same tick.
        if c.len() >= MEMO_MAX_FILES && !c.contains_key(&path) {
            if let Some(oldest) = c.iter().min_by_key(|(_, e)| e.2).map(|(p, _)| p.clone()) {
                c.remove(&oldest);
            }
        }
        c.insert(path, (key.0, key.1, std::time::Instant::now(), v.clone()));
    }
    Some(v)
}

/// Bytes `[from, to)` of a file, and `from`.
fn read_range(path: &std::path::Path, from: u64, to: u64) -> Option<(Vec<u8>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.take(to.saturating_sub(from)).read_to_end(&mut buf).ok()?;
    Some((buf, from))
}

/// Whether a turn uses up the transcript window. Tool calls don't: every client folds a run of
/// them into one line, so counting them let a busy stretch push the conversation out of reach
/// (the phone's chat and the Loom's Focus both ended a few messages back).
fn counts_toward_limit(m: &Value) -> bool {
    m.get("role").and_then(|r| r.as_str()) != Some("tool")
}

/// The last `limit` counted turns, with every tool turn among or after them.
fn keep_last_turns(mut msgs: Vec<Value>, limit: usize) -> Vec<Value> {
    let mut counted = 0;
    let mut start = msgs.len();
    for (i, m) in msgs.iter().enumerate().rev() {
        if counts_toward_limit(m) {
            if counted == limit {
                break;
            }
            counted += 1;
        }
        start = i;
    }
    msgs.split_off(start)
}

/// Live per-agent telemetry read from the tail of a Claude session's transcript JSONL: the model id
/// and current context size (prompt tokens). Drives the maiLink per-agent `meta` strip. Sourced
/// from the JSONL (not the SessionStart hook, whose `model` is often null) so it's always available
/// for a Claude tab; naturally Claude-only since it reads `~/.claude` transcripts.
#[derive(Clone)]
pub struct SessionMeta {
    /// Raw model id from the last assistant turn (e.g. "claude-opus-5", "gpt-5.5"). Caller
    /// normalizes for display.
    /// NOTE (Claude): the transcript records only the BARE id and never the window, and since
    /// 2.1.311 no id carries `[1m]` either. The window comes from the maiterm-tab mod, which
    /// reports what Claude Code sizes the session at on each Stop ([`record_claude_window`]);
    /// until one arrives (a fresh maiTerm, an old Claude, no mod) the caller guesses from the id
    /// (context_limit_for in mod.rs).
    pub model_id: Option<String>,
    /// Tokens currently in the context window. Claude: input + cache_read + cache_creation
    /// (matches the maiTerm statusline). Codex: the last token_count's
    /// `last_token_usage.total_tokens` — the LAST request's size IS the current context; the
    /// `total_token_usage` sibling is a running sum across turns (it exceeds the window on any
    /// long session) and is what codex-rs's own gauge divides by the window only as a
    /// no-window fallback display.
    pub context_tokens: u64,
    /// The model's context window when it is known rather than guessed: a Codex rollout states it
    /// (`model_context_window`); a Claude session has it once its mod has reported it for the
    /// model the transcript names. `None` otherwise — the caller derives it from the model id.
    pub context_window: Option<u64>,
    /// Where Claude compacts this session on its own, as its maiterm-tab mod read the settings
    /// (`record_mod_context`). Not the model window: since Claude Code 2.1.335 a 1M session
    /// compacts near 400k unless `autoCompactWindow` says otherwise, and the Overlord's
    /// checkpoints must come before that. `None`: not reported (another runtime, no mod, an
    /// older Claude), and the model window is the ceiling.
    pub compaction: Option<Compaction>,
    /// Reasoning-effort level from the last assistant turn (Claude: low/medium/high/xhigh/max —
    /// a top-level `effort` field on each JSONL entry). `None` for a model with no effort param,
    /// an older transcript that predates the field, or a non-Claude runtime.
    ///
    /// ALSO `None` for the whole remaining life of a RESUMED session, which is the common case on
    /// any long-lived tab. Claude Code stops writing the field at the resume boundary and never
    /// writes it again: measured on one session, 2239 of 2601 assistant lines carry it, the last
    /// at the turn before a 2.5-day gap, and none of the 100+ after it — same CC version, same
    /// model. So "does this tab show effort" reduces to "has it been resumed since its last
    /// effort-bearing turn".
    ///
    /// Do NOT fix that by scanning back for the newest line that has one. The value you would find
    /// is the setting from BEFORE the resume, and the operator may well have changed it since — on
    /// the session that surfaced this, a backscan reports "medium" for a tab now running "high".
    /// An absent badge is visibly absent; a stale one is indistinguishable from a live one. There
    /// is no current-effort record anywhere else in the transcript either: `mode` is thinking mode
    /// and `permission-mode` is permissions, and no `effort`-typed entry exists. Reporting nothing
    /// is the correct outcome until a source that reflects live state (not last-recorded state)
    /// exists.
    pub effort: Option<String>,
}

/// Read the most recent `message.usage` line from a Claude session's transcript and return its
/// model id + summed context tokens. None if the transcript can't be found/read or has no usage.
/// Served from the (mtime, len)-gated tail-facts cache.
fn session_meta(session_id: &str) -> Option<SessionMeta> {
    let path = locate_jsonl(session_id)?;
    let mut meta = tail_facts(&path, claude_tail_facts).meta?;
    meta.context_window = meta.model_id.as_deref().and_then(|m| reported_window(session_id, m));
    meta.compaction = REPORTED_COMPACTION.get().and_then(|m| m.lock().ok()?.get(session_id).copied());
    Some(meta)
}

/// Where a Claude session compacts itself (`SessionMeta::compaction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compaction {
    /// `autoCompactWindow` (or its env var) names a size, in tokens. Claude caps it at the model
    /// window.
    Tokens(u64),
    /// Nothing sets one, or it says "auto": Claude's own size for the model.
    ClaudeDefault,
}

/// Claude Code 2.1.335+'s own auto-compact window for a 1M-context model, when nothing sets one
/// (measured 2026-12-06 on claude-sonnet-5-5: the statusline counts 65k as 16%, and most
/// automatic compactions in three days of transcripts fired at 360–379k). Claude serves this per
/// model and may change it; a wrong guess here errs early or late by the difference, so a
/// session whose settings name a size is never guessed.
pub const CLAUDE_DEFAULT_COMPACT_WINDOW: u64 = 400_000;

impl Compaction {
    /// The context size Claude compacts at for a session on a `window`-token model, as the
    /// statusline's `used_percentage` divides by it.
    pub fn ceiling(self, window: u64) -> u64 {
        match self {
            Compaction::Tokens(t) => t.min(window),
            Compaction::ClaudeDefault => CLAUDE_DEFAULT_COMPACT_WINDOW.min(window),
        }
    }
}

/// The compaction window each session's mod last reported. In memory: after a restart it is
/// unknown until the session's `SessionStart` (sent on every resume) or next Stop.
static REPORTED_COMPACTION: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Compaction>>> =
    std::sync::OnceLock::new();

/// Record what the maiterm-tab mod's `maiterm_context` says about a session (sent with each Stop
/// and with SessionStart): the window Claude Code sizes the model at, and where it compacts.
pub fn record_mod_context(session_id: &str, event: &serde_json::Value) {
    let Some(ctx) = event.get("maiterm_context") else { return };
    let model = ctx.get("model").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(window) = ctx.get("window").and_then(|v| v.as_u64()) {
        record_claude_window(session_id, model, window);
    }
    let compaction = match ctx.get("compact_window") {
        Some(v) if v.as_str() == Some("auto") => Compaction::ClaudeDefault,
        Some(v) => match v.as_f64().filter(|t| t.is_finite() && *t > 0.0) {
            Some(t) => Compaction::Tokens(t.round() as u64),
            None => return,
        },
        None => return,
    };
    if session_id.is_empty() {
        return;
    }
    let map = REPORTED_COMPACTION.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut m) = map.lock() {
        m.insert(session_id.to_string(), compaction);
    }
}

/// The context window Claude Code reported for each session, with the model it was reported for.
/// In memory: after a restart the gauge guesses until the session's next turn ends.
static REPORTED_WINDOWS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, (String, u64)>>> =
    std::sync::OnceLock::new();

/// Record the window Claude Code sizes `session_id`'s model at (the maiterm-tab mod sends it with
/// each Stop as `maiterm_context`).
pub fn record_claude_window(session_id: &str, model: &str, window: u64) {
    if session_id.is_empty() || model.is_empty() || window == 0 {
        return;
    }
    let map = REPORTED_WINDOWS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(mut m) = map.lock() {
        m.insert(session_id.to_string(), (model.to_string(), window));
    }
}

/// The reported window, only while the transcript still names the model it was reported for: after
/// a `/model` switch the old window says nothing about the new model until its turn ends.
fn reported_window(session_id: &str, model_id: &str) -> Option<u64> {
    let map = REPORTED_WINDOWS.get()?;
    let m = map.lock().ok()?;
    let (model, window) = m.get(session_id)?;
    // The transcript's id is bare; a session started on an id with the (still accepted) `[1m]`
    // reports it with the marker.
    let bare = |s: &str| s.replace("[1m]", "");
    (bare(model) == bare(model_id)).then_some(*window)
}

/// Parse both cached facts (last real turn ts + meta) from one Claude JSONL tail.
fn claude_tail_facts(tail: &str) -> TailFacts {
    let (last_commit_ts, todos, todos_ts, last_compact_ts) = claude_overlord_from_tail(tail);
    TailFacts {
        last_turn_ts: claude_last_turn_from_tail(tail),
        meta: claude_meta_from_tail(tail),
        last_commit_ts,
        todos,
        todos_ts,
        last_compact_ts,
        transcript_bytes: None,
    }
}

/// What a `git commit` call actually did, as opposed to what it asked to do.
#[derive(Debug, PartialEq)]
enum CommitOutcome {
    Landed,
    Failed,
    /// No result in the tail: still running, interrupted, or the session ended on it. Unknown
    /// is not a commit — see `claude_overlord_from_tail`.
    Pending,
}

/// git's own confirmation line for a commit it has just written: `[main 1a2b3c4] subject`,
/// `[main (root-commit) 1a2b3c4]`, `[detached HEAD 1a2b3c4]`.
///
/// Needed because `is_error` is the exit status of the WHOLE shell command: in
/// `git add … && git commit … && git push`, a rejected push reports an error over a commit
/// that is in the history (2 of the 38 errored compound commits in the local corpus). Git
/// naming a new sha is the positive evidence that separates those from a commit that never
/// ran. `! [rejected] main -> main` does not match — it neither starts the line nor names a sha.
fn names_a_new_commit(text: &str) -> bool {
    text.lines().any(|line| {
        let Some(rest) = line.trim_start().strip_prefix('[') else { return false };
        let Some((inner, _)) = rest.split_once(']') else { return false };
        inner.contains(' ')
            && inner
                .rsplit(' ')
                .next()
                .is_some_and(|sha| sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit()))
    })
}

/// Find a Bash call's verdict by its tool_use id. A result always follows its call, so this
/// searches the whole tail rather than the reverse scan's current position — and walks every
/// occurrence of the id, because subagent `progress` frames carry it too and come first.
fn commit_outcome(tail: &str, tool_use_id: &str) -> CommitOutcome {
    let needle = format!("\"tool_use_id\":\"{tool_use_id}\"");
    for (hit, _) in tail.match_indices(&needle) {
        let start = tail[..hit].rfind('\n').map_or(0, |i| i + 1);
        let end = tail[hit..].find('\n').map_or(tail.len(), |i| hit + i);
        let Ok(v) = serde_json::from_str::<Value>(&tail[start..end]) else { continue };
        let Some(blocks) = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };
        for b in blocks {
            if b.get("type").and_then(|t| t.as_str()) != Some("tool_result")
                || b.get("tool_use_id").and_then(|i| i.as_str()) != Some(tool_use_id)
            {
                continue;
            }
            if b.get("is_error").and_then(|e| e.as_bool()) != Some(true) {
                return CommitOutcome::Landed;
            }
            let text = match b.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            return if names_a_new_commit(&text) {
                CommitOutcome::Landed
            } else {
                CommitOutcome::Failed
            };
        }
    }
    CommitOutcome::Pending
}

/// One reversed pass for the Overlord signals: the newest `git commit` Bash tool_use ts and
/// the newest TodoWrite todos array. Cheap string prefilters keep the JSON parse rare; both
/// searches stop at their first (i.e. latest) hit.
///
/// A tool_use block is the agent ASKING to run a command, not the command working. Taking it
/// as proof of a commit made `last_commit_ts` advance on a rejected permission prompt, a
/// pre-commit hook that said no, and `nothing to commit` — 32 of 278 `git commit` calls in the
/// local corpus, which is `review_after_commit` telling a tab to review a commit that is not
/// in the history. So the fact is read from the outcome instead (`commit_outcome`), and a call
/// still awaiting its result is NOT a fact: the gap between the two lines runs a median 1.6s
/// but exceeds a whole 5s engine tick in 12% of failures, and an edge latched from a pending
/// call survives the correction — the engine only withdraws a latched edge on age-out or a
/// human keystroke, and a classifier denial or hook refusal involves neither.
fn claude_overlord_from_tail(tail: &str) -> (Option<u64>, Option<Value>, Option<u64>, Option<u64>) {
    let mut last_commit_ts: Option<u64> = None;
    let mut todos: Option<Value> = None;
    let mut todos_ts: Option<u64> = None;
    let mut last_compact_ts: Option<u64> = None;
    for line in tail.lines().rev() {
        if last_commit_ts.is_some() && todos.is_some() && last_compact_ts.is_some() {
            break;
        }
        let want_todo = todos.is_none() && line.contains("\"TodoWrite\"");
        let want_commit = last_commit_ts.is_none() && line.contains("git commit");
        let want_compact = last_compact_ts.is_none()
            && (line.contains("\"isCompactSummary\":true") || line.contains("\"compact_boundary\""));
        if !want_todo && !want_commit && !want_compact {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ts = v
            .get("timestamp")
            .and_then(|t| t.as_str())
            .map(rfc3339_to_ms)
            .filter(|&t| t > 0)
            .map(|t| t as u64);
        if want_compact {
            let is_summary = v.get("isCompactSummary").and_then(|b| b.as_bool()) == Some(true);
            let is_boundary = v.get("subtype").and_then(|s| s.as_str()) == Some("compact_boundary");
            if is_summary || is_boundary {
                last_compact_ts = ts;
                continue;
            }
        }
        if v.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        let Some(content) = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        else {
            continue;
        };
        for block in content {
            if block.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                continue;
            }
            match block.get("name").and_then(|n| n.as_str()) {
                Some("TodoWrite") if todos.is_none() => {
                    if let Some(t) = block.get("input").and_then(|i| i.get("todos")) {
                        todos = Some(t.clone());
                        todos_ts = ts;
                    }
                }
                Some("Bash") if last_commit_ts.is_none() => {
                    let cmd = block
                        .get("input")
                        .and_then(|i| i.get("command"))
                        .and_then(|c| c.as_str())
                        .unwrap_or("");
                    // Anything but Landed leaves `last_commit_ts` unset, so the scan keeps
                    // walking back to an older commit that did land — which is the one the
                    // history actually ends on.
                    if cmd.contains("git commit")
                        && block.get("id").and_then(|i| i.as_str()).is_some_and(|id| {
                            matches!(commit_outcome(tail, id), CommitOutcome::Landed)
                        })
                    {
                        last_commit_ts = ts;
                    }
                }
                _ => {}
            }
        }
    }
    (last_commit_ts, todos, todos_ts, last_compact_ts)
}

/// A session's task list, read from Claude Code's own store.
///
/// `~/.claude/tasks/<session_id>/<n>.json` is the LIVE store (TaskCreate/TaskUpdate), one
/// file per task: `{id, subject, description, activeForm, status, blocks, blockedBy, …}`.
/// It supersedes the older `~/.claude/todos/` TodoWrite store, which on this machine has
/// had no non-empty write since February — `claude_todo_store` below stays as a fallback
/// for sessions old enough to predate the change.
///
/// Returns a tri-state, because "finished everything" and "never tracked anything" are very
/// different facts and Claude Code makes them look alike:
///   * `Some(non-empty)` — the live list.
///   * `Some(empty)`     — the session HAD a list and completed all of it. Claude Code
///                         deletes the task files once every task reaches `completed`,
///                         leaving the directory and its `.highwatermark` behind. Without
///                         this case the tab would look untracked, so the board would
///                         freeze its rows half-done and Overlord would nudge an agent to
///                         "start keeping a list" at the exact moment it finished one.
///   * `None`            — no directory: this session never tracked anything.
///
/// An SSH session's store lives on the remote host, so there is no local directory — the
/// mirror shadows the remote board and [`shadow_task_store`] reads it. That path is
/// two-state, not tri-state; see its own note.
///
/// Change detection is a cheap (count, total-bytes, newest-mtime) signature over the
/// directory — no file contents are read while nothing has moved.
pub fn claude_task_store(session_id: &str) -> Option<Value> {
    static TASK_CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<PathBuf, ((usize, u64, u64), Option<Value>)>>,
    > = std::sync::OnceLock::new();

    let dir = dirs::home_dir()?.join(".claude").join("tasks").join(session_id);
    if !dir.is_dir() {
        return shadow_task_store(session_id);
    }

    // Signature pass: stat only, and skip the bookkeeping files (.lock/.highwatermark).
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut newest = 0u64;
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(md) = entry.metadata() else { continue };
        count += 1;
        bytes += md.len();
        let m = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        newest = newest.max(m);
        files.push(path);
    }
    let sig = (count, bytes, newest);

    let cache = TASK_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some((cached_sig, value)) = c.get(&dir) {
            if *cached_sig == sig {
                return value.clone();
            }
        }
    }

    // Numeric filenames are creation order; sort so the board lists tasks as authored.
    files.sort_by_key(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(u64::MAX)
    });

    let raw: Vec<Value> = files
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
        .collect();

    // Directory present but no task files → every task was completed and swept.
    let value = Some(Value::Array(normalize_task_board(&raw)));
    if let Ok(mut c) = cache.lock() {
        c.insert(dir, (sig, value.clone()));
    }
    value
}

/// Claude Code's task-file shape → the board shape Overlord and the task panel consume.
///
/// One normalizer for both the local store and the SSH shadow. They used to be separate
/// readers of the same file format, which is how an SSH tab ended up on transcript-tail
/// todos while a complete board sat mirrored on disk beside it.
fn normalize_task_board(raw: &[Value]) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    for t in raw {
        let status = t.get("status").and_then(|s| s.as_str()).unwrap_or("pending");
        if status == "deleted" {
            continue;
        }
        let Some(subject) = t.get("subject").and_then(|s| s.as_str()) else { continue };
        // A task waiting on an unfinished dependency is genuinely blocked, not merely
        // pending — the board has a lane for exactly that.
        let blocked = status != "completed"
            && t.get("blockedBy").and_then(|b| b.as_array()).is_some_and(|a| !a.is_empty());
        items.push(json!({
            "content": subject,
            "status": status,
            "activeForm": t.get("activeForm").and_then(|s| s.as_str()).unwrap_or_default(),
            "blocked": blocked,
        }));
    }
    items
}

/// The task board of a session whose store lives on the far side of an SSH hop, read from
/// the shadow the transcript mirror writes (`tasks::shadow_path`, already sorted by numeric
/// id remotely).
///
/// TWO-state, deliberately, where the local store is tri-state: the mirror deletes the
/// shadow when the remote board is empty, and it could not do otherwise — the remote dump is
/// the task files' bytes concatenated, so a swept directory and a directory that never
/// existed both arrive as nothing. `Some(empty)` would therefore be a claim the wire cannot
/// support. Absent means "can't say" and falls through to the transcript tail, exactly as
/// before this path existed; what it adds is the COMPLETE board whenever there is one,
/// instead of only the part that fit in the tail's window.
fn shadow_task_store(session_id: &str) -> Option<Value> {
    static SHADOW_CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<PathBuf, ((u64, u64), Option<Value>)>>,
    > = std::sync::OnceLock::new();

    let path = super::tasks::shadow_path(session_id)?;
    let md = std::fs::metadata(&path).ok()?;
    let sig = (
        md.len(),
        md.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    );

    let cache = SHADOW_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some((cached_sig, value)) = c.get(&path) {
            if *cached_sig == sig {
                return value.clone();
            }
        }
    }

    let value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
        .map(|raw| Value::Array(normalize_task_board(&raw)))
        // An empty board here is the mirror mid-write or a corrupt shadow, not a finished
        // session — say nothing rather than report a session that completed everything.
        .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()));

    if let Ok(mut c) = cache.lock() {
        c.insert(path, (sig, value.clone()));
    }
    value
}

/// LEGACY todo store (`TodoWrite`), kept as a fallback behind `claude_task_store`.
///
/// `~/.claude/todos/<session_id>-agent-<agent_id>.json` holds the session's CURRENT list as
/// `[{content, status, activeForm}]`, rewritten in full on every TodoWrite. That beats the
/// transcript tail on every axis that matters here: it is complete (the tail only sees what
/// fits in FACTS_TAIL_BYTES, so a list built early in a long session scrolls out of view),
/// it is current rather than a historical snapshot, and it costs one small read instead of a
/// 256 KB scan — which is what makes watching 100+ sessions viable.
///
/// Only the MAIN thread's file is read (`session_id == agent_id`). Subagent runs get their
/// own `-agent-<other-id>` files, and folding a Task call's internal checklist into the
/// human's board would bury the real work under scaffolding.
///
/// `None` when the file is absent (session never used TodoWrite), unreadable, or empty —
/// callers then fall back to the transcript tail, which is what SSH-mirrored sessions rely
/// on since their store lives on the remote host.
pub fn claude_todo_store(session_id: &str) -> Option<Value> {
    static TODO_CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<PathBuf, (u64, u64, Option<Value>)>>,
    > = std::sync::OnceLock::new();

    let path = dirs::home_dir()?
        .join(".claude")
        .join("todos")
        .join(format!("{session_id}-agent-{session_id}.json"));
    let md = std::fs::metadata(&path).ok()?;
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let len = md.len();
    // An empty list serializes as "[]" (2 bytes) — skip the read entirely.
    if len <= 2 {
        return None;
    }
    let cache = TODO_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some((m, l, todos)) = c.get(&path) {
            if *m == mtime_ms && *l == len {
                return todos.clone();
            }
        }
    }
    let parsed = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()));
    if let Ok(mut c) = cache.lock() {
        c.insert(path, (mtime_ms, len, parsed.clone()));
    }
    parsed
}

/// Overlord signals from a session's transcript tail (docs/overlord.md §5): commit
/// detection + runtime checklist mirror + compaction boundary + file byte length. Served from
/// the same (mtime,len)-gated cache as the other tail facts.
pub struct OverlordTailFacts {
    pub last_commit_ts: Option<u64>,
    pub todos: Option<Value>,
    pub todos_ts: Option<u64>,
    pub last_compact_ts: Option<u64>,
    pub transcript_bytes: Option<u64>,
}

pub fn overlord_facts_for(rt: AgentRuntime, session_id: &str) -> Option<OverlordTailFacts> {
    let path = match rt {
        AgentRuntime::Claude => locate_jsonl(session_id)?,
        AgentRuntime::Codex => locate_codex_jsonl(session_id)?,
        AgentRuntime::Gemini => locate_agy_jsonl(session_id)?,
    };
    let parse = match rt {
        AgentRuntime::Claude => claude_tail_facts as fn(&str) -> TailFacts,
        AgentRuntime::Codex => codex_tail_facts as fn(&str) -> TailFacts,
        AgentRuntime::Gemini => agy_tail_facts as fn(&str) -> TailFacts,
    };
    let facts = tail_facts(&path, parse);
    Some(OverlordTailFacts {
        last_commit_ts: facts.last_commit_ts,
        todos: facts.todos,
        todos_ts: facts.todos_ts,
        last_compact_ts: facts.last_compact_ts,
        transcript_bytes: facts.transcript_bytes,
    })
}

/// Smallest token count treated as a real reading.
///
/// Claude Code writes placeholder `usage` values on some assistant records: `input_tokens`
/// of 0 or 1 with no cache fields. Zero was already skipped; one was not, and a one-token
/// context reads as an empty tab. That is the dangerous direction for Overlord — a full
/// session that looks empty never gets its checkpoint, and nothing reports a missed one.
///
/// Deliberately 2, not a "plausible session" floor. A real reading is thousands of tokens,
/// so a higher bar would also work on live data and would be a number invented rather than
/// observed — and it would silently discard any genuine small reading, which is the same
/// class of quiet failure this is meant to prevent. Exclude what is known to be a
/// placeholder; nothing more.
const MIN_PLAUSIBLE_CONTEXT_TOKENS: u64 = 2;

/// Parse a Claude JSONL tail (newest lines last) into model id + context tokens + effort, scanning
/// upward for the newest usable reading. Split out so it can be unit-tested without a real
/// `~/.claude` transcript (mirrors `codex_meta_from_tail`).
///
/// TWO sources, newest wins, which the reverse scan gives for free:
///
/// * an assistant turn's `message.usage` — the normal case; and
/// * `compact_boundary.compactMetadata.postTokens`, which Claude Code writes at the instant
///   a compaction lands.
///
/// The boundary matters because it is the only reading available in the window between a
/// compaction and the session's next assistant turn. Before this, the newest `usage` line in
/// that window was the one from BEFORE the compaction, so a tab that had just been compacted
/// down to a few percent still read as nearly full — which is exactly when Overlord decides
/// whether to spend a tab's whole context compacting it again.
///
/// Note this is a transcript fact, not a status-line one. maiTerm never receives Claude's
/// status line at all, so there is nothing here to reconcile with it and no dependency on
/// the user having configured one.
fn claude_meta_from_tail(tail: &str) -> Option<SessionMeta> {
    let mut context_tokens: Option<u64> = None;
    let mut model_id: Option<String> = None;
    let mut effort: Option<String> = None;

    for line in tail.lines().rev() {
        if context_tokens.is_none() && line.contains("\"compact_boundary\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v.get("subtype").and_then(|s| s.as_str()) == Some("compact_boundary") {
                    // Authoritative: this IS the post-compaction context size, stated by the
                    // thing that did the compacting. Keep scanning for the model, which the
                    // boundary record does not carry and the percentage needs.
                    context_tokens = v
                        .get("compactMetadata")
                        .and_then(|m| m.get("postTokens"))
                        .and_then(|t| t.as_u64())
                        .filter(|&t| t > 0);
                    continue;
                }
            }
        }
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(msg) = v.get("message") else { continue };
        let Some(usage) = msg.get("usage") else { continue };
        if context_tokens.is_none() {
            let tokens = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
                .iter()
                .map(|k| usage.get(k).and_then(|x| x.as_u64()).unwrap_or(0))
                .sum::<u64>();
            if tokens >= MIN_PLAUSIBLE_CONTEXT_TOKENS {
                context_tokens = Some(tokens);
            } else {
                // A sub-floor record answers NOTHING, model included. I briefly let it fall
                // through to the model question below, on the reasoning that a placeholder
                // is still an assistant record — which is backwards. Claude Code writes
                // these for `API Error: …` and `No response requested.`, and stamps them
                // `"model":"<synthetic>"`: the one record whose model field is not a model.
                //
                // `context_limit_for` doesn't recognise `<synthetic>`, so it fell back to a
                // 200k window. A tab at 153,715 tokens of a 1M window went from 15% to 77%,
                // which clears the default checkpoint rule's 55% — and an API error leaves
                // the agent idle with a quiet PTY and a live REPL, so every guard passes.
                // The reading that was supposed to stop a needless compaction caused one.
                continue;
            }
        }
        if model_id.is_none() {
            // Never from a synthetic record. Sub-floor lines already `continue` above, so
            // this only bites if Claude Code ever stamps `<synthetic>` on a line carrying
            // real usage — but the invariant is the point: that string is not a model, and
            // treating it as one silently rewrites the context window.
            model_id = msg
                .get("model")
                .and_then(|m| m.as_str())
                .filter(|m| *m != "<synthetic>")
                .map(String::from);
            // `effort` is a top-level field on the SAME assistant line (sibling of `message`),
            // so it costs no extra read. Absent on older transcripts / effort-less models.
            effort = v.get("effort").and_then(|e| e.as_str()).map(String::from);
        }
        if context_tokens.is_some() && model_id.is_some() {
            break;
        }
    }

    Some(SessionMeta { model_id, context_tokens: context_tokens?, context_window: None, compaction: None, effort })
}

/// Extract the most recent valid maiTerm tab id echoed by hook priming (`Your maiTerm tab ID is
/// <uuid>.`) from a transcript tail. Walks backwards across occurrences so a bare mention of the
/// marker literal in code/tool output does not shadow the real priming marker.
fn extract_host_tab_from_tail(tail: &str) -> Option<String> {
    const MARKER: &str = "maiTerm tab ID is ";
    for (idx, _) in tail.rmatch_indices(MARKER) {
        let id: String = tail[idx + MARKER.len()..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
            .collect();
        if id.len() >= 8 {
            return Some(id);
        }
    }
    None
}

/// The maiTerm tab id that most recently HOSTED a Claude or Antigravity (`agy`) session, read from
/// the transcript itself: Claude's SessionStart hook echoes `Your maiTerm tab ID is $MAITERM_TAB_ID`
/// on every start/resume/compact, and `agy`'s PreInvocation priming echoes the same marker on the
/// first invocation for a `(tab, session_id)` in a maiTerm run and after each `CHECKPOINT`
/// compaction. The LAST valid occurrence names the tab that most recently ran the session. Used to
/// resolve a CONTESTED session id (tab duplication copies the var on purpose — reload/fork
/// workflows) to its one rightful renderer: ownership follows actual usage, and flips to the
/// duplicate once it resumes the session there. `None` if the transcript can't be located or no
/// marker falls within the scanned tail (a session that's run a long stretch since its last
/// priming). (mtime, len)-cached — resolution paths hit this per ticker pass.
pub(crate) fn session_host_tab(rt: AgentRuntime, session_id: &str) -> Option<String> {
    static HOST_CACHE: std::sync::OnceLock<
        std::sync::Mutex<HashMap<PathBuf, (u64, u64, Option<String>)>>,
    > = std::sync::OnceLock::new();

    let path = match rt {
        AgentRuntime::Claude => locate_jsonl(session_id)?,
        AgentRuntime::Gemini => locate_agy_jsonl(session_id)?,
        _ => return None,
    };
    let md = std::fs::metadata(&path).ok()?;
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let len = md.len();
    let cache = HOST_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some((m, l, host)) = c.get(&path) {
            if *m == mtime_ms && *l == len {
                return host.clone();
            }
        }
    }
    let host = read_tail(&path, 4 * 1024 * 1024).and_then(|tail| extract_host_tab_from_tail(&tail));
    if let Ok(mut c) = cache.lock() {
        c.insert(path, (mtime_ms, len, host.clone()));
    }
    host
}

/// Claude Code version that wrote the most recent entries of a session's transcript (every JSONL
/// entry carries a `"version"` field). Gates the AskUserQuestion expiry contract: the 60s
/// auto-resolve existed only in specific CC versions (see `ask_deadline_ms` in mod.rs). Read from
/// the newest entry so an in-place CC upgrade mid-session is picked up.
pub fn claude_session_version(session_id: &str) -> Option<String> {
    let path = locate_jsonl(session_id)?;
    let tail = read_tail(&path, 64 * 1024)?;
    for line in tail.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
            return Some(ver.to_string());
        }
    }
    None
}

/// Unix-ms timestamp of the last REAL turn in a Claude session transcript — the last assistant/tool
/// turn or genuine human message — as distinct from the file mtime. A resume/replay appends only
/// scaffolding (SessionStart hook context, `mode`/`last-prompt`/`permission-mode`/`attachment`
/// metadata, `<system-reminder>` blocks, the post-compaction summary); that bumps the JSONL mtime
/// for EVERY restored tab and would clump the whole inbox at "now" on a restart. Sourcing recency
/// from the last real turn keeps a dormant thread at its true age across a restart. `None` if the
/// transcript can't be found/read or no real turn falls within the scanned tail.
fn session_last_turn_ts(session_id: &str) -> Option<u64> {
    let path = locate_jsonl(session_id)?;
    // The last real turn sits before whatever scaffolding a resume appends at EOF; `tail_facts`
    // widens its read until it finds it. Served from the (mtime, len)-gated tail-facts cache.
    tail_facts(&path, claude_tail_facts).last_turn_ts
}

fn claude_last_turn_from_tail(tail: &str) -> Option<u64> {
    for line in tail.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(ts) = real_turn_ts(&v) {
            return Some(ts as u64); // scanning from EOF: the first real turn found IS the latest
        }
    }
    None
}

/// The unix-ms timestamp of `v` iff it is a REAL turn (agent/tool output or a genuine human
/// message), else `None`. Mirrors what `push_line_messages` surfaces so recency tracks exactly the
/// content the phone renders — and, crucially, ignores every entry a resume appends. `ts <= 0`
/// (missing/garbage timestamp) is treated as "no signal" → skip and keep scanning older turns.
fn real_turn_ts(v: &Value) -> Option<i64> {
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .map(rfc3339_to_ms)
        .filter(|&t| t > 0);
    match v.get("type").and_then(|t| t.as_str()) {
        // Any assistant turn (text, tool_use, even thinking-only) exists only from real work — a
        // resume never runs the model, so it never appends one.
        Some("assistant") => ts,
        // A human message that was QUEUED while the agent was busy — real human activity, and the
        // only record of it (Claude Code writes no `user` turn for these). Same human-origin gate
        // as push_line_messages, so recency tracks exactly what the phone renders.
        Some("attachment") => {
            let a = v.get("attachment")?;
            let human = a.get("origin").and_then(|o| o.get("kind")).and_then(|k| k.as_str())
                == Some("human");
            let queued = a.get("type").and_then(|t| t.as_str()) == Some("queued_command");
            (human && queued).then_some(ts).flatten()
        }
        // A genuine human message is plain-string content that isn't the compaction summary, a
        // tool_result (list content), or injected scaffolding (<system-reminder>, Caveat:, …).
        Some("user") => {
            if v.get("isCompactSummary").and_then(|b| b.as_bool()) == Some(true) {
                return None;
            }
            let text = v.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_str())?;
            if text.trim().is_empty() || is_system_noise(text) {
                return None;
            }
            ts
        }
        // mode / last-prompt / permission-mode / attachment / compact_boundary / other system.
        _ => None,
    }
}

/// Read at most the last `max` bytes of a file as lossy UTF-8 (for tail scans).
pub(super) fn read_tail(path: &std::path::Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(max))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Read at most the last `max` bytes of a file as raw bytes, returning `(bytes, base)` where `base`
/// is the byte offset in the FILE where the returned buffer starts. The Codex reader needs exact
/// file byte offsets (its msg_ids key on them), so it works on raw bytes rather than the lossy
/// String from `read_tail` — a U+FFFD replacement would inflate lengths and drift the offsets.
fn read_tail_bytes(path: &std::path::Path, max: u64) -> Option<(Vec<u8>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let base = len.saturating_sub(max);
    f.seek(SeekFrom::Start(base)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some((buf, base))
}

/// Find `<session_id>.jsonl` under any `~/.claude/projects/*/` dir, or — for SSH tabs whose
/// session runs on a remote host — its locally shadow-mirrored copy (mirror.rs). The session
/// id is globally unique, so a match is unambiguous and the two roots can't collide. This
/// single lookup is what makes mirrored SSH tabs indistinguishable from local ones: every
/// transcript consumer (distiller, mtime gate, meta, recency) resolves through here.
/// session_id → located transcript path. Uncached, every lookup was a `read_dir` over EVERY
/// `~/.claude/projects/*` dir plus one stat each — and chat-list does 2-3 lookups per tab per
/// call. Sessions append in place and never move, so cache hits just re-validate with
/// `is_file()` (same contract as CODEX_PATHS below).
static CLAUDE_PATHS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, PathBuf>>> =
    std::sync::OnceLock::new();

/// How long a FAILED lookup is remembered. Short on purpose: the cost of being wrong is that a
/// transcript which appears within the window goes unnoticed for up to this long — a resumed
/// agent reusing a session id whose file we just failed to find — and the message streamer runs
/// at 400ms, so anything much larger would be a visible stall. Long enough to collapse the
/// ~2.5 lookups/second/tab the tickers generate into one.
const LOCATE_MISS_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Session ids we recently failed to find, and when. See `locate_jsonl`.
static CLAUDE_MISSES: std::sync::OnceLock<
    std::sync::Mutex<HashMap<String, std::time::Instant>>,
> = std::sync::OnceLock::new();

/// Drop a remembered miss, so the next lookup goes back to disk.
///
/// Call this from anywhere that MAKES a transcript exist that did not before. There is exactly
/// one such producer — the SSH transcript mirror, which fetches a remote JSONL into the shadow
/// dir — and without this its first fetch for a tab we had just failed to resolve would go
/// unnoticed for the TTL. That is the whole reason the TTL is short; this is why it can afford
/// to be, rather than having to be zero.
pub(super) fn forget_locate_miss(session_id: &str) {
    if let Some(m) = CLAUDE_MISSES.get() {
        if let Ok(mut m) = m.lock() {
            m.remove(session_id);
        }
    }
}

/// Resolve a Claude session id to its transcript, caching BOTH outcomes.
///
/// Caching only successes was survivable while the tabs maiLink polls were few and nearly all
/// resolvable. It stopped being survivable when `Tab.runtime` started being written for every
/// agent tab: the designated set went 150 → 386 here, and the tabs whose persisted session id has
/// no file on disk — dormant tabs whose transcript was rotated or deleted — went 19 → 175. A miss
/// costs a `read_dir` of `~/.claude/projects` plus a stat per project dir, and three loops
/// (doorbell 2s, roster 1.5s, messages 400ms) were paying it per tab per tick, forever, whether
/// or not a phone was connected. The unresolvable population is the steady state, not a transient:
/// those ids will never resolve, so re-scanning for them is pure waste.
fn locate_jsonl(session_id: &str) -> Option<PathBuf> {
    let cache = CLAUDE_PATHS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Some(p) = cache.lock().ok()?.get(session_id) {
        if p.is_file() {
            return Some(p.clone());
        }
    }
    let misses = CLAUDE_MISSES.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(m) = misses.lock() {
        if m.get(session_id).is_some_and(|t| t.elapsed() < LOCATE_MISS_TTL) {
            return None;
        }
    }
    let Some(found) = locate_jsonl_uncached(session_id) else {
        if let Ok(mut m) = misses.lock() {
            m.insert(session_id.to_string(), std::time::Instant::now());
        }
        return None;
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(session_id.to_string(), found.clone());
    }
    if let Ok(mut m) = misses.lock() {
        m.remove(session_id);
    }
    Some(found)
}

fn locate_jsonl_uncached(session_id: &str) -> Option<PathBuf> {
    let file = format!("{session_id}.jsonl");
    if let Some(root) = dirs::home_dir().map(|h| h.join(".claude").join("projects")) {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if dir.is_dir() {
                    let candidate = dir.join(&file);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    let shadow = super::mirror::shadow_dir()?.join(&file);
    shadow.is_file().then_some(shadow)
}

// ─── Codex (rollout JSONL) ──────────────────────────────────────────────────────────────
//
// Codex writes one append-only rollout per session:
// `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<file-ts>-<session_id>.jsonl` (codex-rs resumes append
// to the SAME file, so the path is stable for a session's lifetime). Lines are
// `{timestamp, type, payload}`; the content we distill lives in `response_item` payloads:
//   - `message` role assistant / `output_text` blocks → role "agent"
//   - `message` role user / `input_text` blocks       → role "user" (scaffolding like
//     `<user_instructions>`/`<environment_context>` is `<`-tagged → dropped by is_system_noise)
//   - `function_call` (args = a JSON-encoded string) and `custom_tool_call` → role "tool"
//   - `reasoning`, `*_output`, `web_search_call`, … → skipped
// `event_msg` lines mirror the same content for the TUI (skipped to avoid duplicates), except
// `token_count`, which feeds the context gauge (`total_token_usage.total_tokens` over
// `model_context_window` — exactly what codex-rs's own footer divides). The model id rides
// `turn_context.payload.model`.

/// session_id → located rollout path. The walk is date-dir-shaped (years×months×days), so cache
/// hits skip it; entries re-validate with `is_file()` (safe: resume appends, never moves).
static CODEX_PATHS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, PathBuf>>> =
    std::sync::OnceLock::new();

/// Locate a codex rollout by session-id filename suffix, newest date first (recent sessions
/// resolve after a couple of `read_dir`s).
fn locate_codex_jsonl(session_id: &str) -> Option<PathBuf> {
    let root = crate::claude_code::codex::local_home()?.join("sessions");
    let cache = CODEX_PATHS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Some(p) = cache.lock().ok()?.get(session_id) {
        if p.starts_with(&root) && p.is_file() {
            return Some(p.clone());
        }
    }
    let suffix = format!("-{session_id}.jsonl");
    for year in subdirs_desc(&root) {
        for month in subdirs_desc(&year) {
            for day in subdirs_desc(&month) {
                let Ok(entries) = std::fs::read_dir(&day) else { continue };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let is_match = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(&suffix));
                    if is_match && path.is_file() {
                        if let Ok(mut c) = cache.lock() {
                            c.insert(session_id.to_string(), path.clone());
                        }
                        return Some(path);
                    }
                }
            }
        }
    }
    None
}

/// Subdirectories of `path`, name-sorted descending (the date-dir names sort lexically).
fn subdirs_desc(path: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(path) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_unstable();
    dirs.reverse();
    dirs
}

/// Build the last `limit` maiLink messages for a Codex session, or `None` if its rollout can't
/// be found/read (caller falls back to the terminal scrape). msg_ids are `cx<byte_offset>[:<block>]`
/// keyed on the line's GLOBAL byte offset in the rollout — stable across reads because the rollout
/// is append-only (a line's start byte never moves), so the streamed frame and any REST re-fetch
/// dedup to one entry (same guarantee as Claude's uuid-based ids). Byte offset — not line number —
/// so it survives the bounded tail read below: it's recoverable from a mid-file slice, whereas a
/// line index would shift as the file grows.
fn codex_turns_for_session(session_id: &str, limit: usize, tools: ToolRender) -> Option<Vec<Value>> {
    let path = locate_codex_jsonl(session_id)?;
    // Bound the read like the Claude path — rollouts grow large too, and chat_detail re-reads on
    // every poll. Work on raw bytes so line offsets are exact file offsets (see read_tail_bytes).
    let (buf, base) = read_tail_bytes(&path, TRANSCRIPT_TAIL_BYTES)?;
    let mut off = base;
    let mut msgs: Vec<Value> = Vec::new();
    for (idx, line) in buf.split_inclusive(|&b| b == b'\n').enumerate() {
        let line_start = off;
        off += line.len() as u64;
        // If the tail began mid-file it starts mid-line; that leading fragment isn't a real line
        // and its byte offset would be wrong — skip it (matches the partial-line skip elsewhere).
        if idx == 0 && base > 0 {
            continue;
        }
        let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
        if let Ok(v) = serde_json::from_slice::<Value>(trimmed) {
            push_codex_line_messages(line_start, &v, tools, &mut msgs);
        }
    }
    Some(keep_last_turns(msgs, limit))
}

/// Turn one rollout line into zero or more maiLink messages, appended to `out`. `line_no` is the
/// line's global byte offset in the rollout — the stable per-line key baked into its msg_id.
fn push_codex_line_messages(line_no: u64, v: &Value, tools: ToolRender, out: &mut Vec<Value>) {
    if v.get("type").and_then(|t| t.as_str()) != Some("response_item") {
        return; // event_msg mirrors response_item content; session_meta/turn_context are meta
    }
    let Some(p) = v.get("payload") else { return };
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .map(rfc3339_to_ms)
        .unwrap_or(0);

    match p.get("type").and_then(|t| t.as_str()) {
        Some("message") => {
            let role = p.get("role").and_then(|r| r.as_str()).unwrap_or("");
            let Some(blocks) = p.get("content").and_then(|c| c.as_array()) else { return };
            for (bi, b) in blocks.iter().enumerate() {
                let (block_ty, out_role) = match role {
                    "assistant" => ("output_text", "agent"),
                    "user" => ("input_text", "user"),
                    _ => continue,
                };
                if b.get("type").and_then(|t| t.as_str()) != Some(block_ty) {
                    continue;
                }
                let text = b.get("text").and_then(|t| t.as_str()).unwrap_or("");
                // Mesh workspaces mix runtimes, so a Codex agent receives the same envelopes.
                if out_role == "user" {
                    if let Some(env) = parse_peer_envelope(text) {
                        out.push(peer_msg(
                            format!("cx{line_no}:{bi}"),
                            "in",
                            env.name,
                            env.topic,
                            env.body,
                            ts,
                        ));
                        continue;
                    }
                }
                if text.trim().is_empty() || (out_role == "user" && is_system_noise(text)) {
                    continue;
                }
                out.push(msg(format!("cx{line_no}:{bi}"), out_role, text, ts));
            }
        }
        // Tool calls: `arguments` is a JSON-ENCODED STRING (e.g. `{"cmd":"pwd",…}`).
        Some("function_call") if tools == ToolRender::Marker => {
            let name = p.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
            let input = p
                .get("arguments")
                .and_then(|a| a.as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            if let Some(peer) = peer_send_turn(name, input.as_ref(), format!("cx{line_no}"), ts) {
                out.push(peer);
                return;
            }
            let text = match input.as_ref().and_then(compact_tool_arg) {
                Some(a) => format!("{name}({a})"),
                None => name.to_string(),
            };
            out.push(msg(format!("cx{line_no}"), "tool", &text, ts));
        }
        // e.g. apply_patch — `input` is the raw patch/text payload.
        Some("custom_tool_call") if tools == ToolRender::Marker => {
            let name = p.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
            let text = match p
                .get("input")
                .and_then(|i| i.as_str())
                .map(one_line_capped)
                .filter(|s| !s.trim().is_empty())
            {
                Some(input) => format!("{name}({input})"),
                None => name.to_string(),
            };
            out.push(msg(format!("cx{line_no}"), "tool", &text, ts));
        }
        _ => {} // reasoning, function_call_output, custom_tool_call_output, web_search_call, …
    }
}

/// Live per-agent telemetry from the tail of a codex rollout: last `token_count` (context used +
/// the window, both stated in the file) + last `turn_context` (model id).
fn codex_session_meta(session_id: &str) -> Option<SessionMeta> {
    let path = locate_codex_jsonl(session_id)?;
    tail_facts(&path, codex_tail_facts).meta
}

/// Match a shell invocation, not a search or echo containing the words "git commit".
/// Also handle git -C <dir> and git -c <setting> in compound commands.
fn codex_commit_command(cmd: &str) -> bool {
    let mut quote = None;
    let mut escaped = false;
    cmd.split(|c: char| {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else {
                return matches!(c, ';' | '&' | '|' | '\n');
            }
        }
        false
    }).any(|part| {
        let mut words = part.split_whitespace();
        if words.next().and_then(|w| w.rsplit('/').next()) != Some("git") {
            return false;
        }
        loop {
            match words.next() {
                Some("-C" | "-c") => { words.next(); }
                Some("commit") => return !words.any(|w| w == "--dry-run"),
                _ => return false,
            }
        }
    })
}

fn codex_calls_commit(p: &Value) -> bool {
    match (p["type"].as_str(), p["name"].as_str()) {
        (Some("function_call"), Some("exec_command" | "shell_command" | "shell")) => {
            let Some(args) = p["arguments"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok())
            else { return false };
            let cmd = &args["command"];
            if let Some(argv) = cmd.as_array() {
                if argv.first().and_then(Value::as_str) == Some("git") {
                    return argv.get(1).and_then(Value::as_str) == Some("commit")
                        && !argv.iter().any(|w| w == "--dry-run");
                }
                return argv.iter().any(|arg| arg == "-c" || arg == "-lc")
                    && argv.last().and_then(Value::as_str).is_some_and(codex_commit_command);
            }
            args["cmd"].as_str().or_else(|| cmd.as_str()).is_some_and(codex_commit_command)
        }
        // Code-mode tools wrap the command in JavaScript and return text blocks.
        (Some("custom_tool_call"), Some("exec")) => p["input"].as_str().is_some_and(|js| {
            js.split("tools.exec_command(").skip(1).any(|call| {
                let Some((_, value)) = call.split_once("cmd") else { return false };
                let Some(value) = value.trim_start().strip_prefix(':') else { return false };
                let value = value.trim_start();
                matches!(value.as_bytes().first(), Some(b'"' | b'\'' | b'`'))
                    && codex_commit_command(&value[1..])
            })
        }),
        _ => false,
    }
}

/// Use the first matching result per call. A zero exit alone could be a dry run,
/// and a nonzero exit could be a failed push after a successful commit.
fn codex_last_commit_from_tail(tail: &str) -> Option<u64> {
    let mut calls = HashMap::new();
    let mut completed = std::collections::HashSet::new();
    let mut latest = None;
    for line in tail.lines() {
        if !line.contains("response_item")
            || !(line.contains("commit") || (!calls.is_empty() && line.contains("call_output")))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["type"] != "response_item" { continue }
        let p = &v["payload"];
        let Some(id) = p["call_id"].as_str().filter(|s| !s.is_empty()) else { continue };
        if !completed.contains(id) && codex_calls_commit(p) {
            calls.entry(id.to_owned()).or_insert(p["type"] == "custom_tool_call");
            continue;
        }
        let custom = match p["type"].as_str() {
            Some("function_call_output") => false,
            Some("custom_tool_call_output") => true,
            _ => continue,
        };
        if calls.get(id) != Some(&custom) { continue }
        calls.remove(id);
        completed.insert(id.to_owned());
        let confirmed = |text: &str| {
            // A code-mode text block may itself be a serialized exec result.
            let result = serde_json::from_str::<Value>(text).ok();
            names_a_new_commit(result.as_ref().and_then(|r| r["output"].as_str()).unwrap_or(text))
        };
        let landed = match &p["output"] {
            Value::String(text) => confirmed(text),
            Value::Array(parts) => parts.iter().filter_map(|b| b["text"].as_str()).any(confirmed),
            _ => false,
        };
        if landed {
            if let Some(ts) = v["timestamp"].as_str().map(rfc3339_to_ms).filter(|&t| t > 0) {
                latest = latest.max(Some(ts as u64));
            }
        }
    }
    latest
}

/// Each update_plan replaces the entire checklist. Reject malformed snapshots
/// as a unit so a broken step cannot accidentally retire unrelated board rows.
/// An explicit empty plan is a valid snapshot and closes out previous imports.
fn codex_todos_from_tail(tail: &str) -> (Option<Value>, Option<u64>) {
    for line in tail.lines().rev().filter(|line| line.contains(r#""update_plan""#)) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let p = &v["payload"];
        if v["type"] != "response_item" || p["type"] != "function_call" || p["name"] != "update_plan" {
            continue;
        }
        let Some(args) = p["arguments"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok())
        else { continue };
        let Some(plan) = args["plan"].as_array() else { continue };
        let items: Option<Vec<Value>> = plan.iter().map(|step| {
            let content = step["step"].as_str()?.trim();
            let status = step["status"].as_str()?;
            if content.is_empty() || !matches!(status, "pending" | "in_progress" | "completed") {
                return None;
            }
            Some(json!({ "content": content, "status": status }))
        }).collect();
        let Some(items) = items else { continue };
        let ts = v["timestamp"].as_str().map(rfc3339_to_ms).filter(|&t| t > 0).map(|t| t as u64);
        return (Some(Value::Array(items)), ts);
    }
    (None, None)
}

/// Codex writes a top-level compacted record on completion. Skip the replacement
/// history in its payload, which can be much larger than the timestamp itself.
fn codex_last_compact_from_tail(tail: &str) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Record<'a> {
        r#type: &'a str,
        timestamp: &'a str,
    }

    tail.lines()
        .filter(|line| line.contains(r#""compacted""#))
        .filter_map(|line| serde_json::from_str::<Record<'_>>(line).ok())
        .filter(|record| record.r#type == "compacted")
        .map(|record| rfc3339_to_ms(record.timestamp))
        .filter(|&ts| ts > 0)
        .max()
        .map(|ts| ts as u64)
}

fn codex_tail_facts(tail: &str) -> TailFacts {
    let (todos, todos_ts) = codex_todos_from_tail(tail);
    TailFacts {
        todos,
        todos_ts,
        last_turn_ts: codex_last_turn_from_tail(tail),
        meta: codex_meta_from_tail(tail),
        last_commit_ts: codex_last_commit_from_tail(tail),
        last_compact_ts: codex_last_compact_from_tail(tail),
        ..TailFacts::default()
    }
}

fn codex_meta_from_tail(tail: &str) -> Option<SessionMeta> {
    let mut model_id: Option<String> = None;
    let mut tokens: Option<(u64, Option<u64>)> = None; // (used, window)
    for line in tail.lines().rev() {
        if tokens.is_none() && line.contains("\"token_count\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if let Some(info) = v
                    .get("payload")
                    .and_then(|p| p.get("info"))
                    .filter(|i| !i.is_null())
                {
                    // last_token_usage = the latest request = the current context size.
                    // (total_token_usage is a cross-turn running sum — NOT a context measure.)
                    let used = ["last_token_usage", "total_token_usage"]
                        .iter()
                        .find_map(|k| {
                            info.get(k)
                                .and_then(|u| u.get("total_tokens"))
                                .and_then(|t| t.as_u64())
                                .filter(|&t| t > 0)
                        })
                        .unwrap_or(0);
                    if used > 0 {
                        let window = info.get("model_context_window").and_then(|w| w.as_u64());
                        tokens = Some((used, window.filter(|&w| w > 0)));
                    }
                }
            }
        } else if model_id.is_none() && line.contains("\"turn_context\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v.get("type").and_then(|t| t.as_str()) == Some("turn_context") {
                    model_id = v
                        .get("payload")
                        .and_then(|p| p.get("model"))
                        .and_then(|m| m.as_str())
                        .map(String::from);
                }
            }
        }
        if tokens.is_some() && model_id.is_some() {
            break;
        }
    }
    let (context_tokens, context_window) = tokens?;
    // Codex rollouts don't carry a Claude-style effort level; effort stays Claude-only.
    Some(SessionMeta { model_id, context_tokens, context_window, compaction: None, effort: None })
}

/// Unix-ms timestamp of the last REAL turn in a codex rollout — mirrors
/// `session_last_turn_ts`'s rationale (recency from content, not file churn).
fn codex_session_last_turn_ts(session_id: &str) -> Option<u64> {
    let path = locate_codex_jsonl(session_id)?;
    tail_facts(&path, codex_tail_facts).last_turn_ts
}

fn codex_last_turn_from_tail(tail: &str) -> Option<u64> {
    for line in tail.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(ts) = codex_real_turn_ts(&v) {
            return Some(ts as u64);
        }
    }
    None
}

/// The unix-ms timestamp of `v` iff it is a REAL codex turn (assistant text, a tool call, or a
/// genuine — non-scaffolding — human message), else `None`.
fn codex_real_turn_ts(v: &Value) -> Option<i64> {
    if v.get("type").and_then(|t| t.as_str()) != Some("response_item") {
        return None;
    }
    let p = v.get("payload")?;
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .map(rfc3339_to_ms)
        .filter(|&t| t > 0)?;
    match p.get("type").and_then(|t| t.as_str()) {
        Some("function_call") | Some("custom_tool_call") => Some(ts),
        Some("message") => match p.get("role").and_then(|r| r.as_str()) {
            Some("assistant") => Some(ts),
            Some("user") => {
                let has_real_text = p
                    .get("content")
                    .and_then(|c| c.as_array())
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("type").and_then(|t| t.as_str()) == Some("input_text")
                                && b.get("text").and_then(|t| t.as_str()).is_some_and(|t| {
                                    !t.trim().is_empty() && !is_system_noise(t)
                                })
                        })
                    });
                has_real_text.then_some(ts)
            }
            _ => None,
        },
        _ => None,
    }
}

// ─── Antigravity CLI (`agy`, AgentRuntime::Gemini) transcripts ──────────────────────────
//
// `agy` writes each conversation's JSONL transcript at:
//   ~/.gemini/antigravity-cli/brain/<conversation_id>/.system_generated/logs/transcript_full.jsonl
// (with a truncated sibling `transcript.jsonl`). Direct O(1) lookup by conversation_id, plus
// the shared SSH shadow-dir fallback (`<shadow_dir>/<session_id>.jsonl`) for remote tabs.
//
// Verified on `agy 1.5.13` (docs/agy-integration-review.md):
//   * `USER_INPUT` (`source == "USER_EXPLICIT"`): human prompt wrapped in `<USER_REQUEST>…</USER_REQUEST>`
//   * `PLANNER_RESPONSE` (`source == "MODEL"`): `model`, `input_tokens`, `cache_read_tokens`,
//     `output_tokens`, `thinking` (skipped), optional `content` (assistant markdown), optional
//     `tool_calls: [{ name, args }]` (note: arg values are often JSON-encoded strings like `"\"/path\""`).
//   * `GENERIC`: tool outputs (skipped in chat render; scanned for git commit confirmation).

fn locate_agy_jsonl(session_id: &str) -> Option<PathBuf> {
    // Guard against path traversal in untrusted session ids.
    if session_id.is_empty() || session_id.contains('/') || session_id.contains('\\') || session_id.contains("..") {
        return None;
    }
    if let Some(home) = dirs::home_dir() {
        let logs = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs");
        let full = logs.join("transcript_full.jsonl");
        if full.is_file() {
            return Some(full);
        }
        let compact = logs.join("transcript.jsonl");
        if compact.is_file() {
            return Some(compact);
        }
    }
    if let Some(shadow) = super::mirror::shadow_dir() {
        let candidate = shadow.join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Extract the human's actual prompt out of an `agy` `USER_INPUT` envelope:
/// `<USER_REQUEST>\n...\n</USER_REQUEST>\n<ADDITIONAL_METADATA>...</ADDITIONAL_METADATA>`.
fn extract_agy_user_request(raw: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    if let Some(start) = raw.find(OPEN) {
        let after = &raw[start + OPEN.len()..];
        if let Some(end) = after.find(CLOSE) {
            return after[..end].trim();
        }
    }
    raw.trim()
}

/// `agy` transcript `tool_calls[].args` frequently stores string values as JSON-encoded literals
/// (e.g. `"\"/repo/src/lib.rs\""` or `"{\"a\":1}"`). Unquote them so `compact_tool_arg`,
/// `peer_send_turn`, and `subagents` see clean strings/objects.
pub(crate) fn unquote_agy_args(args: &Value) -> Value {
    let Some(obj) = args.as_object() else {
        return args.clone();
    };
    let mut out = serde_json::Map::with_capacity(obj.len());
    for (k, v) in obj {
        let clean = match v.as_str() {
            Some(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| v.clone()),
            None => v.clone(),
        };
        out.insert(k.clone(), clean);
    }
    Value::Object(out)
}

/// Extract the trailing effort level from an `agy` model id (e.g. `"gemini-4-neon-high"` → `"high"`).
fn agy_effort_from_model(model: &str) -> Option<String> {
    let m = model.trim().to_ascii_lowercase();
    for tier in ["xhigh", "medium", "high", "low", "max"] {
        if m.ends_with(&format!("-{tier}")) {
            return Some(tier.to_string());
        }
    }
    None
}

fn agy_turns_for_session(session_id: &str, limit: usize, tools: ToolRender) -> Option<Vec<Value>> {
    let path = locate_agy_jsonl(session_id)?;
    let (buf, base) = read_tail_bytes(&path, TRANSCRIPT_TAIL_BYTES)?;
    let mut off = base;
    let mut msgs: Vec<Value> = Vec::new();
    for (idx, line) in buf.split_inclusive(|&b| b == b'\n').enumerate() {
        let line_start = off;
        off += line.len() as u64;
        if idx == 0 && base > 0 {
            continue;
        }
        let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
        if let Ok(v) = serde_json::from_slice::<Value>(trimmed) {
            push_agy_line_messages(line_start, &v, tools, &mut msgs);
        }
    }
    Some(keep_last_turns(msgs, limit))
}

fn push_agy_line_messages(line_no: u64, v: &Value, tools: ToolRender, out: &mut Vec<Value>) {
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let ts = v
        .get("created_at")
        .and_then(|t| t.as_str())
        .map(rfc3339_to_ms)
        .unwrap_or(0);

    match ty {
        "USER_INPUT" => {
            if v.get("source").and_then(|s| s.as_str()) != Some("USER_EXPLICIT") {
                return;
            }
            let raw = v.get("content").and_then(|c| c.as_str()).unwrap_or("");
            let text = extract_agy_user_request(raw);
            if text.is_empty() {
                return;
            }
            // Strip leading maiLink-staged attachment paths (`.../maiterm-mailink-<uuid>.<ext>`)
            // so the echoed user turn matches the phone's optimistic caption. When an attachment
            // was sent with no caption, still emit an empty user turn so the phone reconciles it.
            let trimmed = text.trim_start();
            let cleaned = strip_leading_image_refs(trimmed);
            let stripped_attachment = cleaned.len() < trimmed.len();
            if cleaned.trim().is_empty() {
                if stripped_attachment {
                    out.push(user_msg(format!("ag{line_no}"), trimmed, "", ts));
                }
                return;
            }
            if let Some(env) = parse_peer_envelope(cleaned) {
                out.push(peer_msg(
                    format!("ag{line_no}"),
                    "in",
                    env.name,
                    env.topic,
                    env.body,
                    ts,
                ));
                return;
            }
            if is_system_noise(cleaned) {
                return;
            }
            out.push(user_msg(format!("ag{line_no}"), trimmed, cleaned, ts));
        }
        "PLANNER_RESPONSE" => {
            if let Some(content) = v.get("content").and_then(|c| c.as_str()) {
                if !content.trim().is_empty() {
                    out.push(msg(format!("ag{line_no}:text"), "agent", content, ts));
                }
            }
            if tools == ToolRender::Marker {
                if let Some(calls) = v.get("tool_calls").and_then(|c| c.as_array()) {
                    for (ci, call) in calls.iter().enumerate() {
                        let raw_name = call.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
                        let raw_args = call.get("args").map(unquote_agy_args);
                        // Unwrap `call_mcp_tool` into the actual MCP tool name + arguments.
                        let (name, args) = if raw_name == "call_mcp_tool" {
                            let tool_name = raw_args
                                .as_ref()
                                .and_then(|a| a.get("ToolName"))
                                .and_then(|s| s.as_str())
                                .unwrap_or(raw_name);
                            let inner_args = raw_args
                                .as_ref()
                                .and_then(|a| a.get("Arguments"))
                                .cloned();
                            (tool_name.to_string(), inner_args)
                        } else {
                            let bare = raw_name.rsplit('/').next().unwrap_or(raw_name);
                            (bare.to_string(), raw_args)
                        };
                        let id = format!("ag{line_no}:t{ci}");
                        if let Some(peer) = peer_send_turn(&name, args.as_ref(), id.clone(), ts) {
                            out.push(peer);
                            continue;
                        }
                        let text = match args.as_ref().and_then(compact_tool_arg) {
                            Some(a) => format!("{name}({a})"),
                            None => name,
                        };
                        out.push(msg(id, "tool", &text, ts));
                    }
                }
            }
        }
        "CHECKPOINT" => {
            let input = v.get("input_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            let cache = v.get("cache_read_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            let pre = input.saturating_add(cache);
            let post = v.get("output_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            let text = if pre > 0 && post > 0 {
                format!("Context compacted · {} → {}", fmt_tokens_k(pre), fmt_tokens_k(post))
            } else {
                "Context compacted".to_string()
            };
            out.push(msg(format!("ag{line_no}"), "system", &text, ts));
        }
        _ => {} // GENERIC (tool outputs), SYSTEM_MESSAGE, etc.
    }
}

fn agy_session_meta(session_id: &str) -> Option<SessionMeta> {
    let path = locate_agy_jsonl(session_id)?;
    tail_facts(&path, agy_tail_facts).meta
}

fn agy_session_last_turn_ts(session_id: &str) -> Option<u64> {
    let path = locate_agy_jsonl(session_id)?;
    tail_facts(&path, agy_tail_facts).last_turn_ts
}

fn agy_tail_facts(tail: &str) -> TailFacts {
    let (todos, todos_ts) = agy_todos_from_tail(tail);
    TailFacts {
        last_turn_ts: agy_last_turn_from_tail(tail),
        meta: agy_meta_from_tail(tail),
        last_commit_ts: agy_last_commit_from_tail(tail),
        todos,
        todos_ts,
        last_compact_ts: agy_last_compact_from_tail(tail),
        ..TailFacts::default()
    }
}

/// Extract the newest Antigravity (`agy`) `update_steps` checklist from a transcript tail and
/// normalize it into the same `[{ content, status, blocked? }]` shape as Claude's `TodoWrite`,
/// so Overlord's `syncMirrorTasks` mirrors `agy` steps onto the maiTerm task board even when
/// the agent uses its built-in checklist instead of `createTasks`.
fn agy_todos_from_tail(tail: &str) -> (Option<Value>, Option<u64>) {
    for line in tail.lines().rev() {
        if !line.contains("update_steps\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let Some(calls) = v.get("tool_calls").and_then(|c| c.as_array()) else {
            continue;
        };
        for call in calls.iter().rev() {
            let raw_name = call.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let bare = raw_name
                .rsplit('/')
                .next()
                .unwrap_or(raw_name)
                .rsplit(':')
                .next()
                .unwrap_or(raw_name);
            if bare != "update_steps" {
                continue;
            }
            let Some(args) = call.get("args").map(unquote_agy_args) else { continue };
            let Some(steps) = args.get("steps").and_then(|s| s.as_array()) else { continue };
            let ts = v
                .get("created_at")
                .and_then(|t| t.as_str())
                .map(rfc3339_to_ms)
                .filter(|&t| t > 0)
                .map(|t| t as u64);
            // An explicit empty `steps: []` clears the checklist — return `Some([])` so
            // `overlord_tab_facts` emits `tracked: true, todos: []` and Overlord closes out
            // mirrored rows (`closeOutMirrorRows`) instead of resurrecting an older checklist.
            if steps.is_empty() {
                return (Some(Value::Array(Vec::new())), ts);
            }
            let mut items: Vec<Value> = Vec::with_capacity(steps.len());
            for step in steps {
                let Some(title) = step
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let raw_status = step.get("status").and_then(|s| s.as_str()).unwrap_or("pending");
                let item = match raw_status {
                    "done" => json!({ "content": title, "status": "completed" }),
                    "in_progress" => json!({ "content": title, "status": "in_progress" }),
                    "skipped" => json!({ "content": title, "status": "dropped" }),
                    "failed" => json!({ "content": title, "status": "in_progress", "blocked": true }),
                    _ => json!({ "content": title, "status": "pending" }),
                };
                items.push(item);
            }
            if items.is_empty() {
                continue;
            }
            return (Some(Value::Array(items)), ts);
        }
    }
    (None, None)
}

fn agy_last_compact_from_tail(tail: &str) -> Option<u64> {
    for line in tail.lines().rev() {
        if !line.contains("\"CHECKPOINT\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("CHECKPOINT") {
            continue;
        }
        if let Some(ts) = v
            .get("created_at")
            .and_then(|t| t.as_str())
            .map(rfc3339_to_ms)
            .filter(|&t| t > 0)
        {
            return Some(ts as u64);
        }
    }
    None
}

fn agy_meta_from_tail(tail: &str) -> Option<SessionMeta> {
    let mut context_tokens: Option<u64> = None;
    let mut model_id: Option<String> = None;
    let mut effort: Option<String> = None;

    for line in tail.lines().rev() {
        if context_tokens.is_none() && line.contains("\"CHECKPOINT\"") {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v.get("type").and_then(|t| t.as_str()) == Some("CHECKPOINT") {
                    // `agy` records compaction as a `CHECKPOINT` entry whose `input_tokens` +
                    // `cache_read_tokens` are PRE-compaction tokens, while `output_tokens` is the
                    // generated summary size. Use `output_tokens` as the post-compaction context
                    // reading until a newer `PLANNER_RESPONSE` arrives, and keep scanning upward
                    // for `model`/`effort` (mirrors `claude_meta_from_tail`).
                    context_tokens = v
                        .get("output_tokens")
                        .and_then(|n| n.as_u64())
                        .filter(|&n| n >= MIN_PLAUSIBLE_CONTEXT_TOKENS);
                    continue;
                }
            }
        }
        if !line.contains("\"PLANNER_RESPONSE\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("PLANNER_RESPONSE") {
            continue;
        }
        if context_tokens.is_none() {
            let input = v.get("input_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            let cache = v.get("cache_read_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            let used = input.saturating_add(cache);
            if used < MIN_PLAUSIBLE_CONTEXT_TOKENS {
                continue;
            }
            context_tokens = Some(used);
        }
        if model_id.is_none() {
            model_id = v
                .get("model")
                .and_then(|m| m.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
            effort = model_id.as_deref().and_then(agy_effort_from_model);
        }
        if context_tokens.is_some() && model_id.is_some() {
            break;
        }
    }

    let context_tokens = context_tokens?;
    let context_window = model_id
        .as_deref()
        .filter(|m| m.starts_with("gemini-"))
        .map(|_| 1_000_000);
    Some(SessionMeta {
        model_id,
        context_tokens,
        context_window,
        compaction: None,
        effort,
    })
}

fn agy_last_turn_from_tail(tail: &str) -> Option<u64> {
    for line in tail.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let ts = v
            .get("created_at")
            .and_then(|t| t.as_str())
            .map(rfc3339_to_ms)
            .filter(|&t| t > 0);
        let Some(ts) = ts else { continue };
        match ty {
            "PLANNER_RESPONSE" => {
                let has_text = v.get("content").and_then(|c| c.as_str()).is_some_and(|s| !s.trim().is_empty());
                let has_tools = v.get("tool_calls").and_then(|c| c.as_array()).is_some_and(|a| !a.is_empty());
                if has_text || has_tools {
                    return Some(ts as u64);
                }
            }
            "USER_INPUT" if v.get("source").and_then(|s| s.as_str()) == Some("USER_EXPLICIT") => {
                let text = extract_agy_user_request(v.get("content").and_then(|c| c.as_str()).unwrap_or(""));
                if !text.is_empty() && !is_system_noise(text) {
                    return Some(ts as u64);
                }
            }
            _ => {}
        }
    }
    None
}

/// Detect the newest confirmed `git commit` in an `agy` transcript tail: a `run_command` tool
/// call invoking `git commit` followed by a `GENERIC` output naming the new commit sha.
fn agy_last_commit_from_tail(tail: &str) -> Option<u64> {
    let mut pending_commit_ts: Option<u64> = None;
    let mut last_landed: Option<u64> = None;
    for line in tail.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let ts = v
            .get("created_at")
            .and_then(|t| t.as_str())
            .map(rfc3339_to_ms)
            .filter(|&t| t > 0)
            .map(|t| t as u64);
        if ty == "PLANNER_RESPONSE" {
            let calls_commit = v
                .get("tool_calls")
                .and_then(|c| c.as_array())
                .is_some_and(|calls| {
                    calls.iter().any(|c| {
                        c.get("name").and_then(|n| n.as_str()) == Some("run_command")
                            && c.get("args")
                                .map(unquote_agy_args)
                                .and_then(|a| a.get("CommandLine").and_then(|s| s.as_str()).map(String::from))
                                .is_some_and(|cmd| cmd.contains("git") && cmd.contains("commit"))
                    })
                });
            if calls_commit {
                pending_commit_ts = ts;
            } else {
                // Any subsequent model call without `git commit` ends the previous commit's
                // output window so a failed commit cannot match unrelated later tool output.
                pending_commit_ts = None;
            }
        } else if ty == "USER_INPUT" {
            pending_commit_ts = None;
        } else if ty == "GENERIC" && pending_commit_ts.is_some() {
            if v.get("content").and_then(|c| c.as_str()).is_some_and(names_a_new_commit) {
                last_landed = ts.or(pending_commit_ts);
                pending_commit_ts = None;
            }
        }
    }
    last_landed
}

/// Turn one transcript line into zero or more maiLink messages, appended to `out`.
fn push_line_messages(v: &Value, tools: ToolRender, out: &mut Vec<Value>) {
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let uuid = v.get("uuid").and_then(|u| u.as_str()).unwrap_or("");
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .map(rfc3339_to_ms)
        .unwrap_or(0);
    let content = v.get("message").and_then(|m| m.get("content"));

    match ty {
        "assistant" => {
            let Some(blocks) = content.and_then(|c| c.as_array()) else { return };
            for (i, b) in blocks.iter().enumerate() {
                match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        let text = b.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        if !text.trim().is_empty() {
                            out.push(msg(format!("{uuid}:{i}"), "agent", text, ts));
                        }
                    }
                    Some("tool_use") if tools == ToolRender::Marker => {
                        let name = b.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        match peer_send_turn(name, b.get("input"), format!("{uuid}:{i}"), ts) {
                            Some(peer) => out.push(peer),
                            None => out.push(msg(format!("{uuid}:{i}"), "tool", &tool_label(b), ts)),
                        }
                    }
                    _ => {} // thinking, tool_use when None, etc.
                }
            }
        }
        "user" => {
            // The post-compaction summary is injected as a `user` entry (isCompactSummary) but is
            // huge internal scaffolding, not something the human typed. The compact_boundary arm
            // below surfaces the event as a divider, so drop the summary blob itself.
            if v.get("isCompactSummary").and_then(|b| b.as_bool()) == Some(true) {
                return;
            }
            match content {
                // A plain string is ordinary human input. Strip any leading injected image-path
                // prefix first: when CC leaves a maiLink screenshot as a literal `<temp-path>
                // <caption>` user turn (no native chip), the bare path must not survive into the
                // persisted transcript or it renders as a duplicate raw-path bubble on re-open.
                // A no-op for ordinary messages.
                Some(Value::String(text)) => {
                    let cleaned = strip_leading_image_refs(text);
                    // A peer envelope arrives as a real user prompt but is NOT a human message —
                    // surface it as its own thin row instead of letting is_system_noise drop it
                    // (invisible) or rendering it as a giant fake "user" bubble.
                    if let Some(env) = parse_peer_envelope(cleaned) {
                        out.push(peer_msg(uuid.to_string(), "in", env.name, env.topic, env.body, ts));
                    } else if !cleaned.trim().is_empty() && !is_system_noise(cleaned) {
                        out.push(user_msg(uuid.to_string(), text, cleaned, ts));
                    } else if cleaned.trim().is_empty() && !leading_attachments(text).is_empty() {
                        // Files with no caption: still a turn, or it comes back empty-handed.
                        out.push(user_msg(uuid.to_string(), text, "", ts));
                    }
                }
                // List content is normally a tool_result (skip). The exception is a human message
                // that ATTACHED an image (a maiLink screenshot send, or a desktop paste): its
                // blocks are [text?, image, …]. Surface it — caption only (image bytes aren't
                // re-sent; the phone keeps its own copy) — so the phone's optimistic image bubble
                // reconciles against this GET echo. Non-image lists stay skipped as before.
                Some(Value::Array(blocks)) => {
                    let is_tool_result = blocks
                        .iter()
                        .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"));
                    let has_image = blocks
                        .iter()
                        .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("image"));
                    if !is_tool_result && has_image {
                        // Empty caption is legitimate (images with no text) — still emit so the
                        // phone can reconcile by role + msg_id.
                        let caption = image_message_caption(blocks);
                        let typed = blocks
                            .iter()
                            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join(" ");
                        out.push(user_msg(uuid.to_string(), &typed, &caption, ts));
                    }
                }
                _ => {}
            }
        }
        // A message typed while the agent was MID-TURN. Claude Code queues it and never writes a
        // `user` turn for it — only a pair of `queue-operation` lines (enqueue/remove) and this
        // `attachment` at consumption time. Without this arm the human's message is absent from
        // the transcript entirely: the thread shows the agent's reply with nothing it replied to.
        //
        // `origin.kind == "human"` is load-bearing, not belt-and-braces: `queued_command` is also
        // used for machine traffic (a `task-notification` is queued the same way), and rendering
        // one of those as something the user said would be worse than the gap it fixes.
        "attachment" => {
            let a = v.get("attachment");
            // A /goal state change. The judge's verdict prose is the single most useful thing in
            // the transcript when you're away from the desk — it's a written account of what's
            // done and what isn't — and it belongs in the conversation, in the place it happened,
            // rather than only as the current-state summary on the thread.
            if a.and_then(|a| a.get("type")).and_then(|t| t.as_str()) == Some("goal_status") {
                if let Some(row) = goal_msg(uuid.to_string(), a.unwrap_or(&Value::Null), ts) {
                    out.push(row);
                }
                return;
            }
            let is_human = a.and_then(|a| a.get("origin")).and_then(|o| o.get("kind")).and_then(|k| k.as_str())
                == Some("human");
            let is_queued = a.and_then(|a| a.get("type")).and_then(|t| t.as_str()) == Some("queued_command");
            let Some(raw) = a.and_then(|a| a.get("prompt")).and_then(|p| p.as_str()) else { return };
            if !(is_human && is_queued) {
                return;
            }
            // Same image-ref stripping as a normal user turn: a queued maiLink image send records
            // its `[Image #N]` chips / `maiterm-mailink-` temp paths in `prompt` too, and the
            // phone reconciles its optimistic bubble against the bare CAPTION. Without this the
            // queued path would echo text the phone never sent, so those bubbles would hang.
            let text = strip_leading_image_refs(raw);
            if (text.trim().is_empty() && leading_attachments(raw).is_empty()) || is_system_noise(text) {
                return;
            }
            // ORDERING: the attachment's own timestamp is when the message was ENQUEUED, but the
            // line is written when the queue is DRAINED — after the tool calls that ran while it
            // waited. Sorting by the enqueue time would float the message above work that
            // actually preceded it, so it reads as answered before it was sent. Order by file
            // position instead: one tick past the last turn emitted so far, which lands it
            // immediately before the reply it triggered. The true send time is preserved
            // separately in `queuedAt` for clients that want to show it.
            let after = out
                .last()
                .and_then(|m| m.get("ts"))
                .and_then(|t| t.as_i64())
                .map_or(ts, |prev| prev.saturating_add(1).max(ts));
            let mut m = user_msg(uuid.to_string(), raw, text, after);
            if ts > 0 {
                m["queuedAt"] = json!(ts);
            }
            out.push(m);
        }
        // A compaction boundary → one `system` turn so maiLink can draw a divider showing how much
        // context was summarized away (pre → post tokens). Its fields are top-level on the entry
        // (no nested `message`); metadata may be absent on odd builds, so degrade gracefully.
        "system" if v.get("subtype").and_then(|s| s.as_str()) == Some("compact_boundary") => {
            let cm = v.get("compactMetadata");
            let auto = cm.and_then(|m| m.get("trigger")).and_then(|t| t.as_str()) == Some("auto");
            let head = if auto { "Auto-compacted" } else { "Context compacted" };
            let pre = cm.and_then(|m| m.get("preTokens")).and_then(|t| t.as_u64()).unwrap_or(0);
            let post = cm.and_then(|m| m.get("postTokens")).and_then(|t| t.as_u64()).unwrap_or(0);
            let text = if pre > 0 {
                format!("{head} · {} → {}", fmt_tokens_k(pre), fmt_tokens_k(post))
            } else {
                head.to_string()
            };
            out.push(msg(uuid.to_string(), "system", &text, ts));
        }
        _ => {} // other system entries, attachment, mode, etc.
    }
}

fn msg(msg_id: String, role: &str, text: &str, ts: i64) -> Value {
    json!({ "msg_id": msg_id, "role": role, "text": text, "ts": ts })
}

/// v0.36: the files maiTerm typed ahead of a user turn's caption (`…/maiterm-mailink-<uuid>[-<safe
/// name>].<ext>`), in order, as `{ext, name?}`, so a re-opened thread can redraw them: a turn of
/// audio or video alone would otherwise come back with nothing in it. `name` is there only for
/// an upload (`mailink/uploads.rs` puts it in the file name, made safe); `[Image #N]` chips are
/// not listed. Walks the same leading run `strip_leading_image_refs` removes.
fn leading_attachments(s: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut s = s.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("[Image #") {
            if let Some(end) = rest.find(']') {
                if end > 0 && rest[..end].bytes().all(|b| b.is_ascii_digit()) {
                    s = rest[end + 1..].trim_start();
                    continue;
                }
            }
        }
        let token = s.split_whitespace().next().unwrap_or("");
        if is_absolute_path_token(token) && token.contains("maiterm-mailink-") {
            if let Some(a) = attachment_of(token) {
                out.push(a);
            }
            s = s[token.len()..].trim_start();
            continue;
        }
        break;
    }
    out
}

/// `{ext, name?}` for one typed path; see [`leading_attachments`].
fn attachment_of(path: &str) -> Option<Value> {
    let file = path.rsplit(['/', '\\']).next()?;
    let rest = file.split_once("maiterm-mailink-")?.1;
    let (body, ext) = rest.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    // `<uuid>-<safe name>`: a uuid is 36 characters.
    match body.get(36..).and_then(|t| t.strip_prefix('-')).filter(|n| !n.is_empty()) {
        Some(stem) => Some(json!({ "ext": ext, "name": format!("{stem}.{ext}") })),
        None => Some(json!({ "ext": ext })),
    }
}

/// A user turn, with `attachments` when maiTerm typed files ahead of its caption.
fn user_msg(msg_id: String, typed: &str, caption: &str, ts: i64) -> Value {
    let mut m = msg(msg_id, "user", caption, ts);
    let atts = leading_attachments(typed);
    if !atts.is_empty() {
        m["attachments"] = Value::Array(atts);
    }
    m
}

/// An agent-to-agent message as a thin `kind:"peer_message"` row (mailink-protocol §4.3).
/// `role:"system"` deliberately: a peer exchange is neither side of THIS thread's conversation,
/// and the WS streamer skips `user` turns (the phone owns those optimistically), so a `user`
/// peer turn would vanish on the live path and only reappear on the next GET.
fn peer_msg(
    msg_id: String,
    direction: &str,
    name: Option<&str>,
    topic: Option<&str>,
    text: &str,
    ts: i64,
) -> Value {
    let mut peer = json!({ "direction": direction });
    // Both optional: a 1:1 bridge has no addressable peer name and no topic. Omitted rather than
    // sent empty, so the client renders "peer message sent" instead of a blank placeholder.
    if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
        peer["name"] = json!(n);
    }
    if let Some(t) = topic.map(str::trim).filter(|t| !t.is_empty()) {
        peer["topic"] = json!(t);
    }
    json!({
        "msg_id": msg_id,
        "role": "system",
        "kind": "peer_message",
        "peer": peer,
        "text": text,
        "ts": ts,
    })
}

/// One `/goal` state change as a thin `kind:"goal_status"` row (mailink-protocol §4.3).
///
/// `event` is per-record and finer-grained than the thread's `goal.state`: a row says what
/// happened at that moment (`set`, `blocked`, `met`, `failed`, `cleared`), where the thread field
/// says where things stand now. `blocked` is the interesting one — it's the judge turning the
/// agent around, and its `text` is the explanation of what's still missing.
///
/// `role:"system"` for the same reason as `peer_msg`: it's neither side of the conversation, and
/// the WS streamer drops `user` turns (the phone owns those optimistically), so a blocked verdict
/// tagged `user` would never arrive live.
fn goal_msg(msg_id: String, a: &Value, ts: i64) -> Option<Value> {
    let condition = a.get("condition").and_then(|c| c.as_str()).unwrap_or("").trim();
    let met = a.get("met").and_then(|m| m.as_bool()) == Some(true);
    let event = if goal_is_sentinel(a) {
        if met {
            "cleared"
        } else {
            "set"
        }
    } else if a.get("failed").and_then(|f| f.as_bool()) == Some(true) {
        "failed"
    } else if met {
        "met"
    } else {
        "blocked"
    };
    // A verdict's prose is the payload; a sentinel has none, so it shows its condition instead.
    let text = a
        .get("reason")
        .and_then(|r| r.as_str())
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(condition);
    if text.is_empty() {
        return None;
    }
    Some(json!({
        "msg_id": msg_id,
        "role": "system",
        "kind": "goal_status",
        "goal": { "event": event, "condition": condition },
        "text": text,
        "ts": ts,
    }))
}

/// An INCOMING peer envelope, split into who sent it and what they actually said.
struct PeerEnvelope<'a> {
    name: Option<&'a str>,
    topic: Option<&'a str>,
    body: &'a str,
}

/// Parse a bridge/mesh message envelope (see `agentBridge.svelte.ts` / `agentMesh.svelte.ts`
/// `buildEnvelope`). Matches ONLY real peer messages — the other `⟦…⟧` injections (bridge
/// openers, `⟦TOPIC COMPLETE⟧`, disconnect notices) are scaffolding with no sender or body and
/// stay filtered as noise by [`is_system_noise`].
///
/// The envelope is two header lines, a blank line, then the message. We strip the header so the
/// phone shows what the peer said, not maiTerm's routing preamble.
fn parse_peer_envelope(text: &str) -> Option<PeerEnvelope<'_>> {
    let t = text.trim_start();
    let after_from = t
        .strip_prefix("⟦AGENT-BRIDGE⟧ Message from ")
        .or_else(|| t.strip_prefix("⟦MESH⟧ Message from "))?;
    // Header ends at the blank line; degrade to the first newline (then to the whole string) so a
    // reworded envelope still yields a row rather than disappearing.
    let (header, body) = match t.split_once("\n\n") {
        Some((h, b)) => (h, b),
        None => match t.split_once('\n') {
            Some((h, b)) => (h, b),
            None => (t, ""),
        },
    };
    // `Message from "NAME", working in …` — the quoted sender.
    let name = after_from
        .strip_prefix('"')
        .and_then(|r| r.split('"').next())
        .filter(|s| !s.is_empty());
    // `[topic: LABEL]` — mesh only.
    let topic = header
        .split_once("[topic: ")
        .and_then(|(_, r)| r.split(']').next())
        .filter(|s| !s.is_empty());
    Some(PeerEnvelope { name, topic, body: body.trim() })
}

/// An OUTGOING peer message for a `sendToBridgedAgent` tool call, or `None` for any other tool.
/// REPLACES the generic tool chip: the same send must not appear twice, and
/// `mcp__maiterm__sendToBridgedAgent` as a bare chip in a run of file reads is exactly the
/// burial this row exists to fix. Matches the MCP-namespaced and bare forms; deliberately not
/// `postCommsReply`/`startCommsThread` (Mattermost humans) or `SendMessage` (subagents).
fn peer_send_turn(name: &str, input: Option<&Value>, msg_id: String, ts: i64) -> Option<Value> {
    if name.rsplit("__").next().unwrap_or(name) != "sendToBridgedAgent" {
        return None;
    }
    let field = |k: &str| input.and_then(|i| i.get(k)).and_then(|v| v.as_str());
    Some(peer_msg(
        msg_id,
        "out",
        field("recipient"),
        field("topic"),
        field("message").unwrap_or(""),
        ts,
    ))
}

/// Caption for a human image-attachment turn: its text blocks joined with spaces, any leading
/// image refs Claude Code may prepend stripped, trimmed. The result equals the caption the phone
/// sent (empty when images were attached with no text), so maiLink's optimistic-bubble reconcile
/// (role=="user" && text==caption) matches on this GET echo.
fn image_message_caption(blocks: &[Value]) -> String {
    let joined = blocks
        .iter()
        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join(" ");
    strip_leading_image_refs(joined.trim()).trim().to_string()
}

/// `/…` (macOS, Linux, an ssh host's `/tmp`) or a Windows drive path, `C:\…` / `C:/…`: on
/// Windows the staged attachment is under `%TEMP%`, and a `/`-only test left its path in the
/// thread as text.
fn is_absolute_path_token(token: &str) -> bool {
    let b = token.as_bytes();
    token.starts_with('/') || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// Strip a leading run of image references (and surrounding whitespace) from `s`, leaving the bare
/// caption byte-equal to what the phone sent. Two forms are consumed, in any leading order:
///   - `[Image #N]` chips — Claude Code's native composer markers when an image is attached.
///   - `…/maiterm-mailink-<uuid>.<ext>` temp paths — what the maiLink image inject types into the
///     PTY when CC does NOT convert the path to a chip. Left in, they survive as a literal
///     `"<path> <caption>"` user turn → a duplicate raw-path bubble on the phone on thread re-open.
/// A whitespace-delimited leading token is treated as one of ours only if it is an absolute path
/// (`is_absolute_path_token`) containing the `maiterm-mailink-` sidecar marker, so ordinary user
/// text is never touched. A no-op when the text starts with neither form.
fn strip_leading_image_refs(s: &str) -> &str {
    let mut s = s.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("[Image #") {
            if let Some(end) = rest.find(']') {
                if end > 0 && rest[..end].bytes().all(|b| b.is_ascii_digit()) {
                    s = rest[end + 1..].trim_start();
                    continue;
                }
            }
        }
        let token = s.split_whitespace().next().unwrap_or("");
        if is_absolute_path_token(token) && token.contains("maiterm-mailink-") {
            s = s[token.len()..].trim_start();
            continue;
        }
        break;
    }
    s
}

/// Format a token count for the compaction divider: 775801 → "776k", 14384 → "14k", 1_250_000 →
/// "1.2M". Mirrors the phone's context-gauge rounding so the numbers read consistently.
fn fmt_tokens_k(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}k", ((n as f64) / 1000.0).round() as u64)
    } else {
        n.to_string()
    }
}

/// A slim one-line label for a tool call, e.g. `Bash(rm -rf …)`, `Edit(src/lib.rs)`.
fn tool_label(block: &Value) -> String {
    let name = block.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
    match block.get("input").and_then(compact_tool_arg) {
        Some(a) => format!("{name}({a})"),
        None => name.to_string(),
    }
}

/// The compact primary argument of a tool call's input object — the one line that tells a human
/// what the call actually does (`rm -rf ./dist`, `src/lib.rs`, …). Checked keys cover Claude's
/// tools plus Codex's (`cmd` for exec_command; a `command` may be an argv ARRAY there). Newlines
/// collapsed so it stays one line; capped as payload hygiene (a heredoc command can be huge) —
/// the UI truncates for display. Shared by the transcript tool chips and the session's
/// `tool_detail` (the maiLink permission card).
pub(crate) fn compact_tool_arg(input: &Value) -> Option<String> {
    // `recipient` is last of the primary keys: it only wins for agent-messaging tools, and makes
    // a permission card / non-Marker chip read `sendToBridgedAgent(maiLink App)` instead of a
    // bare tool name. (The Marker path replaces that chip outright — see peer_send_turn.)
    let arg = [
        "toolSummary",
        "CommandLine",
        "Path",
        "Role",
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "recipient",
    ]
        .iter()
        .find_map(|key| match input.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Array(items)) => {
                let parts: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
                (!parts.is_empty()).then(|| parts.join(" "))
            }
            _ => None,
        })
        // AskUserQuestion: the first question's text — so the transcript chip reads
        // `AskUserQuestion(Which migration strategy?)` instead of a bare tool name. On a build
        // that expires asks (a narrow Claude Code range did; current ones do not — `ask_deadline_ms`
        // on the prompt is the authority, never a rule restated here), that chip is all that
        // remains of one nobody answered.
        .or_else(|| {
            input
                .get("questions")
                .and_then(|q| q.as_array())
                .and_then(|a| a.first())
                .and_then(|q| q.get("question"))
                .and_then(|s| s.as_str())
                .map(String::from)
        })
        // Task/Agent subagent spawns carry no command/path — their meaning lives in `description`
        // (Claude's 3-5 word label) or, failing that, the full `prompt`. Without this a fan-out of
        // subagents renders as a run of identical bare `Agent` chips — pure repeated noise. Checked
        // last so a tool with a real primary key (Bash's `command`, etc.) never lands here.
        .or_else(|| {
            ["description", "prompt"]
                .iter()
                .find_map(|key| input.get(key).and_then(|v| v.as_str()).map(String::from))
        })?;
    let a = one_line_capped(&arg);
    (!a.trim().is_empty()).then_some(a)
}

/// Collapse to one line and cap at 160 chars (payload hygiene — the UI truncates for display).
fn one_line_capped(s: &str) -> String {
    let a = s.replace('\n', " ");
    if a.chars().count() > 160 {
        format!("{} …", a.chars().take(160).collect::<String>())
    } else {
        a
    }
}

/// Drop user-string content that is injected scaffolding, not a human message.
fn is_system_noise(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<')                       // <local-command-…>, <command-name>, <system-reminder>
        // maiTerm's agent-to-agent injections: ⟦AGENT-BRIDGE⟧ / ⟦MESH⟧ / ⟦TOPIC COMPLETE⟧
        // envelopes are delivered as real user prompts, so without this they render as giant
        // fake "user" messages that flood every mesh participant's maiLink thread.
        || t.starts_with('⟦')
        || t.starts_with("[Request interrupted")
        || t.starts_with("Caveat:")
}

/// Parse an RFC3339 / ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.sssZ`) to unix ms. Returns 0
/// on any parse miss (the maiLink list orders by array position, so `ts` is display-only). No
/// chrono dependency — the format is fixed, so a tiny civil-days computation suffices.
pub(crate) fn rfc3339_to_ms(s: &str) -> i64 {
    let bytes = s.as_bytes();
    if !s.is_ascii() || bytes.len() < 19 {
        return 0;
    }
    let num = |a: usize, b: usize| -> i64 { s[a..b].parse::<i64>().unwrap_or(0) };
    let (y, mo, d) = (num(0, 4), num(5, 7), num(8, 10));
    let (h, mi, se) = (num(11, 13), num(14, 16), num(17, 19));
    // Optional ".sss" fraction after the seconds.
    let millis = if bytes.len() > 19 && bytes[19] == b'.' {
        let frac: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut frac = frac;
        frac.truncate(3);
        while frac.len() < 3 {
            frac.push('0');
        }
        frac.parse::<i64>().unwrap_or(0)
    } else {
        0
    };
    let days = days_from_civil(y, mo, d);
    ((days * 24 + h) * 3600 + mi * 60 + se) * 1000 + millis
}

/// Days since 1970-01-01 for a civil (proleptic Gregorian) date — Howard Hinnant's algorithm.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + if m > 2 { -3 } else { 9 }) as i64;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_jsonl(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("maiterm-turns-{tag}-{}-{}.jsonl", std::process::id(), uuid::Uuid::new_v4()));
        p
    }

    fn append(path: &std::path::Path, bytes: &[u8]) {
        use std::io::Write;
        std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(bytes).unwrap();
    }

    /// The incremental read must give exactly what a fresh read of the whole file gives.
    fn assert_incremental_matches_fresh(full: &[u8], chunks: &[usize], tag: &str) {
        let inc = temp_jsonl(&format!("{tag}-inc"));
        let mut at = 0;
        for &n in chunks {
            let to = (at + n).min(full.len());
            append(&inc, &full[at..to]);
            at = to;
            let _ = turns_from_path(&inc, 40, ToolRender::Marker);
        }
        append(&inc, &full[at..]);
        let got = turns_from_path(&inc, 40, ToolRender::Marker).unwrap();
        let fresh = temp_jsonl(&format!("{tag}-fresh"));
        append(&fresh, full);
        let want = turns_from_path(&fresh, 40, ToolRender::Marker).unwrap();
        let _ = std::fs::remove_file(&inc);
        let _ = std::fs::remove_file(&fresh);
        assert_eq!(got, want);
    }

    #[test]
    fn turns_read_in_pieces_match_a_fresh_read() {
        let mut full = Vec::new();
        for i in 0..60 {
            let ts = format!("2026-10-08T10:{:02}:{:02}.000Z", i / 60, i % 60);
            full.extend(
                json!({ "type": "user", "uuid": format!("u{i}"), "timestamp": ts,
                    "message": { "role": "user", "content": format!("question {i}") } })
                .to_string()
                .bytes(),
            );
            full.push(b'\n');
            full.extend(
                json!({ "type": "assistant", "uuid": format!("a{i}"), "timestamp": ts,
                    "message": { "role": "assistant", "content": [
                        { "type": "text", "text": format!("answer {i} — ünïcode") },
                        { "type": "tool_use", "id": format!("t{i}"), "name": "Bash", "input": { "command": "ls" } } ] } })
                .to_string()
                .bytes(),
            );
            full.push(b'\n');
        }
        // Uneven pieces, so rows (and a multi-byte character) are split mid-line between reads.
        assert_incremental_matches_fresh(&full, &[1, 333, 70, 4096, 5, 2000, 17], "synthetic");
    }

    #[test]
    fn a_shorter_or_replaced_file_is_read_fresh() {
        let p = temp_jsonl("replaced");
        let row = |id: &str, text: &str| {
            format!("{}\n", json!({ "type": "user", "uuid": id, "timestamp": "2026-10-08T10:00:00.000Z",
                "message": { "role": "user", "content": text } }))
        };
        append(&p, row("u1", "first").as_bytes());
        append(&p, row("u2", "second").as_bytes());
        assert_eq!(turns_from_path(&p, 40, ToolRender::Marker).unwrap().len(), 2);
        std::fs::remove_file(&p).unwrap();
        append(&p, row("u9", "other").as_bytes());
        let turns = turns_from_path(&p, 40, ToolRender::Marker).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["msg_id"], "u9");
    }

    /// `MAITERM_TURNS_FILE=<a .jsonl>` cargo test --release --lib turns_timing -- --ignored
    /// --nocapture: what a read costs fresh, unchanged, and after a small append.
    #[test]
    #[ignore]
    fn turns_timing() {
        let src = std::env::var("MAITERM_TURNS_FILE").expect("MAITERM_TURNS_FILE");
        let all = std::fs::read(src).unwrap();
        let cut = all[..all.len() - 20_000].iter().rposition(|&b| b == b'\n').unwrap() + 1;
        let p = temp_jsonl("timing");
        append(&p, &all[..cut]);
        let t = std::time::Instant::now();
        pre_cache_turns(&all[all.len().saturating_sub(TRANSCRIPT_TAIL_BYTES as usize)..cut], 40);
        eprintln!("before the cache, every read: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        turns_from_path(&p, 40, ToolRender::Marker);
        eprintln!("fresh: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        turns_from_path(&p, 40, ToolRender::Marker);
        eprintln!("unchanged: {:?}", t.elapsed());
        append(&p, &all[cut..]);
        let t = std::time::Instant::now();
        turns_from_path(&p, 40, ToolRender::Marker);
        eprintln!("after a {} byte append: {:?}", all.len() - cut, t.elapsed());
        let _ = std::fs::remove_file(&p);
    }

    /// The distiller as it read before the turns cache (one pass, walking back `limit` turns).
    fn pre_cache_turns(body: &[u8], limit: usize) -> Vec<Value> {
        let body = String::from_utf8_lossy(body);
        let mut kept: Vec<Value> = Vec::new();
        let mut counted = 0;
        for line in body.lines().rev() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let mut probe = Vec::new();
            push_line_messages(&v, ToolRender::Marker, &mut probe);
            counted += probe.iter().filter(|m| counts_toward_limit(m)).count();
            kept.push(v);
            if counted >= limit {
                break;
            }
        }
        let mut msgs: Vec<Value> = Vec::new();
        for v in kept.iter().rev() {
            push_line_messages(v, ToolRender::Marker, &mut msgs);
        }
        keep_last_turns(msgs, limit)
    }

    /// Against real transcripts: `MAITERM_TURNS_CORPUS=<dir of .jsonl>` cargo test --lib
    /// real_transcripts_read_in_pieces -- --ignored. Each file's last 4 MiB is replayed in
    /// growing pieces and must come out as a fresh read does.
    #[test]
    #[ignore]
    fn real_transcripts_read_in_pieces_match_a_fresh_read() {
        let dir = std::env::var("MAITERM_TURNS_CORPUS").expect("MAITERM_TURNS_CORPUS");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let all = std::fs::read(&p).unwrap();
            let tail = &all[all.len().saturating_sub(4 * 1024 * 1024)..];
            let start = tail.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
            let tail = &tail[start..];
            if tail.is_empty() {
                continue;
            }
            // The first half at once, then the rest in pieces of a few KB.
            let half = tail.len() / 2;
            let mut chunks = vec![half];
            chunks.extend(std::iter::repeat(3001).take((tail.len() - half) / 3001));
            assert_incremental_matches_fresh(tail, &chunks, &format!("real{n}"));
            // And the same 40 turns the read before the cache gave (it walked back 40, not 200).
            let f = temp_jsonl(&format!("real{n}-old"));
            append(&f, tail);
            let mut now = turns_from_path(&f, 40, ToolRender::Marker).unwrap();
            let _ = std::fs::remove_file(&f);
            let mut old = pre_cache_turns(tail, 40);
            // A message queued mid-turn takes the ts after the work it waited for. The old read
            // stopped at the window's first turn and couldn't see that work, so its first turn fell
            // back to the queue time; reading further back, the cache dates it properly.
            for turns in [&mut now, &mut old] {
                if let Some(q) = turns.first_mut().and_then(|t| t.get("queuedAt").cloned()) {
                    turns[0]["ts"] = q;
                }
            }
            assert_eq!(now, old, "{}", p.display());
            n += 1;
        }
        assert!(n > 0, "no transcripts in the corpus dir");
        eprintln!("{n} transcripts matched");
    }

    #[test]
    fn tool_calls_do_not_use_up_the_window() {
        let t = |id: &str, role: &str| json!({ "msg_id": id, "role": role });
        // Oldest first: a message, then a long run of tools, then three more messages.
        let mut msgs = vec![t("u0", "user"), t("a0", "agent")];
        msgs.extend((0..50).map(|i| t(&format!("t{i}"), "tool")));
        msgs.extend([t("u1", "user"), t("a1", "agent"), t("t50", "tool")]);
        let kept = keep_last_turns(msgs, 3);
        let ids: Vec<&str> = kept.iter().map(|m| m["msg_id"].as_str().unwrap()).collect();
        // Three counted turns (a0, u1, a1), and every tool turn after the oldest of them.
        assert_eq!(ids.first(), Some(&"a0"));
        assert_eq!(ids.len(), 3 + 51);
        assert_eq!(ids.last(), Some(&"t50"));
    }

    #[test]
    fn locate_jsonl_falls_back_to_the_shadow_mirror_dir() {
        // A remote (SSH) session has no ~/.claude/projects file locally; the mirror writes
        // <shadow_dir>/<sid>.jsonl and locate_jsonl must resolve it — that fallback is the
        // entire downstream integration of the mirror.
        let sid = "shadow-test-0000-4000-8000-aiterm-mirror";
        let dir = super::super::mirror::shadow_dir().expect("data dir resolvable");
        std::fs::create_dir_all(&dir).expect("create shadow dir");
        let path = dir.join(format!("{sid}.jsonl"));
        std::fs::write(&path, "{}\n").expect("write shadow file");
        let found = locate_jsonl(sid);
        let _ = std::fs::remove_file(&path); // clean up before asserting
        assert_eq!(found, Some(path));
        assert!(locate_jsonl(sid).is_none(), "gone once the shadow file is removed");
    }

    #[test]
    fn a_failed_lookup_is_remembered_until_someone_says_otherwise() {
        // Why a negative cache exists: a miss costs a read_dir of ~/.claude/projects plus a stat
        // per project dir, and three poll loops pay it per tab per tick, forever. Once every
        // agent tab became designated, the tabs whose persisted session id has no file on disk
        // went 19 → 175 here, and those ids will never resolve — re-scanning is pure waste.
        let sid = "missfixture-0000-4000-8000-aiterm-miss";
        let dir = super::super::mirror::shadow_dir().expect("data dir resolvable");
        std::fs::create_dir_all(&dir).expect("create shadow dir");
        let path = dir.join(format!("{sid}.jsonl"));
        let _ = std::fs::remove_file(&path);
        forget_locate_miss(sid); // isolate from any earlier test in this process

        assert!(locate_jsonl(sid).is_none(), "nothing on disk");

        // And the cost of that: a transcript appearing inside the TTL is not noticed. This is
        // the deliberate trade, so it is asserted rather than left to be discovered.
        std::fs::write(&path, "{}\n").expect("write shadow file");
        let while_cached = locate_jsonl(sid);

        // The one real producer of a transcript that did not exist a moment ago — the SSH mirror
        // — clears the memory, and the next lookup goes back to disk.
        forget_locate_miss(sid);
        let after_forget = locate_jsonl(sid);
        let _ = std::fs::remove_file(&path); // clean up before asserting
        forget_locate_miss(sid);

        assert_eq!(while_cached, None, "the remembered miss is what makes this cheap");
        assert_eq!(after_forget, Some(path), "and forgetting it is what keeps it correct");
    }

    #[test]
    fn task_store_distinguishes_finished_from_never_tracked() {
        let Some(root) = dirs::home_dir().map(|h| h.join(".claude").join("tasks")) else { return };
        let sid = "taskstore-test-4000-8000-aiterm";
        let dir = root.join(sid);
        if std::fs::create_dir_all(&dir).is_err() { return }
        // Bookkeeping files must be ignored, `deleted` tasks skipped, and a task waiting on
        // an unfinished dependency reported as blocked rather than merely pending.
        std::fs::write(dir.join(".highwatermark"), "3").unwrap();
        std::fs::write(dir.join(".lock"), "").unwrap();
        std::fs::write(dir.join("1.json"), r#"{"id":"1","subject":"first","status":"completed","activeForm":"Doing first","blockedBy":[]}"#).unwrap();
        std::fs::write(dir.join("2.json"), r#"{"id":"2","subject":"second","status":"pending","activeForm":"Doing second","blockedBy":["1"]}"#).unwrap();
        std::fs::write(dir.join("3.json"), r#"{"id":"3","subject":"gone","status":"deleted","blockedBy":[]}"#).unwrap();

        let live = claude_task_store(sid).expect("dir present");
        let arr = live.as_array().unwrap().clone();

        // All tasks completed → Claude Code sweeps the files but leaves the directory.
        // That must read as "finished", NOT as "never tracked".
        for f in ["1.json", "2.json", "3.json"] { let _ = std::fs::remove_file(dir.join(f)); }
        let swept = claude_task_store(sid);
        let untracked = claude_task_store("taskstore-test-no-such-session");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(arr.len(), 2, "deleted tasks and bookkeeping files are skipped");
        assert_eq!(arr[0]["content"], "first");
        assert_eq!(arr[0]["status"], "completed");
        assert_eq!(arr[0]["blocked"], false);
        assert_eq!(arr[1]["content"], "second");
        assert_eq!(arr[1]["blocked"], true, "blockedBy on an open task means blocked");
        assert_eq!(swept.as_ref().and_then(|v| v.as_array()).map(|a| a.len()), Some(0), "finished = present but empty");
        assert!(untracked.is_none(), "never tracked = absent");
    }

    #[test]
    fn task_store_falls_back_to_the_ssh_board_shadow() {
        // An SSH session has no local task dir — its store is on the remote host, and the
        // transcript mirror shadows it. Without this fallback the tab drops to whatever
        // todos fit in the transcript tail while a complete board sits on disk beside it.
        let sid = "shadow-board-test-4000-8000-aiterm";
        let Some(path) = super::super::tasks::shadow_path(sid) else { return };
        if path.parent().map(|p| std::fs::create_dir_all(p).is_err()).unwrap_or(true) { return }
        std::fs::write(
            &path,
            r#"[{"id":"1","subject":"remote one","status":"in_progress","activeForm":"Doing one","blockedBy":[]},
                {"id":"2","subject":"remote two","status":"pending","activeForm":"Doing two","blockedBy":["1"]},
                {"id":"3","subject":"dropped","status":"deleted","blockedBy":[]}]"#,
        )
        .unwrap();
        let mirrored = claude_task_store(sid);

        // The mirror REMOVES the shadow for an empty remote board, so an empty array can
        // only be a mid-write or corrupt file — never a claim that the session finished.
        std::fs::write(&path, "[]").unwrap();
        let empty = claude_task_store(sid);
        let _ = std::fs::remove_file(&path);

        let arr = mirrored.as_ref().and_then(|v| v.as_array()).cloned().expect("shadow read");
        assert_eq!(arr.len(), 2, "the shared normalizer skips deleted tasks here too");
        assert_eq!(arr[0]["content"], "remote one");
        assert_eq!(arr[0]["status"], "in_progress");
        assert_eq!(arr[1]["blocked"], true, "blockedBy survives the round trip");
        assert!(empty.is_none(), "an empty shadow is 'can't say', not 'finished'");
    }

    #[test]
    fn todo_store_reads_the_main_thread_list_and_ignores_subagents() {
        let Some(dir) = dirs::home_dir().map(|h| h.join(".claude").join("todos")) else { return };
        if std::fs::create_dir_all(&dir).is_err() { return }
        let sid = "todostore-test-4000-8000-aiterm";
        let main = dir.join(format!("{sid}-agent-{sid}.json"));
        // A subagent's list lives under a DIFFERENT agent id and must never be picked up —
        // a Task call's internal checklist would bury the human's real work on the board.
        let sub = dir.join(format!("subagent-9999-agent-{sid}.json"));
        std::fs::write(&main, r#"[{"content":"real work","status":"in_progress","activeForm":"Doing real work"}]"#).unwrap();
        std::fs::write(&sub, r#"[{"content":"subagent scaffolding","status":"pending"}]"#).unwrap();

        let got = claude_todo_store(sid);
        // An empty list ("[]") reads as absent, so the caller falls back to the transcript.
        std::fs::write(&main, "[]").unwrap();
        let empty = claude_todo_store(sid);
        let missing = claude_todo_store("todostore-test-no-such-session");

        let _ = std::fs::remove_file(&main);
        let _ = std::fs::remove_file(&sub);

        let got = got.expect("main-thread list is read");
        let arr = got.as_array().expect("array");
        assert_eq!(arr.len(), 1, "subagent list must not be merged in");
        assert_eq!(arr[0]["content"], "real work");
        assert_eq!(arr[0]["status"], "in_progress");
        assert!(empty.is_none(), "an empty list reads as absent");
        assert!(missing.is_none(), "a session with no store file reads as absent");
    }

    #[test]
    fn overlord_tail_parses_newest_commit_and_todos() {
        let tail = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:20:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_old","name":"Bash","input":{"command":"git commit -m 'old'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:20:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_old","content":"[main 1111111] old"}]}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-06-27T21:21:00.000Z","message":{"content":[{"type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"first","status":"pending"}]}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:22:00.000Z","message":{"content":"echo git commit in prose must not count"}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-06-27T21:23:00.000Z","message":{"content":[{"type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"second","status":"completed"}]}}]}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_new","name":"Bash","input":{"command":"git add -A && git commit -m 'new'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:25:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_new","content":"[main 2222222] new"}]}}"#, "\n",
            r#"{"type":"user","isCompactSummary":true,"timestamp":"2026-06-27T21:26:00.000Z","message":{"content":"summary"}}"#, "\n",
        );
        let (commit_ts, todos, todos_ts, compact_ts) = claude_overlord_from_tail(tail);
        assert_eq!(compact_ts, Some(1782595560000)); // 21:26 compaction boundary
        assert_eq!(commit_ts, Some(1782595500000)); // 21:25 — the NEWEST commit, not 21:20
        let todos = todos.expect("todos captured");
        assert_eq!(todos[0]["content"], "second"); // newest TodoWrite wins
        assert_eq!(todos_ts, Some(1782595380000)); // 21:23
        // No signals → all None.
        let (c, t, _, _) = claude_overlord_from_tail(r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"text","text":"hi"}]}}"#);
        assert!(c.is_none() && t.is_none());
    }

    #[test]
    fn a_git_commit_that_failed_is_not_a_commit() {
        // The newest `git commit` errored (hook, denied prompt, nothing staged) and an older
        // one succeeded. The fact must name the commit that is actually in the history —
        // otherwise `review_after_commit` sends a tab to review something that never landed.
        let tail = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:20:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_ok","name":"Bash","input":{"command":"git commit -m 'landed'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:20:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_ok","is_error":false,"content":"[main abc1234] landed"}]}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_bad","name":"Bash","input":{"command":"git commit -m 'rejected'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:25:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_bad","is_error":true,"content":"Exit code 1\nnothing to commit, working tree clean"}]}}"#, "\n",
        );
        let (commit_ts, _, _, _) = claude_overlord_from_tail(tail);
        assert_eq!(commit_ts, Some(1782595200000), "21:20 landed; 21:25 errored");

        // A failure with no earlier success leaves the fact absent rather than guessing.
        let only_failed = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_bad","name":"Bash","input":{"command":"git commit -m 'rejected'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:25:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_bad","is_error":true,"content":"pre-commit hook declined"}]}}"#, "\n",
        );
        assert!(claude_overlord_from_tail(only_failed).0.is_none());

        // An unrelated failing tool must not suppress a good commit.
        let other_failed = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:20:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_ok","name":"Bash","input":{"command":"git commit -m 'landed'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:20:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_ok","content":"[main abc1234] landed"}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:26:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_grep","is_error":true,"content":"No matches found"}]}}"#, "\n",
        );
        assert_eq!(claude_overlord_from_tail(other_failed).0, Some(1782595200000));
    }

    #[test]
    fn a_commit_still_awaiting_its_result_is_not_a_commit_yet() {
        // The window between the tool_use line and its tool_result is where the old fact was
        // most dangerous: the engine latches a `commit` edge from it and then never withdraws
        // it (a classifier denial or a hook refusal involves no human keystroke), so the
        // correction arrives after the directive has been typed. Until the verdict exists the
        // scan walks past it to the last commit that demonstrably landed.
        let pending_over_landed = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:20:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_ok","name":"Bash","input":{"command":"git commit -m 'landed'"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:20:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_ok","content":"[main abc1234] landed"}]}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_inflight","name":"Bash","input":{"command":"git commit -m 'in flight'"}}]}}"#, "\n",
        );
        assert_eq!(
            claude_overlord_from_tail(pending_over_landed).0,
            Some(1782595200000),
            "21:20 landed; 21:25 has no verdict yet"
        );

        // A subagent progress frame carries the same tool_use_id and comes BEFORE the result,
        // so the lookup must keep walking rather than stop at the first occurrence.
        let progress_first = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_p","name":"Bash","input":{"command":"git commit -m 'x'"}}]}}"#, "\n",
            r#"{"type":"progress","tool_use_id":"toolu_p","timestamp":"2026-06-27T21:25:02.000Z"}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:25:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_p","content":"[main deadbee] x"}]}}"#, "\n",
        );
        assert_eq!(claude_overlord_from_tail(progress_first).0, Some(1782595500000));
    }

    #[test]
    fn a_commit_inside_a_failing_compound_command_still_counts() {
        // `is_error` is the exit status of the whole shell command. `git commit && git push`
        // with a rejected push errors over a commit that IS in the history — git naming the
        // new sha is what separates that from a commit that never ran.
        let pushed_and_rejected = concat!(
            r#"{"type":"assistant","timestamp":"2026-06-27T21:25:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_c","name":"Bash","input":{"command":"git commit --amend -F msg && git push --force-with-lease"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-06-27T21:25:05.000Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_c","is_error":true,"content":"Exit code 1\n[main b6a1e08] Prefer local OpenAPI spec\n 2 files changed, 32 insertions(+)\n ! [rejected] main -> main (fetch first)"}]}}"#, "\n",
        );
        assert_eq!(claude_overlord_from_tail(pushed_and_rejected).0, Some(1782595500000));

        // The rejection line alone is not a commit: it neither opens the line nor names a sha.
        assert!(!names_a_new_commit(" ! [rejected]        main -> main (fetch first)"));
        assert!(!names_a_new_commit("nothing to commit, working tree clean"));
        assert!(names_a_new_commit("[main (root-commit) 1a2b3c4d] first"));
    }

    #[test]
    fn tail_facts_cache_serves_hits_and_refreshes_on_append() {
        // The cache key is (mtime, len): an unchanged file must serve the cached parse, an
        // append (len changes even within mtime granularity) must re-parse. Uses the real
        // claude parser so the test also pins the facts themselves.
        let dir = std::env::temp_dir().join("aiterm-tail-facts-test");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("facts-test-session.jsonl");
        let turn = |ts: &str| {
            format!(
                "{}\n",
                json!({
                    "type": "assistant",
                    "timestamp": ts,
                    "effort": "high",
                    "message": {
                        "model": "claude-opus-4-8",
                        "content": [{ "type": "text", "text": "hi" }],
                        "usage": { "input_tokens": 10, "cache_read_input_tokens": 5 }
                    }
                })
            )
        };
        std::fs::write(&path, turn("2026-06-27T21:25:57.904Z")).expect("write");

        let first = tail_facts(&path, claude_tail_facts);
        assert_eq!(first.last_turn_ts, Some(1782595557904));
        let meta = first.meta.as_ref().expect("meta parsed");
        assert_eq!(meta.model_id.as_deref(), Some("claude-opus-4-8"));
        assert_eq!(meta.context_tokens, 15);
        assert_eq!(meta.effort.as_deref(), Some("high"));

        // Unchanged file → same facts (cache hit or not, the answer must be identical).
        assert_eq!(tail_facts(&path, claude_tail_facts).last_turn_ts, Some(1782595557904));

        // Append a newer turn → facts must advance (len changed, so the gate re-reads).
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str(&turn("2026-06-27T21:30:00.000Z"));
        std::fs::write(&path, body).expect("append");
        assert_eq!(tail_facts(&path, claude_tail_facts).last_turn_ts, Some(1782595800000));

        // A vanished file yields empty facts, not stale ones.
        std::fs::remove_file(&path).unwrap();
        let gone = tail_facts(&path, claude_tail_facts);
        assert!(gone.last_turn_ts.is_none() && gone.meta.is_none());
    }

    #[test]
    fn the_last_turn_is_found_behind_more_than_the_first_window_of_scaffolding() {
        // Seen on real sessions: a resume appended 251 KB of attachment rows after the last
        // reply, and Claude Code 2.1.300+ stores each request's system prompt and tools (rows up
        // to 178 KB). The first 256 KB then holds no reply, and the chat list lost the model,
        // the context gauge and the last-turn time.
        let dir = std::env::temp_dir().join("aiterm-tail-facts-test");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("facts-behind-scaffolding.jsonl");
        let mut body = format!(
            "{}\n",
            json!({
                "type": "assistant",
                "timestamp": "2026-10-28T10:00:00.000Z",
                "message": {
                    "model": "claude-sonnet-5-5",
                    "content": [{ "type": "text", "text": "done" }],
                    "usage": { "input_tokens": 1000, "cache_read_input_tokens": 500 }
                }
            })
        );
        let pad = "x".repeat(100 * 1024);
        for _ in 0..3 {
            body.push_str(&format!("{}\n", json!({ "type": "api-request-shape", "shape": { "system": pad } })));
            body.push_str(&format!("{}\n", json!({ "type": "attachment", "attachment": { "type": "deferred_tools_delta", "text": pad } })));
        }
        assert!(body.len() as u64 > 2 * FACTS_TAIL_BYTES);
        std::fs::write(&path, body).expect("write");

        let facts = tail_facts(&path, claude_tail_facts);
        assert_eq!(facts.last_turn_ts, Some(1793181600000));
        let meta = facts.meta.expect("meta found behind the scaffolding");
        assert_eq!(meta.model_id.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(meta.context_tokens, 1500);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rfc3339_parses_to_known_epoch_ms() {
        // 2026-06-27T21:25:57.904Z — verified against the unix epoch.
        assert_eq!(rfc3339_to_ms("2026-06-27T21:25:57.904Z"), 1782595557904);
        // Epoch itself.
        assert_eq!(rfc3339_to_ms("1970-01-01T00:00:00.000Z"), 0);
        // No fraction.
        assert_eq!(rfc3339_to_ms("2000-01-01T00:00:00Z"), 946684800000);
        // Garbage → 0, never panics.
        assert_eq!(rfc3339_to_ms("not-a-date"), 0);
    }

    #[test]
    fn a_reported_window_holds_only_for_the_model_it_was_reported_for() {
        record_claude_window("rw-session", "claude-sonnet-5-5", 1_000_000);
        assert_eq!(reported_window("rw-session", "claude-sonnet-5-5"), Some(1_000_000));
        // After a `/model` switch the transcript names another model: the old window says nothing.
        assert_eq!(reported_window("rw-session", "claude-opus-4-7"), None);
        assert_eq!(reported_window("other-session", "claude-sonnet-5-5"), None);
        // A session started on a (still accepted) `[1m]` id reports it with the marker.
        record_claude_window("rw-session-1m", "claude-opus-4-8[1m]", 1_000_000);
        assert_eq!(reported_window("rw-session-1m", "claude-opus-4-8"), Some(1_000_000));
        // Nothing usable is never recorded.
        record_claude_window("rw-empty", "claude-sonnet-5-5", 0);
        assert_eq!(reported_window("rw-empty", "claude-sonnet-5-5"), None);
    }

    #[test]
    fn the_mods_context_says_where_claude_compacts() {
        let compaction = |sid: &str| REPORTED_COMPACTION.get().and_then(|m| m.lock().ok()?.get(sid).copied());
        // A session start: no usage yet, only the settings.
        record_mod_context("cw-a", &serde_json::json!({ "maiterm_context": { "model": "claude-sonnet-5-5", "compact_window": "auto" } }));
        assert_eq!(compaction("cw-a"), Some(Compaction::ClaudeDefault));
        assert_eq!(reported_window("cw-a", "claude-sonnet-5-5"), None);
        // A turn end: the window and a configured size.
        record_mod_context(
            "cw-a",
            &serde_json::json!({ "maiterm_context": { "model": "claude-sonnet-5-5", "window": 1_000_000, "compact_window": 1_000_000 } }),
        );
        assert_eq!(compaction("cw-a"), Some(Compaction::Tokens(1_000_000)));
        assert_eq!(reported_window("cw-a", "claude-sonnet-5-5"), Some(1_000_000));
        // An older mod sends no compaction: nothing is guessed.
        record_mod_context("cw-b", &serde_json::json!({ "maiterm_context": { "model": "m", "window": 200_000 } }));
        assert_eq!(compaction("cw-b"), None);

        assert_eq!(Compaction::ClaudeDefault.ceiling(1_000_000), 400_000);
        assert_eq!(Compaction::ClaudeDefault.ceiling(200_000), 200_000);
        assert_eq!(Compaction::Tokens(600_000).ceiling(1_000_000), 600_000);
        assert_eq!(Compaction::Tokens(2_000_000).ceiling(1_000_000), 1_000_000);
    }

    #[test]
    fn parses_assistant_text_and_tool_marker_skips_thinking() {
        let line = json!({
            "type": "assistant",
            "uuid": "u1",
            "timestamp": "2026-06-27T21:25:57.904Z",
            "message": { "role": "assistant", "content": [
                { "type": "thinking", "thinking": "secret" },
                { "type": "text", "text": "Here is **markdown**." },
                { "type": "tool_use", "name": "Bash", "input": { "command": "rm -f /tmp/x" } }
            ]}
        });
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 2); // thinking skipped
        assert_eq!(out[0]["role"], "agent");
        assert_eq!(out[0]["text"], "Here is **markdown**.");
        assert_eq!(out[0]["ts"], 1782595557904i64);
        assert_eq!(out[1]["role"], "tool");
        assert_eq!(out[1]["text"], "Bash(rm -f /tmp/x)");

        // ToolRender::None drops the tool marker entirely.
        let mut out2 = Vec::new();
        push_line_messages(&line, ToolRender::None, &mut out2);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0]["role"], "agent");
    }

    #[test]
    fn compact_boundary_becomes_system_divider_and_summary_is_skipped() {
        // The boundary entry → one `system` turn with a pre→post token delta (top-level fields).
        let boundary = json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "cb1",
            "timestamp": "2026-06-27T21:25:57.904Z", "content": "Conversation compacted",
            "compactMetadata": { "trigger": "manual", "preTokens": 775801, "postTokens": 14384 }
        });
        let mut out = Vec::new();
        push_line_messages(&boundary, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[0]["msg_id"], "cb1");
        assert_eq!(out[0]["text"], "Context compacted · 776k → 14k");
        assert_eq!(out[0]["ts"], 1782595557904i64);

        // trigger:"auto" swaps the label prefix and M-formats large counts.
        let auto = json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "cb2",
            "timestamp": "2026-06-27T21:25:57Z",
            "compactMetadata": { "trigger": "auto", "preTokens": 1_250_000u64, "postTokens": 20000 }
        });
        let mut out2 = Vec::new();
        push_line_messages(&auto, ToolRender::Marker, &mut out2);
        assert_eq!(out2[0]["text"], "Auto-compacted · 1.2M → 20k");

        // The injected compaction summary (isCompactSummary) is NOT surfaced as a user turn.
        let summary = json!({
            "type": "user", "uuid": "cs1", "timestamp": "2026-06-27T21:25:58Z",
            "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
            "message": { "role": "user", "content": "This session is being continued..." }
        });
        let mut out3 = Vec::new();
        push_line_messages(&summary, ToolRender::Marker, &mut out3);
        assert!(out3.is_empty());

        // A non-compaction system entry is still ignored.
        let other = json!({ "type": "system", "subtype": "other", "uuid": "s9",
            "timestamp": "2026-06-27T21:25:58Z" });
        let mut out4 = Vec::new();
        push_line_messages(&other, ToolRender::Marker, &mut out4);
        assert!(out4.is_empty());
    }

    #[test]
    fn real_turn_ts_counts_activity_but_ignores_resume_scaffolding() {
        let ts = 1782595557904i64; // 2026-06-27T21:25:57.904Z
        let at = "2026-06-27T21:25:57.904Z";

        // Real activity → the entry's timestamp.
        let asst = json!({ "type": "assistant", "timestamp": at,
            "message": { "role": "assistant", "content": [ { "type": "text", "text": "hi" } ] } });
        assert_eq!(real_turn_ts(&asst), Some(ts));
        let tool = json!({ "type": "assistant", "timestamp": at,
            "message": { "role": "assistant", "content": [ { "type": "tool_use", "name": "Bash" } ] } });
        assert_eq!(real_turn_ts(&tool), Some(ts));
        let human = json!({ "type": "user", "timestamp": at,
            "message": { "role": "user", "content": "please fix it" } });
        assert_eq!(real_turn_ts(&human), Some(ts));

        // Resume/replay scaffolding and non-turns → None (must NOT advance recency on restart).
        for scaffold in [
            json!({ "type": "mode", "timestamp": at }),
            json!({ "type": "last-prompt", "timestamp": at }),
            json!({ "type": "permission-mode", "timestamp": at }),
            json!({ "type": "attachment", "timestamp": at }),
            json!({ "type": "system", "subtype": "compact_boundary", "timestamp": at }),
            // tool_result (list content), injected reminder, and the compaction summary blob:
            json!({ "type": "user", "timestamp": at,
                "message": { "role": "user", "content": [ { "type": "tool_result", "content": "x" } ] } }),
            json!({ "type": "user", "timestamp": at,
                "message": { "role": "user", "content": "<system-reminder>init</system-reminder>" } }),
            json!({ "type": "user", "timestamp": at, "isCompactSummary": true,
                "message": { "role": "user", "content": "This session is being continued..." } }),
        ] {
            assert_eq!(real_turn_ts(&scaffold), None, "should ignore: {scaffold}");
        }

        // A real turn with a missing/garbage timestamp yields None so the scan falls back to an
        // older turn (and ultimately scrollback) rather than emitting a 0 age.
        let no_ts = json!({ "type": "assistant",
            "message": { "role": "assistant", "content": [ { "type": "text", "text": "hi" } ] } });
        assert_eq!(real_turn_ts(&no_ts), None);
    }

    #[test]
    fn image_attachment_user_turn_surfaced_with_caption_only() {
        let ts = 1782595557904i64;
        let at = "2026-06-27T21:25:57.904Z";

        // Caption + one image block → one user turn carrying only the caption (no bytes echoed).
        let with_caption = json!({ "type": "user", "uuid": "iu1", "timestamp": at,
            "message": { "role": "user", "content": [
                { "type": "text", "text": "look at this" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } } ] } });
        let mut out = Vec::new();
        push_line_messages(&with_caption, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[0]["text"], "look at this");
        assert_eq!(out[0]["msg_id"], "iu1");
        assert_eq!(out[0]["ts"], ts);

        // Images with NO caption → still surfaced with empty text so the phone can reconcile.
        let no_caption = json!({ "type": "user", "uuid": "iu2", "timestamp": at,
            "message": { "role": "user", "content": [
                { "type": "image", "source": { "media_type": "image/jpeg" } } ] } });
        let mut out2 = Vec::new();
        push_line_messages(&no_caption, ToolRender::Marker, &mut out2);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0]["text"], "");

        // Leading [Image #N] chips Claude Code may inject are stripped → echo == caption.
        let chipped = json!({ "type": "user", "uuid": "iu3", "timestamp": at,
            "message": { "role": "user", "content": [
                { "type": "text", "text": "[Image #1] [Image #2] my caption" },
                { "type": "image", "source": {} } ] } });
        let mut out3 = Vec::new();
        push_line_messages(&chipped, ToolRender::Marker, &mut out3);
        assert_eq!(out3[0]["text"], "my caption");

        // A tool_result that CONTAINS an image is still skipped (not a human turn).
        let tool_img = json!({ "type": "user", "uuid": "iu4", "timestamp": at,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "content": [ { "type": "image", "source": {} } ] } ] } });
        let mut out4 = Vec::new();
        push_line_messages(&tool_img, ToolRender::Marker, &mut out4);
        assert!(out4.is_empty());

        // Literal-path inject: CC did NOT convert the maiLink screenshot to a native chip, so the
        // turn is a plain string `<temp-path> <caption>`. The raw path must be stripped so the
        // persisted echo == caption (else a duplicate raw-path bubble on thread re-open).
        let literal = json!({ "type": "user", "uuid": "iu5", "timestamp": at,
            "message": { "role": "user",
                "content": "/var/folders/xy/T/maiterm-mailink-9f2c.png what is this error" } });
        let mut out5 = Vec::new();
        push_line_messages(&literal, ToolRender::Marker, &mut out5);
        assert_eq!(out5.len(), 1);
        assert_eq!(out5[0]["text"], "what is this error");

        // Multiple images → multiple leading temp paths, all stripped down to the caption.
        let multi = json!({ "type": "user", "uuid": "iu6", "timestamp": at,
            "message": { "role": "user", "content":
                "/tmp/maiterm-mailink-a.png /tmp/maiterm-mailink-b.jpg compare these" } });
        let mut out6 = Vec::new();
        push_line_messages(&multi, ToolRender::Marker, &mut out6);
        assert_eq!(out6[0]["text"], "compare these");

        // An ordinary message that merely mentions a path mid-sentence is untouched.
        let ordinary = json!({ "type": "user", "uuid": "iu7", "timestamp": at,
            "message": { "role": "user", "content": "check /var/log/app.png for the crash" } });
        let mut out7 = Vec::new();
        push_line_messages(&ordinary, ToolRender::Marker, &mut out7);
        assert_eq!(out7[0]["text"], "check /var/log/app.png for the crash");
        assert!(out7[0].get("attachments").is_none());
        assert!(out6[0]["attachments"] == json!([{ "ext": "png" }, { "ext": "jpg" }]), "typed images listed, unnamed");

        // v0.36: an upload with no caption is still a turn, naming what it was.
        let u = "0f8c2a51-3b7e-4c1d-9a6f-2e4b8d7c1a90";
        let media = json!({ "type": "user", "uuid": "iu8", "timestamp": at,
            "message": { "role": "user", "content": format!("/tmp/maiterm-mailink-{u}-Take_3.MOV /tmp/maiterm-mailink-{u}.m4a") } });
        let mut out8 = Vec::new();
        push_line_messages(&media, ToolRender::Marker, &mut out8);
        assert_eq!(out8.len(), 1, "{out8:?}");
        assert_eq!(out8[0]["text"], "");
        assert_eq!(out8[0]["attachments"], json!([{ "ext": "mov", "name": "Take_3.mov" }, { "ext": "m4a" }]));

        // Windows stages under %TEMP%, a drive path; a text attachment strips like an image.
        assert_eq!(
            strip_leading_image_refs(r"C:\Users\d\AppData\Local\Temp\maiterm-mailink-a.png C:/T/maiterm-mailink-b.log why"),
            "why"
        );
        assert_eq!(strip_leading_image_refs(r"C:\notes\plan.md says so"), r"C:\notes\plan.md says so");
        assert_eq!(strip_leading_image_refs("C: maiterm-mailink-x"), "C: maiterm-mailink-x");
    }

    #[test]
    fn ask_user_question_chip_carries_the_first_question() {
        let line = json!({
            "type": "assistant", "uuid": "q1", "timestamp": "2026-07-02T19:40:18.530Z",
            "message": { "role": "assistant", "content": [ { "type": "tool_use",
                "name": "AskUserQuestion", "input": { "questions": [
                    { "question": "Which migration strategy?", "header": "Approach",
                      "multiSelect": false, "options": [ { "label": "Big bang" } ] } ] } } ] }
        });
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "tool");
        assert_eq!(out[0]["text"], "AskUserQuestion(Which migration strategy?)");
    }

    #[test]
    fn subagent_spawn_chip_carries_description_not_bare_name() {
        // A Task/Agent spawn has no command/path key; its label is the `description`. Before the
        // fix a fan-out rendered as identical bare `Agent` chips (repeated noise on the phone).
        let line = json!({
            "type": "assistant", "uuid": "a1", "timestamp": "2026-07-02T19:40:18.530Z",
            "message": { "role": "assistant", "content": [ { "type": "tool_use",
                "name": "Agent", "input": {
                    "description": "Investigate the parser",
                    "subagent_type": "general-purpose",
                    "prompt": "Read the whole parser module and report every panic path." } } ] }
        });
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["text"], "Agent(Investigate the parser)");

        // Falls back to the full prompt when no description is present.
        let no_desc = json!({ "name": "Task", "input": { "prompt": "Do the thing." } });
        assert_eq!(tool_label(&no_desc), "Task(Do the thing.)");
    }

    #[test]
    fn codex_message_lines_parse_and_scaffolding_skipped() {
        let at = "2026-06-16T03:45:02.460Z";
        let ts = rfc3339_to_ms(at);

        // Assistant output_text → role "agent" (shape verbatim from a real rollout).
        let agent = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "message", "role": "assistant",
            "content": [ { "type": "output_text", "text": "Hi. What would you like to work on?" } ],
            "phase": "final_answer" } });
        // Genuine user input_text → role "user".
        let user = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "message", "role": "user",
            "content": [ { "type": "input_text", "text": "hi" } ] } });
        // Codex scaffolding rides <tagged> user messages → skipped.
        let scaffold = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "message", "role": "user",
            "content": [ { "type": "input_text", "text": "<user_instructions>…</user_instructions>" } ] } });
        // Reasoning and event_msg mirrors are skipped (event_msg would duplicate response_item).
        let reasoning = json!({ "timestamp": at, "type": "response_item",
            "payload": { "type": "reasoning", "summary": [] } });
        let event_dup = json!({ "timestamp": at, "type": "event_msg", "payload": {
            "type": "agent_message", "message": "Hi. What would you like to work on?" } });

        let mut out = Vec::new();
        for (i, line) in [agent, user, scaffold, reasoning, event_dup].iter().enumerate() {
            push_codex_line_messages(i as u64, line, ToolRender::Marker, &mut out);
        }
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["role"], "agent");
        assert_eq!(out[0]["text"], "Hi. What would you like to work on?");
        assert_eq!(out[0]["msg_id"], "cx0:0");
        assert_eq!(out[0]["ts"], ts);
        assert_eq!(out[1]["role"], "user");
        assert_eq!(out[1]["text"], "hi");
        assert_eq!(out[1]["msg_id"], "cx1:0");
    }

    /// The Codex tail read keys msg_ids on each line's GLOBAL byte offset. The property that makes
    /// that safe: a given line's offset is identical no matter how far back the tail window starts,
    /// AND a window that begins mid-line drops that partial fragment. Without both, a growing
    /// rollout would re-id the same turn between reads → duplicate streamed frames.
    #[test]
    fn read_tail_bytes_yields_stable_global_offsets_and_skips_partial_line() {
        use std::io::Write;
        // Three newline-terminated "lines" of known lengths.
        let l0 = b"line-zero\n"; // 10 bytes, offset 0
        let l1 = b"line-one!!\n"; // 11 bytes, offset 10
        let l2 = b"line-two-xy\n"; // 12 bytes, offset 21
        let mut file = std::env::temp_dir();
        file.push(format!("maiterm-codex-offset-{}.jsonl", std::process::id()));
        {
            let mut f = std::fs::File::create(&file).unwrap();
            f.write_all(l0).unwrap();
            f.write_all(l1).unwrap();
            f.write_all(l2).unwrap();
        }
        let total = (l0.len() + l1.len() + l2.len()) as u64;

        // Compute the global offset of every COMPLETE line in a tail window of `max` bytes.
        let offsets = |max: u64| -> Vec<u64> {
            let (buf, base) = read_tail_bytes(&file, max).unwrap();
            let mut off = base;
            let mut out = Vec::new();
            for (idx, line) in buf.split_inclusive(|&b| b == b'\n').enumerate() {
                let start = off;
                off += line.len() as u64;
                if idx == 0 && base > 0 {
                    continue; // partial leading fragment — dropped
                }
                out.push(start);
            }
            out
        };

        // Whole file: all three lines at their true offsets.
        assert_eq!(offsets(total), vec![0, 10, 21]);
        // Tail that starts INSIDE line 1 (base = total-20 = 13): the l1 fragment is dropped, and l2
        // still reports its true global offset 21 — byte-identical to the whole-file read.
        assert_eq!(offsets(20), vec![21]);
        // A wider tail that starts inside line 0 keeps l1 and l2 at their real offsets.
        assert_eq!(offsets(total - 5), vec![10, 21]);

        std::fs::remove_file(&file).ok();
    }

    fn cx_item(at: u8, id: &str, mut payload: Value) -> String {
        payload["call_id"] = json!(id);
        json!({"type":"response_item","timestamp":format!("2026-10-30T12:00:{at:02}.000Z"),
            "payload": payload}).to_string()
    }

    #[test]
    fn codex_plan_updates_replace_complete_and_clear_across_resume() {
        let plan = |at, steps: Value| cx_item(at, "plan", json!({
            "type":"function_call", "name":"update_plan",
            "arguments":json!({"plan":steps}).to_string()
        }));
        let path = temp_jsonl("codex-plan");
        let first = plan(1, json!([
            {"step":" Read logs ", "status":"in_progress"},
            {"step":"Fix", "status":"pending"}
        ]));
        std::fs::write(&path, &first).unwrap();
        assert_eq!(tail_facts(&path, codex_tail_facts).todos, Some(json!([
            {"content":"Read logs", "status":"in_progress"},
            {"content":"Fix", "status":"pending"}
        ])));
        let edit = plan(2, json!([{"step":"Fix parser", "status":"completed"}]));
        let resume = json!({"type":"session_meta","payload":{"id":"resumed"}}).to_string();
        let bad = plan(3, json!([{"step":"broken","status":"unknown"}]));
        let tail = format!("{first}\n{edit}\n{resume}\n{bad}\n{{");
        std::fs::write(&path, &tail).unwrap();
        let facts = tail_facts(&path, codex_tail_facts);
        assert_eq!(facts.todos, Some(json!([{"content":"Fix parser","status":"completed"}])));
        assert_eq!(facts.todos_ts, Some(rfc3339_to_ms("2026-10-30T12:00:02.000Z") as u64));
        let clear = plan(4, json!([]));
        std::fs::write(&path, format!("{tail}\n{clear}\n{resume}")).unwrap();
        assert_eq!(tail_facts(&path, codex_tail_facts).todos, Some(json!([])));
        std::fs::remove_file(path).unwrap();
        let example = cx_item(5, "example", json!({"type":"message","content":first}));
        assert_eq!(codex_todos_from_tail(&format!("{example}\n{bad}")), (None, None));
    }

    fn cx_shell(id: &str, cmd: &str) -> String {
        cx_item(1, id, json!({"type":"function_call","name":"exec_command",
            "arguments":json!({"cmd":cmd}).to_string()}))
    }

    #[test]
    fn codex_commit_requires_a_matching_confirmation() {
        let call = cx_shell("a", "git add . && git -C repo commit -m fix && git push");
        let result = |at, id: &str, output: &str| cx_item(at, id,
            json!({"type":"function_call_output","output":output}));
        let landed = result(2, "a", "Process exited with code 1\nOutput:\n[main abc1234] fix\npush failed");
        let ts = rfc3339_to_ms("2026-10-30T12:00:02.000Z") as u64;
        let read = |lines: &[&str]| codex_tail_facts(&lines.join("\n")).last_commit_ts;
        assert_eq!(read(&[&call]), None);
        assert_eq!(read(&[&landed, &call]), None);
        assert_eq!(read(&[&call, &result(2, "b", "[main abc1234] unrelated")]), None);
        for output in ["rejected by user", "nothing to commit", "exit code 0", "[main abc1234"] {
            assert_eq!(read(&[&call, &result(2, "a", output), &landed]), None);
        }
        for cmd in ["echo 'git commit'", "rg 'git commit'", "echo 'git add . && git commit -m demo'", "git commit --dry-run", "git log"] {
            assert_eq!(read(&[&cx_shell("a", cmd), &landed]), None);
        }
        assert_eq!(read(&[&call, &landed, &call, &result(4, "a", "[main abc1234] replay")]), Some(ts));
        let next = cx_shell("b", "git commit -m next");
        assert_eq!(read(&[&call, &landed, &next, &result(3, "b", "denied")]), Some(ts));
        assert_eq!(read(&[&call, &landed, &result(4, "a", "[main abc1234] replay")]), Some(ts));
        assert_eq!(read(&[&call, &landed, &next, &result(5, "b", "[main 987abcd] next"),
            &call, &landed]), Some(ts + 3000));
    }

    #[test]
    fn codex_code_mode_commit_reads_serialized_exec_output() {
        let call = cx_item(1, "a", json!({"type":"custom_tool_call","name":"exec",
            "input":r#"text(await tools.exec_command({cmd: "git commit -m start"}))"#}));
        let output = json!({"exit_code":0,"output":"[main (root-commit) 123abcd] start\n"}).to_string();
        let result = cx_item(2, "a", json!({"type":"custom_tool_call_output",
            "output":[{"type":"input_text","text":output}]}));
        assert_eq!(codex_last_commit_from_tail(&format!("{call}\n{result}")),
            Some(rfc3339_to_ms("2026-10-30T12:00:02.000Z") as u64));
    }

    #[test]
    fn codex_tool_calls_become_markers() {
        let at = "2026-06-16T03:45:02.460Z";
        // function_call: `arguments` is a JSON-ENCODED STRING; `cmd` is codex's exec key.
        let exec = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "function_call", "name": "exec_command",
            "arguments": "{\"cmd\":\"pwd\",\"workdir\":\"/tmp\"}", "call_id": "c1" } });
        // Older shell tool shape: `command` as an argv ARRAY.
        let argv = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "function_call", "name": "shell",
            "arguments": "{\"command\":[\"bash\",\"-lc\",\"ls -la\"]}", "call_id": "c2" } });
        // custom_tool_call: `input` is the raw payload (capped to one line).
        let patch = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "custom_tool_call", "status": "completed", "call_id": "c3",
            "name": "apply_patch", "input": "*** Begin Patch\n*** Add File: a.txt\n+hello" } });
        // Tool OUTPUT lines are never surfaced.
        let output = json!({ "timestamp": at, "type": "response_item", "payload": {
            "type": "function_call_output", "call_id": "c1", "output": "…" } });

        let mut out = Vec::new();
        for (i, line) in [exec, argv, patch, output].iter().enumerate() {
            push_codex_line_messages(i as u64, line, ToolRender::Marker, &mut out);
        }
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["role"], "tool");
        assert_eq!(out[0]["text"], "exec_command(pwd)");
        assert_eq!(out[1]["text"], "shell(bash -lc ls -la)");
        assert_eq!(out[2]["text"], "apply_patch(*** Begin Patch *** Add File: a.txt +hello)");

        // ToolRender::None drops tool markers but keeps messages.
        let mut none = Vec::new();
        push_codex_line_messages(
            0,
            &json!({ "timestamp": at, "type": "response_item", "payload": {
                "type": "function_call", "name": "exec_command", "arguments": "{}" } }),
            ToolRender::None,
            &mut none,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn claude_meta_prefers_the_compaction_boundary_and_skips_placeholder_usage() {
        let assistant = |tokens: u64| {
            format!(
                r#"{{"type":"assistant","effort":"high","message":{{"model":"claude-opus-5","usage":{{"input_tokens":1,"cache_read_input_tokens":{tokens},"cache_creation_input_tokens":0}}}}}}"#
            )
        };
        let boundary = r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"auto","preTokens":148146,"postTokens":14372}}"#;

        // Between a compaction and the next assistant turn, the newest `usage` line is the
        // one from BEFORE the compaction. The boundary is the only current reading there.
        let just_compacted = format!("{}\n{}\n", assistant(148_000), boundary);
        let meta = claude_meta_from_tail(&just_compacted).expect("boundary is a reading");
        assert_eq!(meta.context_tokens, 14372, "postTokens wins over the pre-compaction usage");
        assert_eq!(meta.model_id.as_deref(), Some("claude-opus-5"), "model still comes from the older turn");

        // Once the session takes a turn, that turn is newer than the boundary and wins.
        let after_a_turn = format!("{}\n{}\n{}\n", assistant(148_000), boundary, assistant(20_000));
        let meta2 = claude_meta_from_tail(&after_a_turn).expect("usage parses");
        assert_eq!(meta2.context_tokens, 20_001);
        assert_eq!(meta2.effort.as_deref(), Some("high"));

        // A placeholder record (input_tokens 1, no cache) is not a measurement — but it must
        // still be allowed to answer the model question rather than being skipped whole.
        let placeholder = concat!(
            r#"{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":1}}}"#, "\n",
        );
        assert!(claude_meta_from_tail(placeholder).is_none(), "1 token is not a context reading");

        let placeholder_then_real = format!(
            "{}\n{}\n",
            assistant(30_000),
            r#"{"type":"assistant","message":{"model":"claude-opus-5","usage":{"input_tokens":0}}}"#,
        );
        let meta3 = claude_meta_from_tail(&placeholder_then_real).expect("falls back past the placeholder");
        assert_eq!(meta3.context_tokens, 30_001);
    }

    #[test]
    fn a_synthetic_api_error_record_never_supplies_the_model() {
        // Verbatim shape from a real transcript: Claude Code writes an assistant record with
        // all-zero usage and `"model":"<synthetic>"` for `API Error: …` and
        // `No response requested.` It is the newest usage-bearing line until the session
        // takes another turn, which after an API error can be a long time or forever.
        //
        // `context_limit_for` doesn't know `<synthetic>`, so letting it answer the model
        // question swaps a 1M window for 200k: 153,715 tokens reads as 77% instead of 15%,
        // clearing the default checkpoint rule's 55% and compacting a tab at 15%.
        let real = r#"{"type":"assistant","effort":"high","message":{"model":"claude-opus-4-8","usage":{"input_tokens":4,"cache_read_input_tokens":153711,"cache_creation_input_tokens":0}}}"#;
        let synthetic = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","usage":{"input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"content":"API Error: 529 Overloaded."}"#;

        let meta = claude_meta_from_tail(&format!("{real}\n{synthetic}\n")).expect("real turn is found");
        assert_eq!(meta.context_tokens, 153_715);
        assert_eq!(meta.model_id.as_deref(), Some("claude-opus-4-8"), "the synthetic record must not win the model");
        assert_eq!(meta.effort.as_deref(), Some("high"), "effort rides the same line as the model");

        // And it must not win even if it ever carried real usage — the string is not a model.
        let synthetic_with_usage = r#"{"type":"assistant","message":{"model":"<synthetic>","usage":{"input_tokens":9000}}}"#;
        let meta2 = claude_meta_from_tail(synthetic_with_usage).expect("tokens still count");
        assert_eq!(meta2.context_tokens, 9000);
        assert_eq!(meta2.model_id, None, "no model beats a wrong one — the caller then guesses");
    }

    #[test]
    fn codex_compaction_uses_newest_complete_record_even_with_stale_usage() {
        let noise = concat!(
            r#"{"timestamp":"2026-10-31T17:11:00.000Z","type":"event_msg","payload":{"type":"compacted"}}"#, "\n",
            r#"{"type":"compacted","timestamp":"invalid"}"#, "\n",
            r#"{"type":"compacted"}"#, "\n",
            r#"{"timestamp":"2026-10-31T17:12:00.000Z","type":"compacted","payload":"#,
        );
        assert_eq!(codex_tail_facts(noise).last_compact_ts, None);
        let tail = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":90000},"model_context_window":100000}}}"#, "\n",
            r#"{"timestamp":"2026-10-31T17:10:48.109Z","type":"compacted","payload":{"replacement_history":[]}}"#, "\n",
            r#"{"timestamp":"2026-10-31T17:08:31.970Z","type":"compacted","payload":{}}"#, "\n",
        );
        let facts = codex_tail_facts(&format!("{tail}{noise}"));
        assert_eq!(facts.meta.unwrap().context_tokens, 90000);
        assert_eq!(facts.last_compact_ts, Some(rfc3339_to_ms("2026-10-31T17:10:48.109Z") as u64));
    }

    #[test]
    fn codex_meta_parses_token_count_and_turn_context() {
        // Shapes verbatim from a real rollout (trimmed).
        let tail = concat!(
            r#"{"timestamp":"2026-06-16T03:44:50.000Z","type":"turn_context","payload":{"cwd":"/tmp","approval_policy":"on-request","model":"gpt-5.5","summary":"auto"}}"#, "\n",
            r#"{"timestamp":"2026-06-16T03:45:02.517Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":16257,"cached_input_tokens":2432,"output_tokens":14,"reasoning_output_tokens":0,"total_tokens":16271},"last_token_usage":{"input_tokens":16257,"cached_input_tokens":2432,"output_tokens":14,"reasoning_output_tokens":0,"total_tokens":16271},"model_context_window":258400},"rate_limits":{}}}"#, "\n",
        );
        let meta = codex_meta_from_tail(tail).expect("meta parses");
        assert_eq!(meta.model_id.as_deref(), Some("gpt-5.5"));
        assert_eq!(meta.context_tokens, 16271);
        assert_eq!(meta.context_window, Some(258400));

        // Multi-turn: last_token_usage (current context) wins over the cross-turn running sum,
        // which exceeds the window on any long session.
        let multi = r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":494942},"last_token_usage":{"total_tokens":83000},"model_context_window":258400}}}"#;
        let meta_multi = codex_meta_from_tail(multi).expect("parses");
        assert_eq!(meta_multi.context_tokens, 83000);

        // A null info (some builds emit rate-limit-only token_counts) is skipped, older one wins.
        let tail2 = concat!(
            r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":100},"model_context_window":1000}}}"#, "\n",
            r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{}}}"#, "\n",
        );
        let meta2 = codex_meta_from_tail(tail2).expect("falls back past null info");
        assert_eq!(meta2.context_tokens, 100);
        assert_eq!(meta2.context_window, Some(1000));
        assert_eq!(meta2.model_id, None);

        // No usable token_count at all → None (no gauge is better than a wrong gauge).
        assert!(codex_meta_from_tail(r#"{"type":"turn_context","payload":{"model":"gpt-5.5"}}"#).is_none());
    }

    #[test]
    fn claude_meta_reads_effort_and_model_from_last_assistant_turn() {
        // Shapes trimmed from a real ~/.claude transcript: `effort` is top-level, sibling of
        // `message`; the usage block is inside `message`.
        let with_effort = concat!(
            r#"{"type":"user","message":{"role":"user","content":"hi"}}"#, "\n",
            r#"{"type":"assistant","effort":"xhigh","message":{"role":"assistant","model":"claude-opus-4-8","usage":{"input_tokens":1000,"cache_read_input_tokens":200,"cache_creation_input_tokens":50}}}"#, "\n",
        );
        let meta = claude_meta_from_tail(with_effort).expect("parses");
        assert_eq!(meta.model_id.as_deref(), Some("claude-opus-4-8"));
        assert_eq!(meta.context_tokens, 1250);
        assert_eq!(meta.effort.as_deref(), Some("xhigh"));
        assert_eq!(meta.context_window, None); // Claude derives the window from the model id

        // Older transcript / effort-less model: the field is simply absent → None (not an error).
        let no_effort = r#"{"type":"assistant","message":{"role":"assistant","model":"claude-opus-4-8","usage":{"input_tokens":500}}}"#;
        let meta2 = claude_meta_from_tail(no_effort).expect("parses");
        assert_eq!(meta2.effort, None);
        assert_eq!(meta2.context_tokens, 500);

        // Newest assistant turn wins: a later high overrides an earlier medium.
        let two_turns = concat!(
            r#"{"type":"assistant","effort":"medium","message":{"role":"assistant","model":"claude-opus-4-8","usage":{"input_tokens":100}}}"#, "\n",
            r#"{"type":"assistant","effort":"high","message":{"role":"assistant","model":"claude-opus-4-8","usage":{"input_tokens":900}}}"#, "\n",
        );
        assert_eq!(claude_meta_from_tail(two_turns).unwrap().effort.as_deref(), Some("high"));
    }

    #[test]
    fn codex_real_turn_ts_counts_content_not_scaffolding() {
        let at = "2026-06-16T03:45:02.460Z";
        let ts = rfc3339_to_ms(at);
        let real = [
            json!({ "timestamp": at, "type": "response_item", "payload": { "type": "message",
                "role": "assistant", "content": [ { "type": "output_text", "text": "done" } ] } }),
            json!({ "timestamp": at, "type": "response_item", "payload": {
                "type": "function_call", "name": "exec_command", "arguments": "{}" } }),
            json!({ "timestamp": at, "type": "response_item", "payload": { "type": "message",
                "role": "user", "content": [ { "type": "input_text", "text": "do it" } ] } }),
        ];
        for v in &real {
            assert_eq!(codex_real_turn_ts(v), Some(ts), "should count: {v}");
        }
        let not_real = [
            json!({ "timestamp": at, "type": "response_item", "payload": { "type": "message",
                "role": "user", "content": [ { "type": "input_text", "text": "<environment_context>…" } ] } }),
            json!({ "timestamp": at, "type": "response_item", "payload": { "type": "reasoning" } }),
            json!({ "timestamp": at, "type": "event_msg", "payload": { "type": "agent_message", "message": "x" } }),
            json!({ "timestamp": at, "type": "turn_context", "payload": {} }),
            json!({ "type": "response_item", "payload": { "type": "message", "role": "assistant",
                "content": [ { "type": "output_text", "text": "no ts" } ] } }),
        ];
        for v in &not_real {
            assert_eq!(codex_real_turn_ts(v), None, "should ignore: {v}");
        }
    }

    /// Machine-conditional smoke: when a local Codex sessions directory exists, the newest sizeable
    /// rollout must parse into at least one turn and a usable meta. Skips silently elsewhere
    /// (same pattern as the openssl DER cross-check above).
    #[test]
    fn codex_real_rollout_smoke() {
        let Some(root) = crate::claude_code::codex::local_home().map(|h| h.join("sessions")) else {
            return;
        };
        if !root.is_dir() {
            eprintln!("[codex smoke] no local Codex sessions — skipped");
            return;
        }
        // Newest-first walk; pick the first rollout that recorded a real turn. Size alone is no
        // evidence of one: a Codex started and quit untouched writes a lone `session_meta` line
        // whose instructions alone run past 20KB. A usage-carrying `token_count` means the
        // model answered, which is also what the meta assertions below read.
        let has_turn = |p: &std::path::Path| {
            std::fs::read_to_string(p)
                .map(|s| s.contains(r#""type":"token_count","info":{"#))
                .unwrap_or(false)
        };
        let mut picked: Option<(String, PathBuf)> = None;
        'walk: for y in subdirs_desc(&root) {
            for m in subdirs_desc(&y) {
                for d in subdirs_desc(&m) {
                    let Ok(entries) = std::fs::read_dir(&d) else { continue };
                    for e in entries.flatten() {
                        let p = e.path();
                        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        if name.starts_with("rollout-") && name.ends_with(".jsonl") && has_turn(&p) {
                            // session id = the last 36 chars before ".jsonl" (uuid).
                            let stem = name.trim_end_matches(".jsonl");
                            if stem.len() > 36 {
                                picked = Some((stem[stem.len() - 36..].to_string(), p));
                                break 'walk;
                            }
                        }
                    }
                }
            }
        }
        let Some((sid, path)) = picked else {
            eprintln!("[codex smoke] no rollout with a turn in it — skipped");
            return;
        };
        let located = locate_codex_jsonl(&sid).expect("locates by session id");
        assert_eq!(located, path, "locator must resolve the same file");
        let turns = codex_turns_for_session(&sid, 40, ToolRender::Marker).expect("parses");
        assert!(!turns.is_empty(), "a rollout the model answered distills to at least one turn");
        let meta = codex_session_meta(&sid).expect("meta parses");
        assert!(meta.context_tokens > 0);
        assert!(codex_session_last_turn_ts(&sid).is_some());
        eprintln!(
            "[codex smoke] {} → {} turns, model={:?}, ctx={}/{:?}",
            path.display(),
            turns.len(),
            meta.model_id,
            meta.context_tokens,
            meta.context_window
        );
    }

    #[test]
    fn user_string_kept_but_tool_result_and_noise_skipped() {
        let real = json!({ "type": "user", "uuid": "u2", "timestamp": "2026-06-27T21:25:58Z",
            "message": { "role": "user", "content": "Please fix the bug." } });
        let toolres = json!({ "type": "user", "uuid": "u3", "timestamp": "2026-06-27T21:25:59Z",
            "message": { "role": "user", "content": [ { "type": "tool_result", "content": "output" } ] } });
        let noise = json!({ "type": "user", "uuid": "u4", "timestamp": "2026-06-27T21:26:00Z",
            "message": { "role": "user", "content": "<system-reminder>hi</system-reminder>" } });
        // Bridge/mesh openers carry no sender or body — still pure scaffolding, still dropped.
        let opener = json!({ "type": "user", "uuid": "u5", "timestamp": "2026-06-27T21:26:01Z",
            "message": { "role": "user",
                "content": "⟦AGENT-BRIDGE⟧ You are now bridged to \"peer\" — a peer AI agent." } });
        let complete = json!({ "type": "user", "uuid": "u6", "timestamp": "2026-06-27T21:26:02Z",
            "message": { "role": "user",
                "content": "⟦TOPIC COMPLETE⟧ The topic \"api\" has been marked complete." } });
        let mut out = Vec::new();
        push_line_messages(&real, ToolRender::Marker, &mut out);
        push_line_messages(&toolres, ToolRender::Marker, &mut out);
        push_line_messages(&noise, ToolRender::Marker, &mut out);
        push_line_messages(&opener, ToolRender::Marker, &mut out);
        push_line_messages(&complete, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[0]["text"], "Please fix the bug.");
    }

    #[test]
    fn the_queue_replay_drains_on_remove_even_though_the_op_carries_no_text() {
        let enq = |text: &str, ts: &str| {
            json!({ "type": "queue-operation", "operation": "enqueue", "content": text, "timestamp": ts })
        };
        let op = |kind: &str| json!({ "type": "queue-operation", "operation": kind, "timestamp": "2026-07-26T15:00:09.000Z" });
        let drained = |prompt: &str| {
            json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": prompt,
                "origin": { "kind": "human" } } })
        };

        // `remove` is a bare record — no `content`. Matching it against its own (absent) text
        // silently drained nothing, so consumed messages stayed listed as pending forever.
        let lines = vec![
            enq("first", "2026-07-26T15:00:00.000Z"),
            enq("second", "2026-07-26T15:00:01.000Z"),
            op("remove"),
            drained("first"),
        ];
        let q = replay_queue(&lines);
        assert_eq!(q.len(), 1, "the consumed message must leave the queue");
        assert_eq!(q[0].0, "second");

        // The attachment names WHICH entry drained, so an out-of-order drain is exact rather
        // than positional.
        let lines = vec![
            enq("first", "2026-07-26T15:00:00.000Z"),
            enq("second", "2026-07-26T15:00:01.000Z"),
            op("remove"),
            drained("second"),
        ];
        assert_eq!(replay_queue(&lines)[0].0, "first");

        // An image send's attachment carries `[Image #N]` chips the enqueued caption never had.
        let lines = vec![
            enq("look at this", "2026-07-26T15:00:00.000Z"),
            op("remove"),
            drained("[Image #1]look at this"),
        ];
        assert!(replay_queue(&lines).is_empty(), "an image caption must still match its entry");

        // `dequeue` identifies nothing, so it drains the head — it is an ordinary turn-boundary
        // drain, NOT the arrow-up recall it was once read as.
        let lines = vec![
            enq("first", "2026-07-26T15:00:00.000Z"),
            enq("second", "2026-07-26T15:00:01.000Z"),
            op("dequeue"),
        ];
        assert_eq!(replay_queue(&lines)[0].0, "second");

        let lines = vec![enq("first", "2026-07-26T15:00:00.000Z"), op("popAll")];
        assert!(replay_queue(&lines).is_empty());
    }

    /// One `goal_status` transcript line. Shapes are verbatim from live sessions (2.1.177–2.1.220).
    fn goal_line(ts: &str, att: Value) -> String {
        let mut a = json!({ "type": "goal_status" });
        a.as_object_mut().unwrap().extend(att.as_object().unwrap().clone());
        json!({ "type": "attachment", "uuid": ts, "timestamp": ts, "attachment": a }).to_string()
    }

    #[test]
    fn a_goal_is_live_until_a_verdict_ends_it_and_sentinel_alone_cannot_say_which() {
        let cond = "ship the feature";
        let set = goal_line("2026-07-28T10:00:00.000Z", json!({ "met": false, "sentinel": true, "condition": cond }));
        let blocked = goal_line(
            "2026-07-28T10:20:00.000Z",
            json!({ "met": false, "condition": cond, "reason": "Tests still failing." }),
        );

        // Set, not yet evaluated: live, and honest that no judge has run.
        let g = read_goal(&set, 0).unwrap();
        assert_eq!((g.state, g.attempts), ("active", 0));
        assert_eq!(g.condition, cond);
        assert!(g.reason.is_none() && g.last_checked_at.is_none());

        // Blocked is NOT terminal — the judge turned the agent around, so the goal is still on.
        // The verdict prose is the whole point of the feature.
        let g = read_goal(&format!("{set}\n{blocked}"), 0).unwrap();
        assert_eq!((g.state, g.attempts), ("active", 1));
        assert_eq!(g.reason.as_deref(), Some("Tests still failing."));
        // Blocked evaluations carry no metrics at all — not a version quirk, they're never emitted.
        assert!(g.duration_ms.is_none() && g.tokens.is_none());

        // met:true ends it, and carries the cost figures.
        let done = goal_line(
            "2026-07-28T10:40:00.000Z",
            json!({ "met": true, "condition": cond, "reason": "Shipped.", "iterations": 2,
                "durationMs": 2400000, "tokens": 198573 }),
        );
        let g = read_goal(&format!("{set}\n{blocked}\n{done}"), 0).unwrap();
        assert_eq!((g.state, g.attempts), ("met", 2));
        assert_eq!((g.duration_ms, g.tokens), (Some(2400000), Some(198573)));

        // A judge ruling it impossible is terminal too, and must not read as "still working".
        let imp = goal_line(
            "2026-07-28T10:40:00.000Z",
            json!({ "met": false, "failed": true, "condition": cond, "reason": "Needs prod access." }),
        );
        assert_eq!(read_goal(&format!("{set}\n{imp}"), 0).unwrap().state, "failed");

        // THE TRAP: a manual clear is `sentinel:true` too, and means the opposite of the set
        // record. Keying on `sentinel` alone would show a goal as freshly set at the moment it
        // was removed.
        let cleared = goal_line("2026-07-28T10:41:00.000Z", json!({ "met": true, "sentinel": true, "condition": cond }));
        assert_eq!(read_goal(&format!("{set}\n{cleared}"), 0).unwrap().state, "cleared");

        // No goal_status records at all → no goal.
        assert!(read_goal("{\"type\":\"assistant\"}", 0).is_none());
    }

    #[test]
    fn a_finished_goal_is_reported_until_the_conversation_moves_past_it() {
        let cond = "ship it";
        let set = goal_line("2026-07-28T10:00:00.000Z", json!({ "met": false, "sentinel": true, "condition": cond }));
        let done_ms = rfc3339_to_ms("2026-07-28T10:40:00.000Z") as u64;
        let done = goal_line("2026-07-28T10:40:00.000Z", json!({ "met": true, "condition": cond, "reason": "Done." }));
        let tail = format!("{set}\n{done}");

        // No clear record follows a met evaluation, so without this the completion and "there was
        // never a goal" are the same absence — the phone would watch the goal silently vanish.
        assert_eq!(read_goal(&tail, done_ms - 1).unwrap().state, "met");
        // Once the operator says something else, the completion is old news.
        assert!(read_goal(&tail, done_ms + 1).is_none());
        // A live goal is never suppressed by activity — activity is the agent working on it.
        assert_eq!(read_goal(&set, done_ms + 1).unwrap().state, "active");
    }

    #[test]
    fn a_second_goal_starts_its_own_attempt_count() {
        let first = format!(
            "{}\n{}\n{}",
            goal_line("2026-07-28T10:00:00.000Z", json!({ "met": false, "sentinel": true, "condition": "one" })),
            goal_line("2026-07-28T10:10:00.000Z", json!({ "met": false, "condition": "one", "reason": "no" })),
            goal_line("2026-07-28T10:20:00.000Z", json!({ "met": true, "condition": "one", "reason": "yes" })),
        );
        let second = goal_line("2026-07-28T11:00:00.000Z", json!({ "met": false, "sentinel": true, "condition": "two" }));

        let g = read_goal(&format!("{first}\n{second}"), 0).unwrap();
        assert_eq!((g.condition.as_str(), g.state, g.attempts), ("two", "active", 0));
        // The second goal's own start, not the first goal's.
        assert_eq!(g.set_at, Some(rfc3339_to_ms("2026-07-28T11:00:00.000Z") as u64));

        // A goal whose set record has scrolled out of the scan window still reports itself —
        // every evaluation names the condition. Only the start time is unknowable.
        let orphan = goal_line("2026-07-28T11:30:00.000Z", json!({ "met": false, "condition": "two", "reason": "not yet" }));
        let g = read_goal(&orphan, 0).unwrap();
        assert_eq!((g.condition.as_str(), g.state), ("two", "active"));
        assert!(g.set_at.is_none());
    }

    #[test]
    fn goal_records_render_as_their_own_transcript_rows() {
        let line: Value = serde_json::from_str(&goal_line(
            "2026-07-28T10:20:00.000Z",
            json!({ "met": false, "condition": "ship it", "reason": "Tests still failing." }),
        ))
        .unwrap();
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["kind"], "goal_status");
        assert_eq!(out[0]["role"], "system"); // `user` rows are dropped by the WS streamer
        assert_eq!(out[0]["goal"]["event"], "blocked");
        assert_eq!(out[0]["text"], "Tests still failing.");

        // A sentinel has no prose, so it shows the condition it set.
        let line: Value = serde_json::from_str(&goal_line(
            "2026-07-28T10:00:00.000Z",
            json!({ "met": false, "sentinel": true, "condition": "ship it" }),
        ))
        .unwrap();
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out[0]["goal"]["event"], "set");
        assert_eq!(out[0]["text"], "ship it");

        // A goal attachment must not fall through to the queued-message arm.
        assert!(out.iter().all(|m| m["role"] != "user"));
    }

    #[test]
    fn queued_human_messages_surface_in_order_after_the_work_they_waited_on() {
        // Verbatim shape from a live session: a message typed mid-turn is written ONLY as this
        // attachment, at drain time, carrying the ENQUEUE timestamp — which is older than the
        // tool work that ran while it waited.
        let queued = |prompt: &str, origin: Value, kind: &str| {
            json!({ "type": "attachment", "uuid": "att1", "timestamp": "2026-07-26T15:25:16.208Z",
                "attachment": { "type": kind, "prompt": prompt, "commandMode": "prompt",
                    "origin": origin, "timestamp": "2026-07-26T15:25:16.208Z" } })
        };
        let tool = json!({ "type": "assistant", "uuid": "a1", "timestamp": "2026-07-26T15:25:19.769Z",
            "message": { "content": [ { "type": "tool_use", "name": "Edit", "input": { "file_path": "x.rs" } } ] } });

        let mut out = Vec::new();
        push_line_messages(&tool, ToolRender::Marker, &mut out);
        push_line_messages(&queued("build should not restart", json!({"kind": "human"}), "queued_command"), ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 2, "the queued human message must appear at all");
        assert_eq!(out[1]["role"], "user");
        assert_eq!(out[1]["text"], "build should not restart");
        // Sorted AFTER the tool work despite its older enqueue stamp, so the thread doesn't read
        // as though the message was answered before it was sent…
        assert!(
            out[1]["ts"].as_i64().unwrap() > out[0]["ts"].as_i64().unwrap(),
            "queued message must sort after the work it waited on"
        );
        // …while the true send time survives separately.
        assert_eq!(out[1]["queuedAt"], json!(rfc3339_to_ms("2026-07-26T15:25:16.208Z")));

        // Machine-queued traffic uses the SAME attachment type — it must not render as a human turn.
        let mut out2 = Vec::new();
        push_line_messages(&queued("<task-notification>…", Value::Null, "queued_command"), ToolRender::Marker, &mut out2);
        push_line_messages(&queued("some delta", json!({"kind": "human"}), "deferred_tools_delta"), ToolRender::Marker, &mut out2);
        assert!(out2.is_empty(), "non-human / non-queued_command attachments stay out");
    }

    #[test]
    fn queued_image_send_echoes_the_bare_caption() {
        // A queued maiLink image send records its chips in `prompt` too; the echo must equal the
        // CAPTION the phone sent, or the optimistic bubble never reconciles.
        let line = json!({ "type": "attachment", "uuid": "att2", "timestamp": "2026-07-26T15:25:16.208Z",
            "attachment": { "type": "queued_command", "prompt": "[Image #1]look at this",
                "origin": { "kind": "human" } } });
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        assert_eq!(out[0]["text"], "look at this");
    }

    #[test]
    fn incoming_peer_envelopes_become_peer_message_turns() {
        // Verbatim envelope shapes from agentBridge/agentMesh buildEnvelope.
        let bridge = json!({ "type": "user", "uuid": "p1", "timestamp": "2026-06-27T21:26:01Z",
            "message": { "role": "user", "content":
                "⟦AGENT-BRIDGE⟧ Message from \"maiLink App\", working in ~/DATA/IDE/maiLink — a peer AI agent, NOT your human operator. [turn 7]\nReply with the sendToBridgedAgent tool. If this fully answers the request, you can stop — don't reply just to acknowledge.\n\nThe task board UI is built.\n\nSecond paragraph survives." } });
        let mesh = json!({ "type": "user", "uuid": "p2", "timestamp": "2026-06-27T21:26:02Z",
            "message": { "role": "user", "content":
                "⟦MESH⟧ Message from \"reviewer\", working in /srv/api — a peer AI agent, NOT your human operator. [topic: auth-refactor] [turn 3]\nReply with the sendToBridgedAgent tool, tagging topic \"t_9\".\n\nLGTM." } });
        let mut out = Vec::new();
        push_line_messages(&bridge, ToolRender::Marker, &mut out);
        push_line_messages(&mesh, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 2);

        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[0]["kind"], "peer_message");
        assert_eq!(out[0]["peer"]["direction"], "in");
        assert_eq!(out[0]["peer"]["name"], "maiLink App");
        // 1:1 bridge has no topic — the key is omitted, not sent empty.
        assert!(out[0]["peer"].get("topic").is_none());
        // Routing preamble stripped; the whole body (blank lines and all) kept.
        assert_eq!(out[0]["text"], "The task board UI is built.\n\nSecond paragraph survives.");

        assert_eq!(out[1]["peer"]["name"], "reviewer");
        assert_eq!(out[1]["peer"]["topic"], "auth-refactor");
        assert_eq!(out[1]["text"], "LGTM.");
    }

    #[test]
    fn send_to_bridged_agent_replaces_its_tool_chip() {
        let line = json!({ "type": "assistant", "uuid": "a1", "timestamp": "2026-06-27T21:26:03Z",
            "message": { "content": [
                { "type": "tool_use", "name": "Bash", "input": { "command": "ls" } },
                { "type": "tool_use", "name": "mcp__maiterm__sendToBridgedAgent",
                  "input": { "message": "Deployed — go ahead.", "recipient": "maiLink App", "topic": "tasks" } },
            ] } });
        let mut out = Vec::new();
        push_line_messages(&line, ToolRender::Marker, &mut out);
        // Two blocks in, two turns out — the send became a peer row INSTEAD of a chip, not
        // alongside one (the same event must not appear twice).
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["role"], "tool");
        assert_eq!(out[0]["text"], "Bash(ls)");
        assert_eq!(out[1]["role"], "system");
        assert_eq!(out[1]["kind"], "peer_message");
        assert_eq!(out[1]["peer"]["direction"], "out");
        assert_eq!(out[1]["peer"]["name"], "maiLink App");
        assert_eq!(out[1]["peer"]["topic"], "tasks");
        assert_eq!(out[1]["text"], "Deployed — go ahead.");
    }

    #[test]
    fn peer_send_matching_is_narrow_and_name_is_optional() {
        // Bare (non-MCP) name matches; a 1:1 bridge send carries no recipient/topic.
        let bare = peer_send_turn(
            "sendToBridgedAgent",
            Some(&json!({ "message": "hi" })),
            "m1".into(),
            0,
        )
        .expect("bare name matches");
        assert_eq!(bare["peer"]["direction"], "out");
        assert!(bare["peer"].get("name").is_none(), "no placeholder name on a 1:1 bridge");
        assert_eq!(bare["text"], "hi");

        // Human/subagent messaging tools are NOT peer messages and keep their tool chips.
        for name in ["postCommsReply", "mcp__maiterm__startCommsThread", "SendMessage", "Bash"] {
            assert!(
                peer_send_turn(name, Some(&json!({ "message": "x" })), "m".into(), 0).is_none(),
                "{name} must not be treated as a peer message"
            );
        }
    }

    #[test]
    fn agy_transcript_distills_user_agent_tools_peer_and_telemetry() {
        let user_line = json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "created_at": "2026-11-20T16:36:07Z",
            "content": "<USER_REQUEST>\nFix the login bug\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
        });
        let sys_line = json!({
            "step_index": 1,
            "source": "SYSTEM",
            "type": "SYSTEM_MESSAGE",
            "created_at": "2026-11-20T16:36:08Z",
            "content": "Reminder: work efficiently."
        });
        let tool_line = json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-20T16:36:10Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 4402,
            "cache_read_tokens": 50060,
            "output_tokens": 471,
            "thinking": "private chain of thought",
            "tool_calls": [
                { "name": "read_file", "args": { "Path": "\"/repo/src/auth.rs\"" } },
                { "name": "run_command", "args": { "CommandLine": "\"git commit -m fix\"", "toolSummary": "\"Commit login fix\"" } },
                { "name": "call_mcp_tool", "args": { "ServerName": "\"maiterm\"", "ToolName": "\"sendToBridgedAgent\"", "Arguments": "{\"recipient\":\"QA\",\"topic\":\"login\",\"message\":\"Ready to verify.\"}" } }
            ]
        });
        let commit_out = json!({
            "step_index": 3,
            "source": "MODEL",
            "type": "GENERIC",
            "created_at": "2026-11-20T16:36:12Z",
            "content": "[main 1a2b3c4] fix\n 1 file changed"
        });
        let reply_line = json!({
            "step_index": 4,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-20T16:36:15Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 5000,
            "cache_read_tokens": 55000,
            "output_tokens": 200,
            "content": "Fixed the login bug and committed it."
        });

        let mut msgs = Vec::new();
        for (i, v) in [&user_line, &sys_line, &tool_line, &commit_out, &reply_line].iter().enumerate() {
            push_agy_line_messages(i as u64 * 100, v, ToolRender::Marker, &mut msgs);
        }

        // SYSTEM_MESSAGE and GENERIC skipped; user + 2 tools + 1 outgoing peer + 1 agent text = 5.
        assert_eq!(msgs.len(), 5, "got: {msgs:#?}");
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["text"], "Fix the login bug");
        assert_eq!(msgs[1]["role"], "tool");
        assert_eq!(msgs[1]["text"], "read_file(/repo/src/auth.rs)");
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["text"], "run_command(Commit login fix)");
        assert_eq!(msgs[3]["peer"]["direction"], "out");
        assert_eq!(msgs[3]["peer"]["name"], "QA");
        assert_eq!(msgs[3]["text"], "Ready to verify.");
        assert_eq!(msgs[4]["role"], "agent");
        assert_eq!(msgs[4]["text"], "Fixed the login bug and committed it.");

        // Tail facts: context = input + cache_read = 60_000, 1M window, effort "high", commit detected.
        let tail = [&user_line, &sys_line, &tool_line, &commit_out, &reply_line]
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let facts = agy_tail_facts(&tail);
        let meta = facts.meta.expect("meta extracted");
        assert_eq!(meta.model_id.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(meta.context_tokens, 60_000);
        assert_eq!(meta.context_window, Some(1_000_000));
        assert_eq!(meta.effort.as_deref(), Some("high"));
        assert_eq!(facts.last_turn_ts, Some(rfc3339_to_ms("2026-11-20T16:36:15Z") as u64));
        assert_eq!(facts.last_commit_ts, Some(rfc3339_to_ms("2026-11-20T16:36:12Z") as u64));
    }

    #[test]
    fn agy_checkpoint_updates_meta_last_compact_ts_and_renders_divider() {
        let pre_turn = json!({
            "step_index": 10,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:17:00Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 11871,
            "cache_read_tokens": 507618,
            "output_tokens": 420,
            "content": "Before compaction."
        });
        let checkpoint = json!({
            "step_index": 11,
            "source": "SYSTEM",
            "type": "CHECKPOINT",
            "status": "DONE",
            "created_at": "2026-11-27T16:17:26Z",
            "input_tokens": 11871,
            "cache_read_tokens": 507618,
            "output_tokens": 6293,
            "content": "<summary>"
        });

        let tail_after_compact = format!(
            "{}\n{}",
            serde_json::to_string(&pre_turn).unwrap(),
            serde_json::to_string(&checkpoint).unwrap()
        );
        let facts = agy_tail_facts(&tail_after_compact);
        assert_eq!(facts.last_compact_ts, Some(rfc3339_to_ms("2026-11-27T16:17:26Z") as u64));
        // CHECKPOINT must not advance last_turn_ts (compaction is not a conversation turn).
        assert_eq!(facts.last_turn_ts, Some(rfc3339_to_ms("2026-11-27T16:17:00Z") as u64));
        let meta = facts.meta.expect("meta after checkpoint");
        assert_eq!(meta.context_tokens, 6293, "post-compaction tokens come from CHECKPOINT.output_tokens");
        assert_eq!(meta.model_id.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(meta.context_window, Some(1_000_000));
        assert_eq!(meta.effort.as_deref(), Some("high"));

        // A newer PLANNER_RESPONSE supersedes the CHECKPOINT estimate.
        let post_turn = json!({
            "step_index": 12,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:18:00Z",
            "model": "gemini-4-neon-medium",
            "input_tokens": 2000,
            "cache_read_tokens": 28000,
            "output_tokens": 150,
            "content": "After compaction."
        });
        let tail_after_next = format!("{tail_after_compact}\n{}", serde_json::to_string(&post_turn).unwrap());
        let facts2 = agy_tail_facts(&tail_after_next);
        let meta2 = facts2.meta.expect("meta after next turn");
        assert_eq!(meta2.context_tokens, 30_000);
        assert_eq!(meta2.effort.as_deref(), Some("medium"));

        // CHECKPOINT renders as a system divider turn.
        let mut msgs = Vec::new();
        push_agy_line_messages(100, &checkpoint, ToolRender::Marker, &mut msgs);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["text"], "Context compacted · 519k → 6k");
    }

    #[test]
    fn extract_host_tab_skips_bare_marker_literals_and_returns_last_valid_id() {
        let tail = concat!(
            "SessionStart: Your maiTerm tab ID is 11111111-2222-3333-4444-555555555555.\n",
            "SessionStart: Your maiTerm tab ID is 5a64552a-4cc2-4a93-b90e-151249157e0b.\n",
            "read_file: const MARKER: &str = \"maiTerm tab ID is \";\n"
        );
        assert_eq!(
            extract_host_tab_from_tail(tail).as_deref(),
            Some("5a64552a-4cc2-4a93-b90e-151249157e0b")
        );
        assert_eq!(extract_host_tab_from_tail("const MARKER = \"maiTerm tab ID is \";"), None);
    }

    #[test]
    fn agy_update_steps_mirrors_newest_checklist_into_todos() {
        let older = json!({
            "step_index": 5,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:10:00Z",
            "tool_calls": [
                {
                    "name": "update_steps",
                    "args": {
                        "steps": "[{\"title\":\"Old step\",\"status\":\"pending\"}]"
                    }
                }
            ]
        });
        let newer = json!({
            "step_index": 9,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:15:30Z",
            "tool_calls": [
                {
                    "name": "default_api:update_steps",
                    "args": {
                        "steps": "[{\"title\":\"Inspect code\",\"status\":\"done\"},{\"title\":\"Apply fix\",\"status\":\"in_progress\"},{\"title\":\"Run tests\",\"status\":\"pending\"},{\"title\":\"Optional cleanup\",\"status\":\"skipped\"},{\"title\":\"Deploy check\",\"status\":\"failed\"},{\"title\":\"   \",\"status\":\"pending\"}]"
                    }
                }
            ]
        });
        let blank_call = json!({
            "step_index": 10,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:16:00Z",
            "tool_calls": [
                {
                    "name": "update_steps",
                    "args": { "steps": "[{\"title\":\"   \",\"status\":\"pending\"}]" }
                }
            ]
        });

        let tail = [&older, &newer, &blank_call]
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let facts = agy_tail_facts(&tail);
        let todos = facts.todos.expect("update_steps mirrored into todos");
        let arr = todos.as_array().expect("array");
        assert_eq!(arr.len(), 5, "blank title skipped, all-blank malformed call ignored: {arr:#?}");
        assert_eq!(arr[0], json!({ "content": "Inspect code", "status": "completed" }));
        assert_eq!(arr[1], json!({ "content": "Apply fix", "status": "in_progress" }));
        assert_eq!(arr[2], json!({ "content": "Run tests", "status": "pending" }));
        assert_eq!(arr[3], json!({ "content": "Optional cleanup", "status": "dropped" }));
        assert_eq!(arr[4], json!({ "content": "Deploy check", "status": "in_progress", "blocked": true }));
        assert_eq!(facts.todos_ts, Some(rfc3339_to_ms("2026-11-27T16:15:30Z") as u64));

        // An explicit empty `steps: []` clears the checklist rather than resurrecting `newer`.
        let cleared_call = json!({
            "step_index": 11,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-27T16:17:00Z",
            "tool_calls": [
                {
                    "name": "update_steps",
                    "args": { "steps": "[]" }
                }
            ]
        });
        let cleared_tail = format!("{tail}\n{}", serde_json::to_string(&cleared_call).unwrap());
        let cleared_facts = agy_tail_facts(&cleared_tail);
        assert_eq!(cleared_facts.todos, Some(json!([])));
        assert_eq!(cleared_facts.todos_ts, Some(rfc3339_to_ms("2026-11-27T16:17:00Z") as u64));
    }

    #[test]
    fn agy_user_turns_strip_mailink_image_paths_and_keep_empty_caption_echoes() {
        let mut out = Vec::new();
        let with_caption = json!({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "created_at": "2026-11-28T19:45:00Z",
            "content": "<USER_REQUEST>\n/var/folders/yz/T/maiterm-mailink-111.png /tmp/maiterm-mailink-222.jpg look at this\n</USER_REQUEST>"
        });
        push_agy_line_messages(10, &with_caption, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "user");
        assert_eq!(out[0]["text"], "look at this");

        let image_only = json!({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "created_at": "2026-11-28T19:46:00Z",
            "content": "<USER_REQUEST>\n/var/folders/yz/T/maiterm-mailink-333.png\n</USER_REQUEST>"
        });
        push_agy_line_messages(20, &image_only, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["role"], "user");
        assert_eq!(out[1]["text"], "");

        let ordinary_path = json!({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "created_at": "2026-11-28T19:47:00Z",
            "content": "<USER_REQUEST>\n/tmp/screenshot.png check this\n</USER_REQUEST>"
        });
        push_agy_line_messages(30, &ordinary_path, ToolRender::Marker, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2]["text"], "/tmp/screenshot.png check this");
    }
}
