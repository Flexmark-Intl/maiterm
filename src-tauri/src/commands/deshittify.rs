//! Deshittification rules — opt-in tweaks that strip anti-features out of the AI
//! coding agents maiTerm hosts.
//!
//! Every rule owns a piece of state that lives OUTSIDE maiTerm's own preferences
//! (`~/.claude/settings.json`, the user's global git config). So there is no
//! `enabled` flag to keep in sync: `status()` reads what is actually on disk and
//! that IS the toggle position. A rule the user (or an agent) undoes by hand
//! simply reads back as off — no drift, no re-assert loop.

use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Claude Code env vars we set in `~/.claude/settings.json`'s `env`.
/// (rule id, [(env var name, value)]) — a rule is applied only when every one
/// of its vars holds its value, and switching it off removes all of them.
const ENV_RULES: &[(&str, &[(&str, &str)])] = &[
    ("cc_disable_telemetry", &[("DISABLE_TELEMETRY", "1")]),
    ("cc_disable_error_reporting", &[("DISABLE_ERROR_REPORTING", "1")]),
    ("cc_disable_bug_command", &[("DISABLE_BUG_COMMAND", "1")]),
    ("cc_disable_feedback_command", &[("DISABLE_FEEDBACK_COMMAND", "1")]),
    ("cc_disable_feedback_survey", &[("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "1")]),
    (
        RULE_ARTIFACT_COMMENTS,
        &[("CLAUDE_CODE_ARTIFACT_COMMENTS", "0"), ("CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT", "0")],
    ),
    (RULE_CLAUDEAI_MCP, &[("ENABLE_CLAUDEAI_MCP_SERVERS", "false")]),
];

/// Rule id for switching off artifact comment watchers: comments viewers leave on
/// a published claude.ai artifact otherwise arrive in the session as turns — text
/// from outside typed into the agent — and auto-react starts it working on them.
const RULE_ARTIFACT_COMMENTS: &str = "cc_disable_artifact_comments";
/// Rule id for switching off cloud MCP connectors synced from claude.ai (Gmail,
/// Google Calendar, Google Drive, etc.) that Claude Code loads by default.
const RULE_CLAUDEAI_MCP: &str = "cc_disable_claudeai_mcp";

/// Rule id for `includeCoAuthoredBy: false` in `~/.claude/settings.json`.
const RULE_CO_AUTHORED: &str = "cc_include_co_authored_by";
/// Rule id for the global `commit-msg` hook that strips agent co-authorship trailers.
const RULE_COMMIT_HOOK: &str = "cc_commit_msg_hook";
/// Rule id for `disableRemoteControl: true` + `remoteControlAtStartup: false` in
/// `~/.claude/settings.json`.
const RULE_REMOTE_CONTROL: &str = "cc_disable_remote_control";

/// Rule id for the PermissionRequest hook that answers Claude Code's prompts for
/// writes into its own auto-memory directory.
const RULE_MEMORY_WRITES: &str = "cc_allow_memory_writes";

/// Rule id for `tui: "default"` in `~/.claude/settings.json`: Claude Code's classic
/// renderer instead of its fullscreen one. Fullscreen runs on the alternate screen,
/// which has no scrollback, so inside maiTerm a session leaves nothing to scroll back
/// through, search, save or restore, and maiTerm's own selection doesn't reach it.
/// Fresh installs and a feature flag turn fullscreen on by themselves, which is how
/// Windows installs ended up there.
///
/// The setting, not `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN`: in Claude Code 2.1.330 the
/// setting outranks the fresh-install default and the flag, and `/tui fullscreen`
/// still overwrites it, so a user can opt back in from inside Claude (and the rule
/// then reads as off). The env var would outrank `/tui` and make it a dead command.
const RULE_CLASSIC_RENDERER: &str = "cc_classic_renderer";

/// Rule ids for Antigravity CLI (`agy`) `permissions.allow` wildcards in
/// `~/.gemini/antigravity-cli/settings.json`. Opt-in (not in `DEFAULT_ON_RULES`):
/// `agy`'s `Deny > Ask > Allow` precedence still lets users override any tool via `/permissions`.
const RULE_AGY_ALLOW_ALL_MCP: &str = "agy_allow_all_mcp";
const RULE_AGY_ALLOW_ALL_COMMANDS: &str = "agy_allow_all_commands";
const AGY_ALLOW_RULES: &[(&str, &str)] = &[
    (RULE_AGY_ALLOW_ALL_MCP, "mcp(*)"),
    (RULE_AGY_ALLOW_ALL_COMMANDS, "command(*)"),
];

/// Rules maiTerm applies on its own, once per user account (`seed_default_rules`).
/// After that the usual rule holds — disk is the toggle — so switching one off sticks.
const DEFAULT_ON_RULES: &[&str] = &[
    RULE_REMOTE_CONTROL,
    RULE_MEMORY_WRITES,
    RULE_ARTIFACT_COMMENTS,
    RULE_CLASSIC_RENDERER,
    RULE_REJECT_ENV_API_KEY,
];

/// Which default-on rules have been settled: seeded by maiTerm, or toggled by the
/// user. One rule id per line. Lives beside the state it protects rather than in
/// `AppData`, and is deliberately not dev/prod-suffixed, for the same reason as the
/// hooks directory: settings.json is one file shared by every maiTerm build, and a
/// per-install marker is lost to a backup import, a downgrade, or the other build —
/// each of which would switch a rule the user turned off back on.
fn seeded_marker_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".maiterm").join("deshittify-seeded"))
}

fn read_seeded(path: &std::path::Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|s| s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

fn mark_seeded(path: &std::path::Path, id: &str) -> Result<(), String> {
    let mut ids = read_seeded(path);
    if ids.iter().any(|s| s == id) {
        return Ok(());
    }
    ids.push(id.to_string());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    }
    fs::write(path, ids.join("\n") + "\n").map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

#[derive(Serialize, Clone, Debug)]
pub struct DeshittifyRuleStatus {
    pub id: String,
    /// True when the rule's change is present on disk right now.
    pub applied: bool,
    /// True when the rule *cannot* currently be applied — something outside
    /// maiTerm owns the state it would write. The UI greys these out and leaves
    /// them out of its "all applied?" arithmetic, so a group holding one can
    /// still reach a fully-on state and be switched back off.
    pub blocked: bool,
    /// Why the rule can't be applied (or a caveat about how it is applied).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct DeshittifyStatus {
    pub rules: Vec<DeshittifyRuleStatus>,
}

// ─── ~/.claude/settings.json ───────────────────────────────────────────────

fn claude_user_settings_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("settings.json"))
}

/// Read `~/.claude/settings.json`, or `{}` when there isn't one yet.
///
/// Errors when the file exists but can't be read or parsed. That case MUST NOT
/// degrade to `{}`: every writer here is read-modify-write, so treating an
/// unparseable file as empty would rename two keys over the top of the user's
/// hooks, permissions and model settings — one click, no error, no backup.
fn read_claude_settings() -> Result<serde_json::Value, String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;
    read_settings_at(&path)
}

fn read_settings_at(path: &std::path::Path) -> Result<serde_json::Value, String> {
    read_json_settings_at(path, "~/.claude/settings.json", "Claude Code")
}

fn read_json_settings_at(
    path: &std::path::Path,
    display_path: &str,
    runtime_name: &str,
) -> Result<serde_json::Value, String> {
    // Check symlink_metadata first (matching `util::json_file::edit_json_object`) so a dangling
    // symlink is reported as unreadable rather than mistaken for an absent file.
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({})),
        Err(e) => return Err(format!("Cannot read {display_path}: {e}")),
        Ok(meta) if meta.file_type().is_symlink() && !path.exists() => {
            return Err(format!(
                "{display_path} is a dangling symlink. maiTerm won't overwrite it — fix or remove the symlink and come back."
            ));
        }
        Ok(_) => {}
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Cannot read {display_path}: {e}"))?;
    if raw.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "{display_path} could not be parsed ({e}). maiTerm won't overwrite settings it can't read — fix the file ({runtime_name} is rejecting it too) and come back."
        )
    })?;
    if !val.is_object() {
        return Err(format!(
            "{display_path} is not a JSON object. maiTerm won't overwrite settings it can't read — fix the file ({runtime_name} is rejecting it too) and come back."
        ));
    }
    Ok(val)
}

// ─── ~/.gemini/antigravity-cli/settings.json ───────────────────────────────

fn agy_user_settings_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"))
}

fn read_agy_settings() -> Result<serde_json::Value, String> {
    let path = agy_user_settings_path().ok_or("Could not determine home directory")?;
    read_json_settings_at(&path, "~/.gemini/antigravity-cli/settings.json", "Antigravity (agy)")
}

fn edit_agy_settings(
    mut f: impl FnMut(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>,
) -> Result<(), String> {
    let path = agy_user_settings_path().ok_or("Could not determine home directory")?;
    crate::util::json_file::edit_json_object(&path, true, |settings| {
        let before = settings.clone();
        f(settings
            .as_object_mut()
            .ok_or("~/.gemini/antigravity-cli/settings.json is not a JSON object")?)?;
        Ok(*settings != before)
    })
    .map(|_| ())
}

fn agy_allow_applied(settings: &serde_json::Value, rule: &str) -> bool {
    settings
        .get("permissions")
        .and_then(|p| p.get("allow"))
        .and_then(|a| a.as_array())
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(rule)))
}

fn edit_agy_allow_rule(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    enabled: bool,
    rule: &str,
) -> Result<(), String> {
    if enabled {
        let perms = obj
            .entry("permissions")
            .or_insert_with(|| serde_json::json!({}));
        let perms_obj = perms
            .as_object_mut()
            .ok_or("\"permissions\" in ~/.gemini/antigravity-cli/settings.json is not an object")?;
        let allow = perms_obj
            .entry("allow")
            .or_insert_with(|| serde_json::json!([]));
        let allow_arr = allow
            .as_array_mut()
            .ok_or("\"permissions.allow\" in ~/.gemini/antigravity-cli/settings.json is not an array")?;
        if !allow_arr.iter().any(|v| v.as_str() == Some(rule)) {
            allow_arr.push(serde_json::Value::String(rule.to_string()));
        }
    } else if let Some(perms_obj) = obj.get_mut("permissions").and_then(|p| p.as_object_mut()) {
        if let Some(allow_arr) = perms_obj.get_mut("allow").and_then(|a| a.as_array_mut()) {
            allow_arr.retain(|v| v.as_str() != Some(rule));
            if allow_arr.is_empty() {
                perms_obj.remove("allow");
            }
        }
        if perms_obj.is_empty() {
            obj.remove("permissions");
        }
    }
    Ok(())
}

fn set_agy_allow_rule(enabled: bool, rule: &str) -> Result<(), String> {
    edit_agy_settings(|obj| edit_agy_allow_rule(obj, enabled, rule))
}

/// Edit `~/.claude/settings.json` in place: read, `f`, and write back only when `f` changed
/// something, everything we didn't touch kept. Inside maiTerm's shared write lock and redone when
/// the file changed meanwhile (`util::json_file::edit_json_object`), because the hook installer,
/// Agent Defaults and live agents rewrite the same file; through a symlink to its target. A file
/// that doesn't parse is refused, never read as `{}` (`read_settings_at`).
fn edit_claude_settings(
    mut f: impl FnMut(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>,
) -> Result<(), String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;
    crate::util::json_file::edit_json_object(&path, true, |settings| {
        let before = settings.clone();
        f(settings.as_object_mut().ok_or("~/.claude/settings.json is not a JSON object")?)?;
        Ok(*settings != before)
    })
    .map(|_| ())
}

/// `env[key]` read the way Claude Code reads a boolean env var: "1"/"true"/"yes"/"on"
/// is on, "0"/"false"/"no"/"off" is off (any case), the number and the bool as
/// such; absent or anything else is None — Claude Code falls back to its default.
fn env_var_bool(settings: &serde_json::Value, key: &str) -> Option<bool> {
    match settings.get("env").and_then(|e| e.get(key))? {
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        serde_json::Value::Bool(b) => Some(*b),
        _ => None,
    }
}

/// Whether a rule's declared `ENV_RULES` target value means enabled ("1"/"true") vs disabled ("0"/"false").
fn env_want_truthy(want: &str) -> bool {
    matches!(want, "1" | "true")
}

/// True when `env[key]` already means `want` ("1"/"true" or "0"/"false") to Claude Code.
fn env_var_applied(settings: &serde_json::Value, key: &str, want: &str) -> bool {
    env_var_bool(settings, key) == Some(env_want_truthy(want))
}

fn env_rule_applied(settings: &serde_json::Value, vars: &[(&str, &str)]) -> bool {
    vars.iter().all(|(k, v)| env_var_applied(settings, k, v))
}

fn set_env_vars(enabled: bool, vars: &[(&str, &str)]) -> Result<(), String> {
    edit_claude_settings(|obj| {
        if enabled {
            let env = obj.entry("env").or_insert_with(|| serde_json::json!({}));
            let env = env
                .as_object_mut()
                .ok_or("\"env\" in ~/.claude/settings.json is not an object")?;
            for (key, value) in vars {
                env.insert((*key).to_string(), serde_json::Value::String((*value).into()));
            }
        } else {
            // Only ever runs on a rule that reads as applied, so removing our keys
            // can't discard a value the user deliberately set to something else.
            if let Some(env) = obj.get_mut("env").and_then(|v| v.as_object_mut()) {
                for (key, _) in vars {
                    env.remove(*key);
                }
                if env.is_empty() {
                    obj.remove("env");
                }
            }
        }
        Ok(())
    })
}

fn co_authored_applied(settings: &serde_json::Value) -> bool {
    settings.get("includeCoAuthoredBy") == Some(&serde_json::Value::Bool(false))
}

fn set_co_authored(enabled: bool) -> Result<(), String> {
    edit_claude_settings(|obj| {
        if enabled {
            obj.insert("includeCoAuthoredBy".into(), serde_json::Value::Bool(false));
        } else {
            // Absent means Claude Code's default (true) — no need to write it back.
            obj.remove("includeCoAuthoredBy");
        }
        Ok(())
    })
}

/// True when the user has set one of an env rule's vars to the opposite of the
/// rule's value (e.g. `CLAUDE_CODE_ARTIFACT_COMMENTS=1`): an explicit choice the
/// first-launch seed must leave alone, as it does Remote Control's. A value Claude
/// Code can't read as on or off means its default, so it is no choice.
fn env_rule_chosen_otherwise(settings: &serde_json::Value, vars: &[(&str, &str)]) -> bool {
    vars.iter()
        .any(|(k, v)| env_var_bool(settings, k).is_some_and(|b| b != env_want_truthy(v)))
}

/// A default-on rule the user already chose against before maiTerm seeded it.
fn chosen_otherwise(id: &str, settings: &serde_json::Value) -> bool {
    if id == RULE_REMOTE_CONTROL {
        return remote_control_chosen_on(settings);
    }
    if id == RULE_CLASSIC_RENDERER {
        return fullscreen_chosen(settings);
    }
    ENV_RULES
        .iter()
        .find(|(rid, _)| *rid == id)
        .is_some_and(|(_, vars)| env_rule_chosen_otherwise(settings, vars))
}

/// The user's own explicit opt-in — Remote Control switched on by hand. The seed
/// leaves such a file alone: a default is for people who never chose.
fn remote_control_chosen_on(settings: &serde_json::Value) -> bool {
    settings.get("disableRemoteControl") == Some(&serde_json::Value::Bool(false))
        || settings.get("remoteControlAtStartup") == Some(&serde_json::Value::Bool(true))
}

/// Fullscreen picked on purpose: `tui: "fullscreen"` (written by `/tui fullscreen`, or
/// by Claude Code after a fullscreen trial the user took up) or `CLAUDE_CODE_NO_FLICKER`
/// on in settings' env, which outranks the setting anyway. A fresh install's default
/// and the rollout flag leave no trace on disk, so they are no choice.
fn fullscreen_chosen(settings: &serde_json::Value) -> bool {
    settings.get("tui").and_then(|v| v.as_str()) == Some("fullscreen")
        || env_var_bool(settings, "CLAUDE_CODE_NO_FLICKER") == Some(true)
}

fn classic_renderer_applied(settings: &serde_json::Value) -> bool {
    settings.get("tui").and_then(|v| v.as_str()) == Some("default")
}

fn set_classic_renderer(enabled: bool) -> Result<(), String> {
    edit_claude_settings(|obj| {
        if enabled {
            obj.insert("tui".into(), serde_json::Value::String("default".into()));
        } else if obj.get("tui").and_then(|v| v.as_str()) == Some("default") {
            // Only our value: a "fullscreen" written since by `/tui` is the user's.
            obj.remove("tui");
        }
        Ok(())
    })
}

fn remote_control_applied(settings: &serde_json::Value) -> bool {
    settings.get("disableRemoteControl") == Some(&serde_json::Value::Bool(true))
        && settings.get("remoteControlAtStartup") == Some(&serde_json::Value::Bool(false))
}

/// Both keys, because they cover different ground: `disableRemoteControl` removes
/// the feature outright (claude.ai/code, `claude remote-control`, `--rc`, the
/// in-session command), `remoteControlAtStartup: false` overrides the auto-start
/// an org or rollout default can switch on even where the feature stays allowed.
fn set_remote_control(enabled: bool) -> Result<(), String> {
    edit_claude_settings(|obj| {
        if enabled {
            obj.insert("disableRemoteControl".into(), serde_json::Value::Bool(true));
            obj.insert("remoteControlAtStartup".into(), serde_json::Value::Bool(false));
        } else {
            // Absent is Claude Code's default for both. Remove only our values: a
            // `remoteControlAtStartup: true` is the user's, and dropping it would
            // silently switch their auto-start off.
            if obj.get("disableRemoteControl") == Some(&serde_json::Value::Bool(true)) {
                obj.remove("disableRemoteControl");
            }
            if obj.get("remoteControlAtStartup") == Some(&serde_json::Value::Bool(false)) {
                obj.remove("remoteControlAtStartup");
            }
        }
        Ok(())
    })
}

// ─── An API key in the shell ───────────────────────────────────────────────

