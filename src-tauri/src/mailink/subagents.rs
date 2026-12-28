//! Delegation roster for the maiLink chat surface (docs/mailink-protocol.md).
//!
//! A subagent — Claude Code's `Agent` tool — is the most common thing an agent does that takes
//! minutes, and until now it reached the phone as a single tool chip at launch and nothing after.
//! A five-minute review rendered as one line that never changed. This module reconstructs the
//! roster the same way `shells.rs` does for background shells, and the phone renders it the same
//! way: a strip with elapsed time.
//!
//! **The lifecycle is NOT "a tool_use with no matching tool_result".** That is the natural guess
//! and it is wrong here, in the direction that silently breaks the feature: the `Agent` tool
//! returns within ~2s with an *acknowledgement*, not a result —
//!
//! ```text
//! tool_use   { name: "Agent", input: { description, subagent_type, prompt } }
//! tool_result "Async agent launched successfully. … agentId: ad45d0719f4187070 …
//!              output_file: …/tasks/ad45d0719f4187070.output"
//! ```
//!
//! so pairing use with result would mark every delegation done two seconds after it started.
//! Completion arrives much later as its own synthetic user turn:
//!
//! ```text
//! <task-notification>
//! <task-id>ad45d0719f4187070</task-id> <tool-use-id>toolu_…</tool-use-id>
//! <status>completed</status> <summary>Agent "…" finished</summary> <result>…</result>
//! ```
//!
//! Three ids are in play and only one is the join. The `tool_use` id ties the launch to its ack;
//! the ack reveals the **agentId**, which is what the notification names and therefore what the
//! roster is keyed by. The `<summary>` is a fixed template (`Agent "<description>" finished`) and
//! carries no information the launch didn't — `<result>` is where the agent's actual answer is.
//!
//! **Two sources, split by what each can prove** — the same division `shells.rs` draws:
//!
//! * **The parent transcript** is authoritative for IDENTITY and OUTCOME: the agentId, the
//!   description, the subagent type, when it started, and — via the task-notification — that it
//!   finished and how. This half works for SSH tabs too, since the mirror shadows the parent
//!   JSONL (mirror.rs).
//! * **The per-agent sidecar** (`<projects>/<slug>/<session>/subagents/agent-<agentId>.jsonl`,
//!   which the ack's `output_file` symlinks to) is where the subagent's OWN turns are — the only
//!   place its progress can be read from. Its path is derived from the located parent transcript
//!   rather than from `output_file`, whose `/private/tmp/…` value is meaningful only on the
//!   machine that wrote it.
//!
//! Note what is NOT a source: `isSidechain`. Subagent turns used to be interleaved into the
//! parent JSONL under that flag; in this Claude Code they are not (every line of a real 8177-line
//! session reads `isSidechain: false`), and they live in the sidecar instead.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use crate::state::AgentRuntime;

/// A delegation as the phone renders it. Field names are the wire contract.
#[derive(Clone)]
pub struct Subagent {
    /// The agentId from the launch ack — the id the completion notification names.
    pub id: String,
    /// The agent's own 3-5 word label for the job ("Review the start-verb wiring"). The whole
    /// point of the strip: "a subagent is running" without saying which is barely better than
    /// "working".
    pub description: String,
    pub agent_type: Option<String>,
    pub status: SubagentStatus,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// The subagent's most recent words about its own progress — its last assistant text while
    /// running, or the opening of its `<result>` once done. Always paired with `last_line_ts`:
    /// it is a claim the subagent made at a moment, and it goes stale.
    pub last_line: Option<String>,
    pub last_line_ts: Option<u64>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SubagentStatus {
    Running,
    Done,
    Failed,
}

impl SubagentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SubagentStatus::Running => "running",
            SubagentStatus::Done => "done",
            SubagentStatus::Failed => "failed",
        }
    }
}

impl Subagent {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "description": self.description,
            "status": self.status.as_str(),
            "startedAt": self.started_at,
        });
        if let Some(t) = &self.agent_type {
            v["agentType"] = json!(t);
        }
        if let Some(e) = self.ended_at {
            v["endedAt"] = json!(e);
        }
        // Sent as a pair or not at all: a progress line with no time on it invites the phone to
        // present a nine-minute-old claim as current. Same reason the Overlord card's age line is
        // load-bearing.
        if let (Some(l), Some(ts)) = (&self.last_line, self.last_line_ts) {
            v["lastLine"] = json!(l);
            v["lastLineTs"] = json!(ts);
        }
        v
    }
}

/// The launch ack's marker. The agentId follows it, and its presence is what distinguishes a real
/// launch from an `Agent` call that errored before starting anything.
const AGENT_ID_MARKER: &str = "agentId: ";

/// Parse a session transcript into the delegation roster, keyed by agentId and ordered by launch.
/// Pure function over transcript lines — no I/O — so it is directly testable.
pub fn subagents_from_lines(lines: &[Value]) -> Vec<Subagent> {
    // tool_use id -> (description, agent_type, ts), pending the ack that reveals the agentId.
    let mut pending: HashMap<String, (String, Option<String>, u64)> = HashMap::new();
    let mut agents: Vec<Subagent> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    // agentId -> when the parent last sent it a message (SendMessage), for the queued-notice guard.
    let mut messaged_at: HashMap<String, u64> = HashMap::new();

    for v in lines.iter().filter(|v| !super::transcript::is_request_copy(v)) {
        let ts = line_ts(v);
        let content = v.get("message").and_then(|m| m.get("content"));

        // The completion notification is a synthetic USER turn whose content is a bare string,
        // not the block array every other path here reads — so it must be looked for in both
        // shapes or completion is never seen at all and every delegation shows as running.
        if let Some(text) = plain_text(content) {
            if let Some(note) = parse_task_notification(&text) {
                if let Some(&i) = index.get(&note.task_id) {
                    apply_completion(&mut agents[i], note, ts);
                }
            }
        }
        // A notification that lands while the parent is MID-TURN is never a user turn: the CLI
        // queues it and records its delivery as an `attachment` line, `{type: "queued_command",
        // commandMode: "task-notification", prompt: "<task-notification>…"}`, then removes the
        // queue entry. Reading only user turns left every delegation finished that way showing as
        // running (maiLink report, 2026-10-05: 15 of them in one session, none ever settled).
        // Its line is stamped with the ENQUEUE time, up to a minute before it is written. So a
        // notice queued for a run that stopped just before the parent sent it back to work
        // (SendMessage) can land after that message, and must not close the resumed run: no
        // notice for the new run can be older than the message that started it (review of 9ecb8f7).
        if let Some(prompt) = queued_notification(v) {
            if let Some(note) = parse_task_notification(prompt) {
                if let Some(&i) = index.get(&note.task_id) {
                    if ts >= messaged_at.get(&note.task_id).copied().unwrap_or(0) {
                        apply_completion(&mut agents[i], note, ts);
                    }
                }
            }
        }

        let Some(blocks) = content.and_then(|c| c.as_array()) else { continue };
        for b in blocks {
            match b.get("type").and_then(|t| t.as_str()) {
                // A finished agent can be sent BACK to work: the launch ack advertises
                // `SendMessage with to: '<agentId>'`, and the CLI then emits a fresh
                // task-notification only when the resumed run STOPS. Without this the roster
                // reports the earlier outcome for the whole re-run — observed on real data as
                // 9 minutes of "finished 54 minutes ago" while it was demonstrably working, with
                // a frozen `lastLine` to match, because `attach_sidecar` skips non-running
                // entries. The same shape `shells.rs` handles by watching for `KillShell`.
                Some("tool_use")
                    if b.get("name").and_then(|n| n.as_str()) == Some("SendMessage") =>
                {
                    let to = b.get("input").and_then(|i| i.get("to")).and_then(|t| t.as_str());
                    if let Some(t) = to.filter(|t| index.contains_key(*t)) {
                        messaged_at.insert(t.to_string(), ts);
                    }
                    if let Some(&i) = to.and_then(|t| index.get(t)) {
                        // Only a TERMINAL entry is being restarted. The ack advertises
                        // SendMessage as the way to "continue this agent" and does not restrict
                        // it to finished ones, so a message to one still working is ordinary —
                        // and resetting its clock would rewind the phone's elapsed timer to zero
                        // for a delegation that never stopped.
                        if agents[i].status != SubagentStatus::Running {
                            agents[i].status = SubagentStatus::Running;
                            agents[i].ended_at = None;
                            agents[i].started_at = ts;
                            // The previous run's `<result>` opening is not this run's progress.
                            // `attach_sidecar` only ever OVERWRITES this on a successful read, so
                            // leaving it would pin the old conclusion — dated before the run it
                            // now sits on — until the resumed agent happens to emit plain text.
                            agents[i].last_line = None;
                            agents[i].last_line_ts = None;
                        }
                    }
                }
                Some("tool_use") if b.get("name").and_then(|n| n.as_str()) == Some("Agent") => {
                    let input = b.get("input");
                    let field = |k: &str| input.and_then(|i| i.get(k)).and_then(|x| x.as_str());
                    // No description ⇒ nothing worth a chip. Fall back to the prompt's opening
                    // rather than showing an anonymous entry.
                    let label = field("description")
                        .or_else(|| field("prompt"))
                        .map(|s| capped(s, 160));
                    if let (Some(id), Some(label)) =
                        (b.get("id").and_then(|i| i.as_str()), label)
                    {
                        pending.insert(
                            id.to_string(),
                            (label, field("subagent_type").map(str::to_string), ts),
                        );
                    }
                }
                Some("tool_result") => {
                    let text = tool_result_text(b);
                    let Some(rest) = text.split(AGENT_ID_MARKER).nth(1) else { continue };
                    let id: String =
                        rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                    let use_id = b.get("tool_use_id").and_then(|i| i.as_str()).unwrap_or("");
                    let Some((description, agent_type, started_at)) = pending.remove(use_id)
                    else {
                        continue;
                    };
                    if id.is_empty() {
                        continue;
                    }
                    // A resumed session REPLAYS earlier lines, so the same launch and ack can
                    // appear twice in one transcript — verified on disk: four agentIds, each
                    // acked twice under a duplicated tool_use id. Pushing again would emit two
                    // roster rows sharing one `id` into a keyed list on the phone, and would also
                    // resurrect an entry the later notification had already completed, since the
                    // replay re-registers it as Running. The replay is the same delegation, so
                    // the first entry stands.
                    if index.contains_key(&id) {
                        continue;
                    }
                    index.insert(id.clone(), agents.len());
                    agents.push(Subagent {
                        id,
                        description,
                        agent_type,
                        status: SubagentStatus::Running,
                        started_at,
                        ended_at: None,
                        last_line: None,
                        last_line_ts: None,
                    });
                }
                _ => {}
            }
        }
        // A notification can also arrive as a text block inside an array-shaped user turn.
        for b in blocks {
            if b.get("type").and_then(|t| t.as_str()) != Some("text") {
                continue;
            }
            let Some(text) = b.get("text").and_then(|t| t.as_str()) else { continue };
            if let Some(note) = parse_task_notification(text) {
                if let Some(&i) = index.get(&note.task_id) {
                    apply_completion(&mut agents[i], note, ts);
                }
            }
        }
    }
    agents
}

