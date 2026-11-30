use std::collections::HashMap;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use serde::{Deserialize, Serialize};

/// Capability-probe reply written back to the PTY in response to `OSC 7501 ; ? ST`.
///
/// Matches the OSC 7501 Program Status Protocol spec: advertises the canonical states
/// and blocked kinds, terminated with ST (`ESC \`). Must be written to the PTY BEFORE
/// `alacritty_terminal` processes any trailing `CSI c` (DA1) sentinel in the same read
/// chunk so probing clients always receive the 7501 reply before the DA1 response.
pub const OSC_7501_PROBE_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

const MAX_RECORDS: usize = 32;
const MAX_APP_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 120;
const MAX_MSG_CHARS: usize = 280;
const MAX_ID_CHARS: usize = 128;

/// High-level state reported by a program via OSC 7501.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgramState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Clear,
}

impl ProgramState {
    fn priority(self) -> u8 {
        match self {
            ProgramState::Blocked => 4,
            ProgramState::Error => 3,
            ProgramState::Working => 2,
            ProgramState::Done => 1,
            ProgramState::Idle => 0,
            ProgramState::Clear => 0,
        }
    }
}

/// Optional reason a program is in the `blocked` state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

/// Parsed OSC 7501 status update payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatusReport {
    pub state: ProgramState,
    pub kind: Option<BlockedKind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
    pub id: Option<String>,
}

/// Result of parsing the payload after `7501;`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc7501 {
    Probe,
    Report(ProgramStatusReport),
}

/// Reduced effective status of a terminal, emitted to the frontend and returned by backfill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramStatusSnapshot {
    pub state: ProgramState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<BlockedKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub updated_at: u64,
    pub active_count: usize,
}

/// Live program status for a tab, returned by `get_live_program_statuses`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabProgramStatus {
    pub tab_id: String,
    pub pty_id: String,
    pub status: ProgramStatusSnapshot,
}

/// Parse the data portion of `ESC ] 7501 ; <data> ST`.
pub fn parse_osc_7501(data: &str) -> Option<Osc7501> {
    if data == "?" {
        return Some(Osc7501::Probe);
    }
    if data.is_empty() {
        return None;
    }

    let mut state: Option<ProgramState> = None;
    let mut kind: Option<BlockedKind> = None;
    let mut progress: Option<u8> = None;
    let mut app: Option<String> = None;
    let mut title: Option<String> = None;
    let mut msg: Option<String> = None;
    let mut id: Option<String> = None;
    let mut id_present = false;

    for segment in data.split(':') {
        if segment.is_empty() {
            continue;
        }
        // split_once preserves '=' padding in Base64 values (title=, msg=).
        let Some((raw_key, raw_val)) = segment.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        match key.as_str() {
            "state" => {
                state = match val.to_ascii_lowercase().as_str() {
                    "idle" => Some(ProgramState::Idle),
                    "working" => Some(ProgramState::Working),
                    "blocked" => Some(ProgramState::Blocked),
                    "done" => Some(ProgramState::Done),
                    // Accept `failed` as a forgiving alias for canonical `error`.
                    "error" | "failed" => Some(ProgramState::Error),
                    "clear" => Some(ProgramState::Clear),
                    _ => return None,
                };
            }
            "kind" => {
                kind = match val.to_ascii_lowercase().as_str() {
                    "permission" => Some(BlockedKind::Permission),
                    "question" => Some(BlockedKind::Question),
                    "auth" => Some(BlockedKind::Auth),
                    _ => None,
                };
            }
            "progress" => {
                if let Ok(pct) = val.parse::<u16>() {
                    progress = Some(pct.min(100) as u8);
                }
            }
            "app" => {
                app = sanitize_inline(val, MAX_APP_CHARS);
            }
            "title" => {
                title = decode_base64_text(val, MAX_TITLE_CHARS);
            }
            "msg" => {
                msg = decode_base64_text(val, MAX_MSG_CHARS);
            }
            "id" => {
                id_present = true;
                id = sanitize_id(val);
            }
            _ => {
                // Ignore unknown keys for forward compatibility.
            }
        }
    }

    let state = state?;
    // A `state=clear` with an explicit `id=` whose value sanitized to empty (e.g. `id=///`)
    // must NOT fall through to clearing all unrelated records.
    if state == ProgramState::Clear && id_present && id.is_none() {
        return None;
    }
    Some(Osc7501::Report(ProgramStatusReport {
        state,
        kind,
        progress,
        app,
        title,
        msg,
        id,
    }))
}