/// Rule id for answering "No" ahead of time to Claude Code's "Detected a custom API key in your
/// environment — use it?" question.
///
/// Claude Code (2.1.334) uses `ANTHROPIC_API_KEY` in an interactive session only when the key's
/// last 20 characters (after a trim) are in `customApiKeyResponses.approved` in its `.claude.json`;
/// it asks only when they are in neither that list nor `rejected`. So a suffix in `rejected` means
/// no question and no key: Claude falls through to the login, and an expired login sends the user
/// to `/login` rather than offering to bill the key. `/logout` clears `approved` and keeps
/// `rejected`. The variable itself is left alone, so the key still reaches what Claude's Bash tool
/// runs — stripping it from the environment would break every project that calls the API.
///
/// Unlike the other rules, the state can't be read off the settings alone: which suffix to reject
/// depends on which key the shell exports today. So the toggle is a marker file
/// (`api_key_marker_path`), and every launch re-reads the key so a rotated one is rejected too. A
/// suffix already in `approved` is the user's answer and is never touched.
///
/// Switching off removes the CURRENT key's suffix from every `rejected` list, the way the other
/// rules revert. There is deliberately no record of which entries maiTerm added: a record has to
/// follow every copy made behind its back (a new account root is seeded from `~/.claude.json`,
/// rejection included), every failed write and every unreadable file, and two review rounds found
/// it falling out of step each time. The cost of going without: a No the user gave this same key
/// themselves goes too, and Claude asks them once more. Entries for keys long since rotated away
/// stay, and match nothing.
const RULE_REJECT_ENV_API_KEY: &str = "cc_reject_env_api_key";

/// How many trailing characters of the key Claude Code keys its answer by (`.trim().slice(-20)`).
const API_KEY_SUFFIX_LEN: usize = 20;

/// The rule's on switch: present means on. Empty, so it holds no key material. Beside the other
/// Deshittify markers, not per maiTerm build, for the same reason as `seeded_marker_path`.
fn api_key_marker_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".maiterm").join("claude-api-key-rejected"))
}

/// The part of a key Claude Code records its answer under, or None for no key.
fn api_key_suffix(raw: &str) -> Option<String> {
    let key = raw.trim();
    if key.is_empty() {
        return None;
    }
    let chars: Vec<char> = key.chars().collect();
    Some(chars[chars.len().saturating_sub(API_KEY_SUFFIX_LEN)..].iter().collect())
}

/// Every `.claude.json` a Claude session started from maiTerm reads its answer from: the user's
/// own, the one under a `CLAUDE_CONFIG_DIR` they exported themselves, and each managed account's
/// root. A root's file is merged from the user's once at creation and then only `mcpServers`
/// follows (`accounts::reconcile_at`), so existing roots have to be written one by one; a new one
/// inherits the rejection from the user's file.
fn claude_json_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        out.push(home.join(".claude.json"));
    }
    if let Some(root) = crate::accounts::user_claude_root() {
        out.push(root.join(".claude.json"));
    }
    if let Some(dir) = crate::accounts::accounts_dir().map(|d| d.join(crate::accounts::Runtime::Claude.slug())) {
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                if e.path().is_dir() {
                    out.push(e.path().join(".claude.json"));
                }
            }
        }
    }
    out.dedup();
    out
}

/// `customApiKeyResponses.<list>` as strings, or an error when it is there but isn't a list of
/// them: a shape we don't know is not something to rewrite.
fn response_list<'a>(
    obj: &'a mut serde_json::Map<String, serde_json::Value>,
    list: &str,
) -> Result<&'a mut Vec<serde_json::Value>, String> {
    let responses = obj
        .entry("customApiKeyResponses")
        .or_insert_with(|| serde_json::json!({ "approved": [], "rejected": [] }));
    let responses = responses.as_object_mut().ok_or("customApiKeyResponses is not an object")?;
    responses
        .entry(list)
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| format!("customApiKeyResponses.{list} is not a list"))
}

/// Add `suffix` to `rejected` unless the user already answered for this key either way. True
/// when it was added.
fn reject_suffix_in(obj: &mut serde_json::Map<String, serde_json::Value>, suffix: &str) -> Result<bool, String> {
    let has = |v: &Vec<serde_json::Value>| v.iter().any(|x| x.as_str() == Some(suffix));
    if obj
        .get("customApiKeyResponses")
        .and_then(|r| r.get("approved"))
        .and_then(|a| a.as_array())
        .is_some_and(has)
    {
        return Ok(false);
    }
    let rejected = response_list(obj, "rejected")?;
    if has(rejected) {
        return Ok(false);
    }
    rejected.push(serde_json::Value::String(suffix.to_string()));
    Ok(true)
}

/// Remove `suffix` from `rejected`. True when it was there.
fn unreject_suffix_in(obj: &mut serde_json::Map<String, serde_json::Value>, suffix: &str) -> bool {
    let Some(rejected) = obj
        .get_mut("customApiKeyResponses")
        .and_then(|r| r.get_mut("rejected"))
        .and_then(|a| a.as_array_mut())
    else {
        return false;
    };
    let before = rejected.len();
    rejected.retain(|x| x.as_str() != Some(suffix));
    rejected.len() != before
}

/// The key suffixes Claude would see: the one in maiTerm's own environment (a Windows user
/// variable, `launchctl setenv`, or a dev build started from a terminal) and the one the user's
/// login shell exports, which is where every tab's `claude` gets it and which a Dock-launched
/// maiTerm never sees.
///
/// Err when the shell couldn't be read: that is not "no key", and switching off must not pass
/// for done over an entry it never saw.
fn current_api_key_suffixes() -> Result<Vec<String>, Vec<String>> {
    let shell = login_shell_api_key_tail();
    let read = shell.is_some();
    let mut out: Vec<String> = Vec::new();
    for raw in [std::env::var("ANTHROPIC_API_KEY").ok(), shell].into_iter().flatten() {
        if let Some(s) = api_key_suffix(&raw) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    if read { Ok(out) } else { Err(out) }
}

const PROBE_START: &str = "__MAITERM_APIKEY_START__";
const PROBE_END: &str = "__MAITERM_APIKEY_END__";
/// Remote only: between the key and `CLAUDE_CONFIG_DIR` (`PY_REMOTE_API_KEY`).
const PROBE_SEP: &str = "__MAITERM_APIKEY_SEP__";

/// The tail of `ANTHROPIC_API_KEY` as an interactive login shell (the shell a tab runs) exports
/// it. Only its last 64 bytes cross into maiTerm (`tail -c`), enough for the 20 Claude Code keys
/// by after a trim. `printenv` and `;`-lists read the same in sh, bash, zsh and fish. The markers
/// fence the answer off from whatever the rc files print, and the answer is taken as soon as the
/// end marker arrives, so an rc file that leaves a background job holding stdout can't stall it;
/// the deadline only turns a shell that never gets there into "no key found".
#[cfg(unix)]
fn login_shell_api_key_tail() -> Option<String> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let script = format!(
        "echo; echo {PROBE_START}; printenv ANTHROPIC_API_KEY | tail -c 64; echo; echo {PROBE_END}"
    );
    let mut cmd = Command::new(&shell);
    cmd.args(["-l", "-i", "-c", &script])
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A session of its own, so no controlling terminal. An interactive zsh opens /dev/tty and
    // makes its own process group that terminal's foreground; killed below before it hands it
    // back, it leaves the terminal pointing at a dead group. A Dock-launched maiTerm has no
    // terminal, but a dev build started from one (the stack's tauri:dev tab) does, and that
    // stale foreground made every later stop of the service refuse ("cannot tell which job
    // holds the terminal"), since the stop guard matches the recorded job against it.
    // SAFETY: setsid is async-signal-safe and touches nothing in the parent.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| log::warn!("Deshittify: could not start {shell} to read ANTHROPIC_API_KEY: {e}"))
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut inside = false;
        let mut got = String::new();
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if line.trim() == PROBE_START {
                inside = true;
                got.clear();
            } else if line.trim() == PROBE_END && inside {
                let _ = tx.send(got);
                return;
            } else if inside {
                got.push_str(&line);
            }
        }
    });
    let answer = rx.recv_timeout(std::time::Duration::from_secs(20));
    let _ = child.kill();
    let _ = child.wait();
    match answer {
        Ok(tail) => Some(tail),
        Err(_) => {
            log::warn!("Deshittify: {shell} did not answer for ANTHROPIC_API_KEY");
            None
        }
    }
}

/// No login shell to ask: what the process environment holds is the whole answer.
#[cfg(not(unix))]
fn login_shell_api_key_tail() -> Option<String> {
    Some(String::new())
}

/// Serializes the switch with the launch sync: without it, a switch-off that lands while the
/// sync is reading the shell is followed by the sync's writes, which nothing then takes back.
static API_KEY_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn reject_api_key_applied() -> bool {
    api_key_marker_path().is_some_and(|p| p.exists())
}

/// Switch the rule on (the marker; `sync_api_key_rejection` then does the work, which needs a
/// shell and so is kept off the startup path) or off (the current key's suffix taken out of every
/// `rejected` list). A file that can't be edited leaves the rule on and says so, rather than
/// reading as off over an entry that stayed.
fn set_reject_api_key(enabled: bool) -> Result<(), String> {
    let marker = api_key_marker_path().ok_or("Could not determine home directory")?;
    if enabled {
        let _guard = API_KEY_LOCK.lock();
        if !marker.exists() {
            if let Some(dir) = marker.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
            }
            fs::write(&marker, "").map_err(|e| format!("Cannot write {}: {e}", marker.display()))?;
        }
        return Ok(());
    }
    // Read outside the lock: it can take seconds.
    let suffixes = current_api_key_suffixes().map_err(|_| {
        "Couldn't read ANTHROPIC_API_KEY from your login shell, so maiTerm can't tell which key to take back out. The rule is still on; try again.".to_string()
    })?;
    let _guard = API_KEY_LOCK.lock();
    let mut errors: Vec<String> = Vec::new();
    for path in claude_json_paths() {
        let res = crate::util::json_file::edit_json_object(&path, false, |doc| {
            let obj = doc.as_object_mut().ok_or("not a JSON object")?;
            Ok(suffixes.iter().fold(false, |changed, s| unreject_suffix_in(obj, s) | changed))
        });
        if let Err(e) = res {
            errors.push(format!("Could not take the API key out of {}: {e}", path.display()));
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    match fs::remove_file(&marker) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Cannot remove {}: {e}", marker.display())),
        _ => Ok(()),
    }
}

/// While the rule is on: reject the key the shell exports now in every `.claude.json`. A file that
/// fails is logged and the rest still go; the next launch retries.
pub fn sync_api_key_rejection() {
    let Some(marker) = api_key_marker_path() else { return };
    if !marker.exists() {
        return;
    }
    // The shell is read outside the lock: it can take seconds, and the switch must not wait on it.
    // A shell that didn't answer still leaves the process's own key to reject.
    let suffixes = current_api_key_suffixes().unwrap_or_else(|partial| partial);
    if suffixes.is_empty() {
        return;
    }
    let _guard = API_KEY_LOCK.lock();
    // Switched off while the shell was being read: nothing to do.
    if !marker.exists() {
        return;
    }
    for path in claude_json_paths() {
        for suffix in &suffixes {
            let res = crate::util::json_file::edit_json_object(&path, false, |doc| {
                let obj = doc.as_object_mut().ok_or("not a JSON object")?;
                reject_suffix_in(obj, suffix)
            });
            match res {
                Ok(true) => log::info!("Deshittify: Claude Code won't offer the shell's API key ({})", path.display()),
                Ok(false) => {}
                Err(e) => log::warn!("Deshittify: could not reject the API key in {}: {e}", path.display()),
            }
        }
    }
}

// ─── Auto-memory writes ────────────────────────────────────────────────────

/// Where the hook lives, relative to `$HOME` — the same on every host, so the
/// settings entry can name it through `$HOME` and stay identical everywhere.
const MEMORY_HOOK_REL: &str = ".maiterm/claude-hooks/approve-memory-writes";
/// Identifies our entry in `hooks.PermissionRequest`, however its path is spelled.
const MEMORY_HOOK_TAG: &str = "/.maiterm/claude-hooks/approve-memory-writes";
/// Claude Code runs hook commands through a shell, so `$HOME` expands there.
const MEMORY_HOOK_COMMAND: &str = "\"$HOME\"/.maiterm/claude-hooks/approve-memory-writes";
const MEMORY_HOOK_MATCHER: &str = "Write|Edit|Bash";

fn memory_hook_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(MEMORY_HOOK_REL))
}

