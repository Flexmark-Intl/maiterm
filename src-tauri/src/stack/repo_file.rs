//! Repo-checked-in stack files (`maiterm.yml` / `maiterm.yaml` and `solo.yml` / `solo.yaml`).
//!
//! `Workspace.stack` stays the source of truth (no file watcher, no branch-switch overwrites):
//! - **Import**: `suggest_stack` reads `maiterm.yml` / `solo.yml` ahead of `package.json`,
//!   `Procfile`, compose, `justfile`, and `Makefile`, and `detect_repo_stack_file` lets an
//!   empty-stack workspace offer a one-click import prompt.
//! - **Save to repo**: explicit export writes a portable `maiterm.yml` with repo-relative
//!   `cwd` paths, no runtime/local fields, and env var values withheld by default unless
//!   explicitly opted in by the human (matching Workspace Share's secret posture).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::stack::placeholders::valid_env_key;
use crate::state::Service;

pub const MAITERM_FILE_NAMES: &[&str] = &["maiterm.yml", "maiterm.yaml"];
pub const SOLO_FILE_NAMES: &[&str] = &["solo.yml", "solo.yaml"];
pub const EXPORT_FILE_NAME: &str = "maiterm.yml";
const MAX_REPO_FILE_BYTES: u64 = 256 * 1024;