/// A `<task-notification>` turn: the subagent stopped, and this says how.
struct Notification {
    task_id: String,
    status: Option<String>,
    result: Option<String>,
}

/// Apply a completion. Re-openable on purpose: the notification's own `<note>` states that an
/// agent can be resumed and "the same task-id may notify more than once", so this must be a
/// last-writer-wins stamp rather than a one-way latch that ignores the second outcome.
fn apply_completion(agent: &mut Subagent, note: Notification, ts: u64) {
    agent.status = match note.status.as_deref() {
        // Anything that is not an outright success is reported as a failure rather than
        // guessed at — `cancelled`, `error` and an absent status all mean "did not complete".
        Some("completed") | Some("success") => SubagentStatus::Done,
        _ => SubagentStatus::Failed,
    };
    agent.ended_at = Some(ts);
    // The subagent's actual answer. `<summary>` is skipped deliberately: it is the fixed template
    // `Agent "<description>" finished`, so surfacing it would restate the chip's own label back
    // at the reader as if it were news.
    if let Some(r) = note.result {
        if let Some(line) = first_meaningful_line(&r) {
            agent.last_line = Some(line);
            agent.last_line_ts = Some(ts);
        }
    }
}

fn parse_task_notification(text: &str) -> Option<Notification> {
    if !text.trim_start().starts_with("<task-notification>") {
        return None;
    }
    Some(Notification {
        task_id: tag(text, "task-id")?,
        status: tag(text, "status"),
        result: tag(text, "result"),
    })
}

fn tag(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].trim().to_string())
}

/// The first line that makes a STATEMENT — skipping blanks, markdown headings and horizontal
/// rules, which are structure and say nothing on their own.
///
/// A heading has to be skipped rather than stripped: an agent's answer routinely opens
/// `## Findings`, and stripping the hashes yields the progress line "Findings", which is the
/// same non-information one glyph shorter. Falling back to the first non-empty line keeps a
/// result that is ONLY a heading (`## No issues found`) from coming back empty.
fn first_meaningful_line(s: &str) -> Option<String> {
    let is_rule = |l: &str| l.chars().all(|c| matches!(c, '-' | '=' | '*' | '_' | ' '));
    // `[harness: subagent output matched instruction-shaped pattern(s): …]` — an annotation the
    // CLI wraps around a subagent's answer, not the subagent's words. Observed on 2 of the 10
    // real delegations in this session's transcript, where it displaced the actual finding.
    let clean = |l: &str| capped(l.trim_start_matches(['-', '*', '+', '#', ' ']), 200);
    s.lines()
        .map(str::trim)
        .find(|l| {
            !l.is_empty() && !l.starts_with('#') && !l.starts_with("[harness:") && !is_rule(l)
        })
        .map(clean)
        .or_else(|| s.lines().map(str::trim).find(|l| !l.is_empty()).map(clean))
        .filter(|l| !l.trim().is_empty())
}

fn capped(s: &str, max: usize) -> String {
    let one = s.replace('\n', " ");
    if one.chars().count() > max {
        format!("{} …", one.chars().take(max).collect::<String>())
    } else {
        one
    }
}

fn line_ts(v: &Value) -> u64 {
    v.get("timestamp")
        .and_then(|t| t.as_str())
        .map(super::transcript::rfc3339_to_ms)
        .unwrap_or(0)
        .max(0) as u64
}

/// The prompt of a queued command the CLI delivered mid-turn — an `attachment` line of type
/// `queued_command` — which is how a task-notification arrives while the parent is working.
fn queued_notification(v: &Value) -> Option<&str> {
    if v.get("type").and_then(|t| t.as_str()) != Some("attachment") {
        return None;
    }
    let a = v.get("attachment")?;
    if a.get("type").and_then(|t| t.as_str()) != Some("queued_command") {
        return None;
    }
    a.get("prompt").and_then(|p| p.as_str())
}

/// A message content that is a bare string, which is how the task-notification turn arrives.
fn plain_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// A tool_result's text, whether it is a bare string or a list of content blocks.
fn tool_result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Bytes of parent transcript scanned. Matches the shell roster's window and for the same reason:
/// a delegation can have been launched far above the last few turns, and missing its launch line
/// would drop a RUNNING entry from the roster entirely.
const SUBAGENT_TAIL_BYTES: u64 = 32 * 1024 * 1024;

/// What every line `subagents_from_lines` reads contains: the `Agent` call, its ack, a
/// `SendMessage`, and the notification in each of its shapes. A new kind of line there needs its
/// marker here. Claude only: `agy_subagents_from_lines` pairs by position, so it needs every line.
const LINE_MARKERS: &[&str] = &["\"Agent\"", AGENT_ID_MARKER, "SendMessage", "task-notification"];

/// Bytes of a sidecar scanned for the progress line. Only the end is ever wanted, and a sidecar
/// runs to hundreds of KB.
const SIDECAR_TAIL_BYTES: u64 = 64 * 1024;

/// How long a running entry's sidecar may go untouched before it is treated as ended.
///
/// Very generous on purpose, and the asymmetry is the whole design. The case this exists for is
/// not a slow agent but a DEAD PARENT: the CLI fires a notification whenever a subagent stops, so
/// the only way to strand a `running` entry is for the session to be killed mid-delegation. A
/// stale entry lingering costs one wrong chip on a screen nobody is watching; retiring an agent
/// that is still working reproduces the exact "it says finished but it isn't" defect this module
/// exists to end — and it self-corrects noisily, because the settle is an inference re-derived
/// each tick, so the entry flips back to `running` the moment the parent transcript next moves.
///
/// A subagent is silent for as long as its current tool call takes, and a real review here sat
/// 9 minutes inside a single `Bash`. 30 minutes was the first value and it is not enough headroom
/// over that: one long build or test run crosses it.
const SIDECAR_STALE_MS: u64 = 2 * 60 * 60 * 1000;

/// How long since LAUNCH before a running entry with no readable sidecar is treated as ended.
///
/// Without a sidecar there is no liveness evidence at all, so elapsed time is the only bound
/// available — hence a much larger one than the sidecar rule. It is not an edge case: an SSH
/// tab's sidecar lives on the remote host and is never mirrored, and a session RESUME moves new
/// sidecars under the new session id while a tab may still resolve to the old one. Both leave
/// entries that only a task-notification on the parent transcript can retire, and if the mirror
/// stops (a dropped tunnel) or the notification landed in the resumed transcript, nothing ever
/// does. Real instance on this machine before the rule: two delegations reading `running` with a
/// growing elapsed timer for six months.
const NO_SIDECAR_STALE_MS: u64 = 12 * 60 * 60 * 1000;

/// Runtime-dispatched delegation roster (Claude `Agent` and Antigravity `invoke_subagent`):
/// transcript reconstruction plus each entry's progress line. `None` for a session with no
/// locatable transcript. The REST path, which pays both halves.
pub fn roster_for(rt: AgentRuntime, session_id: &str) -> Option<Vec<Subagent>> {
    let mut agents = roster_from_transcript_for(rt, session_id)?;
    refresh_progress_for(rt, &mut agents, session_id);
    Some(agents)
}