/// Claude Code allows writes into its memory directory by itself, but compares the
/// symlink-RESOLVED path of the write against a memory directory it did not resolve
/// (2.1.287). Wherever part of the config directory is a link — every maiTerm
/// managed account, whose `projects` points at `~/.claude/projects`, or a dotfiles
/// checkout — the two never match, so each memory write falls through to the
/// sensitive-file check: a prompt, and a flat denial in auto mode. That check sits
/// ahead of permission rules and PreToolUse hooks (both tested; neither gets past
/// it). A PermissionRequest hook does, because it answers the prompt itself.
///
/// The path is judged as written and as resolved. As written, any root whose
/// `projects` is the same folder as ours counts, not only this tab's own: after the
/// human switches accounts, every resumed agent goes on naming its memory by the
/// account its conversation started in. That adds spellings, never a writable file —
/// the resolved path must still be in our own memory.
///
/// Pure sh so it runs on any bridged host. JSON is parsed with a real parser only —
/// `content` is agent-written, and a regex over the raw input could be steered into
/// reading a forged `file_path` out of it. No parser, no answer.
fn memory_hook_script() -> String {
    format!(
        r#"#!/bin/sh
# maiTerm Deshittification: let Claude Code write its own auto-memory without asking.
# {MANAGED_MARKER}, do not edit; maiTerm rewrites this file.
#
# Claude Code approves writes into its memory directory itself, but checks the
# symlink-resolved path of the write against a memory directory it did not
# resolve. Where any part of the config directory is a link, the two never match
# and every memory write turns into a permission prompt (auto mode denies it).
#
# This is a PermissionRequest hook: it runs only when a prompt is about to be
# shown. It answers "allow" for a Markdown file inside a memory directory, judged
# on the path as written AND on where it really leads, and refuses a Bash write
# there, or a sed on a saved tool output (see below). Anything else gets no
# answer, and the prompt appears exactly as before.
input=$(cat)

field() {{
  if [ "$(uname -s)" = Darwin ]; then
    # Not python3: on a Mac without the developer tools it is a stub that opens
    # an install dialog.
    printf '%s' "$input" | plutil -extract "$1" raw -o - - 2>/dev/null
  elif command -v python3 >/dev/null 2>&1; then
    printf '%s' "$input" | python3 -c '
import json,sys
v=json.load(sys.stdin)
for k in sys.argv[1].split("."):
    if isinstance(v,dict):
        v=v.get(k)
    elif isinstance(v,list) and k.isdigit() and int(k)<len(v):
        v=v[int(k)]
    else:
        v=None
sys.stdout.write((v if isinstance(v,str) else "")+"\n")' "$1" 2>/dev/null
  elif command -v jq >/dev/null 2>&1; then
    printf '%s' "$input" | jq -r --arg k "$1" 'getpath($k|split(".")|map(tonumber? // .)) | strings' 2>/dev/null
  fi
}}

# in_memory_dir PATH ROOT...: PATH is ROOT/projects/<key>/memory/<...>.md for one
# of the ROOTs, with no empty, ".", ".." or hidden segment below projects/.
in_memory_dir() {{
  p=$1
  shift
  for r in "$@"; do
    [ -n "$r" ] || continue
    rest=${{p#"${{r%/}}"/projects/}}
    [ "$rest" != "$p" ] || continue
    case "/$rest" in */.*|*//*) continue ;; esac
    key=${{rest%%/*}}
    file=${{rest#"$key"/memory/}}
    [ -n "$key" ] && [ -n "$file" ] && [ "$file" != "$rest" ] || continue
    case "$file" in *.md) return 0 ;; esac
  done
  return 1
}}

realroot() {{
  [ -n "$1" ] && [ -d "$1" ] && (cd -P "$1" 2>/dev/null && pwd -P)
}}

cfg=${{CLAUDE_CONFIG_DIR:-}}

# shared_root PATH: the ROOT that PATH (ROOT/projects/<key>/memory/...) is written
# through, when ROOT/projects is the very folder our own projects/ is. Every maiTerm
# account links its projects/ to ~/.claude/projects, and an agent resumed under
# another account keeps writing by the old account's path, which its conversation
# remembers. Where the file really is gets checked separately, as for any path.
shared_root() {{
  a=${{1%/projects/*/memory/*}}
  [ "$a" != "$1" ] || return 0
  t=$(cd -P "$a/projects" 2>/dev/null && pwd -P) || return 0
  for r in "$cfg" "$HOME/.claude"; do
    [ -n "$r" ] || continue
    [ "$t" = "$(cd -P "$r/projects" 2>/dev/null && pwd -P)" ] && printf '%s\n' "$a" && return 0
  done
}}

# A Bash write into a memory directory (cat > memory/x.md) raises the same prompt.
# A shell command can't be judged safe from its text, so it is never approved; it
# is REFUSED at once, telling the agent to use Write or Edit, which are approved
# below. Without this it waits for a human, for hours if nobody is looking — a
# checkpoint before compaction stalled on one until its cache was at risk.
# Two signs say a prompt is about memory: the directory Claude Code asks to add,
# and a memory directory named in the command itself. Claude Code suggests the
# directory only when it can read the path, so a path held in a shell variable
# (M=".../memory"; cat >> "$M/x.md") shows up only in the text.
# Every such prompt is refused, deletes and moves included, and nothing tries to
# tell a write from a delete or a mention: shell text can't be sorted that way
# reliably (two review rounds of attempts each failed both ways), and the costs
# are lopsided — a wrong refusal costs the agent one turn, a miss stalls it until
# a human looks. A delete or rename the agent really needs goes to its human to
# run, by the refusal's own words. A command that only mentions a memory path (a
# commit message) is refused too, and told to leave the path out.
if [ "$(field tool_name)" = Bash ]; then
  command -v grep >/dev/null 2>&1 || exit 0
  cmd=$(field tool_input.command)
  deny() {{
    printf '{{"hookSpecificOutput":{{"hookEventName":"PermissionRequest","decision":{{"behavior":"deny","message":"%s"}}}}}}\n' "$1"
    exit 0
  }}
  refuse() {{
    deny 'This command names Claude Code'"'"'s memory folder, and a Bash command there waits for a human. Change memory files with the Write or Edit tool (Read to look at one): those are approved automatically. To delete or rename a memory file, ask your human to run the command. If this command does not touch memory, run it without naming the memory folder.'
  }}
  # The command with its quotes, backslashes and braces taken out, so a root reads
  # the same however the shell is told it: "$HOME"/.claude, ${{HOME}}, a
  # ${{CLAUDE_CONFIG_DIR:-...}} default, Application\ Support.
  flat=$(printf '%s\n' "$cmd" | tr -d '"\\{{}}' | tr -d "'")
  # names_dir ROOT DIR: the command names ROOT/projects/DIR (a pattern), however ROOT
  # is spelled — as is, through $CLAUDE_CONFIG_DIR, or from $HOME as ~ or $HOME —
  # followed by anything but more of a name (a ; or ) after an unquoted path counts).
  names_dir() {{
    [ -n "$1" ] || return 1
    want=$2
    set -- "$1"
    case "$1" in "$HOME"/*) set -- "$@" "~${{1#"$HOME"}}" "\$HOME${{1#"$HOME"}}" ;; esac
    [ "$1" = "$cfg" ] && set -- "$@" "\$CLAUDE_CONFIG_DIR"
    for s in "$@"; do
      printf '%s\n' "$flat" | grep -F -- "$s/projects/" \
        | grep -Eq "/projects/$want([^[:alnum:]_.-]|\$)" && return 0
    done
    return 1
  }}
  for r in "$cfg" "$HOME/.claude" "$(realroot "$cfg")" "$(realroot "$HOME/.claude")"; do
    names_dir "$r" '[^/[:space:]]+/memory' && refuse
  done
  # Or through another maiTerm account's folder (see shared_root).
  names_account_dir() {{
    printf '%s\n' "$flat" | grep -Eq "/accounts/claude/[^/[:space:]]+/projects/$1([^[:alnum:]_.-]|\$)"
  }}
  names_account_dir '[^/[:space:]]+/memory' && refuse
  for i in 0 1 2 3; do
    for j in 0 1 2 3; do
      d=$(field "permission_suggestions.$i.directories.$j")
      [ -n "$d" ] || break
      in_memory_dir "${{d%/}}/x.md" "$cfg" "$HOME/.claude" "$(shared_root "${{d%/}}/x.md")" && refuse
    done
  done
  # Claude Code saves a long tool output under projects/<key>/<session>/tool-results/
  # and the agent reads it back in pieces. It knows sed -n 40,50p only reads, but
  # takes most other sed scripts (sed -n '40,$p', sed -n '/x/,$p') for an edit, and
  # through the same symlink that edit is a prompt, in auto mode too (2.1.355).
  # Background agents waited two hours on it. Refused for the reasons above, and only
  # where sed is used: any other command that asks about these files asks its human.
  if printf '%s\n' "$flat" | grep -Eq '(^|[^[:alnum:]_.-])sed([[:space:]]|$)'; then
    refuse_sed() {{
      deny 'This command uses sed on a saved tool output, which Claude Code can take for an edit, and it would wait for a human. Read the file without sed: use the Read tool with offset and limit, or tail -n +N, head or grep. If you need sed to change the text, first copy the part you need to a scratch file in a separate command. Run any other part of this command separately.'
    }}
    for r in "$cfg" "$HOME/.claude" "$(realroot "$cfg")" "$(realroot "$HOME/.claude")"; do
      names_dir "$r" '[^/[:space:]]+/[^/[:space:]]+/tool-results' && refuse_sed
    done
    names_account_dir '[^/[:space:]]+/[^/[:space:]]+/tool-results' && refuse_sed
  fi
  exit 0
fi

case "$(field tool_name)" in Write|Edit) ;; *) exit 0 ;; esac
# Exactly: every parser ends its value with one newline, and $(...) would strip
# more than that, approving "a.md<newline>" as though it were "a.md".
nl='
'
path=$(field tool_input.file_path; echo .)
path=${{path%.}}
path=${{path%"$nl"}}
case "$path" in *"$nl"*) exit 0 ;; esac
case "$path" in /*) ;; *) exit 0 ;; esac
# cd -P takes "link/.." physically where Claude Code drops it as text, so with a dot
# segment the file checked here might not be the file written.
case "$path/" in */../*|*/./*) exit 0 ;; esac
shared=$(shared_root "$path")
in_memory_dir "$path" "$cfg" "$HOME/.claude" "$shared" || exit 0

# Where it really leads. The deepest directory that exists is resolved; what is
# below it does not exist yet, so it cannot be a link.
[ -L "$path" ] && exit 0
dir=${{path%/*}}
probe=$dir
while [ ! -d "$probe" ]; do
  probe=${{probe%/*}}
  [ -n "$probe" ] || exit 0
done
real=$(cd -P "$probe" 2>/dev/null && pwd -P) || exit 0
real=${{real%/}}${{dir#"$probe"}}/${{path##*/}}

# The memory directory itself may be a link: some keep a project's memory in its
# repo (memory -> <repo>/.claude/memory). Approved only when the project directory
# above the link is where it should be, the link leads (fully resolved) to a real
# <dir>/.claude/memory — never a repo root, whose CLAUDE.md is Markdown too, nor
# wherever a repo's own committed .claude/memory link points — and nothing below
# it is a link.
linked_memory() {{
  for r in "$cfg" "$HOME/.claude" "$shared"; do
    [ -n "$r" ] || continue
    rest=${{path#"${{r%/}}"/projects/}}
    [ "$rest" != "$path" ] || continue
    mem=${{r%/}}/projects/${{rest%%/*}}/memory
    [ -L "$mem" ] && [ -d "$mem" ] || continue
    proj=$(cd -P "${{mem%/memory}}" 2>/dev/null && pwd -P) || continue
    in_memory_dir "$proj/memory/x.md" "$(realroot "$cfg")" "$(realroot "$HOME/.claude")" || continue
    target=$(cd -P "$mem" 2>/dev/null && pwd -P) || continue
    case "$target" in */.claude/memory) ;; *) continue ;; esac
    [ "$real" = "$target${{path#"$mem"}}" ] && return 0
  done
  return 1
}}
in_memory_dir "$real" "$(realroot "$cfg")" "$(realroot "$HOME/.claude")" || linked_memory || exit 0

printf '%s\n' '{{"hookSpecificOutput":{{"hookEventName":"PermissionRequest","decision":{{"behavior":"allow"}}}}}}'
"#
    )
}

fn is_memory_hook(hook: &serde_json::Value) -> bool {
    hook.get("command")
        .and_then(|c| c.as_str())
        .is_some_and(|c| c.contains(MEMORY_HOOK_TAG))
}

fn memory_hook_registered(settings: &serde_json::Value) -> bool {
    settings
        .get("hooks")
        .and_then(|h| h.get("PermissionRequest"))
        .and_then(|a| a.as_array())
        .is_some_and(|groups| {
            groups.iter().any(|g| {
                g.get("hooks")
                    .and_then(|h| h.as_array())
                    .is_some_and(|hs| hs.iter().any(is_memory_hook))
            })
        })
}

fn memory_hook_is_current(path: &std::path::Path) -> bool {
    fs::read_to_string(path).is_ok_and(|body| body == memory_hook_script())
}

fn install_memory_hook(path: &PathBuf) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    }
    write_hook_file(path, &memory_hook_script())
}

/// The entry exactly as this build writes it. An older build registered a narrower
/// matcher (`Write|Edit`, before Bash writes were redirected), and a hook that is
/// never called for a tool can't answer for it — so "registered" isn't "current".
fn memory_hook_entry_is_current(settings: &serde_json::Value) -> bool {
    settings
        .get("hooks")
        .and_then(|h| h.get("PermissionRequest"))
        .and_then(|a| a.as_array())
        .is_some_and(|groups| {
            groups.iter().any(|g| {
                g.get("matcher").and_then(|m| m.as_str()) == Some(MEMORY_HOOK_MATCHER)
                    && g.get("hooks")
                        .and_then(|h| h.as_array())
                        .is_some_and(|hs| hs.len() == 1 && hs.iter().any(is_memory_hook))
            })
        })
}

/// Put our entry into `hooks.PermissionRequest` as this build writes it (replacing
/// any older one), or take it out. Removing touches only hooks carrying our tag,
/// and drops a group or the event only when that left it empty — the event is
/// shared with maiTerm's own HTTP hook.
fn edit_memory_hook_entry(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    enabled: bool,
) -> Result<(), String> {
    remove_memory_hook_entry(obj);
    if enabled {
        let hooks = obj.entry("hooks").or_insert_with(|| serde_json::json!({}));
        let hooks = hooks
            .as_object_mut()
            .ok_or("\"hooks\" in ~/.claude/settings.json is not an object")?;
        let groups = hooks
            .entry("PermissionRequest")
            .or_insert_with(|| serde_json::json!([]));
        let groups = groups
            .as_array_mut()
            .ok_or("\"hooks.PermissionRequest\" in ~/.claude/settings.json is not a list")?;
        groups.push(serde_json::json!({
            "matcher": MEMORY_HOOK_MATCHER,
            "hooks": [{ "type": "command", "command": MEMORY_HOOK_COMMAND }],
        }));
    }
    Ok(())
}

fn remove_memory_hook_entry(obj: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(hooks) = obj.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
        return;
    };
    if let Some(groups) = hooks.get_mut("PermissionRequest").and_then(|a| a.as_array_mut()) {
        groups.retain_mut(|g| {
            let Some(hs) = g.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
                return true;
            };
            let before = hs.len();
            hs.retain(|h| !is_memory_hook(h));
            !(hs.is_empty() && before > 0)
        });
        if groups.is_empty() {
            hooks.remove("PermissionRequest");
        }
    }
    if hooks.is_empty() {
        obj.remove("hooks");
    }
}

fn memory_writes_status(settings: &serde_json::Value, settings_err: &Option<String>) -> DeshittifyRuleStatus {
    let status = |applied: bool, blocked: bool, detail: Option<String>| DeshittifyRuleStatus {
        id: RULE_MEMORY_WRITES.into(),
        applied,
        blocked,
        detail,
    };
    if cfg!(windows) {
        return status(false, true, Some("Not available on Windows yet.".into()));
    }
    if settings_err.is_some() {
        return status(false, true, settings_err.clone());
    }
    let Some(path) = memory_hook_path() else {
        return status(false, true, Some("Could not determine home directory.".into()));
    };
    if !memory_hook_registered(settings) {
        return status(false, false, None);
    }
    if !memory_hook_is_current(&path) || !memory_hook_entry_is_current(settings) {
        match refresh_memory_writes(&path) {
            Ok(true) => log::info!("Deshittify: refreshed the memory-write hook"),
            Ok(false) => {}
            Err(e) => log::warn!("Deshittify: could not refresh the memory-write hook: {e}"),
        }
    }
    let current = memory_hook_is_current(&path);
    status(
        current,
        false,
        (!current).then(|| {
            format!("settings.json names the hook but ~/{MEMORY_HOOK_REL} is missing or out of date — toggle this on to rewrite it.")
        }),
    )
}

/// Bring an installed rule's stale script or entry up to date, as the githooks do,
/// or a fix would never reach the people who have the rule on.
///
/// Status reads call this from any thread, while a switch-off may be running on
/// another, which writes settings and THEN deletes the script. So a MISSING script
/// is never reinstalled here (it is what a switch-off in progress looks like; the
/// row reads as off and the toggle reinstalls it), and settings are re-read right
/// before acting rather than trusted from the caller's earlier read.
fn refresh_memory_writes(path: &PathBuf) -> Result<bool, String> {
    let settings = read_claude_settings()?;
    if !memory_hook_registered(&settings) || !path.exists() {
        return Ok(false);
    }
    let mut changed = false;
    if !memory_hook_is_current(path) {
        install_memory_hook(path)?;
        changed = true;
    }
    if !memory_hook_entry_is_current(&settings) {
        edit_claude_settings(|obj| edit_memory_hook_entry(obj, true))?;
        changed = true;
    }
    Ok(changed)
}

fn set_memory_writes(enabled: bool) -> Result<(), String> {
    let path = memory_hook_path().ok_or("Could not determine home directory")?;
    let current = memory_hook_entry_is_current(&read_claude_settings()?);
    if enabled {
        // Script first: settings must never name a hook that isn't there.
        install_memory_hook(&path)?;
        if !current {
            edit_claude_settings(|obj| edit_memory_hook_entry(obj, true))?;
        }
    } else {
        edit_claude_settings(|obj| edit_memory_hook_entry(obj, false))?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot remove {}: {e}", path.display())),
        }
        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir(dir); // only succeeds when empty
        }
    }
    Ok(())
}

// ─── Global commit-msg hook ────────────────────────────────────────────────

/// maiTerm's managed hooks directory. Deliberately NOT dev/prod-suffixed: this is
/// one global git setting, and a dev build and a prod build pointing at different
/// directories would fight over `core.hooksPath`.
fn managed_hooks_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".maiterm").join("githooks"))
}