/// Read a repo stack file with an upper size cap (256 KiB) so automatic detection never
/// loads pathological or non-regular files into memory.
pub fn read_repo_file_bounded(path: &Path) -> Option<String> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_REPO_FILE_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_REPO_FILE_BYTES) as usize);
    file.take(MAX_REPO_FILE_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_REPO_FILE_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn has_disallowed_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoFileKind {
    Maiterm,
    Solo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoService {
    pub name: String,
    pub command: String,
    /// Relative path inside the repo directory, if declared.
    pub rel_cwd: Option<String>,
    pub env: Vec<(String, String)>,
    pub auto_start: Option<bool>,
    pub restart: Option<String>,
    pub ready_pattern: Option<String>,
}

/// Detection result for an empty-stack workspace opening inside a repo with a stack file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedRepoStack {
    pub file_name: String,
    pub path: String,
    pub dir: String,
    pub service_count: usize,
}

/// One service chosen for export into `maiterm.yml`.
#[derive(Debug, Clone, Deserialize)]
pub struct ExportServiceChoice {
    pub id: String,
    /// Env var names whose values the human explicitly opted to include; all other env vars
    /// on the service are written as empty-string placeholders (`KEY: ""`) so secrets never
    /// leak into git by accident.
    #[serde(default)]
    pub include_env_values: Vec<String>,
}

/// Eligibility and metadata for a workspace service shown in the "Save to repo" modal.
#[derive(Debug, Clone, Serialize)]
pub struct ExportServiceStatus {
    pub id: String,
    pub name: String,
    /// Relative POSIX path under the chosen directory, or `None` when outside it.
    pub rel_cwd: Option<String>,
    /// `None` if eligible; otherwise why it cannot be saved into this directory.
    pub ineligible_reason: Option<String>,
    pub env_names: Vec<String>,
}

/// Result of previewing a `maiterm.yml` export for a workspace and target directory.
#[derive(Debug, Clone, Serialize)]
pub struct SaveStackPreview {
    pub dir: String,
    pub target_path: String,
    pub exists: bool,
    pub services: Vec<ExportServiceStatus>,
    pub yaml: String,
    pub included_count: usize,
}

/// Parse a `maiterm.yml` (`services:` or `processes:`) or `solo.yml` (`processes:`) file.
///
/// Hand-rolled minimal YAML subset parser (matching `commands/stack.rs` — zero YAML crate):
/// handles indentation-nested blocks, quoted/unquoted scalars, single/double quotes with
/// standard escapes, comments (without stripping `#` inside quotes), `env:` as either a
/// mapping (`KEY: val`) or a sequence (`- KEY=val`), and ignores unknown keys/blocks.
pub fn parse_repo_stack(text: &str, kind: RepoFileKind) -> Vec<RepoService> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut in_section = false;
    let mut service_indent: Option<usize> = None;
    let mut field_indent: Option<usize> = None;
    let mut env_key_indent: Option<usize> = None;
    let mut env_child_indent: Option<usize> = None;
    let mut skip_indent: Option<usize> = None;

    let mut current: Option<Builder> = None;

    for raw in text.lines() {
        let trimmed_start = raw.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }
        let indent = raw.len() - trimmed_start.len();
        let line = strip_inline_comment(trimmed_start).trim_end();
        if line.is_empty() {
            continue;
        }

        // Skip lines nested inside an unknown block (e.g. Solo's `restart_when_changed:` list).
        if let Some(si) = skip_indent {
            if indent > si {
                continue;
            }
            skip_indent = None;
        }

        if indent == 0 {
            flush_builder(&mut current, &mut out);
            env_key_indent = None;
            env_child_indent = None;
            service_indent = None;
            field_indent = None;

            if let Some((key, rest)) = split_yaml_kv(line) {
                let k = unquote_scalar(key);
                if rest.trim().is_empty() {
                    in_section = match kind {
                        RepoFileKind::Maiterm => k == "services" || k == "processes",
                        RepoFileKind::Solo => k == "processes",
                    };
                } else {
                    in_section = false;
                }
            } else {
                in_section = false;
            }
            continue;
        }

        if !in_section {
            continue;
        }

        let si = *service_indent.get_or_insert(indent);
        if indent < si {
            // Dedented out of the section (malformed indentation).
            flush_builder(&mut current, &mut out);
            in_section = false;
            env_key_indent = None;
            env_child_indent = None;
            continue;
        }

        if indent == si {
            flush_builder(&mut current, &mut out);
            env_key_indent = None;
            env_child_indent = None;
            field_indent = None;

            if let Some((key, rest)) = split_yaml_kv(line) {
                let name = unquote_scalar(key).trim().to_string();
                if !name.is_empty() && !has_disallowed_control(&name) && rest.trim().is_empty() {
                    current = Some(Builder::new(name));
                } else if !name.is_empty() && !has_disallowed_control(&name) {
                    // Shorthand `web: npm run dev`
                    let trimmed_rest = rest.trim();
                    if is_yaml_block_scalar(trimmed_rest) {
                        skip_indent = Some(indent);
                    } else {
                        let cmd = unquote_scalar(trimmed_rest);
                        if !cmd.is_empty() && !has_disallowed_control(&cmd) {
                            let mut b = Builder::new(name);
                            b.command = Some(cmd);
                            current = Some(b);
                        }
                    }
                }
            }
            continue;
        }

        let Some(builder) = current.as_mut() else {
            continue;
        };

        // Inside an `env:` block?
        // Mapping entries must be strictly deeper than the `env:` key (`indent > eki`);
        // sequence items (`- KEY=VAL`) may be either strictly deeper or flush at `indent == eki`.
        // An empty `env:` followed by a sibling field at `indent == eki` (not starting with `-`)
        // exits the `env:` block so the sibling field is parsed normally.
        if let Some(eki) = env_key_indent {
            if indent < eki {
                env_key_indent = None;
                env_child_indent = None;
            } else if indent == eki {
                if let Some(item) = strip_yaml_seq_dash(line) {
                    if env_child_indent.is_none() || env_child_indent == Some(eki) {
                        env_child_indent = Some(eki);
                        parse_env_seq_item(item, builder);
                        continue;
                    }
                }
                env_key_indent = None;
                env_child_indent = None;
            } else {
                let eci = *env_child_indent.get_or_insert(indent);
                if indent == eci {
                    if let Some(item) = strip_yaml_seq_dash(line) {
                        parse_env_seq_item(item, builder);
                    } else if let Some((k, v)) = split_yaml_kv(line) {
                        let k = unquote_scalar(k);
                        let k = k.trim();
                        let val = unquote_scalar(v.trim());
                        if valid_env_key(k) && !has_disallowed_control(&val) {
                            builder.set_env(k.to_string(), val);
                        }
                    }
                }
                continue;
            }
        }

        let fi = *field_indent.get_or_insert(indent);
        if indent != fi {
            continue;
        }

        let Some((raw_key, raw_val)) = split_yaml_kv(line) else {
            continue;
        };
        let key = unquote_scalar(raw_key);
        let val = raw_val.trim();

        match key.as_str() {
            "command" => {
                if is_yaml_block_scalar(val) {
                    skip_indent = Some(indent);
                    builder.command = None;
                } else {
                    let v = unquote_scalar(val);
                    if !v.is_empty() && !has_disallowed_control(&v) {
                        builder.command = Some(v);
                    } else if !v.is_empty() {
                        builder.command = None;
                    }
                }
            }
            "cwd" | "working_dir" => {
                if is_yaml_block_scalar(val) {
                    skip_indent = Some(indent);
                    // Reject the service instead of silently falling back to the repo root.
                    builder.rel_cwd = Some("/".to_string());
                } else {
                    let v = unquote_scalar(val);
                    if !v.is_empty() {
                        // Keep even malformed/control-char values so `resolve_repo_cwd` rejects the
                        // service instead of silently running it in the repo root.
                        builder.rel_cwd = Some(v);
                    }
                }
            }
            "auto_start" => {
                if let Some(b) = parse_yaml_bool(val) {
                    builder.auto_start = Some(b);
                }
            }
            "restart" => {
                let v = unquote_scalar(val);
                if v == "never" || v == "on_crash" {
                    builder.restart = Some(v);
                }
            }
            "auto_restart" => {
                if let Some(b) = parse_yaml_bool(val) {
                    builder.restart = Some(if b { "on_crash" } else { "never" }.to_string());
                }
            }
            "ready_pattern" => {
                if is_yaml_block_scalar(val) {
                    skip_indent = Some(indent);
                } else {
                    let v = unquote_scalar(val);
                    if !v.is_empty() && !has_disallowed_control(&v) {
                        builder.ready_pattern = Some(v);
                    }
                }
            }
            "env" => {
                if val.is_empty() {
                    env_key_indent = Some(indent);
                    env_child_indent = None;
                } else if val != "{}" && val != "[]" {
                    skip_indent = Some(indent);
                }
            }
            _ => {
                // Unknown field (e.g. Solo's `restart_when_changed`, `icon`, etc.) — skip its children.
                if val.is_empty() || is_yaml_block_scalar(val) {
                    skip_indent = Some(indent);
                }
            }
        }
    }

    flush_builder(&mut current, &mut out);
    out
}

