//! Follow-up watch scripts (docs/follow-ups.md §5.1): an agent writes the condition it is waiting
//! on as a script, and this runs it on a schedule — out of band, never in the tab — until the
//! script says the condition is met. Then the follow-up is MET here, in Rust, exactly as the
//! frontend meets an event one, and from there it is an ordinary due follow-up: the frontend's
//! tick delivers it through the full gate.
//!
//! Why Rust and not the frontend's tick: an occluded webview is throttled when the screens sleep,
//! and a check that waits hours must not depend on a window being drawn.
//!
//! The script's contract: exit 0 = met (its stdout goes to the agent), exit 1 = not yet, anything
//! else = broken. Three broken runs in a row meet it anyway, saying so — a typo is reported to the
//! agent rather than left to wait out its expiry.
//!
//! What a run gets: its own process group, stdin from /dev/null, the folder the tab was in when it
//! was created, and a minimal environment — never the agent's (no account credentials, no
//! `MAITERM_AUTH`). When it exits, or times out, the WHOLE group is killed, so nothing it started
//! outlives the run: the thing an agent-started watcher leaks, and the reason agent runtimes now
//! kill background jobs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use sha2::Digest;
use tauri::Emitter;

use crate::state::workspace::FollowUp;
use crate::state::{AppData, AppState};

mod remote;

/// The ssh destination args of a live bridge tunnel to `host` (a tunnel's `host_key`): a remote
/// script runs only over one, so the connection is maiTerm's own and already authenticated.
/// Returned: the tunnel's own key (its ControlMaster socket is named by it) and the args to
/// connect with — `connect_args`, never the tunnel's whole command line.
///
/// Prefer exact spelling, then the bridge key (keeps option order), then a route to the same place as the same
/// user (`same_route`). A watch keeps the spelling its tab had when it was created, and a tab's
/// ssh command can change under it: a reconnect, or a fix to how maiTerm spells it. When a
/// `alias ssh='ssh -x -C'` stopped growing saved commands (2026-11-18), every watch created over
/// a grown one (`-x -C -o ControlMaster=no -x -C root@eca`) lost its tunnel (`-x -C root@eca`)
/// for good, and said "unreachable" while a tab to the host sat open.
fn tunnel_args(state: &AppState, host: &str) -> Option<(String, String)> {
    let tunnels = state.ssh_tunnels.read();
    tunnels
        .values()
        .find(|t| same_host(&t.host_key, host))
        .or_else(|| tunnels.values().find(|t| same_bridge(&t.host_key, host)))
        .or_else(|| tunnels.values().find(|t| same_route(&t.host_key, host)))
        .map(|t| (t.host_key.clone(), connect_args(&t.ssh_args)))
}

/// Is there a tunnel to the same user@host (`host_label`), whatever its options? Then a watch
/// that finds no tunnel of its own isn't waiting for a connection: its route differs (another
/// key, another jump host), and waiting won't change that.
fn tunnel_to_same_label(state: &AppState, host: &str) -> Option<String> {
    let want = host_label(host);
    state.ssh_tunnels.read().values().map(|t| host_label(&t.host_key)).find(|l| *l == want)
}

pub const MIN_EVERY_SECS: u32 = 15;
pub const MAX_EVERY_SECS: u32 = 24 * 60 * 60;
pub const MAX_TIMEOUT_SECS: u32 = 60;
pub const MAX_SCRIPT_BYTES: usize = 16 * 1024;
/// Approvals kept. A digest is 64 bytes; the oldest go first.
pub const MAX_APPROVALS: usize = 500;
/// Scripts running at once, across the app. A run still going when its next is due is skipped,
/// not queued, so a slow script can't pile up.
const MAX_RUNNING: usize = 4;
const BROKEN_AFTER: u32 = 3;
const LOOP_SECS: u64 = 5;
const SWEEP_SECS: u64 = 60;
/// Read from each of stdout and stderr. Past it the pipe is dropped, and a script still writing
/// gets SIGPIPE — which reads as broken, the right answer for one that spews.
const OUTPUT_CAP: u64 = 64 * 1024;
const REPORT_CHARS: usize = 2000;
const STDERR_CHARS: usize = 600;

/// The event the frontend mirrors a Rust-side change to a tab's follow-ups from.
pub const CHANGED_EVENT: &str = "follow-ups-changed";

/// What one script's runs have come to, since this launch.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchStatus {
    /// RFC 3339.
    pub last_run_at: Option<String>,
    /// "met" | "not_yet" | "broken"
    pub last_result: Option<String>,
    /// Why the last run counted as broken.
    pub detail: Option<String>,
    /// Broken runs in a row.
    pub broken_runs: u32,
    pub running: bool,
    /// How long the last run took, ssh included for a remote one.
    pub last_duration_ms: Option<u64>,
    /// Runs started in the last hour.
    pub runs_last_hour: u32,
    /// The mean gap between the starts of the last hour's runs — what the schedule actually
    /// delivered, against the `every_secs` asked for. None under two runs.
    pub mean_interval_secs: Option<u32>,
    /// Passes (every 5 s) on which it was due but all `MAX_RUNNING` run slots were taken, since
    /// this launch. Non-zero means other watches are delaying this one.
    pub slot_waits: u32,
    /// RFC 3339: when its host stopped answering, while it still doesn't. None when reachable.
    pub unreachable_since: Option<String>,
}

#[derive(Default)]
struct Run {
    started: Option<Instant>,
    /// Wall-clock starts (ms) of the last hour's runs, oldest first.
    starts: std::collections::VecDeque<i64>,
    /// When the current unreachable streak began (ms); 0 when reachable.
    unreachable_from: i64,
    /// When runs of a remote watch began finding NO tunnel it can use while another route to its
    /// user@host was open (ms); 0 once a run finds a usable tunnel, or finds no route at all.
    /// `stranded`'s clock, apart from `unreachable_from`: minutes spent failing on its own
    /// tunnel (a saturated host), or in an outage nothing reaches the host through, don't count.
    no_tunnel_from: i64,
    /// When its last run started (ms); 0 before the first.
    last_start: i64,
    status: WatchStatus,
}

const HOUR_MS: i64 = 60 * 60 * 1000;

impl Run {
    fn note_start(&mut self, now: i64) {
        self.last_start = now;
        self.starts.push_back(now);
        while self.starts.front().is_some_and(|t| now - t > HOUR_MS) {
            self.starts.pop_front();
        }
    }

    fn view(&self, now: i64) -> WatchStatus {
        let recent: Vec<i64> = self.starts.iter().copied().filter(|t| now - t <= HOUR_MS).collect();
        let mean = (recent.len() >= 2).then(|| {
            ((recent[recent.len() - 1] - recent[0]) / (recent.len() as i64 - 1) / 1000) as u32
        });
        WatchStatus { runs_last_hour: recent.len() as u32, mean_interval_secs: mean, ..self.status.clone() }
    }
}

fn runs() -> &'static Mutex<HashMap<String, Run>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Run>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn status() -> HashMap<String, WatchStatus> {
    let now = now_ms();
    runs().lock().iter().map(|(id, r)| (id.clone(), r.view(now))).collect()
}

/// Where a script runs, as one string: its folder on this computer ("/repo", "~/repo", on Windows
/// "C:\repo" or "\\server\share"), or `user@host:folder` for an ssh tab's. What the approval is
/// keyed by and what a card shows. The two can't collide: a local folder starts with `/`, `~`, a
/// drive letter and a BACKSLASH, or `\\` (the frontend stores Windows folders that way,
/// `localScriptFolder`), while a remote folder after the host's colon is a POSIX path.
pub fn place(host: Option<&str>, cwd: &str) -> String {
    match host {
        Some(h) => format!("{h}:{cwd}"),
        None => cwd.to_string(),
    }
}

/// The kind of a script that runs on an ssh host. Its own kind, not `script` plus a `host`
/// field: v3.1–3.2 run every `script` they hold, ignore a field they don't know, and would run a
/// remote script on THIS computer in a folder of the same name — approved, or under the waiver.
/// An unknown kind is one they never run (the reason `kind` is a string, not an enum).
pub const REMOTE_KIND: &str = "remote_script";

/// A watch script of either kind (§5.1).
pub fn is_script_kind(kind: &str) -> bool {
    kind == "script" || kind == REMOTE_KIND
}

/// A host for a human: the ssh destination without its options. A tunnel's `host_key` is the
/// destination WITH them ("-x -C ews@nova") — what finds the connection, and what an approval is
/// keyed by — but a person reads "ews@nova". The frontend twin is `hostLabel` (model.ts).
/// A port stays: `localhost` behind two forwards is two machines, and the human must see which.
///
/// Parsed the way ssh's own getopt reads it, never guessed by position: options may follow the
/// destination (`ews@nova -J bastion`), and "the last word that isn't an option" then named the
/// JUMP host on a card approving a script on nova (review of dcf3545).
pub fn host_label(host: &str) -> String {
    let p = parse_ssh(host);
    let (Some(dest), port, user) = (p.dest, p.port, p.user) else { return connect_args(host) };
    let dest = match user {
        Some(u) if !dest.contains('@') && !dest.contains("://") => format!("{u}@{dest}"),
        _ => dest.to_string(),
    };
    match port {
        Some(p) => format!("{dest} (port {p})"),
        None => dest,
    }
}

/// ssh's options that take an argument (OpenSSH's getopt string).
pub(crate) const SSH_ARG_FLAGS: &str = "bceilmopBDEFIJLOPQRSwW";