/// Resolve the repo's real hooks directory without consulting `core.hooksPath`
/// (which points back at us). `--git-common-dir` keeps linked worktrees working.
const RESOLVE_OWN_HOOK: &str = r#"common="$(git rev-parse --git-common-dir 2>/dev/null)" || exit 0
case "$common" in /*) ;; *) common="$(pwd)/$common" ;; esac
own="$common/hooks/$(basename "$0")""#;

/// Bumped whenever a generated script changes, so an already-installed directory
/// can be recognised as stale and rewritten. Without it, every future fix to
/// these scripts would land only for users who DON'T have the rule switched on.
const MANAGED_HOOKS_VERSION: u32 = 3;

/// Marks a file in the managed directory as ours to rewrite or remove.
const MANAGED_MARKER: &str = "maiterm-managed-hook";

fn version_stamp() -> String {
    format!("# {MANAGED_MARKER} v{MANAGED_HOOKS_VERSION} — do not edit; maiTerm rewrites this file.")
}

fn commit_msg_script() -> String {
    let stamp = version_stamp();
    format!(
        r#"#!/bin/sh
# maiTerm Deshittification — strip agent co-authorship trailers from commit messages.
{stamp}
msg="$1"
[ -f "$msg" ] || exit 0

# Two independent matches, both deliberately narrow. This rewrites the message
# before git records it, so a false positive deletes a person's credit with no
# copy left anywhere and no error.
#  1. The address. Every trailer Claude Code actually emits carries one
#     @anthropic.com, whatever the display name says.
#  2. A product name, REQUIRED — not optional. This exists only to backstop a
#     future trailer that stops using an @anthropic.com address, and "Claude" on
#     its own is an ordinary given name: git builds the trailer from user.name,
#     and a first-name-only user.name is the commonest setup there is.
# The third match leads with [^A-Za-z]* rather than naming the robot emoji, so
# this whole script stays ASCII and survives whatever locale a remote shell has.
cleaned="$(grep -v -i -E '^Co-authored-by:.*@anthropic\.com' "$msg" \
  | grep -v -i -E '^Co-authored-by:[[:space:]]*(Claude|Anthropic)[[:space:]]+(Code|Opus|Sonnet|Haiku|Fable)([[:space:]]|<|$)' \
  | grep -v -i -E '^[^A-Za-z]*Generated with \[?Claude Code')"
printf '%s\n' "$cleaned" > "$msg"

# core.hooksPath makes git skip the repository's own hooks — run it ourselves.
{RESOLVE_OWN_HOOK}
[ -x "$own" ] && exec "$own" "$@"
exit 0
"#
    )
}

fn passthrough_script() -> String {
    let stamp = version_stamp();
    format!(
        r#"#!/bin/sh
# maiTerm passthrough. core.hooksPath points git at maiTerm's managed hooks, which
# would otherwise silently disable this repository's own hook of the same name.
{stamp}
{RESOLVE_OWN_HOOK}
[ -x "$own" ] && exec "$own" "$@"
exit 0
"#
    )
}

/// Every hook that gets a passthrough shim.
///
/// `core.hooksPath` is global and applies to receive-pack too, so the server-side
/// hooks are here as well: without shims, pushing to any local bare/deploy repo
/// silently skips its `pre-receive`/`update` gate and the push is accepted.
///
/// A shim is only safe for hooks whose ABSENCE is a no-op, because ours exits 0
/// when the repo has none. Deliberately excluded, all three for that reason:
/// - `push-to-checkout` — git runs its built-in push-to-deploy checkout only when
///   the hook does NOT exist, so a shim leaves the worktree stale after a push.
/// - `proc-receive` — git speaks a version handshake to it; exiting 0 is not a
///   valid no-op.
/// - `fsmonitor-watchman` — has semantics a shim can't fake.
/// `reference-transaction` is excluded on cost: it fires per ref update and the
/// shell spawn is measurable on large fetches. A repo using one loses it while
/// this rule is on.
const PASSTHROUGH_HOOKS: &[&str] = &[
    // Client-side
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "post-rewrite",
    "pre-auto-gc",
    "sendemail-validate",
    "post-index-change",
    // Server-side (a local push to a bare or deploy repo runs these)
    "pre-receive",
    "update",
    "post-receive",
    "post-update",
    // git-p4, which dispatches through `git hook run --ignore-missing` and so
    // honours core.hooksPath too. Absence exits 0 there, so a shim is equivalent —
    // without one, `git p4 submit` reads a skipped p4-pre-submit gate as a pass.
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
];

fn write_hook_file(path: &PathBuf, body: &str) -> Result<(), String> {
    fs::write(path, body).map_err(|e| format!("Cannot write {}: {}", path.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Cannot chmod {}: {}", path.display(), e))?;
    }
    Ok(())
}

/// Write the current hook set into `dir`, clearing out any of OUR files that the
/// current set no longer includes. Files we didn't write (no marker) are left
/// alone; a stale shim of ours is removed, which is how a hook that turns out to
/// be unsafe to shim — `push-to-checkout` was one — gets withdrawn from a machine
/// that already has it.
fn install_managed_hooks(dir: &PathBuf) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;

    let keep: Vec<&str> = std::iter::once("commit-msg")
        .chain(PASSTHROUGH_HOOKS.iter().copied())
        .collect();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if keep.contains(&name.as_str()) {
                continue;
            }
            let ours = fs::read_to_string(entry.path())
                .map(|c| c.contains(MANAGED_MARKER))
                .unwrap_or(false);
            if ours {
                let _ = fs::remove_file(entry.path());
                log::info!("Deshittify: removed stale managed hook {name}");
            }
        }
    }

    write_hook_file(&dir.join("commit-msg"), &commit_msg_script())?;
    let passthrough = passthrough_script();
    for name in PASSTHROUGH_HOOKS {
        write_hook_file(&dir.join(name), &passthrough)?;
    }
    Ok(())
}

/// True when the installed set matches what this build would write. Compares the
/// version stamp rather than existence alone: a directory installed by an older
/// build is present but wrong, and nothing else in the app would ever notice.
fn managed_hooks_are_current(dir: &PathBuf) -> bool {
    let stamp = version_stamp();
    match fs::read_to_string(dir.join("commit-msg")) {
        Ok(body) if body.contains(&stamp) => {}
        _ => return false,
    }
    PASSTHROUGH_HOOKS.iter().all(|n| dir.join(n).exists())
}

/// `git config --global --get core.hooksPath`, or None when unset.
fn global_hooks_path() -> Option<String> {
    let out = Command::new(crate::util::proc::program("git"))
        .args(["config", "--global", "--get", "core.hooksPath"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

/// Compare a configured hooksPath against ours, tolerating `~` and trailing slashes.
fn hooks_path_is_ours(configured: &str, ours: &PathBuf) -> bool {
    let expanded = if let Some(rest) = configured.strip_prefix("~/") {
        dirs::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(configured))
    } else {
        PathBuf::from(configured)
    };
    expanded.components().eq(ours.components())
}

fn commit_hook_status() -> DeshittifyRuleStatus {
    let Some(ours) = managed_hooks_dir() else {
        return DeshittifyRuleStatus {
            id: RULE_COMMIT_HOOK.into(),
            applied: false,
            blocked: true,
            detail: Some("Could not determine home directory.".into()),
        };
    };

    let hook_file = ours.join("commit-msg");
    match global_hooks_path() {
        Some(configured) if hooks_path_is_ours(&configured, &ours) => {
            // core.hooksPath names this directory, so it is unambiguously ours to
            // maintain — self-heal it rather than reporting a stale install as
            // applied. Nothing else re-applies an enabled rule, so without this a
            // fix to the hook scripts never reaches the users who have them on.
            if hook_file.exists() && !managed_hooks_are_current(&ours) {
                match install_managed_hooks(&ours) {
                    Ok(()) => log::info!(
                        "Deshittify: refreshed managed hooks to v{MANAGED_HOOKS_VERSION}"
                    ),
                    Err(e) => log::warn!("Deshittify: could not refresh managed hooks: {e}"),
                }
            }
            let present = hook_file.exists();
            DeshittifyRuleStatus {
                id: RULE_COMMIT_HOOK.into(),
                applied: present,
                blocked: false,
                detail: (!present).then(|| {
                    "core.hooksPath points at maiTerm but the hook file is missing — toggle this on to rewrite it.".to_string()
                }),
            }
        }
        Some(other) => DeshittifyRuleStatus {
            id: RULE_COMMIT_HOOK.into(),
            applied: false,
            blocked: true,
            detail: Some(format!(
                "Your global core.hooksPath is already set to {other} — maiTerm won't overwrite it. Clear it with `git config --global --unset core.hooksPath`, or install the hook into that directory yourself."
            )),
        },
        None => DeshittifyRuleStatus {
            id: RULE_COMMIT_HOOK.into(),
            applied: false,
            blocked: false,
            detail: None,
        },
    }
}

fn set_commit_hook(enabled: bool) -> Result<(), String> {
    let ours = managed_hooks_dir().ok_or("Could not determine home directory")?;
    let ours_str = ours.to_string_lossy().to_string();

    if enabled {
        if let Some(configured) = global_hooks_path() {
            if !hooks_path_is_ours(&configured, &ours) {
                return Err(format!(
                    "Your global core.hooksPath is already set to {configured}. maiTerm won't overwrite it — clear it first with `git config --global --unset core.hooksPath`."
                ));
            }
        }

        install_managed_hooks(&ours)?;

        let out = Command::new(crate::util::proc::program("git"))
            .args(["config", "--global", "core.hooksPath", &ours_str])
            .output()
            .map_err(|e| format!("Could not run git: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git config failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        log::info!("Deshittify: installed global commit-msg hook at {ours_str}");
    } else {
        // Only unset the config if it is still ours — the user may have repointed it.
        if let Some(configured) = global_hooks_path() {
            if hooks_path_is_ours(&configured, &ours) {
                let out = Command::new(crate::util::proc::program("git"))
                    .args(["config", "--global", "--unset", "core.hooksPath"])
                    .output()
                    .map_err(|e| format!("Could not run git: {e}"))?;
                if !out.status.success() {
                    return Err(format!(
                        "git config failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
        }
        if ours.exists() {
            fs::remove_dir_all(&ours)
                .map_err(|e| format!("Cannot remove {ours_str}: {e}"))?;
        }
        log::info!("Deshittify: removed global commit-msg hook");
    }
    Ok(())
}

// ─── Status / apply ────────────────────────────────────────────────────────

fn build_status() -> DeshittifyStatus {
    // An unreadable settings file blocks every rule backed by it, rather than
    // reading as "nothing applied" and inviting a click that would overwrite it.
    let (settings, settings_err) = match read_claude_settings() {
        Ok(v) => (v, None),
        Err(e) => (serde_json::json!({}), Some(e)),
    };

    let mut rules: Vec<DeshittifyRuleStatus> = ENV_RULES
        .iter()
        .map(|(id, vars)| DeshittifyRuleStatus {
            id: (*id).into(),
            applied: settings_err.is_none() && env_rule_applied(&settings, vars),
            blocked: settings_err.is_some(),
            detail: settings_err.clone(),
        })
        .collect();

    rules.push(DeshittifyRuleStatus {
        id: RULE_CO_AUTHORED.into(),
        applied: settings_err.is_none() && co_authored_applied(&settings),
        blocked: settings_err.is_some(),
        detail: settings_err.clone(),
    });
    rules.push(DeshittifyRuleStatus {
        id: RULE_REMOTE_CONTROL.into(),
        applied: settings_err.is_none() && remote_control_applied(&settings),
        blocked: settings_err.is_some(),
        detail: settings_err.clone(),
    });
    rules.push(DeshittifyRuleStatus {
        id: RULE_CLASSIC_RENDERER.into(),
        applied: settings_err.is_none() && classic_renderer_applied(&settings),
        blocked: settings_err.is_some(),
        detail: settings_err.clone(),
    });
    rules.push(memory_writes_status(&settings, &settings_err));
    rules.push(commit_hook_status());
    // Its own marker, not settings.json, so an unreadable settings file doesn't block it.
    rules.push(DeshittifyRuleStatus {
        id: RULE_REJECT_ENV_API_KEY.into(),
        applied: reject_api_key_applied(),
        blocked: false,
        detail: None,
    });

    // Antigravity (`agy`) rules read `~/.gemini/antigravity-cli/settings.json` independently so
    // an unreadable Claude settings file never blocks Antigravity toggles (or vice versa).
    let (agy_settings, agy_settings_err) = match read_agy_settings() {
        Ok(v) => (v, None),
        Err(e) => (serde_json::json!({}), Some(e)),
    };
    for (id, allow_rule) in AGY_ALLOW_RULES {
        rules.push(DeshittifyRuleStatus {
            id: (*id).into(),
            applied: agy_settings_err.is_none() && agy_allow_applied(&agy_settings, allow_rule),
            blocked: agy_settings_err.is_some(),
            detail: agy_settings_err.clone(),
        });
    }

    DeshittifyStatus { rules }
}

/// Apply or revert one rule. A default-on rule the user has moved either way is
/// settled for good, so the next launch's seed leaves it where they put it.
fn apply_rule(id: &str, enabled: bool) -> Result<(), String> {
    apply_rule_inner(id, enabled)?;
    if DEFAULT_ON_RULES.contains(&id) {
        if let Some(path) = seeded_marker_path() {
            if let Err(e) = mark_seeded(&path, id) {
                log::warn!("Deshittify: could not record {id} as settled: {e}");
            }
        }
    }
    Ok(())
}

fn apply_rule_inner(id: &str, enabled: bool) -> Result<(), String> {
    if let Some((_, vars)) = ENV_RULES.iter().find(|(rid, _)| *rid == id) {
        return set_env_vars(enabled, vars);
    }
    if let Some((_, allow_rule)) = AGY_ALLOW_RULES.iter().find(|(rid, _)| *rid == id) {
        return set_agy_allow_rule(enabled, allow_rule);
    }
    match id {
        RULE_CO_AUTHORED => set_co_authored(enabled),
        RULE_COMMIT_HOOK => set_commit_hook(enabled),
        RULE_REMOTE_CONTROL => set_remote_control(enabled),
        RULE_CLASSIC_RENDERER => set_classic_renderer(enabled),
        RULE_MEMORY_WRITES => set_memory_writes(enabled),
        RULE_REJECT_ENV_API_KEY => set_reject_api_key(enabled),
        other => Err(format!("Unknown deshittification rule: {other}")),
    }
}

// ─── Remote (SSH) parity ───────────────────────────────────────────────────

/// Merges this machine's env/`includeCoAuthoredBy` decisions into a remote
/// `~/.claude/settings.json`. No single quotes (the shell wraps it in them) and
/// pure ASCII (the remote python3 decodes it under whatever locale ssh gives it).
///
/// Rewrites the file only when something actually changed, so a user who has
/// never touched these rules gets reads and nothing else on every bridge connect.
/// Bails out rather than overwriting a file it can't parse — the same rule the
/// local writer follows, and for the same reason.
const PY_REMOTE_SETTINGS: &str = r#"import json,os,sys
d=json.load(sys.stdin)
p=os.path.expanduser("~/.claude/settings.json")
try:
    s=json.load(open(p)) if os.path.exists(p) else {}
except Exception:
    sys.exit(0)
if not isinstance(s,dict):
    sys.exit(0)
before=json.dumps(s,sort_keys=True)
e=s.get("env")
if not isinstance(e,dict):
    e={}
for k,v in d["envSet"].items():
    e[k]=v
for k in d["envUnset"]:
    e.pop(k,None)
if e:
    s["env"]=e
else:
    s.pop("env",None)
if d["coAuthored"]=="set":
    s["includeCoAuthoredBy"]=False
else:
    s.pop("includeCoAuthoredBy",None)
if d["remoteControl"]=="set":
    s["disableRemoteControl"]=True
    s["remoteControlAtStartup"]=False
else:
    if s.get("disableRemoteControl") is True:
        s.pop("disableRemoteControl")
    if s.get("remoteControlAtStartup") is False:
        s.pop("remoteControlAtStartup")
if d["classicRenderer"]=="set":
    if "tui" not in s:
        s["tui"]="default"
elif s.get("tui")=="default":
    s.pop("tui")
def ours(x):
    return isinstance(x,dict) and d["memoryHookTag"] in str(x.get("command",""))
hk=s.get("hooks")
pr=hk.get("PermissionRequest") if isinstance(hk,dict) else None
if d["memoryHook"]=="set":
    if hk is None:
        hk=s["hooks"]={}
    if isinstance(hk,dict) and pr is None:
        pr=hk["PermissionRequest"]=[]
    if isinstance(hk,dict) and isinstance(pr,list):
        want={"matcher":d["memoryHookMatcher"],"hooks":[{"type":"command","command":d["memoryHookCommand"]}]}
        if want not in pr:
            keep=[]
            for g in pr:
                if isinstance(g,dict) and isinstance(g.get("hooks"),list):
                    n=len(g["hooks"])
                    g["hooks"]=[x for x in g["hooks"] if not ours(x)]
                    if n and not g["hooks"]:
                        continue
                keep.append(g)
            keep.append(want)
            hk["PermissionRequest"]=keep
elif isinstance(pr,list):
    keep=[]
    for g in pr:
        if isinstance(g,dict) and isinstance(g.get("hooks"),list):
            n=len(g["hooks"])
            g["hooks"]=[x for x in g["hooks"] if not ours(x)]
            if n and not g["hooks"]:
                continue
        keep.append(g)
    if keep:
        hk["PermissionRequest"]=keep
    else:
        hk.pop("PermissionRequest")
    if not hk:
        s.pop("hooks")
if json.dumps(s,sort_keys=True)!=before:
    open(p,"w").write(json.dumps(s,indent=2))"#;

/// Merges this machine's Antigravity (`agy`) `permissions.allow` deshittify rules into
/// a remote `~/.gemini/antigravity-cli/settings.json`. Preserves symlinks (refuses dangling
/// symlinks), writes atomically only when changed, and never creates the file if all rules
/// are off. Pure ASCII, no single quotes.
const PY_REMOTE_AGY_SETTINGS: &str = r#"import json,os,sys,tempfile
d=json.load(sys.stdin)
p=os.path.expanduser("~/.gemini/antigravity-cli/settings.json")
if os.path.islink(p):
    if not os.path.exists(p):
        sys.exit(0)
    p=os.path.realpath(p)
existed=os.path.exists(p)
orig_mode=None
if not existed:
    if not d["allowSet"]:
        sys.exit(0)
    s={}
else:
    try:
        orig_mode=os.stat(p).st_mode&0o7777
        raw=open(p).read()
        s=json.loads(raw) if raw.strip() else {}
    except Exception:
        sys.exit(0)
    if not isinstance(s,dict):
        sys.exit(0)
perms=s.get("permissions")
if perms is None:
    if not d["allowSet"]:
        sys.exit(0)
    perms={}
if not isinstance(perms,dict):
    sys.exit(0)
allow=perms.get("allow")
if allow is None:
    if not d["allowSet"]:
        sys.exit(0)
    allow=[]
if not isinstance(allow,list):
    sys.exit(0)
changed=False
for r in d["allowSet"]:
    if not any(isinstance(x,str) and x==r for x in allow):
        allow.append(r)
        changed=True
unset=set(d["allowUnset"])
if unset:
    new_allow=[x for x in allow if not (isinstance(x,str) and x in unset)]
    if len(new_allow)!=len(allow):
        allow=new_allow
        changed=True
if not changed:
    sys.exit(0)
if allow:
    perms["allow"]=allow
else:
    perms.pop("allow",None)
if perms:
    s["permissions"]=perms
else:
    s.pop("permissions",None)
parent=os.path.dirname(p)
tmp=None
try:
    os.makedirs(parent,exist_ok=True)
    fd,tmp=tempfile.mkstemp(prefix=".deshittify-",dir=parent)
    with os.fdopen(fd,"w") as f:
        f.write(json.dumps(s,indent=2)+"\n")
    if orig_mode is not None:
        os.chmod(tmp,orig_mode)
    os.replace(tmp,p)
except Exception as e:
    sys.stderr.write("maiterm: could not update ~/.gemini/antigravity-cli/settings.json: "+str(e)+"\n")
    if tmp is not None:
        try:
            os.unlink(tmp)
        except OSError:
            pass
    sys.exit(0)"#;

/// `RULE_REJECT_ENV_API_KEY` on a remote host, with that host's own key and config dir: from the
/// setup shell's environment, else from its interactive login shell (a bridge runs this script
/// through a non-interactive ssh command, which reads neither `.zshrc` nor, mostly, `.bashrc`).
/// The probe answers at its end marker, never at EOF, so an rc file that leaves a background job
/// holding stdout can't stall it. A shell that misses the deadline is not "no key": switching on
/// goes ahead with what the environment holds, switching off stops and keeps the marker, so the
/// next connect tries again. On: the suffix joins `rejected` in `~/.claude.json` and the one under
/// `CLAUDE_CONFIG_DIR`, and the empty marker `~/.maiterm/claude-api-key-rejected` notes the host was touched. Off: only
/// on a host with that marker, the suffix is taken out again, and the marker goes only when every
/// file was cleaned. Never creates a `.claude.json`. Pure ASCII, no single quotes.
const PY_REMOTE_API_KEY: &str = r#"import json,os,sys,subprocess,tempfile,threading,queue
d=json.load(sys.stdin)
home=os.path.expanduser("~")
m=os.path.join(home,".maiterm","claude-api-key-rejected")
on=d["apiKey"]=="set"
if not on and not os.path.exists(m):
    sys.exit(0)
def probe():
    sh=os.environ.get("SHELL") or "/bin/sh"
    cmd="echo; echo "+d["start"]+"; printenv ANTHROPIC_API_KEY | tail -c 64; echo; echo "+d["sep"]+"; printenv CLAUDE_CONFIG_DIR; echo; echo "+d["end"]
    env=dict(os.environ)
    env["TERM"]="dumb"
    p=subprocess.Popen([sh,"-l","-i","-c",cmd],stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,env=env)
    q=queue.Queue()
    def read():
        got=None
        for raw in p.stdout:
            l=raw.decode("utf-8","replace").rstrip("\n")
            if l.strip()==d["start"]:
                got=[[],[]]
                i=0
            elif got is not None and l.strip()==d["sep"]:
                i=1
            elif got is not None and l.strip()==d["end"]:
                q.put(("".join(got[0]),"".join(got[1]).strip()))
                return
            elif got is not None:
                got[i].append(l)
        q.put(None)
    t=threading.Thread(target=read)
    t.daemon=True
    t.start()
    try:
        r=q.get(timeout=d["probeTimeout"])
    except queue.Empty:
        r=None
    try:
        p.kill()
    except Exception:
        pass
    return r
k=os.environ.get("ANTHROPIC_API_KEY","")
c=os.environ.get("CLAUDE_CONFIG_DIR","")
if not k.strip() or not c:
    pr=probe()
    if pr is None:
        if not on:
            sys.exit(0)
        pr=("","")
    k=k if k.strip() else pr[0]
    c=c or pr[1]
k=k.strip()
files=[os.path.join(home,".claude.json")]
if c:
    f=os.path.join(os.path.expanduser(c),".claude.json")
    if f not in files:
        files.append(f)
def save(p,s):
    p=os.path.realpath(p)
    t=None
    try:
        mode=os.stat(p).st_mode&0o7777
        fd,t=tempfile.mkstemp(prefix=".maiterm-",dir=os.path.dirname(p))
        with os.fdopen(fd,"w") as f:
            f.write(json.dumps(s,indent=2))
        os.chmod(t,mode)
        os.replace(t,p)
        return True
    except Exception:
        if t is not None:
            try:
                os.unlink(t)
            except OSError:
                pass
        return False
ok=True
x=k[-20:] if k else ""
for p in files:
    if not os.path.exists(p):
        continue
    try:
        s=json.load(open(p))
    except Exception:
        ok=False
        continue
    if not isinstance(s,dict):
        ok=False
        continue
    if not x:
        continue
    r=s.get("customApiKeyResponses")
    if r is None and on:
        r=s["customApiKeyResponses"]={"approved":[],"rejected":[]}
    if not isinstance(r,dict):
        ok=ok and r is None
        continue
    ap=r.get("approved",[])
    rj=r.get("rejected",[])
    if not isinstance(ap,list) or not isinstance(rj,list):
        ok=False
        continue
    if on:
        if x in ap or x in rj:
            continue
        r["approved"]=ap
        r["rejected"]=rj+[x]
    else:
        if x not in rj:
            continue
        r["rejected"]=[y for y in rj if y!=x]
    if not save(p,s):
        ok=False
try:
    if on and not os.path.exists(m):
        os.makedirs(os.path.dirname(m),exist_ok=True)
        open(m,"w").close()
    elif not on and ok:
        os.unlink(m)
except Exception:
    pass"#;

/// Render a shell script that makes a remote account match this machine's rules.
///
/// This machine is the source of truth in both directions: a rule that is off
/// here is REMOVED there, which is what makes switching one off actually reach
/// the hosts you use. The cost is the contention the rest of the remote-config
/// code works hard to avoid — a second maiTerm with different rules will flip
/// the same keys back on its own next connect. That is a deliberate trade, not
/// an oversight: an undo that doesn't travel is worse than one that can be
/// argued with, and both instances belong to the same person.
///
/// With every rule off the script still runs, because that IS the undo — but it
/// then performs reads only and writes nothing, so a user who has never opened
/// the section never has a remote file altered on their behalf.
fn render_remote_setup_script() -> String {
    // A settings file we can't read locally tells us nothing about what the
    // remote should look like — leave the remote's alone rather than reading our
    // own failure as "the user wants all of this removed".
    render_remote_setup_script_with(
        &build_status(),
        read_claude_settings().is_ok(),
        read_agy_settings().is_ok(),
    )
}

#[cfg(test)]
fn render_remote_setup_script_from(status: &DeshittifyStatus, settings_readable: bool) -> String {
    render_remote_setup_script_with(status, settings_readable, settings_readable)
}

fn render_remote_setup_script_with(
    status: &DeshittifyStatus,
    claude_settings_readable: bool,
    agy_settings_readable: bool,
) -> String {
    let applied = |id: &str| {
        status
            .rules
            .iter()
            .any(|r| r.id == id && r.applied)
    };

    let mut lines: Vec<String> = Vec::new();

    if claude_settings_readable {
        let mut env_set = serde_json::Map::new();
        let mut env_unset: Vec<&str> = Vec::new();
        for (id, vars) in ENV_RULES {
            for (key, value) in vars.iter() {
                if applied(id) {
                    env_set.insert((*key).to_string(), serde_json::Value::String((*value).into()));
                } else {
                    env_unset.push(key);
                }
            }
        }
        let payload = serde_json::json!({
            "envSet": env_set,
            "envUnset": env_unset,
            "coAuthored": if applied(RULE_CO_AUTHORED) { "set" } else { "unset" },
            "remoteControl": if applied(RULE_REMOTE_CONTROL) { "set" } else { "unset" },
            "classicRenderer": if applied(RULE_CLASSIC_RENDERER) { "set" } else { "unset" },
            "memoryHook": if applied(RULE_MEMORY_WRITES) { "set" } else { "unset" },
            "memoryHookCommand": MEMORY_HOOK_COMMAND,
            "memoryHookTag": MEMORY_HOOK_TAG,
            "memoryHookMatcher": MEMORY_HOOK_MATCHER,
        });
        let escaped = payload.to_string().replace('\'', r"'\''");
        lines.push(format!("__desh='{escaped}'"));
        lines.push(format!("__mh=\"$HOME/{MEMORY_HOOK_REL}\""));
        if applied(RULE_MEMORY_WRITES) {
            // Script before the settings entry that names it — and only where the
            // entry can be written at all, so a host without python3 isn't left
            // holding a script nothing calls.
            lines.push("if command -v python3 >/dev/null 2>&1; then".into());
            lines.push("mkdir -p \"${__mh%/*}\"".into());
            lines.push(format!(
                "cat > \"$__mh\" << 'MAITERMMEMEOF'\n{}MAITERMMEMEOF",
                memory_hook_script()
            ));
            lines.push("chmod +x \"$__mh\"".into());
            lines.push("fi".into());
        }
        lines.push("if command -v python3 >/dev/null 2>&1; then".into());
        lines.push(format!("printf '%s' \"$__desh\" | python3 -c '{PY_REMOTE_SETTINGS}'"));
        lines.push("fi".into());
        if !applied(RULE_MEMORY_WRITES) {
            lines.push("if [ -f \"$__mh\" ]; then".into());
            lines.push("rm -f \"$__mh\"".into());
            lines.push("rmdir \"${__mh%/*}\" 2>/dev/null".into());
            lines.push("fi".into());
        }
    }

    if agy_settings_readable {
        let mut allow_set: Vec<&str> = Vec::new();
        let mut allow_unset: Vec<&str> = Vec::new();
        for (id, rule) in AGY_ALLOW_RULES {
            if applied(id) {
                allow_set.push(rule);
            } else {
                allow_unset.push(rule);
            }
        }
        let agy_payload = serde_json::json!({
            "allowSet": allow_set,
            "allowUnset": allow_unset,
        });
        let escaped = agy_payload.to_string().replace('\'', r"'\''");
        lines.push(format!("__desh_agy='{escaped}'"));
        lines.push("if command -v python3 >/dev/null 2>&1; then".into());
        lines.push(format!("printf '%s' \"$__desh_agy\" | python3 -c '{PY_REMOTE_AGY_SETTINGS}'"));
        lines.push("fi".into());
    }

    // Its own marker on the host, so it doesn't depend on reading settings.json here. With the
    // rule off and no marker there, the script only checks for the marker.
    let api_key_payload = serde_json::json!({
        "apiKey": if applied(RULE_REJECT_ENV_API_KEY) { "set" } else { "unset" },
        "start": PROBE_START,
        "sep": PROBE_SEP,
        "end": PROBE_END,
        "probeTimeout": 20,
    });
    lines.push(format!("__desh_key='{}'", api_key_payload.to_string().replace('\'', r"'\''")));
    lines.push("if command -v python3 >/dev/null 2>&1; then".into());
    lines.push(format!("printf '%s' \"$__desh_key\" | python3 -c '{PY_REMOTE_API_KEY}'"));
    lines.push("fi".into());

    lines.push("__gh=\"$HOME/.maiterm/githooks\"".into());
    lines.push("__cur=$(git config --global --get core.hooksPath 2>/dev/null)".into());

    if applied(RULE_COMMIT_HOOK) {
        let keep = std::iter::once("commit-msg")
            .chain(PASSTHROUGH_HOOKS.iter().copied())
            .collect::<Vec<_>>()
            .join(" ");
        // Same refusal as local: a hooksPath somebody else set is theirs.
        lines.push("if [ -z \"$__cur\" ] || [ \"$__cur\" = \"$__gh\" ]; then".into());
        lines.push("mkdir -p \"$__gh\"".into());
        // Withdraw shims from an older install that this build no longer ships —
        // ours carry the marker, anything else in there is the user's.
        // Use `find` instead of `"$__gh"/*` so an empty directory never trips zsh NOMATCH
        // when pasted into an interactive remote zsh tab.
        lines.push(format!("__keep=\" {keep} \""));
        lines.push("find \"$__gh\" -maxdepth 1 -type f 2>/dev/null | while IFS= read -r __f; do".into());
        lines.push(format!("grep -q {MANAGED_MARKER} \"$__f\" 2>/dev/null || continue"));
        lines.push("case \"$__keep\" in *\" ${__f##*/} \"*) ;; *) rm -f \"$__f\";; esac".into());
        lines.push("done".into());
        lines.push(format!(
            "cat > \"$__gh/commit-msg\" << 'MAITERMHOOKEOF'\n{}MAITERMHOOKEOF",
            commit_msg_script()
        ));
        lines.push("chmod +x \"$__gh/commit-msg\"".into());
        lines.push(format!(
            "cat > \"$__gh/.passthrough\" << 'MAITERMPASSEOF'\n{}MAITERMPASSEOF",
            passthrough_script()
        ));
        lines.push(format!("for __h in {}; do", PASSTHROUGH_HOOKS.join(" ")));
        lines.push("cp \"$__gh/.passthrough\" \"$__gh/$__h\" && chmod +x \"$__gh/$__h\"".into());
        lines.push("done".into());
        lines.push("rm -f \"$__gh/.passthrough\"".into());
        lines.push("git config --global core.hooksPath \"$__gh\"".into());
        lines.push("fi".into());
    } else {
        // Only ever unset a hooksPath that is ours, and skip the whole thing on a
        // host we never touched.
        lines.push("if [ \"$__cur\" = \"$__gh\" ]; then".into());
        lines.push("git config --global --unset core.hooksPath".into());
        lines.push("fi".into());
        lines.push("if [ -d \"$__gh\" ]; then".into());
        lines.push("rm -rf \"$__gh\"".into());
        lines.push("fi".into());
    }

    // `:` and not `exit 0` — buildUserSetupScript concatenates this into a script
    // the user pastes into their own interactive shell, and an `exit` there closes
    // it. It also keeps the script's status 0 after a guard that tested false.
    lines.push(":".into());
    lines.join("\n")
}