/// The EXPENSIVE half — a 32 MB tail read and a JSON parse per line of a transcript that runs to
/// tens of MB here. Split out so the live ticker can gate it on the parent transcript's mtime,
/// which is sound for delegations and would not be for shells: a shell exiting appends nothing,
/// but a subagent's launch AND its completion notification are both written to the parent.
pub fn roster_from_transcript_for(rt: AgentRuntime, session_id: &str) -> Option<Vec<Subagent>> {
    // Re-derived only when the transcript changed (the REST path re-polls every 2 s).
    static MEMO: super::transcript::FileMemo<Vec<Subagent>> = std::sync::LazyLock::new(Default::default);
    match rt {
        AgentRuntime::Claude => super::transcript::memo_by_transcript_for(&MEMO, rt, session_id, false, || {
            let lines = super::transcript::claude_lines_marked(session_id, SUBAGENT_TAIL_BYTES, LINE_MARKERS)?;
            Some(subagents_from_lines(&lines))
        }),
        AgentRuntime::Gemini => super::transcript::memo_by_transcript_for(&MEMO, rt, session_id, false, || {
            let lines = super::transcript::agy_lines(session_id, SUBAGENT_TAIL_BYTES)?;
            Some(agy_subagents_from_lines(&lines))
        }),
        AgentRuntime::Codex => None,
    }
}

/// The CHEAP half — a 64 KB tail per RUNNING entry, so it costs nothing on the overwhelmingly
/// common tick where a tab has no delegation in flight. Must run every tick even when the parent
/// transcript hasn't moved: a subagent's progress goes to its own sidecar, so between launch and
/// completion the parent is silent and the mtime gate would freeze the strip's status line for
/// the entire run — the exact "one line that never changes" this feature exists to end.
pub fn refresh_progress_for(rt: AgentRuntime, agents: &mut [Subagent], session_id: &str) {
    if !agents.iter().any(|a| a.status == SubagentStatus::Running) {
        return;
    }
    let now = super::now_ms();
    match rt {
        AgentRuntime::Claude => {
            let Some(transcript) = super::transcript::claude_transcript_path(session_id) else { return };
            let dir = sidecar_dir(&transcript, session_id);
            for a in agents.iter_mut() {
                attach_sidecar(a, &dir, now);
            }
        }
        AgentRuntime::Gemini => {
            let Some(transcript) = super::transcript::agy_transcript_path(session_id) else { return };
            // Local brain dir (e.g. ~/.gemini/antigravity-cli/brain); None for an SSH shadow file,
            // in which case `attach_agy_sidecar` still runs the no-sidecar stale-settle check.
            let brain = agy_brain_dir(&transcript);
            for a in agents.iter_mut() {
                attach_agy_sidecar(a, brain.as_deref(), now);
            }
        }
        AgentRuntime::Codex => {}
    }
}

// ─── Antigravity (`agy`) delegation roster ────────────────────────────────────────────────

fn agy_line_ts(v: &Value) -> u64 {
    v.get("created_at")
        .and_then(|t| t.as_str())
        .map(super::transcript::rfc3339_to_ms)
        .unwrap_or(0)
        .max(0) as u64
}