/// An ssh command line, read as ssh's getopt reads it.
struct SshParse {
    /// The words that say WHERE to connect — options and destination — without any remote
    /// command after them, and without `-t`.
    connect: Vec<String>,
    dest: Option<String>,
    port: Option<String>,
    user: Option<String>,
    /// The index of the word the remote command starts at (`words.len()` when there is none).
    remote_at: usize,
}

/// Where the remote command starts among `cmd`'s words (`parse_ssh`). The frontend's
/// `remoteCommandIndex` is the same walk; the two are checked against one table (in `tests`,
/// which is unix-only).
#[cfg(all(test, unix))]
pub(crate) fn remote_command_index(cmd: &str) -> usize {
    parse_ssh(cmd).remote_at
}

/// Where the remote command starts among pre-split ssh option/dest words (no program).
/// Identical getopt walk to `parse_ssh` and the frontend's `remoteCommandIndex`.
pub(crate) fn remote_command_index_words(words: &[&str]) -> usize {
    let mut dest = false;
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        if w == "--" {
            return if dest { i + 1 } else { (i + 2).min(words.len()) };
        }
        let Some(flags) = w.strip_prefix('-').filter(|f| !f.is_empty()) else {
            if dest {
                return i;
            }
            dest = true;
            i += 1;
            continue;
        };
        for (j, ch) in flags.char_indices() {
            if !SSH_ARG_FLAGS.contains(ch) {
                continue;
            }
            if flags[j + ch.len_utf8()..].is_empty() {
                i += 1;
            }
            break;
        }
        i += 1;
    }
    words.len()
}

/// `cmd` is shell words (`util::ssh_words`): `-i '/Users/me/My Keys/id'` is one option.
fn parse_ssh(cmd: &str) -> SshParse {
    let words = crate::util::ssh_words::split(cmd);
    let mut p = SshParse { connect: Vec::new(), dest: None, port: None, user: None, remote_at: words.len() };
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if w == "--" {
            if p.dest.is_none() {
                p.dest = words.get(i + 1).cloned();
                p.connect.extend(p.dest.clone());
                p.remote_at = (i + 2).min(words.len());
            } else {
                p.remote_at = i + 1;
            }
            break;
        }
        let Some(flags) = w.strip_prefix('-').filter(|f| !f.is_empty()) else {
            // The first plain word is the destination; one after it starts the remote command.
            if p.dest.is_some() {
                p.remote_at = i;
                break;
            }
            p.dest = Some(w.to_string());
            p.connect.push(w.to_string());
            i += 1;
            continue;
        };
        // A terminal is never wanted here: a run is fed on stdin.
        if flags.chars().all(|c| c == 't') {
            i += 1;
            continue;
        }
        p.connect.push(w.to_string());
        // A cluster (`-xCp2222`): flags until one that takes an argument, which is the rest of
        // the word or, if none, the next word.
        for (j, ch) in flags.char_indices() {
            if !SSH_ARG_FLAGS.contains(ch) {
                continue;
            }
            let rest = &flags[j + ch.len_utf8()..];
            let arg = if rest.is_empty() {
                i += 1;
                let a = words.get(i).cloned();
                p.connect.extend(a.clone());
                a
            } else {
                Some(rest.to_string())
            };
            match (ch, arg) {
                ('p', Some(a)) => p.port = Some(a),
                ('l', Some(a)) => p.user = Some(a),
                ('o', Some(a)) => match a.split_once('=') {
                    Some((k, v)) if k.eq_ignore_ascii_case("port") => p.port = Some(v.to_string()),
                    Some((k, v)) if k.eq_ignore_ascii_case("user") => p.user = Some(v.to_string()),
                    _ => {}
                },
                _ => {}
            }
            break;
        }
        i += 1;
    }
    p
}

/// `words` (an ssh's args, no program) without its tty switches (`-t`, `-t -t`, `-tt`): only
/// options, read as `parse_ssh` reads them, never an option's argument nor anything at or after
/// the remote command. ssh reads a cluster flag by flag (`-xtt` is `-x -t -t`) up to the first
/// flag that takes an argument, which takes the rest: `-xtt` becomes `-x`, `-tp22` becomes
/// `-p22`, and `-Et` is untouched (its `t` is `-E`'s argument). maiTerm's own ssh passes `-T`, and ssh reads options left to right, so a
/// user's `-t` after it asks for a tty (`-t -t` forces one): on `cat > path` or `sh -s` that
/// turns bytes into keystrokes (0x03 becomes SIGINT, LF becomes CRLF, no EOF). The frontend's
/// `sshArgsOf` drops them too; this covers args saved before it did.
pub(crate) fn without_tty(words: Vec<String>) -> Vec<String> {
    // Word index → the word without its t's, or None when nothing is left.
    let mut edits: Vec<(usize, Option<String>)> = Vec::new();
    let mut dest = false;
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if w == "--" {
            break;
        }
        let Some(flags) = w.strip_prefix('-').filter(|f| !f.is_empty()) else {
            if dest {
                break;
            }
            dest = true;
            i += 1;
            continue;
        };
        let arg = flags.find(|c| SSH_ARG_FLAGS.contains(c));
        let (head, rest) = flags.split_at(arg.unwrap_or(flags.len()));
        let kept: String = head.chars().filter(|c| *c != 't').collect();
        if kept.len() != head.len() {
            edits.push((i, (!kept.is_empty() || !rest.is_empty()).then(|| format!("-{kept}{rest}"))));
        }
        // Its argument is the rest of the word, or else the next word.
        if arg.is_some_and(|j| j + 1 == flags.len()) {
            i += 1;
        }
        i += 1;
    }
    words
        .into_iter()
        .enumerate()
        .filter_map(|(i, w)| match edits.iter().find(|(e, _)| *e == i) {
            Some((_, edited)) => edited.clone(),
            None => Some(w),
        })
        .collect()
}

/// Where to connect, and nothing else: a tunnel's `host_key` can be an ssh command line read
/// back from the process table, which for a session maiTerm started ends in maiTerm's own remote
/// command — `export … MAITERM_AUTH=…; cd … && exec $SHELL -l`. That must never be stored with a
/// follow-up (it is a credential, and the state file is on disk) nor have a script's `sh -s`
/// appended to it. What `due.host` holds, and what a remote run's ssh is given.
///
/// Shell words in, shell words out (`util::ssh_words`): a word with nothing special in it stays
/// bare, so a key spelled before quoting (`-o Port=2222 ews@nova`) is still the same key.
pub fn connect_args(key: &str) -> String {
    crate::util::ssh_words::join(parse_ssh(key).connect)
}

/// Two ssh spellings reach the same host: their `connect_args` are equal, so both sides are
/// read as words and spelled anew. Compare a host with this, never with `==` against a stored
/// string: a `due.host` or a Files root persisted before ssh args were shell words (2026-11-15)
/// holds `-i C:\Users\me\.ssh\id ews@nova`, which `connect_args` now spells
/// `-i 'C:\Users\me\.ssh\id' ews@nova` — the same words.
pub fn same_host(a: &str, b: &str) -> bool {
    connect_args(a) == connect_args(b)
}

/// Match Files and other live tunnel consumers without changing the spelling
/// of a saved watch approval. The frontend counterpart is sameSshHost.
pub(crate) fn same_bridge(a: &str, b: &str) -> bool {
    let key = |s: &str| crate::util::ssh_words::bridge_key(&connect_args(s));
    let want = key(a);
    !want.is_empty() && want == key(b)
}

/// ssh switches that change how a connection behaves, never where it goes or as whom: X11,
/// compression, verbosity, tty, agent forwarding, no-command, background, GSSAPI.
const INERT_SWITCHES: &str = "xXCvqTtYyAakKgNnfs";
/// ssh options taking an argument that likewise leave the destination alone: forwards, cipher,
/// MAC, escape char, log file, and every `-o` key in `INERT_KEYS`.
const INERT_ARG_FLAGS: &str = "LRDcmeEQwOS";
const INERT_KEYS: &[&str] = &[
    "controlmaster", "controlpath", "controlpersist", "compression", "forwardx11", "forwardx11trusted",
    "forwardagent", "serveraliveinterval", "serveralivecountmax", "connecttimeout", "batchmode",
    "loglevel", "requesttty", "sendenv", "setenv", "tcpkeepalive", "exitonforwardfailure",
    "localforward", "remoteforward", "dynamicforward", "escapechar", "ciphers", "macs",
];

/// What decides where an ssh goes and as whom: its destination and every option that could
/// change either (`-i`, `-J`, `-F`, `-p`, `-l`, `-o HostName=`…), in a canonical order, with
/// repeats and the inert ones (`INERT_SWITCHES`, `INERT_ARG_FLAGS`, `INERT_KEYS`) left out.
/// Anything not known to be inert counts, so two routes are equal only when nothing in them
/// could take a connection elsewhere.
fn route_key(host: &str) -> Option<Vec<String>> {
    let p = parse_ssh(host);
    let dest = p.dest.clone()?;
    let words = p.connect;
    let mut keep: Vec<String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        let Some(flags) = w.strip_prefix('-').filter(|f| !f.is_empty()) else {
            i += 1;
            continue;
        };
        for (j, ch) in flags.char_indices() {
            if !SSH_ARG_FLAGS.contains(ch) {
                if !INERT_SWITCHES.contains(ch) {
                    keep.push(format!("-{ch}"));
                }
                continue;
            }
            let rest = &flags[j + ch.len_utf8()..];
            let arg = if rest.is_empty() {
                i += 1;
                words.get(i).cloned().unwrap_or_default()
            } else {
                rest.to_string()
            };
            let inert = INERT_ARG_FLAGS.contains(ch)
                || (ch == 'o'
                    && INERT_KEYS.contains(&arg.split(['=', ' ']).next().unwrap_or("").to_ascii_lowercase().as_str()));
            if !inert {
                keep.push(format!("-{ch} {arg}"));
            }
            break;
        }
        i += 1;
    }
    keep.sort();
    keep.dedup();
    keep.push(dest);
    Some(keep)
}