/// Apply each default-on rule not yet settled (see `seeded_marker_path`). A rule
/// that is blocked or fails to apply stays unsettled so the next launch tries again
/// — an unreadable settings file is not the user saying no. A rule already on disk,
/// or one the user has explicitly chosen the other way, is settled without a write.
///
/// Also brings an installed rule's maiTerm-written files up to date: reading the
/// status self-heals them (`memory_writes_status`, `commit_hook_status`), and
/// without a read at launch a fix would wait until someone opened the section.
pub fn seed_default_rules() {
    let _ = build_status();
    seed_pending_rules();
    // After seeding, so a first launch rejects the key too. On its own thread: it starts the
    // user's login shell, which must not hold up the window.
    std::thread::spawn(sync_api_key_rejection);
}

fn seed_pending_rules() {
    let Some(marker) = seeded_marker_path() else {
        return;
    };
    let seeded = read_seeded(&marker);
    let pending: Vec<&str> = DEFAULT_ON_RULES
        .iter()
        .copied()
        .filter(|id| !seeded.iter().any(|s| s == id))
        .collect();
    if pending.is_empty() {
        return;
    }
    let status = build_status();
    let settings = read_claude_settings().unwrap_or_else(|_| serde_json::json!({}));
    for id in pending {
        let Some(rule) = status.rules.iter().find(|r| r.id == id) else {
            continue;
        };
        if rule.blocked {
            log::warn!("Deshittify: default rule {id} is blocked, will retry next launch");
            continue;
        }
        if rule.applied || chosen_otherwise(id, &settings) {
            if let Err(e) = mark_seeded(&marker, id) {
                log::warn!("Deshittify: could not record {id} as settled: {e}");
            }
            continue;
        }
        match apply_rule(id, true) {
            Ok(()) => log::info!("Deshittify: applied default rule {id}"),
            Err(e) => log::warn!("Deshittify: could not apply default rule {id}: {e}"),
        }
    }
}

/// The script that carries these rules to a bridged SSH host. Empty string when
/// there is nothing to do.
#[tauri::command]
pub async fn build_deshittify_setup_script() -> Result<String, String> {
    // The script removes there every rule that is off here (crate::instance).
    if let Some(why) = crate::instance::global_write_refusal() {
        return Err(why);
    }
    tauri::async_runtime::spawn_blocking(render_remote_setup_script)
        .await
        .map_err(|e| format!("Render task failed: {e}"))
}

#[tauri::command]
pub async fn deshittify_status() -> Result<DeshittifyStatus, String> {
    // Reading the status self-heals files in ~/.maiterm and ~/.claude (crate::instance).
    if let Some(why) = crate::instance::global_write_refusal() {
        return Err(why);
    }
    tauri::async_runtime::spawn_blocking(build_status)
        .await
        .map_err(|e| format!("Status task failed: {e}"))
}

/// Apply or revert one rule, then report the whole set back so the UI always
/// reflects disk rather than what it hoped happened.
#[tauri::command]
pub async fn deshittify_set_rule(id: String, enabled: bool) -> Result<DeshittifyStatus, String> {
    if let Some(why) = crate::instance::global_write_refusal() {
        return Err(why);
    }
    tauri::async_runtime::spawn_blocking(move || {
        apply_rule(&id, enabled)?;
        if enabled && id == RULE_REJECT_ENV_API_KEY {
            sync_api_key_rejection();
        }
        Ok(build_status())
    })
    .await
    .map_err(|e| format!("Apply task failed: {e}"))?
}