/// Validate an `agy` subagent `conversationId` before admitting it to the roster or joining it
/// onto `brain_dir`: rejects empty strings, path separators, `..`, and non-identifier characters.
pub(crate) fn is_valid_agy_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Extract the `conversationId` from an `agy` `invoke_subagent` `GENERIC` ack:
/// `Created the following subagent:\n{\n  "conversationId": "<uuid>", ...}`.
pub(crate) fn parse_agy_subagent_ack(content: &str) -> Option<String> {
    const MARKER: &str = "Created the following subagent:";
    let after = content.split(MARKER).nth(1)?;
    let brace = after.find('{')?;
    let mut stream = serde_json::Deserializer::from_str(&after[brace..]).into_iter::<Value>();
    let obj = stream.next()?.ok()?;
    obj.get("conversationId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| is_valid_agy_conversation_id(s))
        .map(str::to_string)
}

/// Exact check for whether `candidate_id` appears in `parent_session_id`'s `agy` delegation
/// roster. Used by `claude_code/server.rs` only for unseen `session_id`s so background subagents
/// arriving after the parent's `Stop` (or after a maiTerm restart) are still recognized.
pub(crate) fn is_known_agy_subagent(parent_session_id: &str, candidate_id: &str) -> bool {
    if !is_valid_agy_conversation_id(candidate_id) {
        return false;
    }
    static MEMO: super::transcript::FileMemo<Vec<Subagent>> = std::sync::LazyLock::new(Default::default);
    let Some(agents) = super::transcript::memo_by_transcript_for(
        &MEMO,
        AgentRuntime::Gemini,
        parent_session_id,
        true,
        || {
            let lines = super::transcript::agy_lines(parent_session_id, SUBAGENT_TAIL_BYTES)?;
            Some(agy_subagents_from_lines(&lines))
        },
    ) else {
        return false;
    };
    agents.iter().any(|a| a.id == candidate_id)
}

/// Extract `(sender_id, body)` from an `agy` inter-agent `SYSTEM_MESSAGE`:
/// `[Message] timestamp=... sender=<conversationId> priority=... content=<body>\n</SYSTEM_MESSAGE>`.
fn parse_agy_subagent_message(content: &str) -> Option<(String, String)> {
    const PREFIX: &str = "[Message] ";
    let start = content.find(PREFIX)? + PREFIX.len();
    let rest = &content[start..];
    let sender_start = rest.find("sender=")? + "sender=".len();
    let sender_rest = &rest[sender_start..];
    let sender: String = sender_rest
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    if sender.is_empty() {
        return None;
    }
    let body_start = sender_rest.find("content=")? + "content=".len();
    let mut body = &sender_rest[body_start..];
    if let Some(end) = body.rfind("</SYSTEM_MESSAGE>") {
        body = &body[..end];
    }
    Some((sender, body.trim().to_string()))
}

/// Extract `(subagent_id, optional_response)` from a `sender=system` idle notice that `agy`
/// emits when a subagent stops without calling `send_message`:
/// `Subagent <uuid> has gone idle. This was the subagent's most recent response: <text>`
/// (or `Subagent <uuid> has gone idle.`).
fn parse_agy_subagent_idle(body: &str) -> Option<(String, Option<String>)> {
    let rest = body.trim_start().strip_prefix("Subagent ")?;
    let id: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect();
    if !is_valid_agy_conversation_id(&id) {
        return None;
    }
    let after_id = rest[id.len()..].trim_start();
    if !after_id.starts_with("has gone idle") {
        return None;
    }
    const RESP_MARKER: &str = "This was the subagent's most recent response:";
    let response = after_id
        .split_once(RESP_MARKER)
        .map(|(_, r)| r.trim())
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    Some((id, response))
}

/// Parse an Antigravity (`agy`) parent transcript into the delegation roster, keyed by subagent
/// `conversationId` and ordered by launch. Pure function over transcript lines — no I/O.
pub fn agy_subagents_from_lines(lines: &[Value]) -> Vec<Subagent> {
    // FIFO queue of launches from the current PLANNER_RESPONSE awaiting their GENERIC acks.
    // `agy` has no tool_use_id in transcript_full.jsonl, and emits parallel tool-result GENERIC
    // lines in call order; clearing on each new PLANNER_RESPONSE/USER_INPUT ensures a failed
    // `invoke_subagent` never shifts pairing on a later turn.
    let mut pending: VecDeque<(String, Option<String>, u64)> = VecDeque::new();
    let mut agents: Vec<Subagent> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut messaged_at: HashMap<String, u64> = HashMap::new();

    for v in lines {
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let ts = agy_line_ts(v);
        match ty {
            "USER_INPUT" => {
                pending.clear();
            }
            "PLANNER_RESPONSE" => {
                pending.clear();
                let Some(calls) = v.get("tool_calls").and_then(|c| c.as_array()) else {
                    continue;
                };
                for call in calls {
                    let name = call.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let args = call
                        .get("args")
                        .map(super::transcript::unquote_agy_args)
                        .unwrap_or(Value::Null);
                    match name {
                        "invoke_subagent" => {
                            let field = |k: &str| {
                                args.get(k)
                                    .and_then(|x| x.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            };
                            let label = field("Role")
                                .or_else(|| field("Prompt"))
                                .map(|s| capped(s, 160));
                            if let Some(label) = label {
                                pending.push_back((
                                    label,
                                    field("TypeName").map(str::to_string),
                                    ts,
                                ));
                            }
                        }
                        "send_message" => {
                            let to = args.get("Recipient").and_then(|r| r.as_str());
                            if let Some(t) = to.filter(|t| index.contains_key(*t)) {
                                messaged_at.insert(t.to_string(), ts);
                            }
                            if let Some(&i) = to.and_then(|t| index.get(t)) {
                                if agents[i].status != SubagentStatus::Running {
                                    agents[i].status = SubagentStatus::Running;
                                    agents[i].ended_at = None;
                                    agents[i].started_at = ts;
                                    agents[i].last_line = None;
                                    agents[i].last_line_ts = None;
                                }
                            }
                        }
                        "manage_subagents" => {
                            match args.get("Action").and_then(|a| a.as_str()) {
                                Some("kill") => {
                                    if let Some(ids) =
                                        args.get("ConversationIds").and_then(|c| c.as_array())
                                    {
                                        for id in ids.iter().filter_map(|x| x.as_str()) {
                                            if let Some(&i) = index.get(id) {
                                                if agents[i].status == SubagentStatus::Running {
                                                    agents[i].status = SubagentStatus::Failed;
                                                    agents[i].ended_at = Some(ts);
                                                }
                                            }
                                        }
                                    }
                                }
                                Some("kill_all") => {
                                    for a in agents.iter_mut() {
                                        if a.status == SubagentStatus::Running {
                                            a.status = SubagentStatus::Failed;
                                            a.ended_at = Some(ts);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
            "GENERIC" => {
                let Some(content) = v.get("content").and_then(|c| c.as_str()) else {
                    continue;
                };
                let Some(id) = parse_agy_subagent_ack(content) else {
                    continue;
                };
                let Some((description, agent_type, started_at)) = pending.pop_front() else {
                    continue;
                };
                if index.contains_key(&id) {
                    continue;
                }
                index.insert(id.clone(), agents.len());
                agents.push(Subagent {
                    id,
                    description,
                    agent_type,
                    status: SubagentStatus::Running,
                    started_at,
                    ended_at: None,
                    last_line: None,
                    last_line_ts: None,
                });
            }
            "SYSTEM_MESSAGE" => {
                if v.get("source").and_then(|s| s.as_str()) == Some("SYSTEM_SDK") {
                    continue;
                }
                let Some(content) = v.get("content").and_then(|c| c.as_str()) else {
                    continue;
                };
                let Some((sender, body)) = parse_agy_subagent_message(content) else {
                    continue;
                };
                if sender == "system" {
                    let Some((sub_id, response)) = parse_agy_subagent_idle(&body) else {
                        continue;
                    };
                    let Some(&i) = index.get(&sub_id) else {
                        continue;
                    };
                    if ts < messaged_at.get(&sub_id).copied().unwrap_or(0) {
                        continue;
                    }
                    // Settle a Running subagent that went idle without calling `send_message`.
                    // Never clobber a Killed (`Failed`) entry or overwrite a substantive
                    // `send_message` summary from an already-Done entry.
                    match agents[i].status {
                        SubagentStatus::Running => {
                            agents[i].status = SubagentStatus::Done;
                            agents[i].ended_at = Some(ts);
                            if let Some(line) = response.as_deref().and_then(first_meaningful_line) {
                                agents[i].last_line = Some(line);
                                agents[i].last_line_ts = Some(ts);
                            }
                        }
                        SubagentStatus::Done if agents[i].last_line.is_none() => {
                            if let Some(line) = response.as_deref().and_then(first_meaningful_line) {
                                agents[i].last_line = Some(line);
                                agents[i].last_line_ts = Some(ts);
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                let Some(&i) = index.get(&sender) else {
                    continue;
                };
                if ts < messaged_at.get(&sender).copied().unwrap_or(0) {
                    continue;
                }
                agents[i].status = SubagentStatus::Done;
                agents[i].ended_at = Some(ts);
                if let Some(line) = first_meaningful_line(&body) {
                    agents[i].last_line = Some(line);
                    agents[i].last_line_ts = Some(ts);
                }
            }
            _ => {}
        }
    }
    agents
}

/// Derive `~/.gemini/antigravity-cli/brain` from a local parent transcript path
/// (`…/brain/<session_id>/.system_generated/logs/transcript[_full].jsonl`).
/// Returns `None` for SSH mirror shadow paths (`<data>/remote-transcripts/<sid>.jsonl`) so a
/// remote session degrades cleanly to lifecycle-only without probing unrelated local brain dirs.
fn agy_brain_dir(transcript: &Path) -> Option<PathBuf> {
    let logs = transcript.parent()?;
    if logs.file_name()?.to_str()? != "logs" {
        return None;
    }
    let sys_gen = logs.parent()?;
    if sys_gen.file_name()?.to_str()? != ".system_generated" {
        return None;
    }
    let session_dir = sys_gen.parent()?;
    Some(session_dir.parent()?.to_path_buf())
}

fn agy_sidecar_path(brain_dir: &Path, agent_id: &str) -> Option<PathBuf> {
    if !is_valid_agy_conversation_id(agent_id) {
        return None;
    }
    let logs = brain_dir
        .join(agent_id)
        .join(".system_generated")
        .join("logs");
    let full = logs.join("transcript_full.jsonl");
    Some(if full.is_file() {
        full
    } else {
        logs.join("transcript.jsonl")
    })
}

fn attach_agy_sidecar(agent: &mut Subagent, brain_dir: Option<&Path>, now: u64) {
    if agent.status != SubagentStatus::Running {
        return;
    }
    let path = brain_dir.and_then(|b| agy_sidecar_path(b, &agent.id));
    let mtime = path.as_ref().and_then(|p| {
        std::fs::metadata(p).ok().and_then(|m| {
            m.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
        })
    });
    let verdict = sidecar_verdict(agent.started_at, mtime, now);
    if reads_progress(&verdict) {
        if let Some(p) = path.as_ref() {
            if let Some((line, ts)) = last_agy_assistant_line(p, agent.started_at) {
                agent.last_line = Some(line);
                agent.last_line_ts = Some(ts);
            }
        }
    }
    if let SidecarVerdict::Ended(at) = verdict {
        agent.status = SubagentStatus::Done;
        agent.ended_at = at;
    }
}

/// The `agy` subagent's most recent assistant text (`PLANNER_RESPONSE.content`, skipping
/// `thinking`) since `started_at`.
fn last_agy_assistant_line(path: &PathBuf, started_at: u64) -> Option<(String, u64)> {
    let body = super::transcript::read_tail(path, SIDECAR_TAIL_BYTES)?;
    for line in body.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let ts = agy_line_ts(&v);
        if ts < started_at {
            return None;
        }
        let Some(text) = v.get("content").and_then(|c| c.as_str()) else {
            continue;
        };
        if let Some(t) = first_meaningful_line(text) {
            return Some((t, ts));
        }
    }
    None
}

/// `<projects>/<slug>/<session_id>/subagents/`, derived from the located parent transcript.
///
/// Deliberately not the ack's `output_file`: that names a `/private/tmp/claude-<uid>/…` path on
/// the machine that ran the agent, which for an SSH tab is another host entirely. Deriving it
/// means a mirrored SSH tab simply finds no sidecar and degrades to lifecycle-only, rather than
/// reading some local path that happens to collide.
fn sidecar_dir(transcript: &PathBuf, session_id: &str) -> PathBuf {
    transcript
        .parent()
        .map(|p| p.join(session_id).join("subagents"))
        .unwrap_or_else(|| PathBuf::from(session_id))
}

/// What a sidecar's mtime says about a RUNNING entry. Pure decision (unit-tested; `attach_sidecar`
/// wires the real file reads), because every interesting case here is a clock relationship and
/// none of them are worth a temp file with a forged mtime to express.
#[derive(Debug, PartialEq)]
enum SidecarVerdict {
    /// It is this run's, and recent: read the progress line, leave the status alone.
    Live,
    /// Nothing can be concluded yet. Touch nothing.
    NoEvidence,
    /// Silent long enough to call it ended. `Some(ms)` is the sidecar's last write — a real
    /// LOWER bound on when it stopped, and the closest thing to an end time that exists;
    /// `None` when there is nothing to date it by, and it is never guessed.
    Ended(Option<u64>),
}

fn sidecar_verdict(started_at: u64, mtime: Option<u64>, now: u64) -> SidecarVerdict {
    // A file last written BEFORE this run began belongs to the PREVIOUS one — a resumed agent
    // inherits its predecessor's file at the same path. Judging this run by it settled the entry
    // instantly with an `ended_at` earlier than its `started_at`, and it must not supply a
    // progress line either, which would show the last run's sign-off as this run's status.
    //
    // So such a file is treated as ABSENT rather than as its own case. That is not tidiness: a
    // dedicated no-evidence branch here would never settle at all, and a resume whose subagent
    // then never writes — the parent dies right after handing off — would strand `running`
    // forever, since the elapsed-since-launch rule below only applies when there is no file.
    // Which is the same class of permanent-`running` bug that the six-month entries were.
    let usable = mtime.filter(|&m| m > 0 && m >= started_at);
    let Some(mtime) = usable else {
        // `started_at > 0` is not a formality. `line_ts` yields 0 for a timestamp it could not
        // read, which means "I don't know when", and without the guard this reads it as "launched
        // at the epoch, therefore ancient" and retires the entry hardest of all. That is this
        // codebase's most repeated defect — a default read as a positive claim — and a missing
        // launch time is LESS evidence than a missing sidecar, not more.
        let old = started_at > 0 && now.saturating_sub(started_at) > NO_SIDECAR_STALE_MS;
        return if old { SidecarVerdict::Ended(None) } else { SidecarVerdict::NoEvidence };
    };
    if now.saturating_sub(mtime) > SIDECAR_STALE_MS {
        SidecarVerdict::Ended(Some(mtime))
    } else {
        SidecarVerdict::Live
    }
}

/// Read one entry's sidecar for its latest progress line, and settle a stale `running`.
///
/// A missing sidecar means no evidence, not "it stopped": an SSH tab's sidecar lives on the remote
/// host and is never mirrored. Those settle by elapsed time since launch instead, and the
/// transcript's own notification still retires them normally — it rides the mirrored parent JSONL
/// — so only a parent killed mid-delegation ever reaches the timeout.
/// Whether a verdict's sidecar is worth reading for a progress line: it must be THIS run's file.
/// Named and tested on its own because the one time it was inlined it silently narrowed to `Live`
/// and cost every stale-settled entry its last sentence.
fn reads_progress(v: &SidecarVerdict) -> bool {
    matches!(v, SidecarVerdict::Live | SidecarVerdict::Ended(Some(_)))
}

fn attach_sidecar(agent: &mut Subagent, dir: &PathBuf, now: u64) {
    // A finished agent already carries its `<result>` opening as `last_line`, which is a better
    // answer than its last in-flight remark — nothing here can improve on it, so not even the
    // stat is worth paying. Most entries on a settled roster are in this state.
    if agent.status != SubagentStatus::Running {
        return;
    }
    let path = dir.join(format!("agent-{}.jsonl", agent.id));
    let mtime = std::fs::metadata(&path).ok().and_then(|m| {
        m.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
    });
    let verdict = sidecar_verdict(agent.started_at, mtime, now);
    // Read the progress line whenever the file is THIS run's, settled or not. Restricting it to
    // `Live` cost 132 of 134 stale-settled entries their last sentence across the real corpus:
    // the case the settle exists for is a parent killed mid-delegation, which writes no
    // task-notification and therefore no `<result>`, so the sidecar holds the subagent's only
    // surviving words — and once settled the entry is skipped forever by the guard above, so
    // there is no later pass to recover them. `Ended(None)` is excluded because it means the
    // file is missing or belongs to an earlier run.
    if reads_progress(&verdict) {
        if let Some((line, ts)) = last_assistant_line(&path, agent.started_at) {
            agent.last_line = Some(line);
            agent.last_line_ts = Some(ts);
        }
    }
    if let SidecarVerdict::Ended(at) = verdict {
        // Ended while nobody was watching. `done` with no observed outcome — the same convention
        // `shells.rs` uses for a shell that vanished without a final poll: render "ended", never
        // "succeeded".
        agent.status = SubagentStatus::Done;
        agent.ended_at = at;
    }
}

/// The subagent's most recent assistant TEXT since `started_at`, with the timestamp of the line
/// that carried it.
///
/// `thinking` blocks are skipped: they are the model reasoning to itself, not a progress report,
/// and are the wrong thing to put on a phone as a status line.
///
/// The `started_at` floor is what keeps a RESUMED run honest. A resumed subagent appends to the
/// same file, and its first minutes are usually `thinking`/`tool_use` only — so an unbounded
/// backward walk sails past them into the previous run and presents that run's closing
/// conclusion as this one's progress. Measured on the corpus resume: 9m21s and then 5m23s
/// showing a sentence dated 54 minutes before the run it was attached to. Nothing beats no line
/// here; the chip still has its label and its elapsed.
fn last_assistant_line(path: &PathBuf, started_at: u64) -> Option<(String, u64)> {
    let body = super::transcript::read_tail(path, SIDECAR_TAIL_BYTES)?;
    for line in body.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        if line_ts(&v) < started_at {
            // Walked back past the start of this run — everything older belongs to a previous
            // one. Stop rather than continue: the file is chronological, so nothing further back
            // can qualify.
            return None;
        }
        let Some(blocks) = v.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_array())
        else {
            continue;
        };
        let text = blocks
            .iter()
            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .find_map(first_meaningful_line);
        if let Some(t) = text {
            return Some((t, line_ts(&v)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim shapes from a real session: the launch pair and the completion notification.
    fn launch(use_id: &str, desc: &str, kind: &str, ts: &str) -> Value {
        json!({ "type": "assistant", "timestamp": ts, "message": { "content": [
            { "type": "tool_use", "id": use_id, "name": "Agent",
              "input": { "description": desc, "subagent_type": kind, "prompt": "Review it." } }
        ] } })
    }
    fn ack(use_id: &str, agent_id: &str, ts: &str) -> Value {
        json!({ "type": "user", "timestamp": ts, "message": { "content": [
            { "type": "tool_result", "tool_use_id": use_id, "content": [ { "type": "text", "text": format!(
                "Async agent launched successfully. (This tool result is internal metadata …)\nagentId: {agent_id} (internal ID - do not mention to user.)\nThe agent is working in the background.\noutput_file: /private/tmp/claude-503/x/y/tasks/{agent_id}.output") } ] }
        ] } })
    }
    fn notify(agent_id: &str, status: &str, result: &str, ts: &str) -> Value {
        json!({ "type": "user", "timestamp": ts, "message": { "content": format!(
            "<task-notification>\n<task-id>{agent_id}</task-id>\n<tool-use-id>toolu_x</tool-use-id>\n<status>{status}</status>\n<summary>Agent \"Review the wiring\" finished</summary>\n<result>{result}</result>\n</task-notification>") } })
    }

    /// A notification delivered while the parent was mid-turn: the CLI's queue records, then the
    /// delivery as a `queued_command` attachment (shape from a real session, 2026-10-05).
    fn queued_notify(agent_id: &str, status: &str, result: &str, ts: &str) -> Vec<Value> {
        let prompt = format!(
            "<task-notification>\n<task-id>{agent_id}</task-id>\n<tool-use-id>toolu_x</tool-use-id>\n<output-file>/tmp/x/tasks/{agent_id}.output</output-file>\n<status>{status}</status>\n<summary>Agent \"Review it\" finished</summary>\n<result>{result}</result>\n</task-notification>");
        vec![
            json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": ts, "content": prompt }),
            json!({ "type": "user", "timestamp": ts, "message": { "role": "user", "content":
                format!("Another Claude session sent a message: <agent-message from=\"{agent_id}\">[Subagent hand-back] …") } }),
            json!({ "type": "queue-operation", "operation": "remove", "timestamp": ts }),
            json!({ "type": "attachment", "timestamp": ts, "attachment": {
                "type": "queued_command", "commandMode": "task-notification", "prompt": prompt,
                "origin": { "kind": "task-notification", "producer": "session-task" } } }),
        ]
    }

    #[test]
    fn a_notification_delivered_mid_turn_completes_it() {
        let mut lines = vec![
            launch("u1", "Review commit 602f0af", "code-reviewer", "2026-10-05T21:05:00Z"),
            ack("u1", "ab5ae54ec06a536b8", "2026-10-05T21:05:02Z"),
        ];
        lines.extend(queued_notify("ab5ae54ec06a536b8", "completed", "No defects found.", "2026-10-05T21:13:00Z"));
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Done, "the queued delivery is the completion");
        assert!(agents[0].ended_at.is_some());
        assert_eq!(agents[0].last_line.as_deref(), Some("No defects found."));
        // The queue's own enqueue record is not a delivery: it alone settles nothing.
        let mut only_enqueued = lines[..2].to_vec();
        only_enqueued.push(queued_notify("ab5ae54ec06a536b8", "completed", "x", "2026-10-05T21:13:00Z")[0].clone());
        assert!(subagents_from_lines(&only_enqueued)[0].status == SubagentStatus::Running);
    }

    #[test]
    fn a_queued_notice_for_the_run_before_a_resume_does_not_close_it() {
        // Run 1 stops at 21:06 and its notice is queued; the parent, not having seen it, sends the
        // agent more work at 21:06:30; the queued notice is written after that, stamped 21:06.
        let mut lines = vec![
            launch("u1", "Review it", "code-reviewer", "2026-10-05T21:00:00Z"),
            ack("u1", "a1", "2026-10-05T21:00:02Z"),
            send_message("a1", "2026-10-05T21:06:30Z"),
        ];
        lines.push(queued_notify("a1", "completed", "Run one.", "2026-10-05T21:06:00Z")[3].clone());
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Running, "the resumed run is still working");
        // Its own notice, queued after the message, does close it.
        lines.push(queued_notify("a1", "completed", "Run two.", "2026-10-05T21:09:00Z")[3].clone());
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Done);
        assert_eq!(agents[0].last_line.as_deref(), Some("Run two."));
    }

    #[test]
    fn launch_ack_is_not_completion() {
        // The regression this whole module exists to avoid: the ack arrives seconds after the
        // launch, so pairing tool_use with tool_result marks every delegation instantly done.
        let lines = vec![
            launch("u1", "Review the start-verb wiring", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "ad45d0719f4187070", "2026-09-08T10:00:02Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "ad45d0719f4187070", "keyed by agentId, not the tool_use id");
        assert_eq!(agents[0].description, "Review the start-verb wiring");
        assert_eq!(agents[0].agent_type.as_deref(), Some("code-reviewer"));
        assert!(agents[0].status == SubagentStatus::Running, "the ack means launched, not done");
        assert!(agents[0].ended_at.is_none());
    }

    #[test]
    fn notification_completes_and_carries_the_result_not_the_summary() {
        let lines = vec![
            launch("u1", "Review the wiring", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "aaa111", "2026-09-08T10:00:02Z"),
            notify("aaa111", "completed", "## Findings\n\nThe busy map is never cleared on the 404 path.", "2026-09-08T10:09:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Done);
        assert!(agents[0].ended_at.is_some());
        // `<summary>` is the template `Agent "…" finished` — restating the chip's own label.
        assert_eq!(
            agents[0].last_line.as_deref(),
            Some("The busy map is never cleared on the 404 path."),
            "a markdown heading is structure, not the finding"
        );
        assert!(agents[0].last_line_ts.is_some(), "a progress line is never sent undated");
    }

    #[test]
    fn a_result_that_is_only_a_heading_still_says_something() {
        // The skip-headings rule must not be able to empty a short result out entirely.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "ddd444", "2026-09-08T10:00:02Z"),
            notify("ddd444", "completed", "## No issues found", "2026-09-08T10:05:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents[0].last_line.as_deref(), Some("No issues found"));
    }

    #[test]
    fn harness_scaffolding_is_not_the_agents_words() {
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "fff666", "2026-09-08T10:00:02Z"),
            notify(
                "fff666",
                "completed",
                "[harness: subagent output matched instruction-shaped pattern(s): settings-json.]\nThe retry loop never resets its counter.",
                "2026-09-08T10:05:00Z",
            ),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(
            agents[0].last_line.as_deref(),
            Some("The retry loop never resets its counter.")
        );
    }

    #[test]
    fn a_bullet_result_keeps_its_text_and_loses_its_marker() {
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "eee555", "2026-09-08T10:00:02Z"),
            notify("eee555", "completed", "---\n\n- The 404 path leaks a lock.", "2026-09-08T10:05:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents[0].last_line.as_deref(), Some("The 404 path leaks a lock."));
    }

    #[test]
    fn a_non_success_status_is_a_failure_never_a_completion() {
        let lines = vec![
            launch("u1", "Do a thing", "general-purpose", "2026-09-08T10:00:00Z"),
            ack("u1", "bbb222", "2026-09-08T10:00:02Z"),
            notify("bbb222", "cancelled", "", "2026-09-08T10:01:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Failed);
    }

    #[test]
    fn a_resumed_agent_reopens_rather_than_latching() {
        // The notification's own note: an agent can be sent another message and resume, so the
        // same task-id notifies more than once. Last outcome wins.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "ccc333", "2026-09-08T10:00:02Z"),
            notify("ccc333", "completed", "First pass done.", "2026-09-08T10:05:00Z"),
            notify("ccc333", "cancelled", "", "2026-09-08T10:20:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Failed, "the later outcome is the outcome");
        let expected = crate::mailink::transcript::rfc3339_to_ms("2026-09-08T10:20:00Z") as u64;
        assert_eq!(agents[0].ended_at, Some(expected));
    }

    #[test]
    fn an_agent_call_that_never_launched_is_not_in_the_roster() {
        // A tool_result with no `agentId:` marker is an error, not a launch. Without the marker
        // check it would become a roster entry with an empty id that nothing can ever complete.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            json!({ "type": "user", "timestamp": "2026-09-08T10:00:01Z", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "u1", "content": "Error: unknown subagent_type" } ] } }),
        ];
        assert!(subagents_from_lines(&lines).is_empty());
    }

    #[test]
    fn concurrent_delegations_stay_distinct() {
        let lines = vec![
            launch("u1", "Review the wiring", "code-reviewer", "2026-09-08T10:00:00Z"),
            launch("u2", "Explore the callers", "Explore", "2026-09-08T10:00:01Z"),
            ack("u1", "aaa111", "2026-09-08T10:00:03Z"),
            ack("u2", "bbb222", "2026-09-08T10:00:04Z"),
            notify("bbb222", "completed", "Found four call sites.", "2026-09-08T10:02:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents.len(), 2);
        // The acks arrive out of launch order relative to nothing in particular — the join is
        // tool_use_id, so each entry must keep its own label.
        assert_eq!(agents[0].description, "Review the wiring");
        assert_eq!(agents[1].description, "Explore the callers");
        assert!(agents[0].status == SubagentStatus::Running);
        assert!(agents[1].status == SubagentStatus::Done);
        assert!(agents[0].to_json().get("lastLine").is_none(), "no progress read yet");
    }

    fn send_message(to: &str, ts: &str) -> Value {
        json!({ "type": "assistant", "timestamp": ts, "message": { "content": [
            { "type": "tool_use", "id": "u9", "name": "SendMessage",
              "input": { "to": to, "message": "Also check the 404 path." } } ] } })
    }

    /// The line Claude Code writes for a request it made: a copy of a message, with no timestamp.
    fn request_copy(of: &Value) -> Value {
        json!({ "type": "api-request-blob", "sessionId": "s", "hash": "h", "message": of["message"] })
    }

    #[test]
    fn a_copy_of_an_old_message_does_not_restart_a_finished_agent() {
        let resume = send_message("aaa111", "2026-10-13T16:34:51Z");
        let lines = vec![
            launch("u1", "Security review", "code-reviewer", "2026-10-13T16:27:40Z"),
            ack("u1", "aaa111", "2026-10-13T16:27:41Z"),
            notify("aaa111", "completed", "Two issues.", "2026-10-13T16:32:07Z"),
            resume.clone(),
            notify("aaa111", "completed", "Both fixed.", "2026-10-13T16:36:39Z"),
            request_copy(&resume),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents.len(), 1);
        assert!(agents[0].status == SubagentStatus::Done);
        assert_eq!(agents[0].last_line.as_deref(), Some("Both fixed."));
        assert!(agents[0].started_at > 0 && agents[0].ended_at > Some(agents[0].started_at));
    }

    #[test]
    fn resuming_a_finished_agent_puts_it_back_to_running() {
        // Observed on real data: a completed agent was resumed twice via SendMessage and the
        // roster reported "finished 54 minutes ago" for the whole 9-minute re-run, because
        // nothing ever moved an entry back out of a terminal status.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "ggg777", "2026-09-08T10:00:02Z"),
            notify("ggg777", "completed", "First pass done.", "2026-09-08T10:05:00Z"),
            send_message("ggg777", "2026-09-08T11:00:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Running, "a resumed agent is working again");
        assert!(agents[0].ended_at.is_none(), "it has not ended — the old end time is a lie");
        // Elapsed must count THIS run, not the original launch an hour ago: the strip's job is
        // "is something happening, and for how long".
        let resumed_at = crate::mailink::transcript::rfc3339_to_ms("2026-09-08T11:00:00Z") as u64;
        assert_eq!(agents[0].started_at, resumed_at);
    }

    #[test]
    fn a_send_message_to_a_still_running_agent_does_not_rewind_its_clock() {
        // The ack advertises SendMessage as the way to "continue this agent" without restricting
        // it to finished ones, so this is ordinary traffic — and resetting `started_at` here
        // would send the phone's elapsed timer back to zero for a run that never stopped.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "jjj111", "2026-09-08T10:00:02Z"),
            send_message("jjj111", "2026-09-08T10:04:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Running);
        let launched = crate::mailink::transcript::rfc3339_to_ms("2026-09-08T10:00:00Z") as u64;
        assert_eq!(agents[0].started_at, launched, "still the same run");
    }

    const HOUR: u64 = 60 * 60 * 1000;

    #[test]
    fn a_resumed_run_is_not_judged_by_the_previous_runs_sidecar() {
        // Demonstrated by review: the sidecar's last write belongs to the run that already
        // finished, so judging liveness by it settled the NEW run on the same pass — stamping an
        // `endedAt` five hours BEFORE its `startedAt`, and then latching there, because a settled
        // entry is skipped on every later tick. The resume fix's own defect, on the path it added.
        assert_eq!(
            sidecar_verdict(12 * HOUR, Some(7 * HOUR), 12 * HOUR + 1000),
            SidecarVerdict::NoEvidence,
        );
    }

    #[test]
    fn a_resume_whose_subagent_never_writes_still_settles_eventually() {
        // The trap in the fix above: treating "sidecar predates this run" as its own no-evidence
        // case never settles, so a resume whose parent dies before the subagent writes anything
        // would strand `running` forever — the same permanent-running bug as the six-month
        // entries, reached by a different road. A stale file is treated as ABSENT, so the
        // elapsed-since-launch rule still applies to it.
        assert_eq!(
            sidecar_verdict(12 * HOUR, Some(7 * HOUR), 12 * HOUR + NO_SIDECAR_STALE_MS + 1),
            SidecarVerdict::Ended(None),
            "no end time is invented — the old mtime is not this run's",
        );
    }

    #[test]
    fn a_sidecar_silent_since_this_run_began_still_settles() {
        // The guard above must not disarm the settle in the case it exists for — a parent killed
        // mid-delegation, where the sidecar IS this run's and simply stopped.
        assert_eq!(
            sidecar_verdict(HOUR, Some(2 * HOUR), 24 * HOUR),
            SidecarVerdict::Ended(Some(2 * HOUR)),
            "the mtime is a real upper bound on when it stopped",
        );
        // …and a sidecar written since, within the window, is just a working agent.
        assert_eq!(sidecar_verdict(HOUR, Some(2 * HOUR), 2 * HOUR + 1000), SidecarVerdict::Live);
    }

    #[test]
    fn a_settled_entry_still_gets_its_last_words() {
        // The case the settle exists for — a parent killed mid-delegation — writes no
        // task-notification, so the sidecar holds the subagent's ONLY surviving words. Reading
        // them on `Live` alone cost 132 of 134 stale-settled entries their last sentence across
        // the real corpus, and a settled entry is skipped forever afterwards, so nothing recovers
        // them. `Ended(None)` is excluded: no file, or a file belonging to an earlier run.
        assert!(reads_progress(&SidecarVerdict::Live));
        assert!(reads_progress(&SidecarVerdict::Ended(Some(HOUR))), "its own file, just old");
        assert!(!reads_progress(&SidecarVerdict::Ended(None)));
        assert!(!reads_progress(&SidecarVerdict::NoEvidence));
    }

    #[test]
    fn a_progress_line_must_belong_to_the_run_it_is_attached_to() {
        // A resumed subagent appends to the SAME file and opens with thinking/tool_use only, so
        // an unbounded backward walk sails past them into the previous run and presents that
        // run's conclusion as this one's progress — measured at 9m21s on the corpus resume,
        // dated 54 minutes before the run carrying it.
        let dir = std::env::temp_dir().join("maiterm-subagent-line-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-r1.jsonl");
        let turn = |ts: &str, text: &str| {
            json!({ "type": "assistant", "timestamp": ts, "message": { "content": [
                { "type": "text", "text": text } ] } })
            .to_string()
        };
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                turn("2026-09-08T10:05:00Z", "First pass done."),
                // The resumed run so far: reasoning only, nothing worth reporting.
                json!({ "type": "assistant", "timestamp": "2026-09-08T11:00:30Z", "message": {
                    "content": [ { "type": "thinking", "thinking": "hmm" } ] } })
            ),
        )
        .unwrap();

        let resumed_at = crate::mailink::transcript::rfc3339_to_ms("2026-09-08T11:00:00Z") as u64;
        assert!(
            last_assistant_line(&path, resumed_at).is_none(),
            "no line beats the previous run's sign-off wearing this run's timestamp"
        );
        // The same file, read for the run that DID say it, still yields it.
        let launched = crate::mailink::transcript::rfc3339_to_ms("2026-09-08T10:00:00Z") as u64;
        assert_eq!(
            last_assistant_line(&path, launched).map(|(l, _)| l),
            Some("First pass done.".to_string()),
        );
    }

    #[test]
    fn resuming_drops_the_previous_runs_progress_line() {
        // `attach_sidecar` only ever OVERWRITES `last_line` on a successful read, so a stale one
        // left in place survives until the resumed agent happens to emit plain text.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "kkk222", "2026-09-08T10:00:02Z"),
            notify("kkk222", "completed", "First pass done.", "2026-09-08T10:05:00Z"),
            send_message("kkk222", "2026-09-08T11:00:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].last_line.is_none());
        assert!(agents[0].last_line_ts.is_none());
        assert!(agents[0].to_json().get("lastLine").is_none());
    }

    #[test]
    fn an_unreadable_launch_time_is_not_read_as_ancient() {
        // `line_ts` yields 0 for a timestamp it could not parse — "I don't know when", which the
        // no-sidecar settle would otherwise read as "launched at the epoch, therefore ancient".
        // A missing launch time is LESS evidence than a missing sidecar, not more.
        assert_eq!(sidecar_verdict(0, None, 99 * NO_SIDECAR_STALE_MS), SidecarVerdict::NoEvidence);
        // A real launch time with no sidecar still settles, with no end time invented for it.
        assert_eq!(
            sidecar_verdict(HOUR, None, HOUR + NO_SIDECAR_STALE_MS + 1),
            SidecarVerdict::Ended(None),
        );
        assert_eq!(sidecar_verdict(HOUR, None, HOUR + 1000), SidecarVerdict::NoEvidence);
    }

    #[test]
    fn a_send_message_to_something_that_is_not_a_subagent_changes_nothing() {
        // SendMessage also addresses bridged peers and other sessions by name; only ids that are
        // actually in the roster may re-open an entry.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "hhh888", "2026-09-08T10:00:02Z"),
            notify("hhh888", "completed", "Done.", "2026-09-08T10:05:00Z"),
            send_message("maiLink App", "2026-09-08T11:00:00Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert!(agents[0].status == SubagentStatus::Done);
    }

    #[test]
    fn a_replayed_launch_does_not_duplicate_or_resurrect_the_entry() {
        // A resumed session replays earlier lines. Real transcript on disk: four agentIds each
        // acked twice under a duplicated tool_use id. Two rows with one id break a keyed list,
        // and a replay landing after the completion would report a finished agent as running.
        let lines = vec![
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "iii999", "2026-09-08T10:00:02Z"),
            notify("iii999", "completed", "All clear.", "2026-09-08T10:05:00Z"),
            launch("u1", "Review", "code-reviewer", "2026-09-08T10:00:00Z"),
            ack("u1", "iii999", "2026-09-08T10:00:02Z"),
        ];
        let agents = subagents_from_lines(&lines);
        assert_eq!(agents.len(), 1, "the replay is the same delegation, not a second one");
        assert!(agents[0].status == SubagentStatus::Done, "and it is still finished");
    }

    #[test]
    fn a_notification_for_an_unknown_agent_is_ignored() {
        // The tail window can start after a launch; its completion must not mint a phantom row.
        let lines = vec![notify("zzz999", "completed", "done", "2026-09-08T10:00:00Z")];
        assert!(subagents_from_lines(&lines).is_empty());
    }

    #[test]
    fn json_pairs_last_line_with_its_timestamp() {
        let a = Subagent {
            id: "a1".into(),
            description: "Review".into(),
            agent_type: None,
            status: SubagentStatus::Running,
            started_at: 1,
            ended_at: None,
            last_line: Some("checking the busy map".into()),
            last_line_ts: None,
        };
        assert!(
            a.to_json().get("lastLine").is_none(),
            "an undated progress line must not ship — the phone would read it as current"
        );
    }

    // ─── Antigravity (`agy`) delegation roster tests ───────────────────────────────────

    fn agy_launch(calls: &[(&str, &str)], ts: &str) -> Value {
        let tool_calls: Vec<Value> = calls
            .iter()
            .map(|(role, kind)| {
                json!({
                    "name": "invoke_subagent",
                    "args": { "Role": role, "TypeName": kind, "Prompt": "Review it." }
                })
            })
            .collect();
        json!({ "type": "PLANNER_RESPONSE", "source": "MODEL", "created_at": ts, "tool_calls": tool_calls })
    }

    fn agy_ack(conv_id: &str, ts: &str) -> Value {
        json!({
            "type": "GENERIC",
            "source": "MODEL",
            "created_at": ts,
            "content": format!(
                "Created At: 2026-11-20T14:04:39-06:00\nCreated the following subagent:\n{{\n  \"conversationId\":  \"{conv_id}\",\n  \"logAbsoluteUri\":  \"file:///Users/x/.gemini/antigravity-cli/brain/{conv_id}/.system_generated/logs/transcript.jsonl\"\n}}\nThe subagent will send you a message when it has completed its task."
            )
        })
    }

    fn agy_reply(conv_id: &str, body: &str, ts: &str) -> Value {
        json!({
            "type": "SYSTEM_MESSAGE",
            "source": "SYSTEM",
            "created_at": ts,
            "content": format!(
                "The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp={ts} sender={conv_id} priority=MESSAGE_PRIORITY_HIGH content={body}\n</SYSTEM_MESSAGE>"
            )
        })
    }

    #[test]
    fn agy_parallel_subagents_lifecycle_reopen_and_kill() {
        let lines = vec![
            agy_launch(
                &[
                    ("Reviewer: Registration, MCP & SSH", "research"),
                    ("Reviewer: Hooks, State & TUI Guards", "research"),
                ],
                "2026-11-20T20:04:25Z",
            ),
            // Unrelated tool output between acks must not disturb FIFO pairing.
            json!({ "type": "GENERIC", "source": "MODEL", "created_at": "2026-11-20T20:04:30Z", "content": "Showing lines 1-20" }),
            agy_ack("a870d3c2-3722-4e4b-88f7-bee28341f52e", "2026-11-20T20:04:39Z"),
            agy_ack("2b4baa5e-4dd1-4f18-abb4-41c33e95bb88", "2026-11-20T20:04:43Z"),
            // Hook injection SYSTEM_SDK message is ignored.
            json!({ "type": "SYSTEM_MESSAGE", "source": "SYSTEM_SDK", "created_at": "2026-11-20T20:04:50Z", "content": "<SYSTEM_MESSAGE>\nHook text\n</SYSTEM_MESSAGE>" }),
            // Background command task completion (unknown sender) is ignored.
            agy_reply("parent-conv/task-918", "Command exited with code 0.", "2026-11-20T20:05:00Z"),
            // First subagent finishes.
            agy_reply(
                "a870d3c2-3722-4e4b-88f7-bee28341f52e",
                "5 Important, 3 Nit, 1 Pre-existing\n\n### Important",
                "2026-11-20T20:13:15Z",
            ),
        ];

        let agents = agy_subagents_from_lines(&lines);
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0].id, "a870d3c2-3722-4e4b-88f7-bee28341f52e");
        assert_eq!(agents[0].description, "Reviewer: Registration, MCP & SSH");
        assert_eq!(agents[0].agent_type.as_deref(), Some("research"));
        assert!(agents[0].status == SubagentStatus::Done);
        assert_eq!(agents[0].last_line.as_deref(), Some("5 Important, 3 Nit, 1 Pre-existing"));
        assert!(agents[0].last_line_ts.is_some());

        assert_eq!(agents[1].id, "2b4baa5e-4dd1-4f18-abb4-41c33e95bb88");
        assert_eq!(agents[1].description, "Reviewer: Hooks, State & TUI Guards");
        assert!(agents[1].status == SubagentStatus::Running);
        assert!(agents[1].ended_at.is_none());

        // send_message reopens a finished subagent, and manage_subagents kill fails a running one.
        let mut extended = lines.clone();
        extended.push(json!({
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-20T20:15:00Z",
            "tool_calls": [
                { "name": "send_message", "args": { "Recipient": "\"a870d3c2-3722-4e4b-88f7-bee28341f52e\"", "Message": "Double check line 42." } },
                { "name": "manage_subagents", "args": { "Action": "kill", "ConversationIds": ["2b4baa5e-4dd1-4f18-abb4-41c33e95bb88"] } }
            ]
        }));
        let after = agy_subagents_from_lines(&extended);
        assert!(after[0].status == SubagentStatus::Running, "send_message reopens finished subagent");
        assert!(after[0].last_line.is_none(), "old completion summary cleared on reopen");
        assert!(after[1].status == SubagentStatus::Failed, "killed subagent marked failed");
        assert!(after[1].ended_at.is_some());
    }

    #[test]
    fn agy_failed_launch_does_not_shift_later_turns_and_sidecar_enforces_floor() {
        // Turn 1 fails to launch (no GENERIC ack); Turn 2 succeeds and keeps its own label.
        let lines = vec![
            agy_launch(&[("Failed launch", "unknown")], "2026-11-20T20:00:00Z"),
            json!({ "type": "GENERIC", "created_at": "2026-11-20T20:00:01Z", "content": "Error: unknown subagent type" }),
            agy_launch(&[("Real reviewer", "research")], "2026-11-20T20:01:00Z"),
            agy_ack("conv-real-2", "2026-11-20T20:01:02Z"),
        ];
        let agents = agy_subagents_from_lines(&lines);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "conv-real-2");
        assert_eq!(agents[0].description, "Real reviewer");

        // Brain dir derivation works on local brain paths and refuses SSH shadow paths.
        let local = PathBuf::from("/Users/x/.gemini/antigravity-cli/brain/parent-1/.system_generated/logs/transcript_full.jsonl");
        assert_eq!(agy_brain_dir(&local), Some(PathBuf::from("/Users/x/.gemini/antigravity-cli/brain")));
        let shadow = PathBuf::from("/Users/x/Library/Application Support/com.maisoft.aiterm/mailink-mirror/parent-1.jsonl");
        assert_eq!(agy_brain_dir(&shadow), None);

        // Sidecar progress skips thinking-only turns and enforces started_at floor.
        let dir = std::env::temp_dir().join(format!("maiterm-agy-subagent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sidecar = dir.join("transcript_full.jsonl");
        std::fs::write(
            &sidecar,
            format!(
                "{}\n{}\n",
                json!({ "type": "PLANNER_RESPONSE", "created_at": "2026-11-20T20:05:00Z", "content": "## Findings\nFirst pass checked." }),
                json!({ "type": "PLANNER_RESPONSE", "created_at": "2026-11-20T20:10:30Z", "thinking": "internal thoughts only" }),
            ),
        )
        .unwrap();
        let run1 = crate::mailink::transcript::rfc3339_to_ms("2026-11-20T20:00:00Z") as u64;
        let run2 = crate::mailink::transcript::rfc3339_to_ms("2026-11-20T20:10:00Z") as u64;
        assert_eq!(
            last_agy_assistant_line(&sidecar, run1).map(|(l, _)| l),
            Some("First pass checked.".to_string())
        );
        assert!(
            last_agy_assistant_line(&sidecar, run2).is_none(),
            "thinking-only resumed run must not leak previous run's content"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agy_rejects_traversal_conversation_ids_and_falls_back_from_empty_role() {
        // Untrusted GENERIC tool output containing path-traversal conversationIds must be ignored
        // and must not consume the queued pending launch before the real ack arrives.
        let lines = vec![
            json!({
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-20T20:00:00Z",
                "tool_calls": [{
                    "name": "invoke_subagent",
                    "args": { "Role": "   ", "TypeName": "research", "Prompt": "Audit auth flow." }
                }]
            }),
            agy_ack("/etc/passwd", "2026-11-20T20:00:01Z"),
            agy_ack("../../escape", "2026-11-20T20:00:01Z"),
            agy_ack("a870d3c2-3722-4e4b-88f7-bee28341f52e", "2026-11-20T20:00:02Z"),
        ];
        let agents = agy_subagents_from_lines(&lines);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "a870d3c2-3722-4e4b-88f7-bee28341f52e");
        assert_eq!(agents[0].description, "Audit auth flow.", "empty/whitespace Role falls back to Prompt");

        let brain = PathBuf::from("/Users/x/.gemini/antigravity-cli/brain");
        assert!(agy_sidecar_path(&brain, "/etc/passwd").is_none());
        assert!(agy_sidecar_path(&brain, "../../other").is_none());
        assert!(agy_sidecar_path(&brain, "a870d3c2-3722-4e4b-88f7-bee28341f52e").is_some());
    }

    #[test]
    fn agy_system_idle_notice_settles_running_subagents_without_clobbering_replies_or_kills() {
        let lines = vec![
            agy_launch(
                &[
                    ("Idle-only subagent", "research"),
                    ("Replied then went idle", "research"),
                    ("Killed subagent", "research"),
                    ("Idle without response", "research"),
                ],
                "2026-11-20T23:32:00Z",
            ),
            agy_ack("sub-idle-1", "2026-11-20T23:32:01Z"),
            agy_ack("sub-replied-2", "2026-11-20T23:32:02Z"),
            agy_ack("sub-killed-3", "2026-11-20T23:32:03Z"),
            agy_ack("sub-bare-4", "2026-11-20T23:32:04Z"),
            // sub-replied-2 reports findings via send_message first.
            agy_reply("sub-replied-2", "1 Important, 0 Nit, 0 Pre-existing", "2026-11-20T23:38:54Z"),
            // sub-killed-3 is killed by the parent.
            json!({
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-11-20T23:39:00Z",
                "tool_calls": [{ "name": "manage_subagents", "args": { "Action": "kill", "ConversationIds": ["sub-killed-3"] } }]
            }),
            // system idle notices arrive for all four.
            agy_reply(
                "system",
                "Subagent sub-idle-1 has gone idle. This was the subagent's most recent response: Acknowledged completion of background search task; no additional findings.",
                "2026-11-20T23:48:06Z",
            ),
            agy_reply(
                "system",
                "Subagent sub-replied-2 has gone idle. This was the subagent's most recent response: Review complete; findings sent to parent agent.",
                "2026-11-20T23:48:07Z",
            ),
            agy_reply(
                "system",
                "Subagent sub-killed-3 has gone idle.",
                "2026-11-20T23:48:08Z",
            ),
            agy_reply(
                "system",
                "Subagent sub-bare-4 has gone idle.",
                "2026-11-20T23:48:09Z",
            ),
            // Unknown subagent idle notice is ignored.
            agy_reply("system", "Subagent unknown-99 has gone idle.", "2026-11-20T23:48:10Z"),
        ];

        let agents = agy_subagents_from_lines(&lines);
        assert_eq!(agents.len(), 4);

        // sub-idle-1 settled directly from the system idle notice.
        assert!(agents[0].status == SubagentStatus::Done);
        assert!(agents[0].ended_at.is_some());
        assert_eq!(
            agents[0].last_line.as_deref(),
            Some("Acknowledged completion of background search task; no additional findings.")
        );

        // sub-replied-2 kept its substantive send_message summary and timestamp.
        assert!(agents[1].status == SubagentStatus::Done);
        assert_eq!(agents[1].last_line.as_deref(), Some("1 Important, 0 Nit, 0 Pre-existing"));
        let replied_ts = crate::mailink::transcript::rfc3339_to_ms("2026-11-20T23:38:54Z") as u64;
        assert_eq!(agents[1].ended_at, Some(replied_ts));

        // sub-killed-3 stayed Failed.
        assert!(agents[2].status == SubagentStatus::Failed);

        // sub-bare-4 settled to Done with no response text.
        assert!(agents[3].status == SubagentStatus::Done);
        assert!(agents[3].ended_at.is_some());
        assert!(agents[3].last_line.is_none());

        // A stale idle notice older than a send_message reopen must not close the resumed run.
        let mut reopened = lines.clone();
        reopened.push(json!({
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-11-20T23:50:00Z",
            "tool_calls": [{ "name": "send_message", "args": { "Recipient": "sub-idle-1", "Message": "Follow up." } }]
        }));
        reopened.push(agy_reply(
            "system",
            "Subagent sub-idle-1 has gone idle. This was the subagent's most recent response: Old notice.",
            "2026-11-20T23:49:00Z",
        ));
        let after = agy_subagents_from_lines(&reopened);
        assert!(after[0].status == SubagentStatus::Running, "stale idle notice predating reopen is ignored");
    }

    /// As `shells::real_transcripts_give_the_same_shells_through_the_markers`.
    #[test]
    #[ignore]
    fn real_transcripts_give_the_same_delegations_through_the_markers() {
        crate::mailink::transcript::compare_marked_on_disk(SUBAGENT_TAIL_BYTES, LINE_MARKERS, |l| {
            subagents_from_lines(l).iter().map(Subagent::to_json).collect()
        });
    }
}