fn decode_base64_text(raw: &str, max_chars: usize) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let decoded = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .or_else(|_| URL_SAFE.decode(raw))
        .or_else(|_| URL_SAFE_NO_PAD.decode(raw))
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    sanitize_inline(&text, max_chars)
}

fn sanitize_inline(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut count = 0usize;
    let mut prev_space = false;

    for ch in raw.chars() {
        let mapped = if ch == '\r' || ch == '\n' || ch == '\t' {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if mapped == ' ' {
            if out.is_empty() || prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(mapped);
        count += 1;
    }

    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn sanitize_id(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ID_CHARS)
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '/');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Clone)]
struct Record {
    state: ProgramState,
    kind: Option<BlockedKind>,
    progress: Option<u8>,
    app: Option<String>,
    title: Option<String>,
    msg: Option<String>,
    updated_at: u64,
    seq: u64,
}

/// Per-terminal tracker for OSC 7501 program status records.
///
/// Supports optional hierarchical `id` keys (e.g. `build/test`) for concurrent jobs in one
/// terminal, inheriting `app` from ancestor records and reducing active records to one
/// effective snapshot by urgency (`blocked > error > working > done > idle`).
#[derive(Debug, Default)]
pub struct ProgramStatusTracker {
    records: HashMap<String, Record>,
    seq: u64,
    /// `pty_stats.bytes_written` observed when the latest status was recorded. Used to
    /// distinguish a genuine new command (`OSC 133;B/C` after user input) from bash's
    /// phantom `PROMPT_COMMAND` DEBUG-trap `133;B` that fires immediately after a script
    /// exits with zero new input bytes.
    bytes_written_at_report: u64,
}