/// Two ssh spellings that reach the same place as the same user (`route_key`), however their
/// inert options differ. Used only to FIND a live connection for a host already approved — an
/// approval is still keyed by `same_host`'s spelling.
pub fn same_route(a: &str, b: &str) -> bool {
    matches!((route_key(a), route_key(b)), (Some(x), Some(y)) if x == y)
}

/// A place for a human: `place` with the host's label.
pub fn place_label(f: &FollowUp) -> Option<String> {
    f.due.cwd.as_deref().map(|cwd| place(f.due.host.as_deref().map(host_label).as_deref(), cwd))
}

/// A script follow-up's place (`place`); None without a folder. The host in its `connect_args`
/// spelling, so one host is one place however its `due.host` was stored.
pub fn place_of(f: &FollowUp) -> Option<String> {
    f.due.cwd.as_deref().map(|cwd| place(f.due.host.as_deref().map(connect_args).as_deref(), cwd))
}

/// Has a HUMAN approved this follow-up's script where it runs (`is_approved` at `place_of`)?
/// Also under the spellings its host had before ssh args were shell words (2026-11-15): the
/// stored `due.host` itself, and its words joined with single spaces, as `connect_args` spelled
/// every host then. Without them an approval of `-o SendEnv=LC_* ews@nova` would stop matching
/// the same host now spelled `-o 'SendEnv=LC_*' ews@nova`. The old spelling counts only when it
/// reads back as the SAME words: joined with spaces, `-i 'id -J' jump nova` (key `id -J`, host
/// jump) spells `-i id -J jump nova` (host nova), and an approval for nova must never run on
/// jump. A word with a space never made a working host before quoting, so nothing real is lost.
pub fn follow_up_approved(app_data: &AppData, f: &FollowUp) -> bool {
    let (Some(cwd), Some(script)) = (f.due.cwd.as_deref(), f.due.script.as_deref()) else { return false };
    let Some(host) = f.due.host.as_deref() else { return is_approved(app_data, cwd, script) };
    let words = crate::util::ssh_words::split(host);
    let legacy = words.join(" ");
    let mut keys = vec![connect_args(host), host.to_string()];
    if crate::util::ssh_words::split(&legacy) == words {
        keys.push(legacy);
    }
    keys.iter().any(|h| is_approved(app_data, &place(Some(h), cwd), script))
}