/// Strip a YAML sequence indicator (`-` at EOL or followed by whitespace), rejecting `-FOO=bar`.
fn strip_yaml_seq_dash(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('-')?;
    if rest.is_empty() || rest.as_bytes()[0].is_ascii_whitespace() {
        Some(rest)
    } else {
        None
    }
}

/// Unquoted YAML block scalar indicators (`|`, `>`, `|-`, `|+`, `>-`, `>+`) are not supported
/// as single-line commands/paths; skip their indented body instead of keeping literal `"|"` / `">"`.
fn is_yaml_block_scalar(raw_val: &str) -> bool {
    matches!(raw_val, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

fn parse_env_seq_item(item: &str, builder: &mut Builder) {
    let unquoted = unquote_scalar(item.trim());
    if let Some((k, v)) = unquoted.split_once('=') {
        let k = k.trim();
        if valid_env_key(k) && !has_disallowed_control(v) {
            builder.set_env(k.to_string(), v.to_string());
        }
    }
}

#[derive(Debug)]
struct Builder {
    name: String,
    command: Option<String>,
    rel_cwd: Option<String>,
    env: Vec<(String, String)>,
    auto_start: Option<bool>,
    restart: Option<String>,
    ready_pattern: Option<String>,
}

impl Builder {
    fn new(name: String) -> Self {
        Self {
            name,
            command: None,
            rel_cwd: None,
            env: Vec::new(),
            auto_start: None,
            restart: None,
            ready_pattern: None,
        }
    }

    fn set_env(&mut self, key: String, val: String) {
        if let Some(slot) = self.env.iter_mut().find(|(k, _)| k == &key) {
            slot.1 = val;
        } else {
            self.env.push((key, val));
        }
    }
}

fn flush_builder(slot: &mut Option<Builder>, out: &mut Vec<RepoService>) {
    let Some(b) = slot.take() else { return };
    let Some(command) = b.command else { return };
    if b.name.trim().is_empty() || command.trim().is_empty() {
        return;
    }
    out.push(RepoService {
        name: b.name,
        command,
        rel_cwd: b.rel_cwd,
        env: b.env,
        auto_start: b.auto_start,
        restart: b.restart,
        ready_pattern: b.ready_pattern,
    });
}

/// Strip an unquoted `# ...` comment from a YAML line while keeping `#` inside quotes
/// and `#` not preceded by whitespace (e.g. `http://localhost:3000/#app`).
/// Quotes only open at a YAML token boundary (line start, after `- `, or after `: `)
/// so apostrophes mid-word (e.g. `server's ready`) stay plain text.
fn strip_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut can_start_quote = true;
    let mut seen_kv_sep = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' if can_start_quote => {
                in_double = true;
                can_start_quote = false;
            }
            b'\'' if can_start_quote => {
                in_single = true;
                can_start_quote = false;
            }
            b'#' if i == 0 || bytes[i - 1].is_ascii_whitespace() => return &line[..i],
            b'-' if i == 0 && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) => {
                seen_kv_sep = true;
                can_start_quote = true;
            }
            b':' if !seen_kv_sep && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) => {
                seen_kv_sep = true;
                can_start_quote = true;
            }
            b if b.is_ascii_whitespace() => {}
            _ => {
                can_start_quote = false;
            }
        }
        i += 1;
    }
    line
}

/// Split `key: value` at the first unquoted `:` that is at end-of-line or followed by whitespace.
/// Only treats the key as quoted when it starts with `"` or `'`, so unquoted keys containing
/// apostrophes (e.g. `dev's api:`) split cleanly.
fn split_yaml_kv(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0;
    if bytes[0] == b'"' {
        i = 1;
        let mut escaped = false;
        let mut closed = false;
        while i < bytes.len() {
            if escaped {
                escaped = false;
            } else if bytes[i] == b'\\' {
                escaped = true;
            } else if bytes[i] == b'"' {
                i += 1;
                closed = true;
                break;
            }
            i += 1;
        }
        if !closed {
            return None;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len()
            && bytes[i] == b':'
            && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace())
        {
            return Some((line[..i].trim(), &line[i + 1..]));
        }
        return None;
    }
    if bytes[0] == b'\'' {
        i = 1;
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                i += 1;
                closed = true;
                break;
            }
            i += 1;
        }
        if !closed {
            return None;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len()
            && bytes[i] == b':'
            && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace())
        {
            return Some((line[..i].trim(), &line[i + 1..]));
        }
        return None;
    }
    while i < bytes.len() {
        if bytes[i] == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            return Some((line[..i].trim(), &line[i + 1..]));
        }
        i += 1;
    }
    None
}

fn parse_yaml_bool(raw: &str) -> Option<bool> {
    match unquote_scalar(raw).to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn unquote_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        // Only unquote when the opening `"` is matched by the final `"` (so unquoted commands
        // like `"/usr/local/my tool" --flag "val"` are left intact).
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        let mut valid = true;
        while let Some(c) = chars.next() {
            if c == '"' {
                valid = false;
                break;
            }
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        valid = false;
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        if valid {
            return out;
        }
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        let mut valid = true;
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    valid = false;
                    break;
                }
            } else {
                out.push(c);
            }
        }
        if valid {
            return out;
        }
    }
    s.to_string()
}