impl ProgramStatusTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a parsed OSC 7501 report. Returns `true` only if the effective snapshot changed.
    pub fn apply(&mut self, report: ProgramStatusReport, now_ms: u64, bytes_written: u64) -> bool {
        let before = self.snapshot();

        if report.state == ProgramState::Clear {
            match report.id {
                None => self.records.clear(),
                Some(ref id) => {
                    let prefix = format!("{id}/");
                    self.records.retain(|k, _| k != id && !k.starts_with(&prefix));
                }
            }
            return self.snapshot() != before;
        }

        let key = report.id.unwrap_or_default();
        let inherited_app = report.app.or_else(|| self.inherit_app(&key));
        let kind = if report.state == ProgramState::Blocked {
            report.kind
        } else {
            None
        };
        let progress = match report.state {
            ProgramState::Working | ProgramState::Blocked => report.progress,
            _ => None,
        };

        self.seq = self.seq.wrapping_add(1);
        self.bytes_written_at_report = bytes_written;

        self.records.insert(
            key,
            Record {
                state: report.state,
                kind,
                progress,
                app: inherited_app,
                title: report.title,
                msg: report.msg,
                updated_at: now_ms,
                seq: self.seq,
            },
        );

        while self.records.len() > MAX_RECORDS {
            if let Some(evict_key) = self.eviction_candidate() {
                self.records.remove(&evict_key);
            } else {
                break;
            }
        }

        self.snapshot() != before
    }

    /// Clear previous program status when the user starts a genuinely new command at the
    /// shell prompt (`OSC 133;B/C`). Ignores phantom `133;B` events emitted with no new
    /// PTY input since the last status report (bash `PROMPT_COMMAND` DEBUG-trap quirk).
    pub fn on_command_begin(&mut self, bytes_written: u64) -> bool {
        if self.records.is_empty() || bytes_written <= self.bytes_written_at_report {
            return false;
        }
        self.records.clear();
        true
    }

    /// When a command terminates via a fatal signal (e.g. Ctrl+C = 130, SIGKILL = 137,
    /// SIGTERM = 143), drop any in-flight `working` / `blocked` status so an interrupted
    /// script does not stay stuck active or waiting.
    pub fn on_command_exit(&mut self, exit_code: i32) -> bool {
        if !(129..=192).contains(&exit_code) || self.records.is_empty() {
            return false;
        }
        let before = self.records.len();
        self.records
            .retain(|_, r| r.state != ProgramState::Working && r.state != ProgramState::Blocked);
        self.records.len() != before
    }

    /// Explicitly clear all tracked records (e.g. user dismissed a stuck status or PTY closed).
    pub fn clear_all(&mut self) -> bool {
        if self.records.is_empty() {
            return false;
        }
        self.records.clear();
        true
    }

    /// Reduce all live records to the single highest-priority snapshot for this terminal.
    pub fn snapshot(&self) -> Option<ProgramStatusSnapshot> {
        let (win_key, win) = self.records.iter().max_by_key(|(_, r)| (r.state.priority(), r.seq))?;
        Some(ProgramStatusSnapshot {
            state: win.state,
            kind: win.kind,
            progress: win.progress,
            app: win.app.clone(),
            title: win.title.clone(),
            msg: win.msg.clone(),
            id: if win_key.is_empty() {
                None
            } else {
                Some(win_key.clone())
            },
            updated_at: win.updated_at,
            active_count: self.records.len(),
        })
    }

    fn inherit_app(&self, key: &str) -> Option<String> {
        // First keep this record's own previously reported `app` (e.g. progress updates
        // on `id=deploy` or `id=ci/test` that omit `app=`).
        if let Some(app) = self.records.get(key).and_then(|r| r.app.clone()) {
            return Some(app);
        }
        if key.is_empty() {
            return None;
        }
        // Walk ancestors: "a/b/c" -> "a/b", "a", "".
        let mut cursor = key;
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if let Some(app) = self.records.get(parent).and_then(|r| r.app.clone()) {
                return Some(app);
            }
            cursor = parent;
        }
        self.records.get("").and_then(|r| r.app.clone())
    }

    fn eviction_candidate(&self) -> Option<String> {
        self.records
            .iter()
            .min_by_key(|(_, r)| (r.state.priority(), r.seq))
            .map(|(k, _)| k.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_query() {
        assert_eq!(parse_osc_7501("?"), Some(Osc7501::Probe));
        assert_eq!(parse_osc_7501(""), None);
        assert_eq!(parse_osc_7501("?:states=idle"), None);
    }

    #[test]
    fn parses_full_blocked_report_with_base64_padding() {
        // "Apply 3 to add?" -> QXBwbHkgMyB0byBhZGQ/
        // "Terraform plan"  -> VGVycmFmb3JtIHBsYW4=  (contains '=' padding!)
        let data = "state=blocked:kind=permission:progress=50:app=terraform:id=infra/prod:title=VGVycmFmb3JtIHBsYW4=:msg=QXBwbHkgMyB0byBhZGQ/";
        let Osc7501::Report(r) = parse_osc_7501(data).expect("should parse") else {
            panic!("expected Report");
        };
        assert_eq!(r.state, ProgramState::Blocked);
        assert_eq!(r.kind, Some(BlockedKind::Permission));
        assert_eq!(r.progress, Some(50));
        assert_eq!(r.app.as_deref(), Some("terraform"));
        assert_eq!(r.id.as_deref(), Some("infra/prod"));
        assert_eq!(r.title.as_deref(), Some("Terraform plan"));
        assert_eq!(r.msg.as_deref(), Some("Apply 3 to add?"));
    }

    #[test]
    fn accepts_failed_alias_and_unpadded_or_urlsafe_base64() {
        // "Build failed — 2 errors" UTF-8 unpadded URL-safe
        let encoded = URL_SAFE_NO_PAD.encode("Build failed — 2 errors");
        let data = format!("state=failed:app=cargo:msg={encoded}:unknown_future_key=123");
        let Osc7501::Report(r) = parse_osc_7501(&data).expect("should parse") else {
            panic!("expected Report");
        };
        assert_eq!(r.state, ProgramState::Error);
        assert_eq!(r.app.as_deref(), Some("cargo"));
        assert_eq!(r.msg.as_deref(), Some("Build failed — 2 errors"));
    }

    #[test]
    fn rejects_missing_or_unknown_state() {
        assert_eq!(parse_osc_7501("app=cargo:progress=10"), None);
        assert_eq!(parse_osc_7501("state=bogus:app=cargo"), None);
    }

    #[test]
    fn clamps_progress_and_sanitizes_control_characters() {
        let nasty_msg = STANDARD.encode("Line1\n\x07\x1b[31mLine2\t\tend");
        let data = format!("state=working:progress=250:app=my\x07app:msg={nasty_msg}");
        let Osc7501::Report(r) = parse_osc_7501(&data).expect("should parse") else {
            panic!("expected Report");
        };
        assert_eq!(r.progress, Some(100));
        assert_eq!(r.app.as_deref(), Some("myapp"));
        assert_eq!(r.msg.as_deref(), Some("Line1 [31mLine2 end"));
    }

    #[test]
    fn tracker_prioritizes_blocked_over_working_and_inherits_app() {
        let mut tracker = ProgramStatusTracker::new();
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Working,
                kind: None,
                progress: Some(20),
                app: Some("ci".into()),
                title: None,
                msg: Some("Building".into()),
                id: Some("build".into()),
            },
            1000,
            10,
        );
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Blocked,
                kind: Some(BlockedKind::Auth),
                progress: None,
                app: None, // should inherit "ci" from ancestor "build"
                title: None,
                msg: Some("Sign in".into()),
                id: Some("build/deploy".into()),
            },
            2000,
            10,
        );

        let snap = tracker.snapshot().expect("snapshot");
        assert_eq!(snap.state, ProgramState::Blocked);
        assert_eq!(snap.kind, Some(BlockedKind::Auth));
        assert_eq!(snap.app.as_deref(), Some("ci"));
        assert_eq!(snap.id.as_deref(), Some("build/deploy"));
        assert_eq!(snap.active_count, 2);

        // Clearing ancestor "build" removes both "build" and "build/deploy".
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Clear,
                kind: None,
                progress: None,
                app: None,
                title: None,
                msg: None,
                id: Some("build".into()),
            },
            3000,
            10,
        );
        assert!(tracker.snapshot().is_none());
    }

    #[test]
    fn phantom_command_begin_does_not_wipe_done_status() {
        let mut tracker = ProgramStatusTracker::new();
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Done,
                kind: None,
                progress: None,
                app: Some("deploy".into()),
                title: None,
                msg: Some("Deployed".into()),
                id: None,
            },
            1000,
            500,
        );

        // Bash PROMPT_COMMAND phantom 133;B arrives with zero new input bytes: keep status!
        assert!(!tracker.on_command_begin(500));
        assert_eq!(tracker.snapshot().unwrap().state, ProgramState::Done);

        // User types a real command (bytes_written increases): clears cleanly.
        assert!(tracker.on_command_begin(504));
        assert!(tracker.snapshot().is_none());
    }

    #[test]
    fn signal_exit_clears_working_and_blocked_but_keeps_done_and_error() {
        let mut tracker = ProgramStatusTracker::new();
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Working,
                kind: None,
                progress: None,
                app: None,
                title: None,
                msg: None,
                id: None,
            },
            1000,
            10,
        );
        // Normal exit 0 does NOT clear (allows interactive printf testing and proper scripts).
        assert!(!tracker.on_command_exit(0));
        assert!(tracker.snapshot().is_some());
        // Ctrl+C (130) clears stuck working state.
        assert!(tracker.on_command_exit(130));
        assert!(tracker.snapshot().is_none());

        // Error state survives signal exit too (not in-flight).
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Error,
                kind: None,
                progress: None,
                app: None,
                title: None,
                msg: None,
                id: None,
            },
            2000,
            11,
        );
        assert!(!tracker.on_command_exit(130));
        assert_eq!(tracker.snapshot().unwrap().state, ProgramState::Error);
    }

    #[test]
    fn tracker_evicts_lowest_priority_oldest_when_over_cap() {
        let mut tracker = ProgramStatusTracker::new();
        tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Blocked,
                kind: Some(BlockedKind::Permission),
                progress: None,
                app: Some("important".into()),
                title: None,
                msg: None,
                id: Some("vip".into()),
            },
            1,
            0,
        );
        for i in 0..40 {
            tracker.apply(
                ProgramStatusReport {
                    state: ProgramState::Idle,
                    kind: None,
                    progress: None,
                    app: None,
                    title: None,
                    msg: None,
                    id: Some(format!("job-{i}")),
                },
                (i + 2) as u64,
                0,
            );
        }
        let snap = tracker.snapshot().unwrap();
        assert_eq!(snap.active_count, MAX_RECORDS);
        assert_eq!(snap.state, ProgramState::Blocked);
        assert_eq!(snap.id.as_deref(), Some("vip"));
    }

    #[test]
    fn preserves_own_app_for_named_id_and_skips_unchanged_lower_priority_emit() {
        let mut tracker = ProgramStatusTracker::new();
        assert!(tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Working,
                kind: None,
                progress: Some(10),
                app: Some("make".into()),
                title: None,
                msg: None,
                id: Some("ci".into()),
            },
            1000,
            0,
        ));
        assert!(tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Blocked,
                kind: Some(BlockedKind::Question),
                progress: None,
                app: Some("pytest".into()),
                title: None,
                msg: Some("Continue?".into()),
                id: Some("ci/test".into()),
            },
            2000,
            0,
        ));
        // Update on ci/test omitting app must keep "pytest", not regress to ancestor "make".
        assert!(tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Blocked,
                kind: Some(BlockedKind::Question),
                progress: Some(50),
                app: None,
                title: None,
                msg: Some("Continue?".into()),
                id: Some("ci/test".into()),
            },
            3000,
            0,
        ));
        let snap = tracker.snapshot().unwrap();
        assert_eq!(snap.app.as_deref(), Some("pytest"));

        // Lower-priority update on existing "ci" does not change the winning snapshot.
        assert!(!tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Working,
                kind: None,
                progress: Some(80),
                app: None,
                title: None,
                msg: None,
                id: Some("ci".into()),
            },
            4000,
            0,
        ));
        // Updating "ci" without `app` still kept its own `app` ("make") once "ci/test" clears.
        assert!(tracker.apply(
            ProgramStatusReport {
                state: ProgramState::Clear,
                kind: None,
                progress: None,
                app: None,
                title: None,
                msg: None,
                id: Some("ci/test".into()),
            },
            5000,
            0,
        ));
        let after = tracker.snapshot().unwrap();
        assert_eq!(after.id.as_deref(), Some("ci"));
        assert_eq!(after.app.as_deref(), Some("make"));
    }

    #[test]
    fn rejects_clear_with_malformed_empty_id_instead_of_clearing_all() {
        assert_eq!(parse_osc_7501("state=clear:id=///"), None);
        assert_eq!(parse_osc_7501("state=clear:id=/ /"), None);
        assert_eq!(parse_osc_7501("state=clear:id=\x07"), None);
        // Bare `state=clear` with no `id=` key still clears all.
        assert!(matches!(
            parse_osc_7501("state=clear"),
            Some(Osc7501::Report(ProgramStatusReport { state: ProgramState::Clear, id: None, .. }))
        ));
    }
}