/// The approval key: the script and the place it runs. The same script somewhere else is a
/// different thing to approve — `rm -rf build` means what the folder (and the machine) make it
/// mean. A local place is the bare folder, so approvals kept before remote scripts still hold.
pub fn script_hash(place: &str, script: &str) -> String {
    let mut h = sha2::Sha256::new();
    h.update(place.as_bytes());
    h.update([0u8]);
    h.update(script.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Has a HUMAN approved this script, in this place? The preference that waives approval is NOT
/// part of the answer: it is read live, where scripts are picked to run (`collect`), so turning it
/// off withdraws what it let through. Stored as `approved`, it would have approved for good a
/// script no human ever saw (review of afaafbc).
pub fn is_approved(app_data: &AppData, place: &str, script: &str) -> bool {
    app_data.approved_watch_scripts.contains(&script_hash(place, script))
}

pub fn remember_approval(app_data: &mut AppData, place: &str, script: &str) {
    let hash = script_hash(place, script);
    let list = &mut app_data.approved_watch_scripts;
    list.retain(|h| *h != hash);
    list.push(hash);
    if list.len() > MAX_APPROVALS {
        let excess = list.len() - MAX_APPROVALS;
        list.drain(..excess);
    }
}

/// One script due to be considered this pass.
#[derive(Clone)]
struct Candidate {
    id: String,
    tab_id: String,
    script: String,
    cwd: String,
    /// The ssh host it runs on; None: this computer.
    host: Option<String>,
    every: Duration,
    timeout: Duration,
    /// When its previous run started, epoch seconds, as `$MAITERM_WATCH_LAST_RUN`. None on its
    /// first run since this launch (memory only), so a gap — the Mac asleep, maiTerm restarted —
    /// is something a script can measure.
    last_run: Option<i64>,
}

#[derive(Debug)]
enum Outcome {
    Met(String),
    NotYet,
    Broken(String),
    /// A remote script's host can't be reached right now (no tunnel, ssh failed to connect). Not
    /// the script's fault, so not a broken run: it waits, and three of these never "break" it.
    Unreachable(String),
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_waiting_script(f: &FollowUp) -> bool {
    is_script_kind(&f.due.kind) && f.due.met_at.is_none()
}

/// A `remote_script` has a host and a `script` none. One that disagrees — an older build saved a
/// remote script and dropped the field it didn't know — runs nowhere, is never asked about (its
/// card would show a remote folder as if it were here), and is settled as broken by the loop.
pub fn kind_host_agree(f: &FollowUp) -> bool {
    (f.due.kind == REMOTE_KIND) == f.due.host.is_some()
}

/// What an agent is told of a script that lost its host.
const LOST_HOST: &str = "it BROKE instead — an older maiTerm saved it and lost which machine it runs on, so it never ran. Schedule it again if you still need it";

/// Where it runs, if its kind and host agree: a `remote_script` needs a host, a `script` must
/// have none. Anything else runs nowhere — never "here, by default".
fn run_host(f: &FollowUp) -> Option<Option<String>> {
    match (f.due.kind == REMOTE_KIND, &f.due.host) {
        (true, Some(h)) => Some(Some(h.clone())),
        (false, None) => Some(None),
        _ => None,
    }
}

/// The scripts that should be running, and every script follow-up id there is at all (archived,
/// unapproved and met ones included — what the file sweep and the status map may keep).
fn collect(app_data: &AppData) -> (Vec<Candidate>, HashSet<String>) {
    let now = now_ms();
    // Read here as well as at creation: turning the preference on releases scripts already
    // waiting for approval.
    let unattended = app_data.preferences.follow_ups_scripts_unattended;
    let mut out = Vec::new();
    let mut ids = HashSet::new();
    for ws in app_data.windows.iter().flat_map(|w| w.workspaces.iter()) {
        for t in ws.archived_tabs.iter() {
            ids.extend(t.follow_ups.iter().filter(|f| is_script_kind(&f.due.kind)).map(|f| f.id.clone()));
        }
        // A parked workspace's tabs wait, like their deliveries do (§6.2); an exempt one's are
        // invisible to everything under the Overlord. Archived tabs wait for their restore.
        let skip_ws = ws.suspended || ws.overlord_exempt;
        for tab in ws.panes.iter().flat_map(|p| p.tabs.iter()) {
            for f in &tab.follow_ups {
                if !is_script_kind(&f.due.kind) {
                    continue;
                }
                ids.insert(f.id.clone());
                if skip_ws || tab.overlord_exempt || !is_waiting_script(f) || !(f.due.approved || unattended) {
                    continue;
                }
                let expired = f.expires_at.as_deref().map(crate::mailink::transcript::rfc3339_to_ms)
                    .is_some_and(|t| t > 0 && t < now);
                let (Some(script), Some(cwd), Some(host)) = (&f.due.script, &f.due.cwd, run_host(f)) else { continue };
                if expired {
                    continue;
                }
                out.push(Candidate {
                    id: f.id.clone(),
                    tab_id: tab.id.clone(),
                    script: script.clone(),
                    cwd: cwd.clone(),
                    host,
                    every: Duration::from_secs(f.due.every_secs.unwrap_or(60).clamp(MIN_EVERY_SECS, MAX_EVERY_SECS) as u64),
                    timeout: Duration::from_secs(f.due.timeout_secs.unwrap_or(10).clamp(1, MAX_TIMEOUT_SECS) as u64),
                    last_run: None,
                });
            }
        }
    }
    (out, ids)
}

fn scripts_dir() -> Option<PathBuf> {
    crate::state::persistence::app_data_dir().map(|p| p.join("watch-scripts"))
}

/// Script and state files whose follow-up is gone — delivered, cancelled, expired and cleared,
/// closed with its tab. Ids are kept for as long as ANY tab holds the follow-up, so a reload
/// (which moves it under the same id) keeps its state.
fn sweep(ids: &HashSet<String>) {
    let Some(dir) = scripts_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if !ids.contains(stem) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Waiting scripts whose kind and host disagree (`kind_host_agree`), anywhere — archived tabs
/// included, since nothing will ever run them.
fn lost_host(app_data: &AppData) -> Vec<String> {
    app_data
        .windows
        .iter()
        .flat_map(|w| w.workspaces.iter())
        .flat_map(|ws| ws.panes.iter().flat_map(|p| p.tabs.iter()).chain(ws.archived_tabs.iter()))
        .flat_map(|t| t.follow_ups.iter())
        .filter(|f| is_waiting_script(f) && !kind_host_agree(f))
        .map(|f| f.id.clone())
        .collect()
}

/// The loop. Spawned once at setup; idles cheaply when nothing is waiting.
pub async fn watch_loop(state: Arc<AppState>, app: tauri::AppHandle) {
    let mut ticker = tokio::time::interval(Duration::from_secs(LOOP_SECS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_sweep: Option<Instant> = None;
    loop {
        ticker.tick().await;
        let (live, candidates, ids, lost) = {
            let app_data = state.app_data.read();
            let (c, ids) = collect(&app_data);
            (app_data.preferences.follow_ups_live(), c, ids, lost_host(&app_data))
        };
        // Told once, as broken, rather than left to wait out its week for a run that can't come.
        for id in lost {
            let c = Candidate {
                id,
                tab_id: String::new(),
                script: String::new(),
                cwd: String::new(),
                host: None,
                every: Duration::ZERO,
                timeout: Duration::ZERO,
                last_run: None,
            };
            meet(&state, &app, &c, LOST_HOST.to_string(), None);
        }
        // A running entry stays until its run ends, so MAX_RUNNING still counts it.
        runs().lock().retain(|id, r| ids.contains(id) || r.status.running);
        // In line, before this pass starts anything: a sweep running beside the runs could take
        // the files of a follow-up created after the snapshot it was given. It is one small
        // directory listing.
        if last_sweep.is_none_or(|t| t.elapsed() >= Duration::from_secs(SWEEP_SECS)) {
            last_sweep = Some(Instant::now());
            sweep(&ids);
        }
        // Off means held (§4): nothing runs, and nothing is lost.
        if !live {
            continue;
        }
        let mut map = runs().lock();
        let mut running = map.values().filter(|r| r.status.running).count();
        for mut c in candidates {
            let r = map.entry(c.id.clone()).or_default();
            if r.status.running || r.started.is_some_and(|t| t.elapsed() < c.every) {
                continue;
            }
            if running >= MAX_RUNNING {
                r.status.slot_waits += 1;
                continue;
            }
            r.started = Some(Instant::now());
            // A gap in its runs (a parked workspace, the Overlord off, the Mac asleep) is time
            // nobody watched the routes: `stranded`'s clock starts over rather than count it.
            let gap_ms = 2 * c.every.as_millis() as i64 + 60_000;
            if r.last_start > 0 && now_ms() - r.last_start > gap_ms {
                r.no_tunnel_from = 0;
            }
            c.last_run = (r.last_start > 0).then_some(r.last_start / 1000);
            r.note_start(now_ms());
            r.status.running = true;
            running += 1;
            let (state, app) = (state.clone(), app.clone());
            tauri::async_runtime::spawn(async move { run_and_record(state, app, c).await });
        }
    }
}

async fn run_and_record(state: Arc<AppState>, app: tauri::AppHandle, c: Candidate) {
    let began = Instant::now();
    // `was_unreachable`: no run happened for want of a connection — a stranded run (`stranded`)
    // included. `no_tunnel`: no tunnel it could use, WHILE another route to its user@host was
    // open (`tunnel_to_same_label`) — the only time `stranded` counts. An outage nothing reaches
    // the host through is a plain wait, however long.
    let (outcome, was_unreachable, no_tunnel) = match (&c.host, scripts_dir()) {
        (Some(host), _) => match tunnel_args(&state, host) {
            // Its own tunnel failing (a saturated host refusing new sessions) is a plain wait,
            // never `stranded`: re-scheduling would land it on that same tunnel.
            Some((tunnel_key, ssh_args)) => {
                let o = remote::execute(&c, &tunnel_key, &ssh_args).await;
                let u = matches!(o, Outcome::Unreachable(_));
                (o, u, false)
            }
            None => {
                let why = format!(
                    "maiTerm has no connection to {} — it runs once an ssh tab to it is open",
                    host_label(host)
                );
                let other_route = tunnel_to_same_label(&state, host).is_some();
                (stranded(&state, &c, Outcome::Unreachable(why)), true, other_route)
            }
        },
        (None, Some(dir)) => (execute(&c, &dir).await, false, false),
        (None, None) => (Outcome::Broken("maiTerm has no data folder to run it from".into()), false, false),
    };
    let met = {
        let mut map = runs().lock();
        let r = map.entry(c.id.clone()).or_default();
        r.status.running = false;
        r.status.last_run_at = Some(crate::commands::workspace::iso_now());
        r.status.last_duration_ms = Some(began.elapsed().as_millis() as u64);
        // A stranded run (`stranded`) didn't run either: the unreachable streak the list shows
        // goes on.
        if !was_unreachable {
            r.unreachable_from = 0;
            r.status.unreachable_since = None;
        }
        // `stranded`'s own clock (`no_tunnel`). It keeps going through a stranded run, so the
        // next runs break at once and three wake the agent two runs later.
        if !no_tunnel {
            r.no_tunnel_from = 0;
        } else if r.no_tunnel_from == 0 {
            r.no_tunnel_from = now_ms();
        }
        match &outcome {
            Outcome::Met(out) => {
                r.status.last_result = Some("met".into());
                r.status.detail = None;
                r.status.broken_runs = 0;
                Some(("it passed".to_string(), Some(out.clone()).filter(|s| !s.is_empty())))
            }
            Outcome::NotYet => {
                r.status.last_result = Some("not_yet".into());
                r.status.detail = None;
                r.status.broken_runs = 0;
                None
            }
            Outcome::Unreachable(why) => {
                // `broken_runs` untouched: a host that comes and goes neither breaks nor clears it.
                r.status.last_result = Some("unreachable".into());
                r.status.detail = Some(why.clone());
                if r.unreachable_from == 0 {
                    r.unreachable_from = now_ms();
                    r.status.unreachable_since = Some(crate::commands::workspace::iso_now());
                }
                None
            }
            Outcome::Broken(why) => {
                r.status.last_result = Some("broken".into());
                r.status.detail = Some(why.clone());
                r.status.broken_runs += 1;
                (r.status.broken_runs >= BROKEN_AFTER).then(|| {
                    // The frontend's `whenText` matches the start ("it BROKE", `BROKE_PREFIX`).
                    (format!("it BROKE instead — {why}, on {BROKEN_AFTER} runs in a row — so the condition was never checked"), None)
                })
            }
        }
    };
    if let Some((outcome, report)) = met {
        meet(&state, &app, &c, outcome, report);
    }
}

/// How long a remote watch may go unrun while maiTerm HAS a connection to its user@host before
/// its runs count as broken.
const STRANDED_AFTER_MS: i64 = 10 * 60 * 1000;

/// Called only when `tunnel_args` found NO tunnel for the watch. An unreachable run is the
/// host's fault only while there is no way to it. When every run for `STRANDED_AFTER_MS` has
/// found no tunnel it can use while maiTerm held a connection to the same user@host by another
/// route (`Run::no_tunnel_from`), and it still does, the fault is the
/// watch's (or maiTerm's), and waiting won't mend it: it counts as broken, so three of them wake
/// the agent instead of "unreachable" standing forever beside an open tab.
fn stranded(state: &AppState, c: &Candidate, outcome: Outcome) -> Outcome {
    let (Outcome::Unreachable(why), Some(host)) = (&outcome, &c.host) else { return outcome };
    let from = runs().lock().get(&c.id).map_or(0, |r| r.no_tunnel_from);
    if from == 0 || now_ms() - from < STRANDED_AFTER_MS {
        return outcome;
    }
    let Some(label) = tunnel_to_same_label(state, host) else { return outcome };
    Outcome::Broken(format!(
        "it has not run for {} minutes although maiTerm is connected to {label} ({why}). Cancel it and schedule it again from a tab connected to {label}",
        (now_ms() - from) / 60_000
    ))
}

/// Mark it met wherever it now is — the tab may have moved workspace or window since the pass
/// that started the run — and tell that window's frontend.
fn meet(state: &Arc<AppState>, app: &tauri::AppHandle, c: &Candidate, outcome: String, report: Option<String>) {
    let mut app_data = state.app_data.write();
    // (window label, workspace id, tab id, list) of the tab that holds it NOW. Never `c.tab_id`:
    // a reload during the run moved the follow-up to a tab with a new id, and an event naming the
    // old one is mirrored nowhere — the window would never see it met (review of afaafbc).
    let mut hit: Option<(String, String, String, Vec<FollowUp>)> = None;
    'find: for w in app_data.windows.iter_mut() {
        for ws in w.workspaces.iter_mut() {
            let tab = ws.panes.iter_mut().flat_map(|p| p.tabs.iter_mut())
                .chain(ws.archived_tabs.iter_mut())
                .find(|t| t.follow_ups.iter().any(|f| f.id == c.id));
            if let Some(tab) = tab {
                if crate::commands::workspace::meet_follow_up(
                    &mut tab.follow_ups, &c.id, crate::commands::workspace::iso_now(), outcome.clone(), report.clone(),
                ) {
                    hit = Some((w.label.clone(), ws.id.clone(), tab.id.clone(), tab.follow_ups.clone()));
                }
                break 'find;
            }
        }
    }
    let Some((label, workspace_id, tab_id, list)) = hit else { return };
    let data_clone = app_data.clone();
    drop(app_data);
    if let Err(e) = crate::state::save_state(&data_clone) {
        log::error!("follow-ups: saving the met watch script {} failed: {e}", short(&c.id));
    }
    log::info!("follow-ups: watch script {} on tab {} is due — {outcome}", short(&c.id), short(&tab_id));
    let _ = app.emit_to(
        label.as_str(),
        CHANGED_EVENT,
        serde_json::json!({ "workspace_id": workspace_id, "tab_id": tab_id, "follow_ups": list }),
    );
}

fn short(id: &str) -> &str {
    &id[..8.min(id.len())]
}

/// Printable text: control characters out (newline and tab kept), trimmed, capped. It ends up in
/// a bracketed paste (the envelope), where an ESC could end the paste early.
fn clean(bytes: &[u8], max_chars: usize, tail: bool) -> String {
    let s = String::from_utf8_lossy(bytes);
    let s: String = s.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect();
    let s = s.trim();
    let n = s.chars().count();
    if n <= max_chars {
        return s.to_string();
    }
    if tail {
        format!("…{}", s.chars().skip(n - max_chars).collect::<String>())
    } else {
        format!("{}…", s.chars().take(max_chars).collect::<String>())
    }
}

/// The user's login PATH, read once. maiTerm launched from the Finder has only the system PATH,
/// and a watch script calling `gh` or `jq` needs what the user's own terminal has.
/// Windows has no login shell to ask: the PATH a new terminal would get is the one stored in the
/// registry (machine, then user), which is what `windows_setup` reads for every tab.
#[cfg(windows)]
pub(crate) async fn login_path() -> String {
    static PATH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    PATH.get_or_init(|| async {
        tokio::task::spawn_blocking(crate::windows_setup::fresh_path)
            .await
            .unwrap_or_else(|_| std::env::var("PATH").unwrap_or_default())
    })
    .await
    .clone()
}

#[cfg(not(windows))]
pub(crate) async fn login_path() -> String {
    static PATH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    PATH.get_or_init(|| async {
        const FALLBACK: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut cmd = tokio::process::Command::new(shell);
        // A marker, because a login profile may print things of its own.
        cmd.args(["-l", "-c", "printf '\\n__MAITERM_PATH__%s' \"$PATH\""])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout)
                .rsplit_once("__MAITERM_PATH__")
                .map(|(_, p)| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| FALLBACK.into()),
            _ => FALLBACK.into(),
        }
    })
    .await
    .clone()
}

/// A tab's recorded folder is often home-relative (`last_cwd` = "~/repo"). A Windows folder
/// arrives already in Windows' own spelling: the frontend converts Git Bash's `/c/…` once, when
/// the follow-up is made (`localScriptFolder`), so approvals and Move project see the same path.
fn expand_home(cwd: &str) -> PathBuf {
    match (cwd.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(cwd),
    }
}

/// Git Bash on Windows, as a watch run uses it: the user's own `CLAUDE_CODE_GIT_BASH_PATH` (which
/// Claude honours too) when it names a file, else the full search, PATH included — this runs off
/// the main thread, so the walk that spawns must avoid is fine here.
#[cfg(windows)]
async fn watch_git_bash() -> Option<String> {
    if let Some(p) = std::env::var("CLAUDE_CODE_GIT_BASH_PATH").ok().filter(|p| Path::new(p).is_file()) {
        return Some(p);
    }
    tokio::task::spawn_blocking(crate::windows_setup::git_bash).await.ok().flatten()
}

/// A Windows path as Git Bash can take it as an argument or a variable: forward slashes
/// ("C:/Users/ann/x.sh"), which its runtime opens like the native spelling.
#[cfg(any(windows, test))]
fn bash_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(r: Option<R>) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    if let Some(r) = r {
        let _ = r.take(OUTPUT_CAP).read_to_end(&mut buf).await;
    }
    buf
}

/// What the script's exit status means (the contract in the module header).
fn outcome_of(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Outcome {
    match code {
        Some(0) => Outcome::Met(clean(stdout, REPORT_CHARS, false)),
        Some(1) => Outcome::NotYet,
        code => {
            let why = code.map_or_else(|| "it was killed by a signal".to_string(), |n| format!("exit {n}"));
            let err = clean(stderr, STDERR_CHARS, true);
            Outcome::Broken(if err.is_empty() { why } else { format!("{why}: {err}") })
        }
    }
}

/// A kill-on-close job object holding one run's processes: Windows' process group. Dropping it
/// terminates everything still in it — the script, the Git Bash launcher's real shell, and
/// whatever they started — so no exit path leaves anything behind.
#[cfg(windows)]
struct RunJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for RunJob {}

#[cfg(windows)]
impl RunJob {
    fn new() -> Result<Self, String> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: plain Win32 calls on a handle this function owns; the struct is zeroed POD.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(format!("could not create a job object: {}", std::io::Error::last_os_error()));
            }
            let job = RunJob(h);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return Err(format!("could not set up the job object: {}", std::io::Error::last_os_error()));
            }
            Ok(job)
        }
    }

    /// Put a process that was started suspended into the job, then let it run. Assigning before
    /// its first instruction is what makes "everything it starts" true: a child created before
    /// the assignment would be outside the job.
    fn adopt_and_resume(&self, process: std::os::windows::io::RawHandle, pid: u32) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
        // SAFETY: `process` is the live child's handle (owned by tokio's Child, which outlives
        // this call); every handle opened here is closed here.
        unsafe {
            if AssignProcessToJobObject(self.0, process as _) == 0 {
                return Err(format!("could not put it in a job object: {}", std::io::Error::last_os_error()));
            }
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Err(format!("could not list its threads: {}", std::io::Error::last_os_error()));
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = 0;
            let mut more = Thread32First(snap, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !t.is_null() {
                        if ResumeThread(t) != u32::MAX {
                            resumed += 1;
                        }
                        CloseHandle(t);
                    }
                }
                more = Thread32Next(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
            if resumed == 0 {
                return Err("could not start it: its thread wouldn't resume".into());
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
impl Drop for RunJob {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the handle is ours and closed exactly once.
        unsafe {
            TerminateJobObject(self.0, 1);
            CloseHandle(self.0);
        }
    }
}

/// One run on Windows: the same contract as on macOS and Linux, run by Git Bash — the shell
/// maiTerm's Claude setup already requires there, and the one an agent's POSIX script means —
/// inside a kill-on-close job object in place of a process group.
#[cfg(windows)]
async fn execute(c: &Candidate, dir: &Path) -> Outcome {
    use std::process::Stdio;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    // bash.exe is a console program: without this every run would flash a console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if let Err(e) = std::fs::create_dir_all(dir) {
        return Outcome::Broken(format!("could not create {}: {e}", dir.display()));
    }
    let script_path = dir.join(format!("{}.sh", c.id));
    let state_path = dir.join(format!("{}.state", c.id));
    // Written on every run from the stored text — the approved text is the only one that runs.
    if let Err(e) = std::fs::write(&script_path, &c.script) {
        return Outcome::Broken(format!("could not write the script: {e}"));
    }
    if !state_path.exists() {
        let _ = std::fs::write(&state_path, b"");
    }
    let cwd = expand_home(&c.cwd);
    if !cwd.is_dir() {
        return Outcome::Broken(format!("its folder {} no longer exists", c.cwd));
    }
    let Some(bash) = watch_git_bash().await else {
        return Outcome::Broken(
            "watch scripts on Windows run under Git Bash, and maiTerm can't find Git for Windows (set CLAUDE_CODE_GIT_BASH_PATH to its bin\\bash.exe if it's installed somewhere unusual)".into(),
        );
    };

    let mut cmd = tokio::process::Command::new(&bash);
    // A shebang names its own interpreter; Git Bash's runtime honours one when the file is run
    // as a program, which `exec` does. Without one, the file is bash's script.
    if c.script.starts_with("#!") {
        cmd.args(["-c", "exec \"$0\""]).arg(bash_path(&script_path));
    } else {
        cmd.arg(bash_path(&script_path));
    }
    cmd.current_dir(&cwd)
        .env_clear()
        .env("PATH", login_path().await)
        .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()))
        .env("MAITERM_WATCH_STATE", bash_path(&state_path))
        .env("MAITERM_WATCH_LAST_RUN", c.last_run.map(|t| t.to_string()).unwrap_or_default())
        .env("MAITERM_TAB_ID", &c.tab_id);
    if let Some(home) = dirs::home_dir() {
        cmd.env("HOME", bash_path(&home));
    }
    // What Windows programs need to start at all (SystemRoot above all), and the user's own
    // folders — still never the agent's environment.
    for key in [
        "SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "TEMP", "TMP", "USERPROFILE",
        "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles",
        "ProgramFiles(x86)", "ProgramW6432", "CommonProgramFiles", "CommonProgramFiles(x86)",
        "CommonProgramW6432", "USERNAME", "USERDOMAIN", "COMPUTERNAME", "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE", "OS",
    ] {
        if let Ok(v) = std::env::var(key) {
            cmd.env(key, v);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .kill_on_drop(true);

    let job = match RunJob::new() {
        Ok(j) => j,
        Err(e) => return Outcome::Broken(e),
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::Broken(format!("it could not start: {e}")),
    };
    let adopted = match (child.raw_handle(), child.id()) {
        (Some(h), Some(pid)) => job.adopt_and_resume(h, pid),
        _ => Err("it exited before it could start".into()),
    };
    if let Err(e) = adopted {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Outcome::Broken(e);
    }
    let out_task = tokio::spawn(read_capped(child.stdout.take()));
    let err_task = tokio::spawn(read_capped(child.stderr.take()));

    let status = tokio::time::timeout(c.timeout, child.wait()).await;
    // Whatever happened, nothing the script started outlives it.
    drop(job);
    let status = match status {
        Ok(Ok(s)) => Some(s),
        Ok(Err(e)) => return Outcome::Broken(format!("waiting for it failed: {e}")),
        Err(_) => {
            let _ = child.wait().await;
            None
        }
    };
    let grab = |t: tokio::task::JoinHandle<Vec<u8>>| async move {
        tokio::time::timeout(Duration::from_secs(1), t).await.ok().and_then(|r| r.ok()).unwrap_or_default()
    };
    let (stdout, stderr) = (grab(out_task).await, grab(err_task).await);
    let Some(status) = status else {
        return Outcome::Broken(format!("it timed out after {}s", c.timeout.as_secs()));
    };
    outcome_of(status.code(), &stdout, &stderr)
}

/// One run, its script and state files in `dir`.
#[cfg(unix)]
async fn execute(c: &Candidate, dir: &Path) -> Outcome {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    if let Err(e) = std::fs::create_dir_all(dir) {
        return Outcome::Broken(format!("could not create {}: {e}", dir.display()));
    }
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let script_path = dir.join(format!("{}.sh", c.id));
    let state_path = dir.join(format!("{}.state", c.id));
    // Written on every run from the stored text — the approved text is the only one that runs.
    if let Err(e) = std::fs::write(&script_path, &c.script)
        .and_then(|_| std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700)))
    {
        return Outcome::Broken(format!("could not write the script: {e}"));
    }
    if !state_path.exists() {
        let _ = std::fs::write(&state_path, b"");
        let _ = std::fs::set_permissions(&state_path, std::fs::Permissions::from_mode(0o600));
    }
    let cwd = expand_home(&c.cwd);
    if !cwd.is_dir() {
        return Outcome::Broken(format!("its folder {} no longer exists", c.cwd));
    }

    // With a shebang it runs as itself; without, under sh.
    let mut cmd = if c.script.starts_with("#!") {
        tokio::process::Command::new(&script_path)
    } else {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg(&script_path);
        cmd
    };
    cmd.current_dir(&cwd)
        .env_clear()
        .env("PATH", login_path().await)
        .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()))
        .env("MAITERM_WATCH_STATE", &state_path)
        .env("MAITERM_WATCH_LAST_RUN", c.last_run.map(|t| t.to_string()).unwrap_or_default())
        .env("MAITERM_TAB_ID", &c.tab_id);
    if let Some(home) = dirs::home_dir() {
        cmd.env("HOME", home);
    }
    for key in ["USER", "LOGNAME", "TMPDIR", "SHELL"] {
        if let Ok(v) = std::env::var(key) {
            cmd.env(key, v);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::Broken(format!("it could not start: {e}")),
    };
    let pgid = child.id().map(|p| p as libc::pid_t);
    let out_task = tokio::spawn(read_capped(child.stdout.take()));
    let err_task = tokio::spawn(read_capped(child.stderr.take()));
    let kill_group = || {
        if let Some(pg) = pgid {
            // SAFETY: signalling a process group this run created (process_group(0) made the
            // child its leader); a stale id at worst names an empty group.
            unsafe { libc::killpg(pg, libc::SIGKILL) };
        }
    };

    let status = tokio::time::timeout(c.timeout, child.wait()).await;
    // Whatever happened, nothing the script started outlives it.
    kill_group();
    let status = match status {
        Ok(Ok(s)) => Some(s),
        Ok(Err(e)) => return Outcome::Broken(format!("waiting for it failed: {e}")),
        Err(_) => {
            let _ = child.wait().await;
            None
        }
    };
    // A process that left the group (setsid) can still hold the pipes open: don't wait on it.
    let grab = |t: tokio::task::JoinHandle<Vec<u8>>| async move {
        tokio::time::timeout(Duration::from_secs(1), t).await.ok().and_then(|r| r.ok()).unwrap_or_default()
    };
    let (stdout, stderr) = (grab(out_task).await, grab(err_task).await);

    let Some(status) = status else {
        return Outcome::Broken(format!("it timed out after {}s", c.timeout.as_secs()));
    };
    outcome_of(status.code(), &stdout, &stderr)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn health_reports_the_interval_actually_achieved_over_the_last_hour() {
        let mut r = Run::default();
        assert_eq!(r.view(0).mean_interval_secs, None);
        let t0 = 10 * HOUR_MS;
        // An old run, then four 55 s apart: the old one is outside the hour and doesn't count.
        r.note_start(t0 - 2 * HOUR_MS);
        for i in 0..4 {
            r.note_start(t0 + i * 55_000);
        }
        let v = r.view(t0 + 3 * 55_000);
        assert_eq!(v.runs_last_hour, 4);
        assert_eq!(v.mean_interval_secs, Some(55));
        // An hour later with no runs, nothing is "recent".
        assert_eq!(r.view(t0 + 3 * HOUR_MS).runs_last_hour, 0);
    }

    fn candidate(script: &str, cwd: &Path, timeout: u64) -> Candidate {
        Candidate {
            id: format!("test-{}", uuid::Uuid::new_v4()),
            tab_id: "tab".into(),
            script: script.into(),
            cwd: cwd.display().to_string(),
            host: None,
            every: Duration::from_secs(60),
            timeout: Duration::from_secs(timeout),
            last_run: Some(1_700_000_000),
        }
    }

    /// Never the real data folder: a scratch one per test.
    fn scratch() -> PathBuf {
        std::env::temp_dir().join(format!("maiterm-watch-test-{}", uuid::Uuid::new_v4()))
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn run(script: &str, timeout: u64) -> Outcome {
        let dir = scratch();
        let c = candidate(script, &std::env::temp_dir(), timeout);
        let o = execute(&c, &dir).await;
        cleanup(&dir);
        o
    }

    #[tokio::test]
    async fn exit_codes_mean_met_not_yet_and_broken() {
        let o = run("echo '3 new files'\nexit 0\n", 5).await;
        assert!(matches!(o, Outcome::Met(ref s) if s == "3 new files"));
        assert!(matches!(run("exit 1", 5).await, Outcome::NotYet));
        let o = run("echo oops >&2; exit 2", 5).await;
        assert!(matches!(o, Outcome::Broken(ref s) if s == "exit 2: oops"), "stderr rides along");
    }

    #[tokio::test]
    async fn a_shebang_runs_as_itself() {
        let o = run("#!/bin/bash\n[[ -n \"$BASH_VERSION\" ]] && echo bash\n", 5).await;
        assert!(matches!(o, Outcome::Met(ref s) if s == "bash"));
    }

    #[tokio::test]
    async fn state_persists_between_runs_and_the_environment_is_minimal() {
        let dir = scratch();
        let c = candidate(
            "n=$(cat \"$MAITERM_WATCH_STATE\"); n=$((${n:-0}+1)); echo $n > \"$MAITERM_WATCH_STATE\"\n\
             [ -z \"$MAITERM_TEST_LEAK\" ] || exit 3\n[ \"$n\" -ge 2 ] && { echo \"run $n after $MAITERM_WATCH_LAST_RUN\"; exit 0; }; exit 1\n",
            &std::env::temp_dir(),
            5,
        );
        std::env::set_var("MAITERM_TEST_LEAK", "maiTerm's own environment must not reach the script");
        let first = execute(&c, &dir).await;
        let second = execute(&c, &dir).await;
        cleanup(&dir);
        assert!(matches!(first, Outcome::NotYet));
        assert!(matches!(second, Outcome::Met(ref s) if s == "run 2 after 1700000000"), "the second run saw the first's state");
    }

    #[tokio::test]
    async fn a_timeout_is_broken_and_kills_what_it_started() {
        let marker = std::env::temp_dir().join(format!("watch-orphan-{}", uuid::Uuid::new_v4()));
        let script = format!("(sleep 2; touch '{}') &\nsleep 30\n", marker.display());
        let started = Instant::now();
        let o = run(&script, 1).await;
        assert!(matches!(o, Outcome::Broken(ref s) if s.contains("timed out")));
        assert!(started.elapsed() < Duration::from_secs(5), "the run was cut off");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists(), "the background child died with the group");
    }

    #[tokio::test]
    async fn a_background_child_does_not_outlive_a_finished_run() {
        let marker = std::env::temp_dir().join(format!("watch-orphan-{}", uuid::Uuid::new_v4()));
        let script = format!("(sleep 1; touch '{}') &\nexit 1\n", marker.display());
        assert!(matches!(run(&script, 5).await, Outcome::NotYet));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn a_missing_folder_is_broken() {
        let dir = scratch();
        let c = candidate("exit 0", Path::new("/nonexistent/maiterm-watch"), 5);
        let o = execute(&c, &dir).await;
        cleanup(&dir);
        assert!(matches!(o, Outcome::Broken(ref s) if s.contains("no longer exists")));
    }

    #[test]
    fn a_home_relative_folder_is_expanded() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~/repo"), home.join("repo"));
        assert_eq!(expand_home("/abs"), PathBuf::from("/abs"));
        assert_eq!(expand_home("~bob/x"), PathBuf::from("~bob/x"), "another user's home is not ours");
    }

    #[test]
    fn output_is_cleaned_and_capped() {
        assert_eq!(clean(b"\x1b[201~hi\r\n", 100, false), "[201~hi");
        assert_eq!(clean(b"abcdef", 3, false), "abc…");
        assert_eq!(clean(b"abcdef", 3, true), "…def");
    }

    fn tunnel(state: &AppState, key: &str) {
        state.ssh_tunnels.write().insert(
            key.into(),
            crate::state::app_state::SshTunnel { pid: 1, remote_port: 1, host_key: key.into(), tab_ids: Default::default(), ssh_args: key.into() },
        );
    }

    #[test]
    fn normalized_watch_prefers_the_route_with_the_original_option_order() {
        let state = AppState::new();
        let routes = ["-o HostName=a -o HostName=b alias", "-o HostName=b -o HostName=a alias"];
        for route in routes {
            tunnel(&state, route);
        }
        for route in routes {
            let stored = format!("-C {route}");
            assert_eq!(tunnel_args(&state, &stored).unwrap().0, route);
        }
    }

    /// The root@eca DDoS watch (2026-11-18): created while `alias ssh='ssh -x -C'` grew the tab's
    /// saved command, it kept the grown spelling after the fix, and never found its tunnel again.
    #[test]
    fn a_watch_finds_a_tunnel_whose_spelling_differs_only_in_inert_options() {
        let state = AppState::new();
        tunnel(&state, "-x -C root@eca");
        for stored in [
            "-x -C -o ControlMaster=no -x -C root@eca",
            "-x -C -o ControlMaster=no -x -C -o ControlMaster=no -x -C root@eca",
            "root@eca",
            "-tt -XC -v -o ServerAliveInterval=10 root@eca",
        ] {
            assert_eq!(tunnel_args(&state, stored).map(|(k, _)| k).as_deref(), Some("-x -C root@eca"), "{stored}");
        }
        // The exact spelling wins over a merely equivalent one.
        tunnel(&state, "-x -C -o ControlMaster=no root@eca");
        assert_eq!(
            tunnel_args(&state, "-x -C -o ControlMaster=no root@eca").map(|(k, _)| k).as_deref(),
            Some("-x -C -o ControlMaster=no root@eca")
        );
    }

    /// Anything that can change where ssh goes, or as whom, keeps two spellings apart.
    #[test]
    fn a_watch_never_borrows_a_tunnel_that_may_go_elsewhere() {
        let state = AppState::new();
        tunnel(&state, "-x -C root@eca");
        for other in [
            "-J bastion root@eca",
            "-i ~/.ssh/other root@eca",
            "-p 2222 root@eca",
            "-o HostName=10.0.0.9 root@eca",
            "-F ~/.ssh/alt root@eca",
            "-x -C enagic@eca",
            "-l enagic eca",
            "-x -C root@nova2",
        ] {
            assert!(tunnel_args(&state, other).is_none(), "{other}");
        }
        assert_eq!(tunnel_to_same_label(&state, "-J bastion root@eca").as_deref(), Some("root@eca"));
        assert_eq!(tunnel_to_same_label(&state, "-x -C enagic@eca"), None);
    }

    /// Unreachable for ten minutes while maiTerm holds a connection to the same user@host is
    /// broken, so three runs wake the agent; with no connection at all it waits, as before.
    #[test]
    fn an_unreachable_watch_beside_an_open_connection_breaks_after_ten_minutes() {
        let state = AppState::new();
        let mut c = Candidate {
            id: format!("stranded-{}", uuid::Uuid::new_v4()),
            tab_id: "t".into(),
            script: "exit 1".into(),
            cwd: "/root".into(),
            host: Some("-J bastion root@eca".into()),
            every: Duration::from_secs(15),
            timeout: Duration::from_secs(10),
            last_run: None,
        };
        let unreachable = || Outcome::Unreachable("no tunnel".into());
        runs().lock().entry(c.id.clone()).or_default().no_tunnel_from = now_ms() - STRANDED_AFTER_MS - 1000;
        // No connection to root@eca at all: still just unreachable.
        assert!(matches!(stranded(&state, &c, unreachable()), Outcome::Unreachable(_)));
        tunnel(&state, "-x -C root@eca");
        assert!(matches!(stranded(&state, &c, unreachable()), Outcome::Broken(_)));
        // A fresh streak waits its ten minutes first.
        runs().lock().get_mut(&c.id).unwrap().no_tunnel_from = now_ms() - 1000;
        assert!(matches!(stranded(&state, &c, unreachable()), Outcome::Unreachable(_)));
        // A local script is never stranded.
        c.host = None;
        runs().lock().get_mut(&c.id).unwrap().no_tunnel_from = now_ms() - STRANDED_AFTER_MS - 1000;
        assert!(matches!(stranded(&state, &c, unreachable()), Outcome::Unreachable(_)));
        runs().lock().remove(&c.id);
    }

    /// A `due.host` (or a Files root) persisted before ssh args were shell words keeps its old
    /// spelling; the tunnel to that host is keyed in the new one. Same words, same host.
    #[test]
    fn a_host_stored_before_quoting_still_finds_its_tunnel_and_its_approval() {
        let olds = [
            // Each is spelled anew (quoted); the same words, so still the same host.
            "-i C:\\Users\\me\\.ssh\\id ews@nova",
            "-J ews@[fe80::1]:22 nova",
            "-L [::1]:5432:db:5432 nova",
            "-o SendEnv=LC_* nova",
            "-o HostKeyAlgorithms=^ssh-ed25519 nova",
        ];
        for old in olds {
            let new = connect_args(old);
            assert!(same_host(old, &new) && same_host(&new, old), "{old}");
            assert!(!same_host(old, "ews@nova"));

            let state = AppState::new();
            state.ssh_tunnels.write().insert(
                new.clone(),
                crate::state::app_state::SshTunnel { pid: 1, remote_port: 1, host_key: new.clone(), tab_ids: Default::default(), ssh_args: new.clone() },
            );
            assert_eq!(tunnel_args(&state, old).map(|(k, _)| k), Some(new.clone()), "{old}");

            // Approved before the upgrade, keyed by the stored spelling.
            let mut d = AppData::default();
            remember_approval(&mut d, &place(Some(old), "/srv"), "test -f done");
            let mut f = FollowUp {
                id: "f".into(),
                text: "t".into(),
                due: crate::state::workspace::FollowUpDue {
                    kind: REMOTE_KIND.into(),
                    host: Some(old.into()),
                    cwd: Some("/srv".into()),
                    script: Some("test -f done".into()),
                    ..Default::default()
                },
                author: "agent".into(),
                created_at: "2026-11-15T00:00:00Z".into(),
                expires_at: None,
            };
            assert!(follow_up_approved(&d, &f), "the stored follow-up: {old}");
            f.due.host = Some(new.clone());
            assert!(follow_up_approved(&d, &f), "a new follow-up to the same host: {new}");
            f.due.script = Some("rm -rf /".into());
            assert!(!follow_up_approved(&d, &f), "another script is still another approval");
            f.due.script = Some("test -f done".into());
            f.due.host = Some("ews@nova".into());
            assert!(!follow_up_approved(&d, &f), "another host is still another place");
        }

        // Words that join to an approved host's spelling are still another host: the key file
        // `id -J` and the host jump is not the key id through jump to nova.
        let mut d = AppData::default();
        let approved = "-i id -J jump nova";
        remember_approval(&mut d, &place(Some(approved), "/srv"), "test -f done");
        let mut f = FollowUp {
            id: "f".into(),
            text: "t".into(),
            due: crate::state::workspace::FollowUpDue {
                kind: REMOTE_KIND.into(),
                host: Some(approved.into()),
                cwd: Some("/srv".into()),
                script: Some("test -f done".into()),
                ..Default::default()
            },
            author: "agent".into(),
            created_at: "2026-11-15T00:00:00Z".into(),
            expires_at: None,
        };
        assert!(follow_up_approved(&d, &f));
        for other in ["-i 'id -J' jump nova", "-i 'id -J' jump"] {
            f.due.host = Some(other.into());
            assert!(!same_host(other, approved));
            assert!(!follow_up_approved(&d, &f), "a script approved for nova must not run on jump: {other}");
        }
    }

    /// The frontend's `remoteCommandIndex` asserts this same table (`REMOTE_AT` in
    /// sshArgsRoundTrip.test.ts): both must say where the remote command starts alike, or the
    /// frontend cuts a user's option after the host as if it were maiTerm's remote command.
    #[test]
    fn the_remote_command_starts_where_the_frontend_says() {
        let table: [(&str, usize); 10] = [
            ("ews@nova", 1),
            ("ews@nova uptime", 1),
            ("-p 2222 ews@nova uptime -l", 3),
            ("ews@nova -o SetEnv=MAITERM_PROFILE=dev", 3),
            ("ews@nova -o 'SendEnv=MAITERM_*' tmux", 3),
            ("nova -oSendEnv=MAITERM_X -p 2222", 4),
            ("-xCp2222 nova -t -J bastion ls", 5),
            ("-- nova uptime", 2),
            ("nova -- -p 1", 2),
            ("-p 2222", 2),
        ];
        for (args, at) in table {
            assert_eq!(remote_command_index(args), at, "{args}");
        }
    }

    #[test]
    fn approval_is_per_script_and_folder_and_capped() {
        let mut d = AppData::default();
        assert!(!is_approved(&d, "/a", "x"));
        remember_approval(&mut d, "/a", "x");
        assert!(is_approved(&d, "/a", "x"));
        assert!(!is_approved(&d, "/b", "x"), "another folder is another approval");
        assert!(!is_approved(&d, "/a", "x "), "one byte changed is another script");
        // The same folder on another machine is another place.
        assert_eq!(place(None, "/a"), "/a", "a local place is the bare folder, so old approvals hold");
        assert!(!is_approved(&d, &place(Some("ews@nova"), "/a"), "x"), "allowed here is not allowed on a server");
        remember_approval(&mut d, &place(Some("ews@nova"), "/a"), "y");
        assert!(!is_approved(&d, "/a", "y"), "nor the other way");
        assert!(!is_approved(&d, &place(Some("ews@nova2"), "/a"), "y"));
        // A remote script has its own kind, and runs only where kind and host agree.
        let mut f = FollowUp {
            id: "f".into(),
            text: "t".into(),
            due: crate::state::workspace::FollowUpDue { kind: "script".into(), ..Default::default() },
            author: "agent".into(),
            created_at: "2026-10-07T00:00:00Z".into(),
            expires_at: None,
        };
        assert_eq!(run_host(&f), Some(None), "a script with no host runs here");
        f.due.host = Some("ews@nova".into());
        assert_eq!(run_host(&f), None, "a script with a host runs nowhere — never here by default");
        f.due.kind = REMOTE_KIND.into();
        assert_eq!(run_host(&f), Some(Some("ews@nova".into())));
        f.due.host = None;
        assert_eq!(run_host(&f), None, "a remote script with no host runs nowhere");
        assert_eq!(host_label("-x -C ews@nova"), "ews@nova");
        assert_eq!(host_label("-p 2222 ews@nova"), "ews@nova (port 2222)");
        assert_eq!(host_label("-p2223 -i ~/.ssh/k localhost"), "localhost (port 2223)");
        // Options after the destination: the jump host, a key or a port is never "the host".
        assert_eq!(host_label("ews@nova -J bastion"), "ews@nova");
        assert_eq!(host_label("ews@nova -p 2222"), "ews@nova (port 2222)");
        assert_eq!(host_label("ews@nova -i ~/.ssh/k"), "ews@nova");
        assert_eq!(host_label("-xCp 2200 nova"), "nova (port 2200)");
        assert_eq!(host_label("-o Port=2223 localhost"), "localhost (port 2223)");
        assert_eq!(host_label("-l ews -o ProxyJump=b nova"), "ews@nova");
        assert_eq!(host_label("-J bastion ews@nova"), "ews@nova");
        // A key read back from the process table ends in maiTerm's own remote command, token and
        // all: none of it is where to connect, and none of it may be kept.
        let ps = "-t -o ControlMaster=no ews@nova export MAITERM_TAB_ID=t MAITERM_AUTH=secret; cd /srv && exec $SHELL -l";
        assert_eq!(connect_args(ps), "-o ControlMaster=no ews@nova");
        assert_eq!(host_label(ps), "ews@nova");
        assert_eq!(connect_args("ews@nova -J bastion uptime"), "ews@nova -J bastion");
        assert_eq!(connect_args("-x -C ews@nova"), "-x -C ews@nova");
        // Shell words: a quoted path is one option, and stays quoted in the key.
        let q = "-t -i '/Users/me/My Keys/id' -l ews nova 'cd /x && exec $SHELL -l'";
        assert_eq!(connect_args(q), "-i '/Users/me/My Keys/id' -l ews nova");
        assert_eq!(host_label(q), "ews@nova");
        assert_eq!(host_label("nova"), "nova");
        for i in 0..MAX_APPROVALS + 5 {
            remember_approval(&mut d, "/a", &i.to_string());
        }
        assert_eq!(d.approved_watch_scripts.len(), MAX_APPROVALS);
        assert!(!is_approved(&d, "/a", "x"), "the oldest went first");
        d.preferences.follow_ups_scripts_unattended = true;
        assert!(!is_approved(&d, "/z", "anything"), "the waiver is not an approval");
    }

    fn data_with_script(approved: bool, unattended: bool) -> AppData {
        let mut tab = crate::state::workspace::Tab::new("t".into());
        tab.follow_ups.push(FollowUp {
            id: "f".into(),
            text: "x".into(),
            due: crate::state::workspace::FollowUpDue {
                kind: "script".into(),
                script: Some("exit 1".into()),
                cwd: Some("/tmp".into()),
                approved,
                ..Default::default()
            },
            author: "agent".into(),
            created_at: "2026-10-01T00:00:00Z".into(),
            expires_at: None,
        });
        let mut d = AppData::default();
        let mut win = crate::state::workspace::WindowData::new("main".into());
        let mut ws = crate::state::workspace::Workspace::new("w".into());
        ws.panes[0].tabs.push(tab);
        win.workspaces.push(ws);
        d.windows.push(win);
        d.preferences.follow_ups_scripts_unattended = unattended;
        d
    }

    #[test]
    fn only_an_approval_or_the_live_waiver_runs_a_script() {
        let runs = |approved, unattended| !collect(&data_with_script(approved, unattended)).0.is_empty();
        assert!(!runs(false, false), "nobody said yes");
        assert!(runs(true, false), "the human approved it");
        assert!(runs(false, true), "the waiver is on");
        // ...and turning the waiver off withdraws it: nothing was stored on the script.
        assert!(!runs(false, false));
    }
}