/// Resolve a repo-file `cwd` / `working_dir` relative to `base_dir`, refusing control
/// characters, absolute paths, `~`, `..` traversal, and symlinks that escape `base_dir`.
pub fn resolve_repo_cwd(base_dir: &Path, rel: Option<&str>) -> Option<PathBuf> {
    let Some(raw_full) = rel else {
        return Some(base_dir.to_path_buf());
    };
    if has_disallowed_control(raw_full) {
        return None;
    }
    let raw = raw_full.trim();
    if raw.is_empty() || raw == "." {
        return Some(base_dir.to_path_buf());
    }
    if raw.starts_with('~') {
        return None;
    }
    let rel_path = Path::new(raw);
    if rel_path.is_absolute() {
        return None;
    }
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::ParentDir => {
                stack.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    // Verify no symlink along the relative path escapes `base_dir` (including dangling links).
    if let Ok(base_canon) = std::fs::canonicalize(base_dir) {
        let mut cur = base_canon.clone();
        for part in &stack {
            let next = cur.join(part);
            match std::fs::symlink_metadata(&next) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    let target = std::fs::canonicalize(&next).ok()?;
                    if !target.starts_with(&base_canon) {
                        return None;
                    }
                    cur = target;
                }
                Ok(_) => cur = next,
                Err(_) => break,
            }
        }
    }

    let mut resolved = base_dir.to_path_buf();
    for part in stack {
        resolved.push(part);
    }
    Some(resolved)
}