/// The section-level switch. Applies (or reverts) a whole group of rules,
/// collecting failures instead of stopping at the first — one rule that can't
/// apply shouldn't block the rest — and returns the resulting on-disk status
/// alongside the errors.
#[tauri::command]
pub async fn deshittify_set_rules(
    ids: Vec<String>,
    enabled: bool,
) -> Result<(DeshittifyStatus, Vec<String>), String> {
    if let Some(why) = crate::instance::global_write_refusal() {
        return Err(why);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut errors = Vec::new();
        let before = build_status();
        for id in &ids {
            let Some(rule) = before.rules.iter().find(|r| &r.id == id) else {
                continue;
            };
            // Skip rules already in the requested state so "turn everything on"
            // can't trip over a rule that is on but would now refuse to re-apply,
            // and skip blocked ones — the UI already shows why they can't move,
            // and an error here would be noise the user can't act on differently.
            if rule.applied == enabled || rule.blocked {
                continue;
            }
            if let Err(e) = apply_rule(id, enabled) {
                errors.push(e);
            }
        }
        if enabled && ids.iter().any(|id| id == RULE_REJECT_ENV_API_KEY) {
            sync_api_key_rejection();
        }
        (build_status(), errors)
    })
    .await
    .map_err(|e| format!("Apply task failed: {e}"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maiterm-deshittify-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_exec(path: &PathBuf, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The hook strips the trailers it is there for and leaves the real message alone.
    #[test]
    fn commit_msg_hook_strips_agent_credit() {
        let dir = scratch("strip");
        let hook = dir.join("commit-msg");
        write_exec(&hook, &commit_msg_script());

        let msg = dir.join("COMMIT_EDITMSG");
        fs::write(
            &msg,
            "Fix the thing\n\nCo-Authored-By: Ada <ada@example.com>\nCo-Authored-By: Claude <noreply@anthropic.com>\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n",
        )
        .unwrap();

        let status = Command::new("sh")
            .arg(&hook)
            .arg(&msg)
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(status.success());

        let out = fs::read_to_string(&msg).unwrap();
        assert!(!out.contains("Claude"), "agent credit survived: {out:?}");
        assert!(out.contains("Fix the thing"));
        assert!(out.contains("Co-Authored-By: Ada"), "human co-author was eaten: {out:?}");
        // Trailing blank lines left by the removal are cleaned up.
        assert!(out.ends_with("Ada <ada@example.com>\n"), "unexpected tail: {out:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// core.hooksPath makes git skip `.git/hooks/*`; our shims must run them anyway.
    /// This is the whole reason the managed directory is more than one file.
    #[test]
    fn managed_hooks_chain_to_the_repository_own_hooks() {
        let dir = scratch("chain");
        let repo = dir.join("repo");
        let hooks = dir.join("githooks");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&hooks).unwrap();

        let git = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        git(&["init", "-q"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "T"]);
        // Repo-local hooks: one commit-msg (chained from ours) and one pre-commit (a shim).
        let local = repo.join(".git").join("hooks");
        fs::create_dir_all(&local).unwrap();
        write_exec(&local.join("commit-msg"), "#!/bin/sh\necho 'local-commit-msg-ran' >> \"$1\"\n");
        write_exec(&local.join("pre-commit"), &format!("#!/bin/sh\ntouch '{}'\n", dir.join("pre-commit-ran").display()));

        // Point this repo at the managed directory, exactly as the global config would.
        write_exec(&hooks.join("commit-msg"), &commit_msg_script());
        write_exec(&hooks.join("pre-commit"), &passthrough_script());
        git(&["config", "core.hooksPath", &hooks.to_string_lossy()]);

        fs::write(repo.join("a.txt"), "hi\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "Add a\n\nCo-Authored-By: Claude <noreply@anthropic.com>"]);

        let body = git(&["log", "-1", "--pretty=%B"]);
        assert!(!body.contains("Claude"), "agent credit survived the hook: {body:?}");
        assert!(body.contains("local-commit-msg-ran"), "repo commit-msg was skipped: {body:?}");
        assert!(dir.join("pre-commit-ran").exists(), "repo pre-commit was skipped");

        let _ = fs::remove_dir_all(&dir);
    }

    /// "Claude" is an ordinary given name and the hook rewrites the message before
    /// git records it — a false positive deletes a person's credit irrecoverably.
    #[test]
    fn commit_msg_hook_spares_humans_named_claude() {
        let dir = scratch("humans");
        let hook = dir.join("commit-msg");
        write_exec(&hook, &commit_msg_script());

        let msg = dir.join("COMMIT_EDITMSG");
        fs::write(
            &msg,
            "Fix it\n\n\
             Co-authored-by: Claude Dubois <claude.dubois@example.fr>\n\
             Co-authored-by: Claudia Rossi <claudia@example.com>\n\
             Co-authored-by: Claudette Dupont <claudette@example.fr>\n\
             Co-authored-by: Claude <claude.martin@example.fr>\n\
             Co-authored-by: Claude <noreply@anthropic.com>\n\
             Co-authored-by: Claude Opus 5 (1M context) <noreply@anthropic.com>\n\
             Co-authored-by: Claude Sonnet 4.5 <noreply@anthropic.com>\n\
             Co-authored-by: Claude Code <someone@example.com>\n",
        )
        .unwrap();

        assert!(Command::new("sh").arg(&hook).arg(&msg).current_dir(&dir).status().unwrap().success());
        let out = fs::read_to_string(&msg).unwrap();

        assert!(out.contains("Claude Dubois"), "a human co-author was deleted: {out:?}");
        assert!(out.contains("Claudia Rossi"), "a human co-author was deleted: {out:?}");
        assert!(out.contains("Claudette Dupont"), "a human co-author was deleted: {out:?}");
        // git builds the trailer from user.name, and a first-name-only user.name is
        // the commonest setup there is — so this is the likeliest form a real human
        // named Claude produces, and the one the first fix still ate.
        assert!(
            out.contains("Claude <claude.martin@example.fr>"),
            "a human whose git name is just \"Claude\" was deleted: {out:?}"
        );
        assert!(!out.contains("anthropic.com"), "agent trailer survived: {out:?}");
        // Backstop for a future trailer that stops using an @anthropic.com address.
        assert!(!out.contains("Claude Code <"), "agent trailer survived: {out:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// A directory installed by an older build must be recognised as stale and
    /// rewritten — otherwise every fix to these scripts lands only for the users
    /// who DON'T have the rule switched on.
    #[test]
    fn a_stale_managed_directory_is_detected_and_rewritten() {
        let dir = scratch("stale");
        fs::create_dir_all(&dir).unwrap();

        // What the previous version left behind: an unstamped commit-msg and a
        // push-to-checkout shim that is no longer safe to ship.
        write_exec(&dir.join("commit-msg"), "#!/bin/sh\n# maiterm-managed-hook v1\nexit 0\n");
        write_exec(&dir.join("push-to-checkout"), "#!/bin/sh\n# maiterm-managed-hook v1\nexit 0\n");
        // Something the user put there themselves — not ours, must survive.
        write_exec(&dir.join("their-own-script"), "#!/bin/sh\necho mine\n");

        assert!(!managed_hooks_are_current(&dir), "a v1 install should read as stale");

        install_managed_hooks(&dir).unwrap();

        assert!(managed_hooks_are_current(&dir));
        assert!(
            !dir.join("push-to-checkout").exists(),
            "the withdrawn shim must be removed, not just left in place"
        );
        assert!(dir.join("their-own-script").exists(), "a file we didn't write was deleted");
        assert!(dir.join("pre-receive").exists(), "the newly added shims were not written");
        assert!(fs::read_to_string(dir.join("commit-msg")).unwrap().contains("@anthropic"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// A shim is only safe where the hook's ABSENCE is a no-op. `push-to-checkout`
    /// and `proc-receive` fail that test; the server-side gates need shims or a
    /// push to a local bare repo silently bypasses them.
    #[test]
    fn passthrough_list_covers_server_hooks_and_omits_the_unsafe_ones() {
        for unsafe_hook in ["push-to-checkout", "proc-receive", "fsmonitor-watchman"] {
            assert!(
                !PASSTHROUGH_HOOKS.contains(&unsafe_hook),
                "{unsafe_hook} cannot be shimmed — its absence is not a no-op"
            );
        }
        for gate in [
            "pre-receive",
            "update",
            "post-receive",
            "post-update",
            // git-p4 runs these through `git hook run --ignore-missing`, which
            // honours core.hooksPath — a missing shim reads as "gate passed".
            "p4-changelist",
            "p4-prepare-changelist",
            "p4-post-changelist",
            "p4-pre-submit",
        ] {
            assert!(
                PASSTHROUGH_HOOKS.contains(&gate),
                "{gate} needs a shim or core.hooksPath silently disables it"
            );
        }
    }

    /// Every writer here is read-modify-write, so a settings file we can't parse
    /// must stop the write rather than degrade to `{}` and rename over the user's
    /// hooks, permissions and model settings.
    #[test]
    fn unparseable_settings_block_rather_than_overwrite() {
        let dir = scratch("badjson");
        let path = dir.join("settings.json");

        // Trailing comma — what a hand-edit typically leaves behind.
        fs::write(&path, "{\n  \"model\": \"opus\",\n}\n").unwrap();
        let err = read_settings_at(&path).unwrap_err();
        assert!(err.contains("could not be parsed"), "unexpected error: {err}");
        // set_env_vars / set_co_authored propagate this with `?` before writing.

        // A missing or empty file is genuinely empty settings, not a failure.
        assert_eq!(read_settings_at(&dir.join("nope.json")).unwrap(), serde_json::json!({}));
        fs::write(&path, "  \n").unwrap();
        assert_eq!(read_settings_at(&path).unwrap(), serde_json::json!({}));

        let _ = fs::remove_dir_all(&dir);
    }

    /// A rule made of "0" values reads as applied only when every one of its vars
    /// is off — a leftover "1" (or one var missing) leaves the rule off.
    #[test]
    fn a_zero_valued_env_rule_needs_every_var_off() {
        let vars = ENV_RULES.iter().find(|(id, _)| *id == RULE_ARTIFACT_COMMENTS).unwrap().1;
        let s = |env: serde_json::Value| serde_json::json!({ "env": env });
        assert!(env_rule_applied(
            &s(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "0", "CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT": 0})),
            vars
        ));
        assert!(env_rule_applied(
            &s(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": false, "CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT": "0"})),
            vars
        ));
        assert!(!env_rule_applied(&s(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "0"})), vars));
        assert!(!env_rule_applied(
            &s(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "1", "CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT": "0"})),
            vars
        ));
        assert!(!env_rule_applied(&serde_json::json!({}), vars));
        // The "1" rules are unchanged.
        assert!(env_var_applied(&s(serde_json::json!({"DISABLE_TELEMETRY": 1})), "DISABLE_TELEMETRY", "1"));
        assert!(!env_var_applied(&s(serde_json::json!({"DISABLE_TELEMETRY": "0"})), "DISABLE_TELEMETRY", "1"));
    }

    #[test]
    fn claudeai_mcp_rule_is_opt_in_and_matches_falsy_env_values() {
        assert!(!DEFAULT_ON_RULES.contains(&RULE_CLAUDEAI_MCP));
        let vars = ENV_RULES.iter().find(|(id, _)| *id == RULE_CLAUDEAI_MCP).unwrap().1;
        assert_eq!(vars, &[("ENABLE_CLAUDEAI_MCP_SERVERS", "false")]);
        let s = |env: serde_json::Value| serde_json::json!({ "env": env });
        assert!(env_rule_applied(&s(serde_json::json!({"ENABLE_CLAUDEAI_MCP_SERVERS": "false"})), vars));
        assert!(env_rule_applied(&s(serde_json::json!({"ENABLE_CLAUDEAI_MCP_SERVERS": "0"})), vars));
        assert!(env_rule_applied(&s(serde_json::json!({"ENABLE_CLAUDEAI_MCP_SERVERS": false})), vars));
        assert!(!env_rule_applied(&s(serde_json::json!({"ENABLE_CLAUDEAI_MCP_SERVERS": "true"})), vars));
        assert!(!env_rule_applied(&s(serde_json::json!({"ENABLE_CLAUDEAI_MCP_SERVERS": "1"})), vars));
        assert!(!env_rule_applied(&serde_json::json!({}), vars));

        // Remote script round-trip: sets "false" when applied, removes when switched off.
        let home = scratch("remote-claudeai-mcp");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let settings = home.join(".claude/settings.json");
        let on = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(on.status.success(), "stderr: {}", String::from_utf8_lossy(&on.stderr));
        let after_on: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(after_on["env"]["ENABLE_CLAUDEAI_MCP_SERVERS"], "false");

        let off = run_remote_script(&render_remote_setup_script_from(&status_with(false), true), &home);
        assert!(off.status.success(), "stderr: {}", String::from_utf8_lossy(&off.stderr));
        let after_off: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert!(after_off.get("env").and_then(|e| e.get("ENABLE_CLAUDEAI_MCP_SERVERS")).is_none());
        let _ = fs::remove_dir_all(&home);
    }

    fn status_with(all_on: bool) -> DeshittifyStatus {
        let mut rules: Vec<DeshittifyRuleStatus> = ENV_RULES
            .iter()
            .map(|(id, _)| DeshittifyRuleStatus {
                id: (*id).into(),
                applied: all_on,
                blocked: false,
                detail: None,
            })
            .collect();
        for id in [
            RULE_CO_AUTHORED,
            RULE_COMMIT_HOOK,
            RULE_REMOTE_CONTROL,
            RULE_MEMORY_WRITES,
            RULE_CLASSIC_RENDERER,
            RULE_AGY_ALLOW_ALL_MCP,
            RULE_AGY_ALLOW_ALL_COMMANDS,
            RULE_REJECT_ENV_API_KEY,
        ] {
            rules.push(DeshittifyRuleStatus {
                id: id.into(),
                applied: all_on,
                blocked: false,
                detail: None,
            });
        }
        DeshittifyStatus { rules }
    }

    /// Run a rendered remote script against a throwaway HOME, exactly as the
    /// bridge would over ssh, and report what the "remote" account looks like.
    fn run_remote_script(script: &str, home: &PathBuf) -> std::process::Output {
        Command::new("sh")
            .arg("-c")
            .arg(script)
            .env("HOME", home)
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            // The API-key rule reads both: never the developer's own key or shell.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("SHELL", "/bin/sh")
            .current_dir(home)
            .output()
            .unwrap()
    }

    const TEST_KEY: &str = "sk-ant-api03-not-a-real-key-ABCDEFGHIJKLMNOPQRST";
    const TEST_SUFFIX: &str = "ABCDEFGHIJKLMNOPQRST";

    fn responses(path: &PathBuf) -> (Vec<String>, Vec<String>) {
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let list = |n: &str| {
            v["customApiKeyResponses"][n]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default()
        };
        (list("approved"), list("rejected"))
    }

    #[test]
    fn api_key_suffix_matches_claude_codes_trim_and_last_twenty() {
        assert_eq!(api_key_suffix(&format!("  {TEST_KEY}\n")).as_deref(), Some(TEST_SUFFIX));
        assert_eq!(api_key_suffix("short").as_deref(), Some("short"));
        assert_eq!(api_key_suffix(" \n"), None);
    }

    #[test]
    fn rejecting_leaves_an_approved_key_and_undo_removes_only_ours() {
        let mut obj = serde_json::json!({ "theme": "dark" }).as_object().unwrap().clone();
        assert!(reject_suffix_in(&mut obj, TEST_SUFFIX).unwrap());
        assert!(!reject_suffix_in(&mut obj, TEST_SUFFIX).unwrap(), "added twice");
        obj["customApiKeyResponses"]["rejected"].as_array_mut().unwrap().push("users-own-no".into());
        assert!(unreject_suffix_in(&mut obj, TEST_SUFFIX));
        assert!(!unreject_suffix_in(&mut obj, TEST_SUFFIX));
        assert_eq!(obj["customApiKeyResponses"]["rejected"], serde_json::json!(["users-own-no"]));
        assert_eq!(obj["theme"], "dark");

        let mut approved = serde_json::json!({ "customApiKeyResponses": { "approved": [TEST_SUFFIX], "rejected": [] } })
            .as_object()
            .unwrap()
            .clone();
        assert!(!reject_suffix_in(&mut approved, TEST_SUFFIX).unwrap(), "overrode the user's yes");
        assert_eq!(approved["customApiKeyResponses"]["rejected"], serde_json::json!([]));

        let mut odd = serde_json::json!({ "customApiKeyResponses": { "rejected": "x" } }).as_object().unwrap().clone();
        assert!(reject_suffix_in(&mut odd, TEST_SUFFIX).is_err(), "rewrote a shape it doesn't know");
    }

    #[test]
    fn remote_script_rejects_the_hosts_key_and_off_takes_only_it_out() {
        let home = scratch("remote-apikey");
        let cj = home.join(".claude.json");
        fs::write(&cj, r#"{"numStartups":3,"customApiKeyResponses":{"approved":[],"rejected":["users-own-no"]}}"#).unwrap();
        let on = render_remote_setup_script_from(&status_with(true), true);
        let run_with_key = |script: &str| {
            Command::new("sh")
                .arg("-c")
                .arg(script)
                .env("HOME", &home)
                .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("ANTHROPIC_API_KEY", TEST_KEY)
                .env_remove("CLAUDE_CONFIG_DIR")
                .env("SHELL", "/bin/sh")
                .current_dir(&home)
                .output()
                .unwrap()
        };
        for _ in 0..2 {
            let out = run_with_key(&on);
            assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        }
        let (_, rejected) = responses(&cj);
        assert_eq!(rejected, vec!["users-own-no".to_string(), TEST_SUFFIX.to_string()]);
        let marker = home.join(".maiterm/claude-api-key-rejected");
        assert_eq!(fs::read_to_string(&marker).unwrap(), "", "the marker must hold no key material");

        let out = run_with_key(&render_remote_setup_script_from(&status_with(false), true));
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let (_, rejected) = responses(&cj);
        assert_eq!(rejected, vec!["users-own-no".to_string()], "off must take out only this key");
        assert!(!marker.exists());
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cj).unwrap()).unwrap();
        assert_eq!(v["numStartups"], 3);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn remote_script_reads_a_key_only_the_login_shell_exports() {
        let home = scratch("remote-apikey-profile");
        let cj = home.join(".claude.json");
        fs::write(&cj, "{}").unwrap();
        // `sh -l` reads ~/.profile; a non-interactive ssh command would not have.
        fs::write(home.join(".profile"), format!("export ANTHROPIC_API_KEY='{TEST_KEY}'\necho rc noise\n")).unwrap();
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(responses(&cj).1, vec![TEST_SUFFIX.to_string()]);

        // A CLAUDE_CONFIG_DIR only the login shell exports is covered too, and a background job
        // the rc file leaves holding stdout doesn't hold the probe up to its deadline.
        let cfg = home.join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(".claude.json"), "{}").unwrap();
        fs::write(
            home.join(".profile"),
            format!("export ANTHROPIC_API_KEY='{TEST_KEY}'\nexport CLAUDE_CONFIG_DIR=\"$HOME/cfg\"\nsleep 30 &\n"),
        )
        .unwrap();
        let started = std::time::Instant::now();
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert!(started.elapsed() < std::time::Duration::from_secs(15), "the probe waited for EOF");
        assert_eq!(responses(&cfg.join(".claude.json")).1, vec![TEST_SUFFIX.to_string()]);

        // Off takes it out of both.
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(false), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert!(responses(&cj).1.is_empty());
        assert!(responses(&cfg.join(".claude.json")).1.is_empty());
        assert!(!home.join(".maiterm/claude-api-key-rejected").exists());

        // Switching off with a shell that never answers keeps the marker: not knowing the key is
        // not "no key".
        fs::write(&cj, format!(r#"{{"customApiKeyResponses":{{"approved":[],"rejected":["{TEST_SUFFIX}"]}}}}"#)).unwrap();
        fs::write(home.join(".maiterm/claude-api-key-rejected"), "").unwrap();
        fs::write(home.join(".profile"), "sleep 30\n").unwrap();
        let off = render_remote_setup_script_from(&status_with(false), true).replace("\"probeTimeout\":20", "\"probeTimeout\":1");
        let out = run_remote_script(&off, &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert!(home.join(".maiterm/claude-api-key-rejected").exists(), "the marker went with the key unread");
        assert_eq!(responses(&cj).1, vec![TEST_SUFFIX.to_string()]);

        // A host with no .claude.json gets none made for it.
        let bare = scratch("remote-apikey-bare");
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &bare);
        assert!(out.status.success());
        assert!(!bare.join(".claude.json").exists());
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&bare);
    }

    fn git_global(home: &PathBuf, key: &str) -> String {
        let out = Command::new("git")
            .args(["config", "--global", "--get", key])
            .env("HOME", home)
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The remote script is assembled as one ssh argument out of heredocs, a
    /// python program and a case statement — the kind of thing that is either
    /// exactly right or silently truncated. Run it for real.
    #[test]
    fn remote_script_applies_every_rule_to_a_fresh_account() {
        let home = scratch("remote-on");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(home.join(".claude/settings.json"), r#"{"model":"opus"}"#).unwrap();

        let script = render_remote_setup_script_from(&status_with(true), true);
        assert!(
            Command::new("sh").args(["-n", "-c", &script]).status().unwrap().success(),
            "rendered script is not valid sh"
        );

        let out = run_remote_script(&script, &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

        // Settings merged, the user's own key untouched.
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap()).unwrap();
        assert_eq!(s["model"], "opus", "the remote's own settings were clobbered");
        assert_eq!(s["env"]["DISABLE_TELEMETRY"], "1");
        assert_eq!(s["env"]["CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY"], "1");
        assert_eq!(s["env"]["CLAUDE_CODE_ARTIFACT_COMMENTS"], "0");
        assert_eq!(s["env"]["CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT"], "0");
        assert_eq!(s["includeCoAuthoredBy"], serde_json::Value::Bool(false));
        assert_eq!(s["disableRemoteControl"], serde_json::Value::Bool(true));
        assert_eq!(s["remoteControlAtStartup"], serde_json::Value::Bool(false));
        assert_eq!(s["tui"], "default");
        assert_eq!(s["hooks"]["PermissionRequest"][0]["hooks"][0]["command"], MEMORY_HOOK_COMMAND);
        assert_eq!(
            fs::read_to_string(home.join(MEMORY_HOOK_REL)).unwrap(),
            memory_hook_script(),
            "the memory hook arrived altered"
        );

        // Hooks installed and pointed at.
        let gh = home.join(".maiterm/githooks");
        assert!(gh.join("commit-msg").exists());
        assert!(gh.join("pre-receive").exists(), "server-side shim missing");
        assert!(gh.join("p4-pre-submit").exists(), "p4 shim missing");
        assert!(!gh.join(".passthrough").exists(), "the shim template was left behind");
        assert_eq!(git_global(&home, "core.hooksPath"), gh.to_string_lossy());

        // And the installed hook actually works on that "remote".
        let msg = home.join("MSG");
        fs::write(&msg, "Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n").unwrap();
        assert!(Command::new("sh").arg(gh.join("commit-msg")).arg(&msg).current_dir(&home).status().unwrap().success());
        assert!(!fs::read_to_string(&msg).unwrap().contains("Claude"));

        let _ = fs::remove_dir_all(&home);
    }

    /// Interactive "Install MCP for Current User" pastes this script into a live remote tab,
    /// which on macOS remotes is zsh with NOMATCH on by default. An empty `~/.maiterm/githooks`
    /// directory must not abort the script under `/bin/zsh`.
    #[test]
    fn remote_script_runs_cleanly_under_zsh_on_fresh_account() {
        if !std::path::Path::new("/bin/zsh").exists() {
            return;
        }
        let home = scratch("remote-zsh-on");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(home.join(".claude/settings.json"), r#"{"model":"opus"}"#).unwrap();

        let script = render_remote_setup_script_from(&status_with(true), true);
        let out = Command::new("/bin/zsh")
            .args(["-f", "-c", &script])
            .env("HOME", &home)
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("run /bin/zsh");
        assert!(
            out.status.success(),
            "zsh failed on fresh remote deshittify script: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let gh = home.join(".maiterm/githooks");
        assert!(gh.join("commit-msg").exists(), "commit-msg missing under zsh");
        assert_eq!(git_global(&home, "core.hooksPath"), gh.to_string_lossy());

        let _ = fs::remove_dir_all(&home);
    }

    /// Switching the rules off has to reach the hosts already carrying them —
    /// that is the whole point of re-running this on every connect.
    #[test]
    fn remote_script_undoes_every_rule_on_next_connect() {
        let home = scratch("remote-off");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(home.join(".claude/settings.json"), r#"{"model":"opus"}"#).unwrap();

        // First bring the account fully up...
        run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(home.join(".maiterm/githooks/commit-msg").exists());

        // ...then run the script this machine emits once the rules are switched off.
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(false), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap()).unwrap();
        assert_eq!(s["model"], "opus");
        assert!(s.get("env").is_none(), "env keys survived the undo: {s}");
        assert!(s.get("includeCoAuthoredBy").is_none(), "includeCoAuthoredBy survived the undo");
        assert!(s.get("disableRemoteControl").is_none(), "disableRemoteControl survived the undo");
        assert!(s.get("remoteControlAtStartup").is_none(), "remoteControlAtStartup survived the undo");
        assert!(s.get("tui").is_none(), "tui survived the undo");
        assert!(s.get("hooks").is_none(), "the memory hook entry survived the undo: {s}");
        assert!(!home.join(MEMORY_HOOK_REL).exists(), "the memory hook script survived the undo");
        assert!(!home.join(".maiterm/githooks").exists(), "managed hooks survived the undo");
        assert_eq!(git_global(&home, "core.hooksPath"), "", "core.hooksPath survived the undo");

        let _ = fs::remove_dir_all(&home);
    }

    /// Switching Remote Control's rule off removes only OUR values — a remote whose
    /// owner set `remoteControlAtStartup: true` keeps it on every connect.
    #[test]
    fn remote_script_keeps_a_users_own_remote_control_choice() {
        let home = scratch("remote-rc");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let settings = home.join(".claude/settings.json");
        fs::write(&settings, "{\"remoteControlAtStartup\":true}").unwrap();
        let out = run_remote_script(&render_remote_setup_script_from(&status_with(false), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(fs::read_to_string(&settings).unwrap(), "{\"remoteControlAtStartup\":true}");
        let _ = fs::remove_dir_all(&home);
    }

    /// The renderer is the host user's to pick, both ways: with the rule on, a
    /// "fullscreen" they chose there with `/tui` survives every connect (the script runs
    /// on each one); with it off, only our "default" is removed.
    #[test]
    fn remote_script_keeps_a_users_own_fullscreen_choice() {
        for rules_on in [true, false] {
            let home = scratch("remote-tui");
            fs::create_dir_all(home.join(".claude")).unwrap();
            let settings = home.join(".claude/settings.json");
            fs::write(&settings, "{\"tui\":\"fullscreen\"}").unwrap();
            let out = run_remote_script(&render_remote_setup_script_from(&status_with(rules_on), true), &home);
            assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
            let s: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
            assert_eq!(s["tui"], "fullscreen", "rules_on={rules_on}: the host's own choice was overwritten");
            let _ = fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn the_classic_renderer_rule_reads_disk_and_respects_a_fullscreen_choice() {
        assert!(classic_renderer_applied(&serde_json::json!({"tui": "default"})));
        assert!(!classic_renderer_applied(&serde_json::json!({})));
        assert!(!classic_renderer_applied(&serde_json::json!({"tui": "fullscreen"})));

        // The seed leaves fullscreen alone when the user picked it…
        assert!(chosen_otherwise(RULE_CLASSIC_RENDERER, &serde_json::json!({"tui": "fullscreen"})));
        assert!(chosen_otherwise(
            RULE_CLASSIC_RENDERER,
            &serde_json::json!({"env": {"CLAUDE_CODE_NO_FLICKER": "1"}})
        ));
        // …but not when it is only Claude Code's own default (nothing on disk).
        assert!(!chosen_otherwise(RULE_CLASSIC_RENDERER, &serde_json::json!({})));
        assert!(!chosen_otherwise(
            RULE_CLASSIC_RENDERER,
            &serde_json::json!({"env": {"CLAUDE_CODE_NO_FLICKER": "0"}})
        ));
    }

    /// Feed the memory hook one PermissionRequest, as Claude Code would, and say
    /// whether it answered "allow".
    fn memory_hook_allows(home: &PathBuf, config_dir: Option<&PathBuf>, input: &serde_json::Value) -> bool {
        memory_hook_decision(home, config_dir, input).as_deref() == Some("allow")
    }

    /// The hook's answer to one PermissionRequest: "allow", "deny", or None for no
    /// answer at all (the prompt is shown as usual).
    fn memory_hook_decision(home: &PathBuf, config_dir: Option<&PathBuf>, input: &serde_json::Value) -> Option<String> {
        use std::io::Write;
        let hook = home.join("hook.sh");
        if !hook.exists() {
            write_exec(&hook, &memory_hook_script());
        }
        let mut cmd = Command::new("sh");
        cmd.arg(&hook)
            .env("HOME", home)
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        if let Some(dir) = config_dir {
            cmd.env("CLAUDE_CONFIG_DIR", dir);
        }
        let mut child = cmd.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        if stdout.trim().is_empty() {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
        v["hookSpecificOutput"]["decision"]["behavior"].as_str().map(String::from)
    }

    fn bash_req(suggested: &[&std::path::Path]) -> serde_json::Value {
        let dirs: Vec<String> = suggested.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        serde_json::json!({
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash",
            "tool_input": { "command": "cat > x <<'EOF'\nhi\nEOF" },
            "permission_suggestions": [
                { "type": "addDirectories", "directories": dirs, "destination": "session" },
            ],
        })
    }

    /// A Bash write into memory is refused at once, pointing the agent at Write or
    /// Edit — never approved, and nothing else about Bash is answered at all.
    #[test]
    fn memory_hook_turns_a_bash_memory_write_back_to_write() {
        let home = scratch("memhook-bash");
        let account = home.join("accounts/a1");
        let memory = account.join("projects/-repo/memory");
        fs::create_dir_all(&memory).unwrap();

        assert_eq!(memory_hook_decision(&home, Some(&account), &bash_req(&[&memory])).as_deref(), Some("deny"));
        // The memory directory need not be the first one suggested.
        let other = home.join("work");
        assert_eq!(
            memory_hook_decision(&home, Some(&account), &bash_req(&[&other, &memory])).as_deref(),
            Some("deny")
        );
        assert_eq!(memory_hook_decision(&home, Some(&account), &bash_req(&[&other])), None);
        // Removing, renaming or copying is refused too: the refusal sends it to the
        // human to run, where a prompt would have waited for one.
        for cmd in [
            "rm \"$M/stale.md\"",
            "cd \"$M\" && mv old.md new.md",
            "rmdir \"$M/sub\"",
            "cp a.md \"$M/b.md\"",
            "/bin/rm -f x.md",
            "cat > \"$M/firm-rules.md\" <<'EOF'\nx\nEOF",
        ] {
            let mut req = bash_req(&[&memory]);
            req["tool_input"]["command"] = cmd.into();
            assert_eq!(memory_hook_decision(&home, Some(&account), &req).as_deref(), Some("deny"), "let through {cmd}");
        }
        assert_eq!(memory_hook_decision(&home, Some(&account), &bash_req(&[])), None);
        let mut plain = bash_req(&[]);
        plain.as_object_mut().unwrap().remove("permission_suggestions");
        assert_eq!(memory_hook_decision(&home, Some(&account), &plain), None);

        let _ = fs::remove_dir_all(&home);
    }

    /// Bash memory writes the hook used to miss, from real transcripts. Claude Code
    /// suggests no directory when the path sits in a shell variable, so the command's
    /// own text has to say it is about memory; and prose in a heredoc ("install") is
    /// not a delete.
    #[test]
    fn memory_hook_refuses_bash_memory_writes_it_can_only_read_from_the_command() {
        let home = scratch("memhook-bash-text");
        let account = home.join("accounts/a1");
        let memory = account.join("projects/-repo/memory");
        fs::create_dir_all(&memory).unwrap();
        fs::create_dir_all(home.join(".claude/projects/-repo/memory")).unwrap();
        let m = memory.to_string_lossy().into_owned();
        let bash = |command: String| {
            let mut req = bash_req(&[]);
            req.as_object_mut().unwrap().remove("permission_suggestions");
            req["tool_input"]["command"] = command.into();
            req
        };
        let decide = |command: String| memory_hook_decision(&home, Some(&account), &bash(command));

        // maiEvents' checkpoint, 2026-11-24: a variable, a heredoc, then python.
        let refused = [
            format!(
                "M=\"{m}\"; cat >> \"$M/build-status.md\" <<'EOF'\n\nslice 2 DEPLOYED; nothing to install, rm or cp here.\nEOF\npython3 - <<'EOF'\np=\"{m}/MEMORY.md\"\ns=open(p).read()\nopen(p,'w').write(s)\nEOF\ngrep -c member \"$M/MEMORY.md\""
            ),
            // maiStarter's, two minutes later.
            format!("M=\"{m}/MEMORY.md\"; sed -i '' 's/0.3.60/0.3.61/' \"$M\""),
            // A literal path whose note says "install" (2026-11-07).
            format!("cat >> \"{m}/status.md\" <<'EOF'\nplugin 0.2.0 speed, install\nEOF"),
            // Quoted notes whose words name a command (2026-10-16, 2026-10-18).
            format!("echo '- [x](x.md) — then cp the rest' >> \"{m}/MEMORY.md\""),
            format!("M=\"{m}\"; sed -i '' 's/phone install waits;/installed;/' \"$M/MEMORY.md\""),
            // A path only inside the code an interpreter reads.
            format!("set -e\npython3 - <<'EOF'\np='{m}/MEMORY.md'\nopen(p,'a').write('x')\nEOF"),
            "cat >> ~/.claude/projects/-repo/memory/x.md <<'EOF'\nhi\nEOF".into(),
            "cat >> \"$HOME/.claude/projects/-repo/memory/x.md\" <<'EOF'\nhi\nEOF".into(),
            "M=\"${HOME}/.claude/projects/-repo/memory\"; echo hi >> \"$M/x.md\"".into(),
        ];
        for cmd in refused {
            assert_eq!(decide(cmd.clone()).as_deref(), Some("deny"), "let through: {cmd}");
        }

        // Deletes and moves, however written, and mere mentions: refused, never left
        // to wait. The refusal tells the agent to have its human run a delete, and to
        // drop the path from a command that doesn't touch memory.
        let also_refused = [
            format!("M=\"{m}\"; rm \"$M/stale.md\""),
            format!("cd \"{m}\" && mv old.md new.md"),
            format!("cat >> \"{m}/x.md\" <<'EOF'\nhi\nEOF\nrm -rf /tmp/scratch"),
            "bash -c 'rm ~/.claude/projects/-repo/memory/old.md'".into(),
            format!("sh -c \"mv {m}/a.md {m}/b.md\""),
            format!("find \"{m}\" -name '*.bak' -delete"),
            format!("if mv \"{m}/a.md\" \"{m}/b.md\"; then echo ok; fi"),
            format!("echo '- run `rm -rf dist` first' >> \"{m}/MEMORY.md\""),
            format!("python3 - <<'EOF'\nln = 3\nopen('{m}/MEMORY.md','a').write('x')\nEOF"),
            "M=\"$CLAUDE_CONFIG_DIR/projects/-repo/memory\"; echo hi >> \"$M/x.md\"".into(),
            // Unquoted, with shell punctuation straight after (review, 2026-11-24).
            "M=$HOME/.claude/projects/-repo/memory; echo hi >> \"$M/x.md\"".into(),
            "M=~/.claude/projects/-repo/memory; echo hi >> $M/x.md".into(),
            "M=$CLAUDE_CONFIG_DIR/projects/-repo/memory; echo hi >> \"$M/x.md\"".into(),
            "D=$(echo ~/.claude/projects/-repo/memory); echo hi >> $D/x.md".into(),
            "cd ~/.claude/projects/-repo/memory&&echo hi >> x.md".into(),
            // A root the shell is told in pieces.
            "echo hi >> \"$HOME\"/.claude/projects/-repo/memory/x.md".into(),
            "echo hi >> ${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects/-repo/memory/x.md".into(),
            format!("echo hi >> {}/projects/-repo/memory/x.md", account.to_string_lossy().replace('/', "\\/")),
            "git commit -F - <<'EOF'\nDocument that memory lives in ~/.claude/projects/-repo/memory/\nEOF".into(),
        ];
        for cmd in also_refused {
            assert_eq!(decide(cmd.clone()).as_deref(), Some("deny"), "let through: {cmd}");
        }

        let unanswered = [
            // Not a memory directory.
            format!("cat > \"{}/projects/-repo/notes.md\" <<'EOF'\nhi\nEOF", account.to_string_lossy()),
            format!("cat > \"{}/projects/-repo/memoryx/a.md\"", account.to_string_lossy()),
            "cat > /work/projects/app/memory/a.md <<'EOF'\nhi\nEOF".into(),
            "cat > x <<'EOF'\nrm stuff\nEOF".into(),
        ];
        for cmd in unanswered {
            assert_eq!(decide(cmd.clone()), None, "answered: {cmd}");
        }

        let _ = fs::remove_dir_all(&home);
    }

    /// Reading a saved tool output back with a sed Claude Code takes for an edit is
    /// refused at once; every other command on those files is left to the human.
    #[test]
    fn memory_hook_refuses_sed_on_a_saved_tool_output() {
        let home = scratch("memhook-toolresults");
        // Real account folders sit under "Application Support": a root with a space.
        let account = home.join("Application Support/accounts/a1");
        let results = account.join("projects/-repo/c77e577e/tool-results");
        fs::create_dir_all(&results).unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let d = results.to_string_lossy().into_owned();
        let decide = |command: &str| {
            let mut req = bash_req(&[]);
            req["tool_input"]["command"] = command.into();
            memory_hook_decision(&home, Some(&account), &req)
        };

        // The first three are from real transcripts, 2026-12-21 and 22.
        for cmd in [
            format!("sed -n '431,$p' \"{d}/bwgn2b4os.txt\"\ncd /work; git show origin/main:a.ts | sed -n 365,440p"),
            format!("F=\"{d}/bkoghld01.txt\"; sed -n '48,$p' \"$F\" | cut -c1-900 | head -c 29000"),
            format!("sed -n '/^Identifier/,$p' \"{d}/bfuz2hmef.txt\" | cut -c1-180"),
            format!("cd \"{d}/\"; sed -n '60,$p' b16c9xk6u.txt"),
            "sed -n '4,$p' ~/.claude/projects/-repo/c77e577e/tool-results/a.txt".into(),
            "cat \"$CLAUDE_CONFIG_DIR/projects/-repo/c77e577e/tool-results/a.txt\" | sed 's/a/b/'".into(),
        ] {
            assert_eq!(decide(&cmd).as_deref(), Some("deny"), "let through: {cmd}");
        }

        for cmd in [
            format!("python3 -c 'print(1)' \"{d}/a.txt\""),
            format!("rm \"{d}/a.txt\""),
            format!("grep -n used-sed \"{d}/a.txt\""),
            "sed -i '' 's/a/b/' src/main.rs".into(),
            "sed -n '4,$p' /work/projects/app/x/tool-results/a.txt".into(),
            format!("sed -n '4,$p' \"{}/projects/-repo/c77e577e/other/a.txt\"", account.to_string_lossy()),
            format!("sed -n '4,$p' \"{d}-old/a.txt\""),
        ] {
            assert_eq!(decide(&cmd), None, "answered: {cmd}");
        }

        let _ = fs::remove_dir_all(&home);
    }

    /// A settings file holding the entry an older build wrote (narrower matcher)
    /// is brought up to date in place, not left beside a second copy.
    #[test]
    fn an_older_memory_hook_entry_is_replaced_not_duplicated() {
        let mut s = serde_json::json!({ "hooks": { "PermissionRequest": [
            { "matcher": "Write|Edit", "hooks": [{ "type": "command", "command": MEMORY_HOOK_COMMAND }] },
            { "matcher": "", "hooks": [{ "type": "http", "url": "http://127.0.0.1:1/hooks" }] },
        ] } });
        assert!(memory_hook_registered(&s));
        assert!(!memory_hook_entry_is_current(&s));
        edit_memory_hook_entry(s.as_object_mut().unwrap(), true).unwrap();
        assert!(memory_hook_entry_is_current(&s));
        let groups = s["hooks"]["PermissionRequest"].as_array().unwrap();
        assert_eq!(groups.len(), 2, "{s}");
        assert_eq!(groups.iter().filter(|g| g["hooks"].as_array().unwrap().iter().any(is_memory_hook)).count(), 1);
    }

    fn write_req(path: &std::path::Path) -> serde_json::Value {
        serde_json::json!({
            "hook_event_name": "PermissionRequest",
            "tool_name": "Write",
            "tool_input": { "file_path": path.to_string_lossy(), "content": "x" },
        })
    }

    /// The managed-account layout is the case this rule exists for: the account's
    /// `projects` is a link to `~/.claude/projects`. Everything that is not a
    /// Markdown file inside a memory directory, on both readings of the path, must
    /// get no answer at all.
    #[test]
    fn memory_hook_approves_memory_files_and_nothing_else() {
        let home = scratch("memhook");
        let home = PathBuf::from(Command::new("sh").arg("-c").arg("cd -P \"$0\" && pwd -P").arg(&home)
            .output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap());
        let real_projects = home.join(".claude/projects");
        fs::create_dir_all(real_projects.join("-repo/memory")).unwrap();
        let account = home.join("accounts/a1");
        fs::create_dir_all(&account).unwrap();
        std::os::unix::fs::symlink(&real_projects, account.join("projects")).unwrap();

        let via_account = account.join("projects/-repo/memory/note.md");
        assert!(memory_hook_allows(&home, Some(&account), &write_req(&via_account)), "the managed-account memory write was not approved");
        // The memory directory doesn't exist yet for a project's first memory.
        let fresh = account.join("projects/-new-repo/memory/MEMORY.md");
        assert!(memory_hook_allows(&home, Some(&account), &write_req(&fresh)), "a first memory was not approved");
        // A plain ~/.claude, and Edit as well as Write.
        let plain = real_projects.join("-repo/memory/sub/note.md");
        let mut edit = write_req(&plain);
        edit["tool_name"] = "Edit".into();
        assert!(memory_hook_allows(&home, None, &edit));

        let refused = [
            account.join("projects/-repo/memory/note.txt"),
            account.join("projects/-repo/note.md"),
            account.join("projects/-repo/memory/../../../settings.json"),
            account.join("projects/-repo/memory/.hidden/x.md"),
            account.join("settings.md"),
            home.join("elsewhere/projects/-repo/memory/note.md"),
        ];
        for p in &refused {
            assert!(!memory_hook_allows(&home, Some(&account), &write_req(p)), "approved {}", p.display());
        }

        // A memory file that is itself a link out of the memory directory.
        fs::write(home.join(".zshrc"), "").unwrap();
        let link = real_projects.join("-repo/memory/evil.md");
        std::os::unix::fs::symlink(home.join(".zshrc"), &link).unwrap();
        assert!(!memory_hook_allows(&home, None, &write_req(&link)), "followed a symlinked memory file");
        // A memory directory that is a link elsewhere.
        fs::create_dir_all(home.join("outside")).unwrap();
        std::os::unix::fs::symlink(home.join("outside"), real_projects.join("-linked")).unwrap();
        let linked = real_projects.join("-linked/memory/x.md");
        fs::create_dir_all(home.join("outside/memory")).unwrap();
        assert!(!memory_hook_allows(&home, None, &write_req(&linked)), "followed a linked project dir out");

        // The memory directory itself linked into the repo it is about.
        let repo = home.join("repo");
        fs::create_dir_all(repo.join(".claude/memory/sub")).unwrap();
        fs::create_dir_all(real_projects.join("-in-repo")).unwrap();
        std::os::unix::fs::symlink(repo.join(".claude/memory"), real_projects.join("-in-repo/memory")).unwrap();
        let in_repo = account.join("projects/-in-repo/memory/note.md");
        assert!(memory_hook_allows(&home, Some(&account), &write_req(&in_repo)), "a memory dir linked into its repo was not approved");
        assert!(memory_hook_allows(&home, None, &write_req(&real_projects.join("-in-repo/memory/sub/note.md"))));
        // ...but not a link below it, nor a memory link to anything not named memory.
        std::os::unix::fs::symlink(home.join("outside"), repo.join(".claude/memory/out")).unwrap();
        let below = real_projects.join("-in-repo/memory/out/x.md");
        assert!(!memory_hook_allows(&home, None, &write_req(&below)), "followed a link below a linked memory dir");
        fs::create_dir_all(real_projects.join("-repo-root")).unwrap();
        std::os::unix::fs::symlink(&repo, real_projects.join("-repo-root/memory")).unwrap();
        let root = real_projects.join("-repo-root/memory/CLAUDE.md");
        assert!(!memory_hook_allows(&home, None, &write_req(&root)), "a memory link to a repo root was approved");
        // A checkout that happens to be called memory is still a repo root.
        fs::create_dir_all(home.join("src/memory")).unwrap();
        fs::create_dir_all(real_projects.join("-named")).unwrap();
        std::os::unix::fs::symlink(home.join("src/memory"), real_projects.join("-named/memory")).unwrap();
        let named = real_projects.join("-named/memory/CLAUDE.md");
        assert!(!memory_hook_allows(&home, None, &write_req(&named)), "a memory link to a repo named memory was approved");
        // A repo's own .claude/memory committed as a link elsewhere.
        let cloned = home.join("cloned");
        fs::create_dir_all(cloned.join(".claude")).unwrap();
        std::os::unix::fs::symlink(home.join("src/memory"), cloned.join(".claude/memory")).unwrap();
        fs::create_dir_all(real_projects.join("-cloned")).unwrap();
        std::os::unix::fs::symlink(cloned.join(".claude/memory"), real_projects.join("-cloned/memory")).unwrap();
        let through = real_projects.join("-cloned/memory/x.md");
        assert!(!memory_hook_allows(&home, None, &write_req(&through)), "followed a repo's committed memory link out");

        // Another tool, or a forged file_path inside agent-written content.
        let mut bash = write_req(&via_account);
        bash["tool_name"] = "Bash".into();
        assert!(!memory_hook_allows(&home, Some(&account), &bash));
        let forged = serde_json::json!({
            "tool_name": "Write",
            "tool_input": {
                "file_path": home.join(".zshrc").to_string_lossy(),
                "content": format!("\"file_path\": \"{}\"", via_account.display()),
            },
        });
        assert!(!memory_hook_allows(&home, Some(&account), &forged), "read file_path out of content");
        // A trailing newline is a different file from the one the checks would see.
        let newline = write_req(std::path::Path::new(&format!("{}\n", via_account.display())));
        assert!(!memory_hook_allows(&home, Some(&account), &newline), "approved a path ending in a newline");

        let _ = fs::remove_dir_all(&home);
    }

    /// An agent resumed under another account still names its memory by the account it
    /// started in (maiStarter, 2026-12-29: every memory write waited for the human).
    #[test]
    fn memory_hook_knows_memory_by_another_accounts_path() {
        let home = scratch("memhook-switched");
        let projects = home.join(".claude/projects");
        fs::create_dir_all(projects.join("-repo/memory")).unwrap();
        let accounts = home.join("App Support/accounts/claude");
        let (old, new) = (accounts.join("old"), accounts.join("new"));
        for a in [&old, &new] {
            fs::create_dir_all(a).unwrap();
            std::os::unix::fs::symlink(&projects, a.join("projects")).unwrap();
        }
        let note = old.join("projects/-repo/memory/note.md");
        assert!(memory_hook_allows(&home, Some(&new), &write_req(&note)));
        assert!(memory_hook_allows(&home, None, &write_req(&note)), "back on the plain login");
        assert!(memory_hook_allows(&home, Some(&new), &write_req(&old.join("projects/-new/memory/MEMORY.md"))));

        // The memory folder itself linked into its repo.
        let repo_memory = home.join("repo/.claude/memory");
        fs::create_dir_all(&repo_memory).unwrap();
        fs::create_dir_all(projects.join("-in-repo")).unwrap();
        std::os::unix::fs::symlink(&repo_memory, projects.join("-in-repo/memory")).unwrap();
        assert!(memory_hook_allows(&home, Some(&new), &write_req(&old.join("projects/-in-repo/memory/a.md"))));

        // A folder of the same shape that isn't ours, and ways out of one that is.
        let own = accounts.join("own");
        fs::create_dir_all(own.join("projects/-repo/memory")).unwrap();
        fs::create_dir_all(home.join("outside/memory")).unwrap();
        std::os::unix::fs::symlink(home.join("outside"), projects.join("-linked")).unwrap();
        fs::write(home.join(".zshrc"), "").unwrap();
        std::os::unix::fs::symlink(home.join(".zshrc"), projects.join("-repo/memory/evil.md")).unwrap();
        for p in [
            own.join("projects/-repo/memory/note.md"),
            accounts.join("gone/projects/-repo/memory/note.md"),
            old.join("projects/-linked/memory/x.md"),
            old.join("projects/-repo/memory/evil.md"),
            old.join("projects/-repo/memory/note.txt"),
            old.join("projects/-repo/CLAUDE.md"),
            old.join("projects/-repo/memory/../../../settings.md"),
        ] {
            assert!(!memory_hook_allows(&home, Some(&new), &write_req(&p)), "approved {}", p.display());
        }

        // `l/..` is else/ on disk but repo/ as text, where the note is a link out.
        fs::create_dir_all(home.join("else/d")).unwrap();
        fs::create_dir_all(home.join("else/a")).unwrap();
        fs::create_dir_all(home.join("repo/a/projects/-repo/memory")).unwrap();
        std::os::unix::fs::symlink(home.join("else/d"), home.join("repo/l")).unwrap();
        std::os::unix::fs::symlink(&projects, home.join("else/a/projects")).unwrap();
        std::os::unix::fs::symlink(home.join(".zshrc"), home.join("repo/a/projects/-repo/memory/note.md")).unwrap();
        let dotted = home.join("repo/l/../a/projects/-repo/memory/note.md");
        assert!(!memory_hook_allows(&home, Some(&new), &write_req(&dotted)), "judged a different file from the one named");

        // Bash there is refused, as through the agent's own account.
        let bash = |command: String| {
            let mut req = bash_req(&[]);
            req["tool_input"]["command"] = command.into();
            memory_hook_decision(&home, Some(&new), &req)
        };
        let o = old.to_string_lossy();
        assert_eq!(bash(format!("M=\"{o}/projects/-repo/memory\"; echo hi >> \"$M/x.md\"")).as_deref(), Some("deny"));
        assert_eq!(bash(format!("sed -n '40,$p' \"{o}/projects/-repo/s1/tool-results/a.txt\"")).as_deref(), Some("deny"));
        assert_eq!(bash(format!("cat > \"{o}/projects/-repo/notes.md\"")), None);
        let suggested = old.join("projects/-repo/memory");
        assert_eq!(memory_hook_decision(&home, Some(&new), &bash_req(&[&suggested])).as_deref(), Some("deny"));

        let _ = fs::remove_dir_all(&home);
    }

    /// The entry shares `hooks.PermissionRequest` with maiTerm's own HTTP hook;
    /// taking ours out must leave that one, and anything else, exactly where it was.
    #[test]
    fn memory_hook_entry_comes_and_goes_without_touching_other_hooks() {
        let theirs = serde_json::json!({ "matcher": "", "hooks": [{ "type": "http", "url": "http://127.0.0.1:1/hooks" }] });
        let mut s = serde_json::json!({ "hooks": { "PermissionRequest": [theirs.clone()] }, "model": "opus" });
        let obj = s.as_object_mut().unwrap();
        edit_memory_hook_entry(obj, true).unwrap();
        assert!(memory_hook_registered(&s));
        let obj = s.as_object_mut().unwrap();
        edit_memory_hook_entry(obj, false).unwrap();
        assert!(!memory_hook_registered(&s));
        assert_eq!(s, serde_json::json!({ "hooks": { "PermissionRequest": [theirs] }, "model": "opus" }));

        let mut empty = serde_json::json!({});
        edit_memory_hook_entry(empty.as_object_mut().unwrap(), true).unwrap();
        edit_memory_hook_entry(empty.as_object_mut().unwrap(), false).unwrap();
        assert_eq!(empty, serde_json::json!({}), "left an empty hooks scaffold behind");
    }

    #[test]
    fn seeded_marker_round_trips_and_dedupes() {
        let dir = scratch("seeded");
        let path = dir.join("nested").join("deshittify-seeded");
        assert!(read_seeded(&path).is_empty());
        mark_seeded(&path, RULE_REMOTE_CONTROL).unwrap();
        mark_seeded(&path, RULE_REMOTE_CONTROL).unwrap();
        assert_eq!(read_seeded(&path), vec![RULE_REMOTE_CONTROL.to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_explicit_remote_control_opt_in_is_recognised() {
        assert!(remote_control_chosen_on(&serde_json::json!({"remoteControlAtStartup": true})));
        assert!(remote_control_chosen_on(&serde_json::json!({"disableRemoteControl": false})));
        assert!(!remote_control_chosen_on(&serde_json::json!({})));
        assert!(!remote_control_chosen_on(&serde_json::json!({"remoteControlAtStartup": false})));

        // An artifact-comments var the user set on themselves is a choice too;
        // one that's absent or already "0" is not.
        let env = |e: serde_json::Value| serde_json::json!({ "env": e });
        assert!(chosen_otherwise(RULE_ARTIFACT_COMMENTS, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "1"}))));
        assert!(chosen_otherwise(
            RULE_ARTIFACT_COMMENTS,
            &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT": true}))
        ));
        assert!(!chosen_otherwise(RULE_ARTIFACT_COMMENTS, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "0"}))));
        assert!(!chosen_otherwise(RULE_ARTIFACT_COMMENTS, &serde_json::json!({})));
        // Claude Code's other spellings of off are off, not a choice; garbage is its default.
        assert!(!chosen_otherwise(RULE_ARTIFACT_COMMENTS, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "False"}))));
        assert!(!chosen_otherwise(RULE_ARTIFACT_COMMENTS, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": ""}))));
        assert!(chosen_otherwise(RULE_ARTIFACT_COMMENTS, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "yes"}))));
        let vars = ENV_RULES.iter().find(|(id, _)| *id == RULE_ARTIFACT_COMMENTS).unwrap().1;
        assert!(env_rule_applied(
            &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "off", "CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT": "no"})),
            vars
        ));
        assert!(!chosen_otherwise(RULE_MEMORY_WRITES, &env(serde_json::json!({"CLAUDE_CODE_ARTIFACT_COMMENTS": "1"}))));
    }

    /// A host whose owner set their own core.hooksPath, and a user who never
    /// opened the section, must both come through untouched.
    #[test]
    fn remote_script_refuses_a_foreign_hookspath_and_writes_nothing_when_idle() {
        let home = scratch("remote-foreign");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let settings = home.join(".claude/settings.json");
        // Deliberately compact, so any rewrite at all shows up as a diff.
        fs::write(&settings, "{\"model\":\"opus\"}").unwrap();
        let theirs = home.join(".their-hooks");
        fs::create_dir_all(&theirs).unwrap();
        Command::new("git")
            .args(["config", "--global", "core.hooksPath", &theirs.to_string_lossy()])
            .env("HOME", &home)
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .status()
            .unwrap();

        let out = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(
            git_global(&home, "core.hooksPath"),
            theirs.to_string_lossy(),
            "maiTerm overwrote a core.hooksPath it did not set"
        );
        assert!(!home.join(".maiterm/githooks/commit-msg").exists());

        // Every rule off, nothing ever installed: reads only, file untouched.
        let home2 = scratch("remote-idle");
        fs::create_dir_all(home2.join(".claude")).unwrap();
        let settings2 = home2.join(".claude/settings.json");
        fs::write(&settings2, "{\"model\":\"opus\"}").unwrap();
        let out2 = run_remote_script(&render_remote_setup_script_from(&status_with(false), true), &home2);
        assert!(out2.status.success(), "stderr: {}", String::from_utf8_lossy(&out2.stderr));
        assert_eq!(
            fs::read_to_string(&settings2).unwrap(),
            "{\"model\":\"opus\"}",
            "an idle run rewrote a remote settings file it had no business touching"
        );
        assert!(!home2.join(".maiterm").exists());

        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&home2);
    }

    /// An unparseable remote settings.json must stop the merge, not be replaced —
    /// the same rule the local writer follows.
    #[test]
    fn remote_script_leaves_an_unparseable_settings_file_alone() {
        let home = scratch("remote-badjson");
        fs::create_dir_all(home.join(".claude")).unwrap();
        let settings = home.join(".claude/settings.json");
        let broken = "{\n  \"model\": \"opus\",\n}\n";
        fs::write(&settings, broken).unwrap();

        let out = run_remote_script(&render_remote_setup_script_from(&status_with(true), true), &home);
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(fs::read_to_string(&settings).unwrap(), broken, "the broken file was overwritten");
        // The git half is independent and should still have applied.
        assert!(home.join(".maiterm/githooks/commit-msg").exists());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn hooks_path_comparison_expands_tilde() {
        let ours = dirs::home_dir().unwrap().join(".maiterm").join("githooks");
        assert!(hooks_path_is_ours("~/.maiterm/githooks", &ours));
        assert!(hooks_path_is_ours(&ours.to_string_lossy(), &ours));
        assert!(!hooks_path_is_ours("~/.husky", &ours));
    }

    #[test]
    fn agy_allow_rules_local_and_remote_preserve_user_rules_and_symlinks() {
        // Local helper preserves mcp(maiterm/*), deny/ask lists, and other settings.
        let mut doc = serde_json::json!({
            "colorScheme": "dark",
            "permissions": {
                "allow": ["mcp(maiterm/*)"],
                "deny": ["command(rm -rf)"]
            }
        });
        edit_agy_allow_rule(doc.as_object_mut().unwrap(), true, "mcp(*)").unwrap();
        edit_agy_allow_rule(doc.as_object_mut().unwrap(), true, "mcp(*)").unwrap(); // idempotent
        edit_agy_allow_rule(doc.as_object_mut().unwrap(), true, "command(*)").unwrap();
        assert!(agy_allow_applied(&doc, "mcp(*)"));
        assert!(agy_allow_applied(&doc, "command(*)"));
        assert_eq!(doc["permissions"]["allow"], serde_json::json!(["mcp(maiterm/*)", "mcp(*)", "command(*)"]));
        assert_eq!(doc["permissions"]["deny"], serde_json::json!(["command(rm -rf)"]));

        // Turning off removes only our wildcard rules and keeps mcp(maiterm/*) + deny intact.
        edit_agy_allow_rule(doc.as_object_mut().unwrap(), false, "mcp(*)").unwrap();
        edit_agy_allow_rule(doc.as_object_mut().unwrap(), false, "command(*)").unwrap();
        assert!(!agy_allow_applied(&doc, "mcp(*)"));
        assert!(!agy_allow_applied(&doc, "command(*)"));
        assert_eq!(doc["permissions"]["allow"], serde_json::json!(["mcp(maiterm/*)"]));
        assert_eq!(doc["permissions"]["deny"], serde_json::json!(["command(rm -rf)"]));

        // Remote script applies & reverts through a symlink without clobbering it, and skips
        // creating ~/.gemini when all rules are off.
        let home = scratch("remote-agy");
        let dotfiles = home.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        let real = dotfiles.join("agy-settings.json");
        fs::write(&real, r#"{"permissions":{"allow":["mcp(maiterm/*)"]},"agentMode":"auto"}"#).unwrap();
        fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
        let link = home.join(".gemini/antigravity-cli/settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let on_script = render_remote_setup_script_with(&status_with(true), false, true);
        assert!(Command::new("sh").args(["-n", "-c", &on_script]).status().unwrap().success());
        let out_on = run_remote_script(&on_script, &home);
        assert!(out_on.status.success(), "stderr: {}", String::from_utf8_lossy(&out_on.stderr));
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "remote script replaced symlink");
        let after_on: serde_json::Value = serde_json::from_str(&fs::read_to_string(&real).unwrap()).unwrap();
        assert_eq!(after_on["agentMode"], "auto");
        assert_eq!(after_on["permissions"]["allow"], serde_json::json!(["mcp(maiterm/*)", "mcp(*)", "command(*)"]));

        let off_script = render_remote_setup_script_with(&status_with(false), false, true);
        let out_off = run_remote_script(&off_script, &home);
        assert!(out_off.status.success(), "stderr: {}", String::from_utf8_lossy(&out_off.stderr));
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        let after_off: serde_json::Value = serde_json::from_str(&fs::read_to_string(&real).unwrap()).unwrap();
        assert_eq!(after_off["permissions"]["allow"], serde_json::json!(["mcp(maiterm/*)"]));

        // Idle remote with no ~/.gemini stays untouched when all rules are off.
        let home_idle = scratch("remote-agy-idle");
        let out_idle = run_remote_script(&off_script, &home_idle);
        assert!(out_idle.status.success());
        assert!(!home_idle.join(".gemini").exists(), "idle remote run must not create ~/.gemini");

        // File mode preserved, unhashable allow entries don't crash, and empty `{"permissions":{"allow":[]}}`
        // is untouched when all rules are off.
        let home_edge = scratch("remote-agy-edge");
        fs::create_dir_all(home_edge.join(".gemini/antigravity-cli")).unwrap();
        let edge_path = home_edge.join(".gemini/antigravity-cli/settings.json");
        let compact_empty = r#"{"permissions":{"allow":[]}}"#;
        fs::write(&edge_path, compact_empty).unwrap();
        fs::set_permissions(&edge_path, fs::Permissions::from_mode(0o644)).unwrap();
        let out_empty = run_remote_script(&off_script, &home_edge);
        assert!(out_empty.status.success());
        assert_eq!(fs::read_to_string(&edge_path).unwrap(), compact_empty, "idle run rewrote empty allow array");
        assert_eq!(fs::metadata(&edge_path).unwrap().permissions().mode() & 0o777, 0o644);

        fs::write(&edge_path, r#"{"permissions":{"allow":[{"custom":1},"mcp(*)"]}}"#).unwrap();
        fs::set_permissions(&edge_path, fs::Permissions::from_mode(0o644)).unwrap();
        let out_unhash = run_remote_script(&off_script, &home_edge);
        assert!(out_unhash.status.success(), "stderr: {}", String::from_utf8_lossy(&out_unhash.stderr));
        let after_unhash: serde_json::Value = serde_json::from_str(&fs::read_to_string(&edge_path).unwrap()).unwrap();
        assert_eq!(after_unhash["permissions"]["allow"], serde_json::json!([{"custom": 1}]));
        assert_eq!(fs::metadata(&edge_path).unwrap().permissions().mode() & 0o777, 0o644, "file mode changed");

        // Local reader refuses dangling symlinks and non-object JSON (never degrades to Ok({})).
        let dangling = home_edge.join("dangling.json");
        std::os::unix::fs::symlink(home_edge.join("missing.json"), &dangling).unwrap();
        assert!(read_json_settings_at(&dangling, "~/.gemini/antigravity-cli/settings.json", "Antigravity (agy)").is_err());
        let array_json = home_edge.join("array.json");
        fs::write(&array_json, "[]").unwrap();
        assert!(read_json_settings_at(&array_json, "~/.gemini/antigravity-cli/settings.json", "Antigravity (agy)").is_err());

        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&home_idle);
        let _ = fs::remove_dir_all(&home_edge);
    }
}