/// Platform-free pieces of the Windows runner.
#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn bash_gets_forward_slashes() {
        assert_eq!(bash_path(Path::new(r"C:\Users\ann\x.sh")), "C:/Users/ann/x.sh");
    }
}

/// The Windows runner, for real: Git Bash is on every windows-latest CI runner, and the Test
/// workflow's Windows job is the only place this compiles and runs before a human tries it.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn candidate(script: &str, cwd: &Path, timeout: u64) -> Candidate {
        Candidate {
            id: format!("test-{}", uuid::Uuid::new_v4()),
            tab_id: "tab".into(),
            script: script.into(),
            cwd: cwd.display().to_string(),
            host: None,
            every: Duration::from_secs(60),
            timeout: Duration::from_secs(timeout),
            last_run: Some(1_700_000_000),
        }
    }

    fn scratch() -> PathBuf {
        std::env::temp_dir().join(format!("maiterm-watch-test-{}", uuid::Uuid::new_v4()))
    }

    async fn run_in(script: &str, cwd: &Path, timeout: u64) -> Outcome {
        let dir = scratch();
        let o = execute(&candidate(script, cwd, timeout), &dir).await;
        let _ = std::fs::remove_dir_all(&dir);
        o
    }

    async fn run(script: &str, timeout: u64) -> Outcome {
        run_in(script, &std::env::temp_dir(), timeout).await
    }

    /// Has the Windows process `pid` exited (waiting at most `secs` — a deadline that turns a
    /// hang into a failure, never a guess at how long a kill takes)?
    fn exited(pid: u32, secs: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: a handle opened and closed here.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true; // no such process any more
            }
            let r = WaitForSingleObject(h, secs * 1000);
            CloseHandle(h);
            r == WAIT_OBJECT_0
        }
    }

    #[tokio::test]
    async fn exit_codes_mean_met_not_yet_and_broken() {
        let o = run("echo '3 new files'\nexit 0\n", 20).await;
        assert!(matches!(o, Outcome::Met(ref s) if s == "3 new files"), "{o:?}");
        let o = run("exit 1", 20).await;
        assert!(matches!(o, Outcome::NotYet), "{o:?}");
        let o = run("echo oops >&2; exit 2", 20).await;
        assert!(matches!(o, Outcome::Broken(ref s) if s == "exit 2: oops"), "{o:?}");
    }

    #[tokio::test]
    async fn a_shebang_runs_as_itself() {
        // Perl ships with Git for Windows. Run by bash instead, this is a syntax error (exit 2).
        let o = run("#!/usr/bin/perl\nprint \"perl \" . ($] > 5 ? \"ok\" : \"old\") . \"\\n\"; exit 0;\n", 20).await;
        assert!(matches!(o, Outcome::Met(ref s) if s == "perl ok"), "{o:?}");
    }

    #[tokio::test]
    async fn the_environment_is_minimal() {
        std::env::set_var("MAITERM_TEST_LEAK", "maiTerm's own environment must not reach the script");
        let o = run("[ -z \"$MAITERM_TEST_LEAK\" ] || exit 3\n[ -n \"$SYSTEMROOT$SystemRoot\" ] || exit 4\necho ok\n", 20).await;
        assert!(matches!(o, Outcome::Met(ref s) if s == "ok"), "{o:?}");
    }

    #[tokio::test]
    async fn it_runs_in_the_tab_folder_with_state_and_posix_tools() {
        let folder = scratch();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("out.csv"), "a,b\n").unwrap();
        let dir = scratch();
        let c = candidate(
            "test -s out.csv || exit 3\nn=$(cat \"$MAITERM_WATCH_STATE\"); n=$((${n:-0}+1)); echo $n > \"$MAITERM_WATCH_STATE\"\n\
             [ \"$n\" -ge 2 ] && { echo \"run $n after $MAITERM_WATCH_LAST_RUN\"; exit 0; }; exit 1\n",
            &folder,
            20,
        );
        let first = execute(&c, &dir).await;
        let second = execute(&c, &dir).await;
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&folder);
        assert!(matches!(first, Outcome::NotYet), "{first:?}");
        assert!(matches!(second, Outcome::Met(ref s) if s == "run 2 after 1700000000"), "{second:?}");
    }

    /// Everything a run started is gone once it ends, finished or timed out: the job object.
    #[tokio::test]
    async fn nothing_it_started_outlives_it() {
        // A native Windows program in the background; its Windows pid is what the script prints.
        let o = run("ping -n 60 127.0.0.1 > /dev/null &\necho \"$(cat /proc/$!/winpid)\"\nexit 0\n", 20).await;
        let Outcome::Met(pid) = o else { panic!("{o:?}") };
        let pid: u32 = pid.trim().parse().expect("a pid");
        assert!(exited(pid, 10), "the background program outlived a finished run");

        let marker = scratch();
        let script = format!(
            "ping -n 60 127.0.0.1 > /dev/null &\ncat /proc/$!/winpid > '{}'\nsleep 60\n",
            bash_path(&marker)
        );
        let o = run(&script, 3).await;
        assert!(matches!(o, Outcome::Broken(ref s) if s.contains("timed out")), "{o:?}");
        let pid: u32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(&marker);
        assert!(exited(pid, 10), "the background program outlived a timed-out run");
    }
}