/// Canonicalize the deepest existing ancestor of `path` and lexically resolve the remaining
/// non-existent tail components, returning `None` if a dangling symlink blocks verification.
fn canonicalize_existing_prefix(path: &Path) -> Option<PathBuf> {
    let comps: Vec<Component<'_>> = path.components().collect();
    if comps.is_empty() {
        return None;
    }

    // Find the longest prefix that exists on disk.
    for split in (1..=comps.len()).rev() {
        let mut prefix = PathBuf::new();
        for c in &comps[..split] {
            prefix.push(c.as_os_str());
        }
        if let Ok(mut canon) = std::fs::canonicalize(&prefix) {
            for c in &comps[split..] {
                match c {
                    Component::CurDir => {}
                    Component::Normal(part) => canon.push(part),
                    Component::ParentDir => {
                        if !canon.pop() {
                            return None;
                        }
                    }
                    Component::RootDir | Component::Prefix(_) => return None,
                }
            }
            return Some(canon);
        }
        // If this prefix is a dangling symlink, refuse rather than trusting its lexical path.
        if let Ok(meta) = std::fs::symlink_metadata(&prefix) {
            if meta.file_type().is_symlink() {
                return None;
            }
        }
    }

    // Nothing on disk exists (e.g. unit test with virtual paths): lexically normalize.
    let mut norm = PathBuf::new();
    for c in comps {
        match c {
            Component::CurDir => {}
            Component::Normal(part) => norm.push(part),
            Component::ParentDir => {
                if !norm.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => norm.push(c.as_os_str()),
        }
    }
    Some(norm)
}

/// Compute a portable POSIX relative path for `service_cwd` inside `base_dir`, or `None`
/// if `service_cwd` lies outside `base_dir`. Returns `Some("")` when equal to `base_dir`.
pub fn relative_cwd_within(base_dir: &Path, service_cwd: &str) -> Option<String> {
    let expanded = Service::expand_cwd(service_cwd);
    if expanded.is_empty() || has_disallowed_control(&expanded) {
        return None;
    }
    let svc_path = Path::new(&expanded);
    if !svc_path.is_absolute() {
        return None;
    }
    let base_canon = std::fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
    let svc_canon = canonicalize_existing_prefix(svc_path)?;
    let rel = svc_canon.strip_prefix(&base_canon).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Walk up from `dir` (up to 8 levels, stopping at a `.git` root or `$HOME`) looking for
/// `maiterm.yml` / `maiterm.yaml` / `solo.yml` / `solo.yaml` with at least one valid service.
pub fn detect_repo_stack(dir: &Path) -> Option<DetectedRepoStack> {
    if !dir.is_dir() {
        return None;
    }
    let home = dirs::home_dir().and_then(|h| std::fs::canonicalize(&h).ok().or(Some(h)));
    let mut cur = dir.to_path_buf();

    for _ in 0..8 {
        for (names, kind) in [
            (MAITERM_FILE_NAMES, RepoFileKind::Maiterm),
            (SOLO_FILE_NAMES, RepoFileKind::Solo),
        ] {
            for &name in names {
                let candidate = cur.join(name);
                if let Some(text) = read_repo_file_bounded(&candidate) {
                    let parsed = parse_repo_stack(&text, kind);
                    let mut seen = HashSet::new();
                    let valid_count = parsed
                        .iter()
                        .filter(|s| {
                            resolve_repo_cwd(&cur, s.rel_cwd.as_deref()).is_some()
                                && seen.insert(Service::normalize_name(&s.name))
                        })
                        .count();
                    if valid_count > 0 {
                        return Some(DetectedRepoStack {
                            file_name: name.to_string(),
                            path: candidate.display().to_string(),
                            dir: cur.display().to_string(),
                            service_count: valid_count,
                        });
                    }
                }
            }
        }
        // Stop walking once we reach a git repo root or the user's home directory.
        if cur.join(".git").exists() {
            break;
        }
        if let Some(ref h) = home {
            let cur_canon = std::fs::canonicalize(&cur).unwrap_or_else(|_| cur.clone());
            if &cur_canon == h {
                break;
            }
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

/// Find the git root containing `dir` (walking up at most 8 levels), falling back to `dir`.
pub fn default_export_dir_for(dirs_to_check: &[String]) -> String {
    for raw in dirs_to_check {
        let expanded = Service::expand_cwd(raw);
        if expanded.is_empty() {
            continue;
        }
        let path = PathBuf::from(&expanded);
        if !path.is_dir() {
            continue;
        }
        let mut cur = path.clone();
        for _ in 0..8 {
            if cur.join(".git").exists() {
                return cur.display().to_string();
            }
            if !cur.pop() {
                break;
            }
        }
        return path.display().to_string();
    }
    String::new()
}

/// Format a YAML scalar, double-quoting whenever needed for safe, unambiguous round-trips.
fn yaml_scalar(s: &str) -> String {
    if !needs_quoting(s) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn needs_quoting(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true"
            | "false"
            | "null"
            | "~"
            | "yes"
            | "no"
            | "y"
            | "n"
            | "on"
            | "off"
            | ".inf"
            | "+.inf"
            | "-.inf"
            | ".nan"
    ) || lower.starts_with("0x")
        || lower.starts_with("0o")
    {
        return true;
    }
    if s.parse::<f64>().is_ok() {
        return true;
    }
    let first = s.chars().next().unwrap();
    if matches!(
        first,
        '-' | '?' | ':' | ',' | '[' | ']' | '{' | '}' | '#' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`'
    ) {
        return true;
    }
    s.chars().any(|c| {
        c.is_control()
            || matches!(c, ':' | '#' | '"' | '\'' | '\\' | '[' | ']' | '{' | '}')
    })
}

/// Filter to valid env keys and deduplicate with last-wins semantics (matching shell `env`),
/// preserving first-seen key order so neither the modal checklist nor the emitted YAML has
/// duplicate keys.
fn dedup_valid_env(env: &[(String, String)]) -> Vec<(&str, &str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    for (k, v) in env {
        if !valid_env_key(k) {
            continue;
        }
        if let Some(slot) = out.iter_mut().find(|(ek, _)| *ek == k.as_str()) {
            slot.1 = v.as_str();
        } else {
            out.push((k.as_str(), v.as_str()));
        }
    }
    out
}

/// Render selected local services as `maiterm.yml`.
pub fn render_maiterm_yml(
    base_dir: &Path,
    services: &[&Service],
    choices: &[ExportServiceChoice],
) -> (String, usize) {
    let mut out = String::from(
        "# maiTerm workspace stack — import via Stack -> Import from project\nservices:\n",
    );
    let mut count = 0usize;

    for service in services {
        if service.is_job() || service.shared_from.is_some() {
            continue;
        }
        let Some(choice) = choices.iter().find(|c| c.id == service.id) else {
            continue;
        };
        let Some(rel_cwd) = relative_cwd_within(base_dir, &service.cwd) else {
            continue;
        };

        count += 1;
        out.push_str(&format!("  {}:\n", yaml_scalar(&service.name)));
        out.push_str(&format!("    command: {}\n", yaml_scalar(&service.command)));
        if !rel_cwd.is_empty() {
            out.push_str(&format!("    cwd: {}\n", yaml_scalar(&rel_cwd)));
        }
        // Always emit `auto_start` and `restart` explicitly so `auto_start: false` and
        // `restart: never` round-trip without flipping to createService's defaults.
        out.push_str(&format!(
            "    auto_start: {}\n",
            if service.auto_start { "true" } else { "false" }
        ));
        if service.restart == "on_crash" || service.restart == "never" {
            out.push_str(&format!("    restart: {}\n", service.restart));
        }
        if let Some(ref pat) = service.ready_pattern {
            if !pat.trim().is_empty() {
                out.push_str(&format!("    ready_pattern: {}\n", yaml_scalar(pat)));
            }
        }

        let valid_env = dedup_valid_env(&service.env);
        if !valid_env.is_empty() {
            let allow: HashSet<&str> = choice
                .include_env_values
                .iter()
                .map(|s| s.as_str())
                .collect();
            out.push_str("    env:\n");
            for (k, v) in valid_env {
                let emitted = if allow.contains(k) { v } else { "" };
                out.push_str(&format!("      {}: {}\n", k, yaml_scalar(emitted)));
            }
        }
    }

    (out, count)
}

/// Build the preview for the "Save to repo" modal without modifying disk.
pub fn preview_export(
    dir_raw: &str,
    workspace_services: &[Service],
    choices: &[ExportServiceChoice],
) -> Result<SaveStackPreview, String> {
    let expanded = Service::expand_cwd(dir_raw);
    if expanded.is_empty() {
        return Err("Directory is required".to_string());
    }
    let dir = PathBuf::from(&expanded);
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }

    let local_services: Vec<&Service> = workspace_services
        .iter()
        .filter(|s| !s.is_job() && s.shared_from.is_none())
        .collect();

    let statuses: Vec<ExportServiceStatus> = local_services
        .iter()
        .map(|s| {
            let rel_cwd = relative_cwd_within(&dir, &s.cwd);
            let ineligible_reason = if rel_cwd.is_none() {
                Some("Working directory is outside this folder".to_string())
            } else {
                None
            };
            let env_names = dedup_valid_env(&s.env)
                .into_iter()
                .map(|(k, _)| k.to_string())
                .collect();
            ExportServiceStatus {
                id: s.id.clone(),
                name: s.name.clone(),
                rel_cwd,
                ineligible_reason,
                env_names,
            }
        })
        .collect();

    let (yaml, included_count) = render_maiterm_yml(&dir, &local_services, choices);
    let target = dir.join(EXPORT_FILE_NAME);
    let exists = match std::fs::symlink_metadata(&target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("Refusing to overwrite maiterm.yml because it is a symlink".to_string());
            }
            if meta.is_dir() {
                return Err("Cannot write maiterm.yml because a directory with that name exists".to_string());
            }
            true
        }
        Err(_) => false,
    };

    Ok(SaveStackPreview {
        dir: dir.display().to_string(),
        target_path: target.display().to_string(),
        exists,
        services: statuses,
        yaml,
        included_count,
    })
}

/// Atomically write `<dir>/maiterm.yml`, refusing symlinks so a repo link cannot redirect writes.
pub fn write_maiterm_yml(dir_raw: &str, yaml: &str) -> Result<String, String> {
    let expanded = Service::expand_cwd(dir_raw);
    if expanded.is_empty() {
        return Err("Directory is required".to_string());
    }
    let dir = PathBuf::from(&expanded);
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }
    let target = dir.join(EXPORT_FILE_NAME);
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to overwrite maiterm.yml because it is a symlink".to_string());
        }
        if meta.is_dir() {
            return Err("Cannot write maiterm.yml because a directory with that name exists".to_string());
        }
    }

    let tmp = dir.join(format!(".{EXPORT_FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    if let Err(e) = std::fs::write(&tmp, yaml) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Failed to write temporary file: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Failed to save maiterm.yml: {e}"));
    }
    Ok(target.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_service(id: &str, name: &str, command: &str, cwd: &str) -> Service {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "command": command,
            "cwd": cwd,
            "origin": "human",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn parses_solo_yml_with_env_map_and_list_and_ignores_unknown_blocks() {
        let text = r#"
name: My App
icon: rocket
processes:
  web:
    command: npm run dev -- --port 5173
    working_dir: apps/web
    auto_start: true
    auto_restart: true
    restart_when_changed:
      - src/**/*.ts
      - package.json
    env:
      NODE_ENV: development
      API_URL: "http://localhost:8080/#v1" # inline comment
  worker:
    command: 'bundle exec sidekiq'
    auto_start: false
    env:
      - QUEUE=default
      - "BAD;KEY=drop_me"
      - "TOKEN=abc=123"
"#;
        let parsed = parse_repo_stack(text, RepoFileKind::Solo);
        assert_eq!(parsed.len(), 2);

        assert_eq!(parsed[0].name, "web");
        assert_eq!(parsed[0].command, "npm run dev -- --port 5173");
        assert_eq!(parsed[0].rel_cwd.as_deref(), Some("apps/web"));
        assert_eq!(parsed[0].auto_start, Some(true));
        assert_eq!(parsed[0].restart.as_deref(), Some("on_crash"));
        assert_eq!(
            parsed[0].env,
            vec![
                ("NODE_ENV".into(), "development".into()),
                ("API_URL".into(), "http://localhost:8080/#v1".into()),
            ]
        );

        assert_eq!(parsed[1].name, "worker");
        assert_eq!(parsed[1].command, "bundle exec sidekiq");
        assert_eq!(parsed[1].auto_start, Some(false));
        assert_eq!(
            parsed[1].env,
            vec![
                ("QUEUE".into(), "default".into()),
                ("TOKEN".into(), "abc=123".into()),
            ]
        );
    }

    #[test]
    fn rejects_path_traversal_and_absolute_cwd() {
        let base = Path::new("/tmp/repo");
        assert_eq!(resolve_repo_cwd(base, None), Some(PathBuf::from("/tmp/repo")));
        assert_eq!(resolve_repo_cwd(base, Some(".")), Some(PathBuf::from("/tmp/repo")));
        assert_eq!(
            resolve_repo_cwd(base, Some("./apps/web")),
            Some(PathBuf::from("/tmp/repo/apps/web"))
        );
        assert_eq!(
            resolve_repo_cwd(base, Some("apps/web/../api")),
            Some(PathBuf::from("/tmp/repo/apps/api"))
        );
        assert_eq!(resolve_repo_cwd(base, Some("../../etc")), None);
        assert_eq!(resolve_repo_cwd(base, Some("/etc/passwd")), None);
        assert_eq!(resolve_repo_cwd(base, Some("~/secret")), None);
    }

    #[test]
    fn round_trips_maiterm_yml_and_withholds_unopted_env_values() {
        let dir = std::env::temp_dir().join(format!("maiterm-repo-stack-{}", uuid::Uuid::new_v4()));
        let web_dir = dir.join("apps/web");
        std::fs::create_dir_all(&web_dir).unwrap();

        let mut web = mk_service("s1", "web:dev", "npm run dev -- --host \"0.0.0.0\"", web_dir.to_str().unwrap());
        web.auto_start = true;
        web.restart = "on_crash".into();
        web.ready_pattern = Some("http://localhost:(?<port>\\d+)".into());
        web.env = vec![
            ("NODE_ENV".into(), "development".into()),
            ("SECRET_TOKEN".into(), "super-secret-value".into()),
        ];

        let api = mk_service("s2", "api", "cargo run", dir.to_str().unwrap());
        let choices = vec![
            ExportServiceChoice {
                id: "s1".into(),
                include_env_values: vec!["NODE_ENV".into()],
            },
            ExportServiceChoice {
                id: "s2".into(),
                include_env_values: vec![],
            },
        ];

        let (yaml, count) = render_maiterm_yml(&dir, &[&web, &api], &choices);
        assert_eq!(count, 2);
        assert!(!yaml.contains("super-secret-value"));

        let parsed = parse_repo_stack(&yaml, RepoFileKind::Maiterm);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "web:dev");
        assert_eq!(parsed[0].command, "npm run dev -- --host \"0.0.0.0\"");
        assert_eq!(parsed[0].rel_cwd.as_deref(), Some("apps/web"));
        assert_eq!(parsed[0].auto_start, Some(true));
        assert_eq!(parsed[0].restart.as_deref(), Some("on_crash"));
        assert_eq!(parsed[0].ready_pattern.as_deref(), Some("http://localhost:(?<port>\\d+)"));
        assert_eq!(
            parsed[0].env,
            vec![
                ("NODE_ENV".into(), "development".into()),
                ("SECRET_TOKEN".into(), "".into()),
            ]
        );
        assert_eq!(parsed[1].name, "api");
        assert_eq!(parsed[1].command, "cargo run");
        assert_eq!(parsed[1].rel_cwd, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_walks_up_to_git_root_and_write_refuses_symlink() {
        let dir = std::env::temp_dir().join(format!("maiterm-repo-detect-{}", uuid::Uuid::new_v4()));
        let sub = dir.join("packages/ui");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();

        let written = write_maiterm_yml(
            dir.to_str().unwrap(),
            "services:\n  web:\n    command: npm run dev\n",
        )
        .unwrap();
        assert!(Path::new(&written).is_file());

        let detected = detect_repo_stack(&sub).expect("should detect at git root");
        assert_eq!(detected.file_name, "maiterm.yml");
        assert_eq!(detected.service_count, 1);
        assert_eq!(PathBuf::from(&detected.dir), dir);

        #[cfg(unix)]
        {
            let link_dir = dir.join("sym");
            std::fs::create_dir_all(&link_dir).unwrap();
            std::os::unix::fs::symlink(dir.join("maiterm.yml"), link_dir.join("maiterm.yml")).unwrap();
            let err = write_maiterm_yml(link_dir.to_str().unwrap(), "services:\n").unwrap_err();
            assert!(err.contains("symlink"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_env_and_flush_env_sequence_do_not_swallow_following_fields() {
        let text = concat!(
            "\u{feff}services:\n",
            "  empty_env:\n",
            "    command: npm run dev\n",
            "    env:\n",
            "    auto_start: false\n",
            "    restart: never\n",
            "  flush_seq:\n",
            "    command: npm run worker\n",
            "    env:\n",
            "    - QUEUE=fast\n",
            "    - MODE=dev\n",
            "    auto_start: true\n",
            "    restart: on_crash\n",
        );

        let parsed = parse_repo_stack(text, RepoFileKind::Maiterm);
        assert_eq!(parsed.len(), 2);

        assert_eq!(parsed[0].name, "empty_env");
        assert!(parsed[0].env.is_empty());
        assert_eq!(parsed[0].auto_start, Some(false));
        assert_eq!(parsed[0].restart.as_deref(), Some("never"));

        assert_eq!(parsed[1].name, "flush_seq");
        assert_eq!(
            parsed[1].env,
            vec![
                ("QUEUE".into(), "fast".into()),
                ("MODE".into(), "dev".into()),
            ]
        );
        assert_eq!(parsed[1].auto_start, Some(true));
        assert_eq!(parsed[1].restart.as_deref(), Some("on_crash"));
    }

    #[test]
    fn handles_unquoted_apostrophes_and_multi_quoted_commands() {
        let text = r#"
services:
  dev's api:
    command: "/usr/local/my tool" --flag "val"
    ready_pattern: server's ready # trailing comment
  quoted_single:
    command: 'echo ''hello''' # single-quote escape
"#;
        let parsed = parse_repo_stack(text, RepoFileKind::Maiterm);
        assert_eq!(parsed.len(), 2);

        assert_eq!(parsed[0].name, "dev's api");
        assert_eq!(parsed[0].command, r#""/usr/local/my tool" --flag "val""#);
        assert_eq!(parsed[0].ready_pattern.as_deref(), Some("server's ready"));

        assert_eq!(parsed[1].name, "quoted_single");
        assert_eq!(parsed[1].command, "echo 'hello'");
    }

    #[test]
    fn rejects_control_characters_and_symlink_escapes() {
        let text = concat!(
            "services:\n",
            "  bad_cmd:\n",
            "    command: \"echo ok\\nrm -rf /\"\n",
            "  bad_ctrl_cmd:\n",
            "    command: \"echo \x03ctrlc\"\n",
            "  bad_cwd:\n",
            "    command: npm run dev\n",
            "    cwd: \"apps/web\\r\\n\"\n",
            "  bad_env:\n",
            "    command: npm run dev\n",
            "    env:\n",
            "      GOOD: ok\n",
            "      EVIL: \"val\x1b[31m\"\n",
            "      NEWLINE: \"a\\nb\"\n",
        );
        let parsed = parse_repo_stack(&text, RepoFileKind::Maiterm);
        // bad_cmd and bad_ctrl_cmd are dropped completely because their commands contain control chars.
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "bad_cwd");
        // bad_cwd's cwd is kept so resolve_repo_cwd rejects the whole service instead of falling back to base_dir.
        assert_eq!(
            resolve_repo_cwd(Path::new("/tmp/repo"), parsed[0].rel_cwd.as_deref()),
            None
        );
        assert_eq!(parsed[1].name, "bad_env");
        assert_eq!(parsed[1].env, vec![("GOOD".into(), "ok".into())]);

        #[cfg(unix)]
        {
            let root = std::env::temp_dir().join(format!("maiterm-sym-{}", uuid::Uuid::new_v4()));
            let repo = root.join("repo");
            let outside = root.join("outside");
            std::fs::create_dir_all(repo.join("real")).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, repo.join("escape")).unwrap();
            std::os::unix::fs::symlink(root.join("missing-outside"), repo.join("dangling")).unwrap();
            std::os::unix::fs::symlink(repo.join("real"), repo.join("in_repo")).unwrap();

            assert_eq!(resolve_repo_cwd(&repo, Some("escape")), None);
            assert_eq!(resolve_repo_cwd(&repo, Some("escape/sub")), None);
            assert_eq!(resolve_repo_cwd(&repo, Some("dangling")), None);
            assert_eq!(resolve_repo_cwd(&repo, Some("in_repo")), Some(repo.join("in_repo")));
            assert_eq!(resolve_repo_cwd(&repo, Some("not_yet_created/sub")), Some(repo.join("not_yet_created/sub")));

            // relative_cwd_within works for non-existent subdirs even when repo is under a symlinked parent.
            let link_parent = root.join("link_repo");
            std::os::unix::fs::symlink(&repo, &link_parent).unwrap();
            assert_eq!(
                relative_cwd_within(&link_parent, link_parent.join("apps/web").to_str().unwrap()),
                Some("apps/web".into())
            );
            assert_eq!(
                relative_cwd_within(&link_parent, link_parent.join("apps/./web/../api").to_str().unwrap()),
                Some("apps/api".into())
            );
            assert_eq!(
                relative_cwd_within(&repo, repo.join("escape/sub").to_str().unwrap()),
                None
            );
            assert_eq!(
                relative_cwd_within(&repo, repo.join("dangling").to_str().unwrap()),
                None
            );

            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn round_trips_auto_start_false_restart_never_and_dedups_env_keys() {
        let dir = std::env::temp_dir().join(format!("maiterm-dedup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut svc = mk_service("s1", "worker", "cargo run", dir.to_str().unwrap());
        svc.auto_start = false;
        svc.restart = "never".into();
        svc.env = vec![
            ("FOO".into(), "first".into()),
            ("BAR".into(), "keep".into()),
            ("FOO".into(), "second".into()),
        ];

        let choices = vec![ExportServiceChoice {
            id: "s1".into(),
            include_env_values: vec!["FOO".into()],
        }];
        let preview = preview_export(dir.to_str().unwrap(), &[svc], &choices).unwrap();
        assert_eq!(preview.services[0].env_names, vec!["FOO", "BAR"]);

        let parsed = parse_repo_stack(&preview.yaml, RepoFileKind::Maiterm);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].auto_start, Some(false));
        assert_eq!(parsed[0].restart.as_deref(), Some("never"));
        assert_eq!(
            parsed[0].env,
            vec![
                ("FOO".into(), "second".into()),
                ("BAR".into(), "".into()),
            ]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_deduplicates_normalized_names() {
        let dir = std::env::temp_dir().join(format!("maiterm-dedup-detect-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("maiterm.yml"),
            "services:\n  Web:\n    command: npm run dev\n  web:\n    command: npm run start\n",
        )
        .unwrap();

        let detected = detect_repo_stack(&dir).unwrap();
        assert_eq!(detected.service_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_block_scalars_malformed_seq_items_and_relative_service_cwds() {
        let text = concat!(
            "services:\n",
            "  multiline:\n",
            "    command: |\n",
            "      echo line1\n",
            "      echo line2\n",
            "  ok:\n",
            "    command: npm run dev\n",
            "    env:\n",
            "      -BAD=1\n",
            "      - GOOD=2\n",
        );
        let parsed = parse_repo_stack(text, RepoFileKind::Maiterm);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "ok");
        assert_eq!(parsed[0].env, vec![("GOOD".into(), "2".into())]);

        assert_eq!(relative_cwd_within(Path::new("/tmp/repo"), "relative/sub"), None);
    }
}
