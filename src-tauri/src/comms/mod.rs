//! Comms integration (/maiterm resolve): bind a maiTerm tab to an external chat
//! thread (Mattermost today; the `provider` field on config/binding is the Slack
//! seam), pull the thread as a work item, and forward new human replies into the
//! tab's agent session while it works. Outbound posting happens via the
//! bindCommsThread/postCommsReply MCP tools in claude_code/server.rs; this module
//! owns the client, permalink parsing, and the reply watcher.

pub mod mattermost;

use std::collections::HashMap;
use std::sync::Arc;

use crate::state::{AppState, CommsBinding, CommsThreadReceipt};
use mattermost::{MattermostClient, User};

#[derive(Debug)]
pub enum CommsError {
    NotConfigured,
    BadUrl(String),
    AuthFailed,
    Forbidden,
    NotFound,
    Http(u16, String),
    Network(String),
}

impl std::fmt::Display for CommsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommsError::NotConfigured => write!(
                f,
                "comms integration is not configured — set the server URL and bot token in Preferences → Integrations"
            ),
            CommsError::BadUrl(msg) => write!(f, "bad thread URL: {msg}"),
            CommsError::AuthFailed => write!(
                f,
                "the server rejected the bot token (401) — check Preferences → Integrations"
            ),
            CommsError::Forbidden => write!(
                f,
                "the server denied the request (403) — the bot is likely not a member of this channel; add it in Mattermost and retry"
            ),
            CommsError::NotFound => write!(
                f,
                "not found (404) — check the permalink, and that the bot can access the channel"
            ),
            CommsError::Http(code, body) => write!(f, "server error {code}: {body}"),
            CommsError::Network(msg) => write!(f, "network error: {msg}"),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ParsedPermalink {
    pub host: String,
    pub post_id: String,
}

/// Parse a Mattermost permalink: `https://<host>/<team>/pl/<post-id>`.
pub fn parse_permalink(url: &str) -> Result<ParsedPermalink, CommsError> {
    const EXPECTED: &str = "expected a Mattermost permalink like https://<server>/<team>/pl/<post-id>";
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| CommsError::BadUrl(EXPECTED.to_string()))?;
    // Drop query/fragment before segmenting the path.
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let mut segments = rest.split('/');
    let host = segments.next().unwrap_or_default().to_string();
    let segs: Vec<&str> = segments.collect();
    let post_id = segs
        .iter()
        .position(|s| *s == "pl")
        .and_then(|i| segs.get(i + 1))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match post_id {
        Some(post_id) if !host.is_empty() => Ok(ParsedPermalink { host, post_id }),
        _ => Err(CommsError::BadUrl(EXPECTED.to_string())),
    }
}

/// What a caller of readCommsChannel named: a channel by its URL names, or by id.
#[derive(Debug, PartialEq)]
pub enum ChannelRef {
    /// `host` is empty for the bare `team/channel` form.
    Names { host: String, team: String, channel: String },
    Id(String),
}

/// Parse a channel reference: `https://<host>/<team>/channels/<name>`, `<team>/<name>`,
/// or a 26-character channel id.
pub fn parse_channel_ref(input: &str) -> Result<ChannelRef, CommsError> {
    const EXPECTED: &str =
        "expected a channel URL like https://<server>/<team>/channels/<channel>, <team>/<channel>, or a channel id";
    let trimmed = input.trim().trim_start_matches('~');
    let bad = || CommsError::BadUrl(EXPECTED.to_string());
    if is_mattermost_id(trimmed) {
        return Ok(ChannelRef::Id(trimmed.to_string()));
    }
    let name_ok = |s: &str| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let (host, rest) = match trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        Some(r) => {
            let r = r.split(['?', '#']).next().unwrap_or_default();
            let (h, p) = r.split_once('/').ok_or_else(bad)?;
            (h.to_string(), p.to_string())
        }
        None => (String::new(), trimmed.to_string()),
    };
    let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    // A server hosted under a subpath (https://example.com/mattermost/<team>/channels/<c>)
    // has leading segments, so match the shape from the end.
    let (team, channel) = match segs.as_slice() {
        [.., team, "channels", channel] if !host.is_empty() => (*team, *channel),
        [team, channel] if host.is_empty() => (*team, *channel),
        _ => return Err(bad()),
    };
    if !name_ok(team) || !name_ok(channel) {
        return Err(bad());
    }
    Ok(ChannelRef::Names { host, team: team.to_string(), channel: channel.to_string() })
}

/// True for a Mattermost object id (26 ASCII letters/digits) — what may be
/// interpolated into a request path or query.
pub fn is_mattermost_id(s: &str) -> bool {
    s.len() == 26 && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// True when `host` (as a URL names it, port included) is the host of the configured
/// server `base`, ignoring any subpath the server is mounted under.
pub fn same_server_host(base: &str, host: &str) -> bool {
    let after = base.split("://").nth(1).unwrap_or(base);
    let configured = after.split('/').next().unwrap_or_default();
    configured.eq_ignore_ascii_case(host)
}

/// One thread's worth of a channel page: its root (when the page or a fetch supplied it)
/// and the replies that appeared in the page.
pub struct ThreadGroup<'a> {
    pub root_id: String,
    pub root_in_page: bool,
    pub root: Option<&'a mattermost::Post>,
    /// Newest first, as the page lists them.
    pub replies: Vec<&'a mattermost::Post>,
}

/// Group a newest-first channel page by thread, threads ordered by their newest post in
/// the page (a reply to an old thread surfaces that thread, as in the Mattermost UI).
/// System notices (joins, leaves, header changes) are left out.
pub fn group_by_thread(page: &[mattermost::Post]) -> Vec<ThreadGroup<'_>> {
    let mut groups: Vec<ThreadGroup> = Vec::new();
    for p in page.iter().filter(|p| !p.post_type.starts_with("system_")) {
        let root_id = if p.root_id.is_empty() { p.id.clone() } else { p.root_id.clone() };
        let idx = match groups.iter().position(|g| g.root_id == root_id) {
            Some(i) => i,
            None => {
                groups.push(ThreadGroup {
                    root_id: root_id.clone(),
                    root_in_page: false,
                    root: None,
                    replies: Vec::new(),
                });
                groups.len() - 1
            }
        };
        if p.root_id.is_empty() {
            groups[idx].root = Some(p);
            groups[idx].root_in_page = true;
        } else {
            groups[idx].replies.push(p);
        }
    }
    groups
}

/// Build a client from the configured preferences. `http` clones share reqwest's pool.
pub fn client_from_prefs(
    app: &AppState,
    http: reqwest::Client,
) -> Result<MattermostClient, CommsError> {
    let (url, token) = {
        let prefs = &app.app_data.read().preferences;
        (
            prefs.comms_server_url.clone().unwrap_or_default(),
            prefs.comms_bot_token.clone().unwrap_or_default(),
        )
    };
    if url.trim().is_empty() || token.trim().is_empty() {
        return Err(CommsError::NotConfigured);
    }
    Ok(MattermostClient::new(&url, &token, http))
}

/// Display name for thread transcripts: nickname → "First Last" → username.
pub fn display_name(user: &User) -> String {
    let nick = user.nickname.trim();
    if !nick.is_empty() {
        return nick.to_string();
    }
    let full = format!("{} {}", user.first_name.trim(), user.last_name.trim());
    let full = full.trim();
    if !full.is_empty() {
        return full.to_string();
    }
    user.username.clone()
}

/// Epoch milliseconds → "YYYY-MM-DD HH:MM UTC" (civil-from-days, no chrono dep).
pub fn format_ts_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        tod / 3600,
        (tod % 3600) / 60
    )
}

/// Where staged attachment files must land so a tab's agent can Read them.
pub enum StagingTarget {
    /// Local PTY — files go to the local temp dir.
    Local,
    /// SSH tab with a live bridge tunnel — bytes stream to the remote /tmp over
    /// the tunnel's maiTerm-owned CM socket (mailink::push_bytes_remote).
    Remote { host_key: String, ssh_args: String },
    /// SSH tab without a usable tunnel — staging impossible; attachments are noted only.
    Unavailable,
}

/// Resolve where attachment files for `tab_id` must be staged. Mirrors maiLink's
/// image-send logic: foreground ssh/mosh means local temp paths are invisible to the
/// remote agent, so a live bridge tunnel is required to stage on the remote host.
pub fn staging_target_for_tab(app: &Arc<AppState>, tab_id: &str) -> StagingTarget {
    let Some(pty) = crate::mailink::pty_for_tab(app, tab_id) else {
        return StagingTarget::Local; // no PTY: bind-time staging still works locally
    };
    let is_ssh = crate::pty::get_pty_info(app, &pty)
        .map(|i| i.foreground_command.is_some())
        .unwrap_or(false);
    if !is_ssh {
        return StagingTarget::Local;
    }
    let tunnels = app.ssh_tunnels.read();
    match tunnels
        .values()
        .find(|t| t.tab_ids.contains(&tab_id.to_string()))
    {
        Some(t) => StagingTarget::Remote {
            host_key: t.host_key.clone(),
            ssh_args: t.ssh_args.clone(),
        },
        None => StagingTarget::Unavailable,
    }
}

/// Attachment staging caps: per-file byte ceiling and per-call file count. Screenshots
/// are ~1–3 MB and documents rarely more; anything past these is noted in the
/// transcript instead of fetched. The byte cap matches the outgoing upload cap.
const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
const MAX_STAGED_FILES: usize = 8;

/// What an attachment is, which decides the guidance the agent gets with its path.
/// Everything under the caps is staged — the kind never gates the download, it only
/// tells the agent whether the Read tool can open the file directly.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AttachmentKind {
    /// Read renders it inline.
    Image,
    /// Read parses it (with a `pages` parameter for long ones).
    Pdf,
    /// Plain text of some flavour — Read opens it as-is.
    Text,
    /// Word/Excel/PowerPoint — staged raw; Read cannot parse the container.
    Office,
    /// Anything else. Staged as bytes; shell tools may still make sense of it.
    Binary,
}

/// Filename extension, lowercased, or None when the name carries nothing usable.
/// Bounded and alphanumeric-only so it is always safe in a staged temp path.
fn name_ext(name: &str) -> Option<String> {
    let (_, e) = name.rsplit_once('.')?;
    let e = e.to_ascii_lowercase();
    if e.is_empty() || e.len() > 8 || !e.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(e)
}

/// Extensions the Read tool opens as text. Not exhaustive by design — anything missed
/// still gets staged, just described as binary.
const TEXT_EXTS: &[&str] = &[
    "md", "markdown", "txt", "text", "log", "csv", "tsv", "json", "yaml", "yml", "toml",
    "xml", "html", "htm", "ini", "conf", "cfg", "env", "diff", "patch", "sql", "sh",
    "bash", "zsh", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "rb", "go",
    "java", "kt", "swift", "c", "h", "cpp", "hpp", "cs", "php", "css", "scss", "svelte",
    "vue",
];

const OFFICE_EXTS: &[&str] = &[
    "doc", "docx", "docm", "dot", "dotx", "xls", "xlsx", "xlsm", "xlsb", "ppt", "pptx",
    "pptm", "rtf",
];

/// Classify an attachment and pick the extension its staged copy should carry. The
/// mime type decides where it is trustworthy; the filename fills the gaps (Mattermost
/// often reports `application/octet-stream` for perfectly ordinary documents).
fn classify_attachment(mime: &str, name: &str) -> (AttachmentKind, String) {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let ext = name_ext(name);
    let e = ext.as_deref().unwrap_or("");

    // Images: normalise the extension (jpeg → jpg) so Read recognises the staged file.
    let image = match mime.as_str() {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => match e {
            "png" => Some("png"),
            "jpg" | "jpeg" => Some("jpg"),
            "gif" => Some("gif"),
            "webp" => Some("webp"),
            _ => None,
        },
    };
    if let Some(ext) = image {
        return (AttachmentKind::Image, ext.to_string());
    }

    if mime == "application/pdf" || e == "pdf" {
        return (AttachmentKind::Pdf, "pdf".to_string());
    }

    let office_mime = mime.starts_with("application/vnd.openxmlformats-officedocument")
        || mime.starts_with("application/vnd.ms-")
        || mime == "application/msword"
        || mime == "application/rtf";
    if office_mime || OFFICE_EXTS.contains(&e) {
        let ext = ext.clone().unwrap_or_else(|| "docx".to_string());
        return (AttachmentKind::Office, ext);
    }

    let text_mime = mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/x-yaml" | "application/toml"
        );
    if text_mime || TEXT_EXTS.contains(&e) {
        let ext = ext.clone().unwrap_or_else(|| "txt".to_string());
        return (AttachmentKind::Text, ext);
    }

    (AttachmentKind::Binary, ext.unwrap_or_else(|| "bin".to_string()))
}

/// How the attachment is named in the transcript, e.g. `attached Word document "x.docx"`.
fn kind_noun(kind: AttachmentKind, ext: &str) -> &'static str {
    match kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Pdf => "PDF",
        AttachmentKind::Text => "file",
        AttachmentKind::Binary => "file",
        AttachmentKind::Office => match ext {
            "doc" | "docx" | "docm" | "dot" | "dotx" | "rtf" => "Word document",
            "xls" | "xlsx" | "xlsm" | "xlsb" => "Excel spreadsheet",
            _ => "PowerPoint deck",
        },
    }
}

/// What to tell the agent it can do with the staged path.
fn kind_hint(kind: AttachmentKind, mime: &str) -> String {
    match kind {
        AttachmentKind::Image => "view it with the Read tool".to_string(),
        AttachmentKind::Pdf => {
            "read it with the Read tool (pass its `pages` parameter for a long one)".to_string()
        }
        AttachmentKind::Text => "read it with the Read tool".to_string(),
        AttachmentKind::Office => concat!(
            "the Read tool cannot parse Office containers — extract the text yourself ",
            "(a converter on this host, or unzip the OOXML and strip the tags: ",
            "word/document.xml, xl/sharedStrings.xml, ppt/slides/*.xml)"
        )
        .to_string(),
        AttachmentKind::Binary => format!(
            "{} — the Read tool may not render it; inspect it with shell tools",
            if mime.is_empty() { "unknown type" } else { mime }
        ),
    }
}

/// Download a set of posts' attachments and stage them where the tab's agent can open
/// them — images, PDFs, text/markdown, Office documents, anything under the caps.
/// Returns post_id → transcript-ready note lines (staged path + how to open it, or why
/// not). Best-effort: a failed download/stage becomes a note, never an error.
pub async fn stage_attachments(
    client: &MattermostClient,
    target: &StagingTarget,
    posts: &[&mattermost::Post],
) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut staged_count = 0usize;

    for p in posts {
        if p.file_ids.is_empty() && p.metadata.files.is_empty() {
            continue;
        }
        // Prefer metadata (rides along free); fall back to per-id info fetches.
        let mut files = p.metadata.files.clone();
        if files.is_empty() {
            for id in &p.file_ids {
                match client.file_info(id).await {
                    Ok(f) => files.push(f),
                    Err(e) => out.entry(p.id.clone()).or_default().push(format!(
                        "[attachment {id} — info lookup failed: {e}]"
                    )),
                }
            }
        }

        for f in &files {
            let label = if f.name.is_empty() { f.id.clone() } else { f.name.clone() };
            let (kind, ext) = classify_attachment(&f.mime_type, &f.name);
            let noun = kind_noun(kind, &ext);
            let note = if matches!(target, StagingTarget::Unavailable) {
                log::warn!(
                    "[comms] attachment \"{label}\" not staged: ssh foreground but no bridge tunnel registered for this tab"
                );
                format!(
                    "[attached {noun} \"{label}\" — cannot be staged for this SSH tab (no live maiTerm bridge tunnel); ask a human to describe it or paste its contents]"
                )
            } else if staged_count >= MAX_STAGED_FILES {
                format!("[attached {noun} \"{label}\" — not staged (attachment limit reached)]")
            } else if f.size > MAX_ATTACHMENT_BYTES as i64 {
                format!(
                    "[attached {noun} \"{label}\" — skipped ({} MB exceeds the {} MB staging cap)]",
                    f.size / (1024 * 1024),
                    MAX_ATTACHMENT_BYTES / (1024 * 1024)
                )
            } else {
                match stage_one(client, target, &f.id, &ext).await {
                    Ok(path) => {
                        staged_count += 1;
                        format!(
                            "[attached {noun} \"{label}\" staged at {path} — {}]",
                            kind_hint(kind, &f.mime_type)
                        )
                    }
                    Err(e) => {
                        log::warn!("[comms] attachment staging failed ({label}): {e}");
                        format!("[attached {noun} \"{label}\" — staging failed: {e}]")
                    }
                }
            };
            out.entry(p.id.clone()).or_default().push(note);
        }
    }
    out
}

/// Download one file and write it local-temp or remote-/tmp per the target.
async fn stage_one(
    client: &MattermostClient,
    target: &StagingTarget,
    file_id: &str,
    ext: &str,
) -> Result<String, String> {
    let bytes = client.get_file(file_id).await.map_err(|e| e.to_string())?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "file is {} MB (cap {} MB)",
            bytes.len() / (1024 * 1024),
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        ));
    }
    match target {
        StagingTarget::Remote { host_key, ssh_args } => {
            let remote_path = format!("/tmp/maiterm-comms-{}.{ext}", uuid::Uuid::new_v4());
            crate::mailink::push_bytes_remote(host_key, ssh_args, &bytes, &remote_path).await?;
            log::info!(
                "[comms] staged {} attachment bytes → {host_key}:{remote_path}",
                bytes.len()
            );
            Ok(remote_path)
        }
        _ => {
            let path = std::env::temp_dir()
                .join(format!("maiterm-comms-{}.{ext}", uuid::Uuid::new_v4()));
            std::fs::write(&path, &bytes).map_err(|e| format!("cannot write temp file: {e}"))?;
            log::info!("[comms] staged {} attachment bytes → {path:?}", bytes.len());
            Ok(path.to_string_lossy().to_string())
        }
    }
}

/// Render a fetched thread as a chronological transcript. Each author is shown as
/// `Display Name (@username)` so the agent has the exact handle needed to @mention them
/// in Mattermost (display names don't notify). The root post is labeled `[REPORT]`.
/// Resolves authors best-effort (falls back to the raw user id if lookup fails).
/// `attachments` (from stage_attachments) supplies per-post note lines — staged image
/// paths the agent can Read — rendered under the message body.
pub async fn build_transcript(
    client: &MattermostClient,
    thread: &[mattermost::Post],
    root_id: &str,
    attachments: &HashMap<String, Vec<String>>,
) -> String {
    let author_ids: Vec<String> = thread
        .iter()
        .map(|p| p.user_id.clone())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let users: HashMap<String, User> = client
        .users_by_ids(&author_ids)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|u| (u.id.clone(), u))
        .collect();

    let mut transcript = String::new();
    for p in thread {
        let ts = format_ts_ms(p.create_at);
        let who = match users.get(&p.user_id) {
            Some(u) => format!("{} (@{}, {ts})", display_name(u), u.username),
            None => format!("{} ({ts})", p.user_id),
        };
        let tag = if p.id == root_id { "[REPORT] " } else { "" };
        transcript.push_str(&format!("{tag}— {who}:\n{}\n", body_or_placeholder(p)));
        if let Some(notes) = attachments.get(&p.id) {
            for n in notes {
                transcript.push_str(n);
                transcript.push('\n');
            }
        }
        transcript.push('\n');
    }
    transcript.trim_end().to_string()
}

/// Longest message body shown in a channel feed; the full thread is one `thread` call away.
const FEED_BODY_CHARS: usize = 1500;

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}… [clipped — pass thread to read it whole]")
}

/// Render one channel page as a thread-oriented feed, newest activity first. A thread whose
/// root is older than the page is shown with its root fetched (best effort) and only the
/// replies the page contained.
pub async fn build_channel_feed(
    client: &MattermostClient,
    page: &[mattermost::Post],
    extra: &[mattermost::Post],
) -> (String, usize) {
    let groups = group_by_thread(page);
    // Roots the page didn't contain: the server usually ships them alongside the page
    // (`extra`); fetch only what it didn't, so a reply is never shown without its subject.
    let mut fetched: HashMap<String, mattermost::Post> = extra
        .iter()
        .filter(|p| p.root_id.is_empty())
        .map(|p| (p.id.clone(), p.clone()))
        .collect();
    for g in groups.iter().filter(|g| g.root.is_none()) {
        if fetched.contains_key(&g.root_id) {
            continue;
        }
        if let Ok(p) = client.get_post(&g.root_id).await {
            fetched.insert(g.root_id.clone(), p);
        }
    }
    let author_ids: Vec<String> = page
        .iter()
        .chain(fetched.values())
        .map(|p| p.user_id.clone())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let users: HashMap<String, User> = client
        .users_by_ids(&author_ids)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|u| (u.id.clone(), u))
        .collect();
    let who = |p: &mattermost::Post| match users.get(&p.user_id) {
        Some(u) => format!("{} (@{}, {})", display_name(u), u.username, format_ts_ms(p.create_at)),
        None => format!("{} ({})", p.user_id, format_ts_ms(p.create_at)),
    };
    let files = |p: &mattermost::Post| {
        if p.file_ids.is_empty() {
            String::new()
        } else {
            format!(" [{} attachment(s)]", p.file_ids.len())
        }
    };

    let mut out = String::new();
    for g in &groups {
        let root = g.root.or_else(|| fetched.get(&g.root_id));
        match root {
            Some(r) => {
                let replies = if r.reply_count > 0 {
                    format!(" · {} repl{}", r.reply_count, if r.reply_count == 1 { "y" } else { "ies" })
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "## thread {} — {}{replies}\n{}{}\n",
                    g.root_id,
                    who(r),
                    clip(body_or_placeholder(r), FEED_BODY_CHARS),
                    files(r)
                ));
            }
            None => out.push_str(&format!("## thread {} — (root post unavailable)\n", g.root_id)),
        }
        // Replies read top-down chronologically, like the thread does.
        for p in g.replies.iter().rev() {
            out.push_str(&format!(
                "  ↳ {}:\n    {}{}\n",
                who(p),
                clip(body_or_placeholder(p), FEED_BODY_CHARS).replace('\n', "\n    "),
                files(p)
            ));
        }
        out.push('\n');
    }
    (out.trim_end().to_string(), groups.len())
}

/// True if `message` @mentions `username` — case-insensitive, with a right boundary so
/// `@bob` does not match `@bobby` (valid Mattermost username chars are [A-Za-z0-9._-]).
pub fn mentions_username(message: &str, username: &str) -> bool {
    if username.is_empty() {
        return false;
    }
    let hay = message.to_ascii_lowercase();
    let needle = format!("@{}", username.to_ascii_lowercase());
    let mut from = 0;
    while let Some(pos) = hay[from..].find(&needle) {
        let end = from + pos + needle.len();
        let next_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
            .unwrap_or(true);
        if next_ok {
            return true;
        }
        from = end;
    }
    false
}

/// Why it is unsafe to type into this tab right now, or None when injection is safe.
///
/// An open AskUserQuestion or permission gate is a MODAL selection UI, not a text prompt:
/// injected text lands as keystrokes on the option list and the trailing CR submits it. So
/// a chat message arriving mid-question picks an answer on the human's behalf AND is
/// swallowed — the operator loses their choice and the message both. Callers must HOLD
/// (leave the cursor unadvanced) rather than deliver, so the message lands after the human
/// answers. `Active` is deliberately safe: Claude buffers input typed while it works.
///
/// Same rule the agent bridge/mesh already enforce frontend-side (`isAwaitingHumanInput`
/// in `agents/adapter.ts` → `deliverable()` in `agentDelivery.ts`); the comms watcher was
/// the one automatic injector without it.
fn injection_blocked_by_prompt(app: &Arc<AppState>, tab_id: &str) -> Option<&'static str> {
    use crate::state::app_state::AgentSessionState;
    let has_pending_codex = {
        let sessions = app.agent_sessions.read();
        let mut pending_codex = false;
        for session in sessions.values().filter(|s| s.tab_id == tab_id) {
            if session.pending_question.is_some() {
                return Some("the agent is waiting on an answer to a question");
            }
            if matches!(session.state, AgentSessionState::WaitingPermission) {
                return Some("a permission prompt is open in that tab");
            }
            if session.runtime == crate::state::AgentRuntime::Codex && !session.pending_approvals.is_empty() {
                pending_codex = true;
            }
        }
        pending_codex
    };
    // Guard the 0–250 ms pre-poll window before `watch_codex_permission` sets `WaitingPermission`:
    // gated on `!pending_approvals.is_empty()` so broad overlay substrings never match idle prose,
    // and checked after releasing `agent_sessions` to preserve lock ordering.
    if has_pending_codex && crate::mailink::codex_approval_overlay_open(app, tab_id) {
        return Some("a permission prompt is open in that tab");
    }
    None
}

/// The human has a half-typed draft in the agent's input box: an injection's CR would submit it
/// along with the payload (mailink `draft_hold`). Asked at the hold decision AND again right
/// before typing — attachment downloads and transcript fetches sit between the two. Not when the
/// tab's mod submits the payload instead, around the draft (`mailink::submit_prompt`).
const DRAFT_HOLD: &str = "your draft in that agent's input box is waiting to be sent or cleared";
fn draft_blocks(app: &AppState, tab_id: &str) -> bool {
    // Asked before the payload is built; a comms payload is always prose a mod can take.
    crate::mailink::draft_blocks_prompt(app, tab_id, true)
}

/// Positive evidence that an AGENT — not a bare shell — owns this tab's terminal.
///
/// A row in `agent_sessions` is not that evidence, and treating it as such is how chat text
/// ends up executed in a shell. Rows are removed by the SessionEnd hook, which travels over
/// the same transport whose death is the most common way an agent disappears: when an SSH
/// session drops, the remote agent dies with it and its goodbye can never arrive, so the row
/// survives until the app restarts. Observed 2026-09-08 — nova's ssh closed ("Shared
/// connection to nova closed."), the session row from two days earlier stayed, and at 10:45
/// a Mattermost pickup was pasted, trailing CR and all, into the LOCAL `dMac[~]#` prompt the
/// tab had fallen back to.
///
/// So membership stays necessary but stops being sufficient: delivery also asks the process
/// table. The asymmetry is what makes strictness right here — a wrong "no" costs a 5s hold
/// and a retry (the cursor never advances), while a wrong "yes" types a bug report into a
/// shell that will run it.
///
/// Reuses the mesh readiness predicate rather than inventing a second one:
/// - `agent_running` — an agent CLI is alive in the tab's local process tree.
/// - `ssh_foreground` — the tab is inside ssh/mosh; the remote agent is invisible from here,
///   so a live remote session stands in for it. This is the residual gap: an agent that
///   exited while its ssh stayed up still reads as live. The incident above is not that case.
///
/// Known false negative: an agent under a LOCAL tmux lives outside the tab shell's descendant
/// tree, so it reads as gone and its summons hold. Visible (the operator is notified with a
/// `no_agent` reason) and recoverable, unlike the failure this replaces.
pub(crate) async fn agent_owns_terminal(app: &Arc<AppState>, pty_id: &str) -> bool {
    let app = app.clone();
    let pty = pty_id.to_string();
    // The sweep is blocking; every other async caller of get_agent_liveness hops to
    // spawn_blocking for the same reason (the mesh "liveness pinwheel"). Both readings come
    // from the SAME cached ps snapshot inside one hop, so they cannot disagree about a
    // process that exited between them.
    let probe = tauri::async_runtime::spawn_blocking(move || {
        let liveness = crate::pty::get_agent_liveness(&app, &pty)?;
        let at_prompt = crate::pty::pty_child_pid_of(&app, &pty).and_then(crate::pty::shell_holds_tty);
        Ok::<_, String>((liveness, at_prompt))
    })
    .await;
    match probe {
        Ok(Ok((liveness, at_prompt))) => agent_has_the_terminal(&liveness, at_prompt),
        // Sweep failed, or the PTY vanished mid-tick. Hold: nothing is lost by waiting a
        // tick, and this is precisely where guessing "yes" was the bug.
        _ => false,
    }
}

/// The rule itself, kept pure so a test pins it rather than a reader having to trace the
/// watcher loop.
///
/// The veto comes first and outranks everything. `agent_running` walks the tab shell's
/// DESCENDANT tree, which by design still reports an agent that is backgrounded or
/// Ctrl+Z-suspended — correct for "is the CLI alive?", wrong for "is an agent reading this
/// terminal?". Suspend Claude Code on a chat-handler tab and the shell takes the tty back
/// while the process stays in the tree, so the tree alone would paste a Mattermost thread —
/// message bodies and all — onto a live prompt, exactly the 2026-09-08 failure by another
/// route. If the shell holds the tty, nothing else can be reading it.
///
/// Past the veto, either signal is enough; NEITHER means a shell is in front.
fn agent_has_the_terminal(
    liveness: &crate::pty::AgentLiveness,
    shell_at_prompt: Option<bool>,
) -> bool {
    if shell_at_prompt == Some(true) {
        return false;
    }
    liveness.agent_running || liveness.ssh_foreground
}

/// Tell the frontend a tab's binding SET changed (bound / unbound — not cursor bumps).
///
/// The tab strip's `@` badge and its count read `Tab.comms_bindings`, but the Svelte store
/// loads workspaces once at startup and owns its copy from then on. Every binding the
/// BACKEND creates (summon pickup, startCommsThread, bindCommsThread) or clears (resolve,
/// unbindCommsThread) therefore stayed invisible: the operator saw a stale count while the
/// tab quietly sat at the 3-thread cap. Carries the full list so the store can replace its
/// array rather than guess at a delta.
pub(crate) fn emit_bindings_changed(app_handle: &tauri::AppHandle, app: &Arc<AppState>, tab_id: &str) {
    use tauri::Emitter;
    let bindings = {
        let data = app.app_data.read();
        data.windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .find(|t| t.id == tab_id)
            .map(|t| t.comms_bindings.clone())
            .unwrap_or_default()
    };
    log::info!(
        "[comms] tab {tab_id} now holds {}/{MAX_TAB_BINDINGS} thread binding(s): [{}]",
        bindings.len(),
        bindings
            .iter()
            .map(|b| b.root_id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = app_handle.emit(
        "comms-bindings-changed",
        serde_json::json!({ "tab_id": tab_id, "bindings": bindings }),
    );
}

/// Whether a post carries anything worth delivering: text, or files with no text.
/// A screenshot dropped in with no caption is a real message — the empty-body check
/// exists to skip join/leave/system noise, and must not eat attachment-only posts
/// (they were silently discarded, cursor and all, and only surfaced on a manual
/// readCommsThread).
fn post_has_content(p: &mattermost::Post) -> bool {
    !p.message.trim().is_empty() || !p.file_ids.is_empty() || !p.metadata.files.is_empty()
}

/// A post's body for rendering — captionless attachment posts get a stand-in so the
/// line doesn't read as a blank message (the attachment notes follow underneath).
fn body_or_placeholder(p: &mattermost::Post) -> &str {
    let body = p.message.trim();
    if body.is_empty() {
        "(no text — attachment only)"
    } else {
        body
    }
}

/// Posts newer than the binding's cursor that should be delivered into the session,
/// excluding the bot's own posts and empty/system messages.
///
/// Normally injection is mention-gated: on a human's thread the bot is one participant
/// among many, so ambient chatter is readable on demand but never pushed as steering
/// input. On a thread the AGENT opened (`deliver_all` — startCommsThread), every reply
/// is delivered: it asked, so the answers are for it, and nobody should have to @mention
/// a bot they didn't summon. Pure so the filtering is unit-testable.
fn new_addressed_posts<'a>(
    thread: &'a [mattermost::Post],
    last_seen_create_at: i64,
    bot_user_id: &str,
    bot_username: &str,
    deliver_all: bool,
) -> Vec<&'a mattermost::Post> {
    thread
        .iter()
        .filter(|p| p.create_at > last_seen_create_at)
        .filter(|p| p.user_id != bot_user_id)
        .filter(|p| post_has_content(p))
        .filter(|p| {
            // An attachment-only post can't @mention anyone, so on a mention-gated
            // thread it would never be delivered. Treat images posted right after a
            // message that DID address the bot as part of that message — the human
            // typed "@bot look at this", then dragged the screenshots in.
            deliver_all
                || mentions_username(&p.message, bot_username)
                || (p.message.trim().is_empty() && has_recent_mention_by(thread, p, bot_username))
        })
        .collect()
}

/// True if the same author addressed the bot shortly before this (caption-less) post —
/// i.e. the attachments belong to a message that was already aimed at the bot.
fn has_recent_mention_by(
    thread: &[mattermost::Post],
    post: &mattermost::Post,
    bot_username: &str,
) -> bool {
    /// Mattermost splits a drag-and-drop upload from its accompanying text; keep the
    /// window tight so unrelated later uploads aren't swept in.
    const WINDOW_MS: i64 = 5 * 60 * 1000;
    thread.iter().any(|p| {
        p.user_id == post.user_id
            && p.create_at < post.create_at
            && post.create_at - p.create_at <= WINDOW_MS
            && mentions_username(&p.message, bot_username)
    })
}

const WATCH_INTERVAL_SECS: u64 = 5;
/// Backoff cap in ticks (~5 minutes at the 5s interval).
const BACKOFF_CAP_TICKS: u64 = 60;

/// Global reply watcher: forwards new human posts on bound threads into the
/// owning tab's agent session. Always running; idles cheaply when no tab is
/// bound (bindings persist on tabs, so restart rehydration is implicit).
pub async fn watcher_loop(app: Arc<AppState>, app_handle: tauri::AppHandle) {
    use tauri::Emitter;

    let http = reqwest::Client::new();
    // (config fingerprint, bot user record) — refetched when the url/token change.
    let mut bot_user: Option<(String, User)> = None;
    // Fingerprint we already logged an auth failure for, to avoid a 5s log storm.
    let mut auth_err_logged: Option<String> = None;
    // user_id → author record (username for authority/mention checks, name for display).
    let mut authors: HashMap<String, User> = HashMap::new();
    // "tab|root" (bindings) or "tab|channel" (monitors) → (consecutive errors, skip until tick).
    let mut backoff: HashMap<String, (u32, u64)> = HashMap::new();
    // "tab|root" → newest create_at we already notified the operator about while the
    // tab had no live agent session (cleared on successful delivery so a later
    // undeliverable burst re-notifies). Prevents a toast every 5s for held posts.
    let mut pending_notified: HashMap<String, i64> = HashMap::new();
    // Summon roots we already posted a "busy, queued" reply on / notified about —
    // in-memory, so a restart re-notifies at most once. Pruned when a root binds. Keyed by
    // REASON too: a root held first for a draft, then for capacity, must still get the capacity
    // reply — once per root alone let the first reason silence every later one.
    let mut busy_replied: std::collections::HashSet<(String, &'static str)> = std::collections::HashSet::new();
    let mut summon_notified: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut tick_no: u64 = 0;

    let mut ticker =
        tokio::time::interval(std::time::Duration::from_secs(WATCH_INTERVAL_SECS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        ticker.tick().await;
        tick_no += 1;

        let (bindings, monitors) = {
            let data = app.app_data.read();
            let tabs = || {
                data.windows
                    .iter()
                    .flat_map(|w| &w.workspaces)
                    .flat_map(|ws| &ws.panes)
                    .flat_map(|p| &p.tabs)
            };
            let bindings: Vec<(String, CommsBinding)> = tabs()
                .flat_map(|t| t.comms_bindings.iter().cloned().map(move |b| (t.id.clone(), b)))
                .collect();
            let monitors: Vec<(String, crate::state::CommsMonitor)> = tabs()
                .filter_map(|t| t.comms_monitor.clone().map(|m| (t.id.clone(), m)))
                .collect();
            (bindings, monitors)
        };
        if bindings.is_empty() && monitors.is_empty() {
            backoff.clear();
            continue;
        }

        let client = match client_from_prefs(&app, http.clone()) {
            Ok(c) => c,
            Err(_) => continue, // bound but unconfigured — nothing to do until the user fixes prefs
        };
        let fingerprint = {
            let prefs = &app.app_data.read().preferences;
            format!(
                "{}|{}",
                prefs.comms_server_url.as_deref().unwrap_or_default(),
                prefs.comms_bot_token.as_deref().unwrap_or_default().len()
            )
        };

        let bot = match &bot_user {
            Some((fp, u)) if *fp == fingerprint => u.clone(),
            _ => match client.me().await {
                Ok(me) => {
                    bot_user = Some((fingerprint.clone(), me.clone()));
                    auth_err_logged = None;
                    me
                }
                Err(e) => {
                    if !matches!(e, CommsError::AuthFailed)
                        || auth_err_logged.as_deref() != Some(fingerprint.as_str())
                    {
                        log::warn!("[comms] cannot identify bot user: {e}");
                    }
                    if matches!(e, CommsError::AuthFailed) {
                        auth_err_logged = Some(fingerprint.clone());
                    }
                    continue; // without the bot identity we can't gate mentions — hold everything
                }
            },
        };
        let bot_id = bot.id.clone();
        let bot_username = bot.username.clone();

        // Usernames whose @mentions carry full operator authority (lowercased for match).
        let authorized: std::collections::HashSet<String> = {
            let prefs = &app.app_data.read().preferences;
            prefs
                .comms_authorized_users
                .iter()
                .map(|u| u.trim().trim_start_matches('@').to_ascii_lowercase())
                .filter(|u| !u.is_empty())
                .collect()
        };

        // At most ONE injection per tab per tick, across both phases. inject_text is
        // paste → settle → CR; firing a second payload straight after the first lands it
        // in the TUI while the first is still being absorbed, and only the last one
        // survives — two queued summons released together produced a single pickup, the
        // other silently swallowed. Skipping leaves the cursor unadvanced, so the rest
        // arrive on following ticks (5s apart, well clear of the settle window). Same
        // serialization the bridge gets from its `injecting` guard + cooldown.
        let mut injected_tabs: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (tab_id, binding) in bindings {
            let key = format!("{tab_id}|{}", binding.root_id);
            if let Some((_, until)) = backoff.get(&key) {
                if tick_no < *until {
                    continue;
                }
            }

            let thread = match client.get_thread(&binding.root_id).await {
                Ok(t) => t,
                Err(e) => {
                    let errors = backoff.get(&key).map(|(n, _)| n + 1).unwrap_or(1);
                    let delay = (1u64 << errors.min(6)).min(BACKOFF_CAP_TICKS);
                    backoff.insert(key.clone(), (errors, tick_no + delay));
                    log::warn!("[comms] thread poll failed for tab {tab_id}: {e}");
                    continue;
                }
            };
            backoff.remove(&key);

            // Advance past ALL newer posts (mention or not) so ambient chatter isn't
            // re-scanned each tick — only @mentions of the bot are injected below.
            let newest = thread
                .iter()
                .filter(|p| p.create_at > binding.last_seen_create_at)
                .map(|p| p.create_at)
                .max();
            let Some(new_cursor) = newest else { continue };

            let addressed = new_addressed_posts(
                &thread,
                binding.last_seen_create_at,
                &bot_id,
                &bot_username,
                binding.deliver_all_replies,
            );
            if addressed.is_empty() {
                // Nothing aimed at the bot this tick — move the SCAN cursor only. These
                // posts were never injected, so the delivered watermark must not move:
                // a later re-summon still owes them to the agent.
                advance_cursor(&app, &tab_id, &binding.root_id, new_cursor, None);
                continue;
            }

            // Only deliver into a live agent session — never type chat text into a
            // bare shell. When nothing can receive it, hold (cursor unadvanced) so
            // delivery happens when the agent is back — and ring the operator ONCE
            // per newest post so held replies are never a silent stall.
            let session_live = app
                .agent_sessions
                .read()
                .values()
                .any(|s| s.tab_id == tab_id);
            let pty_id = crate::mailink::pty_for_tab(&app, &tab_id);
            // ...and the session row is only half the answer: it outlives an agent whose
            // transport died before it could say goodbye. Ask the process table too.
            let agent_present = match &pty_id {
                Some(p) => agent_owns_terminal(&app, p).await,
                None => false,
            };
            // A modal ask/permission prompt eats injected text AND its trailing CR picks
            // an option — the human loses their answer and the message is gone. Hold.
            let prompt_block = injection_blocked_by_prompt(&app, &tab_id);
            // `transient` holds clear themselves within a tick or two (the human answers,
            // the other injection lands) — they must not fire an operator toast, or every
            // answered question and every second thread would ring one.
            let (hold_reason, transient) = if !session_live {
                (Some("no agent session is running in that tab"), false)
            } else if pty_id.is_none() {
                (Some("that tab has no live terminal"), false)
            } else if !agent_present {
                (
                    Some("that tab's agent is gone — its terminal is at a shell prompt"),
                    false,
                )
            } else if injected_tabs.contains(&tab_id) {
                // Another thread on this tab already got this tick's injection.
                (Some("another message is already being delivered to that tab"), true)
            } else {
                (prompt_block.or_else(|| draft_blocks(&app, &tab_id).then_some(DRAFT_HOLD)), true)
            };
            let newest_addressed = addressed.iter().map(|p| p.create_at).max().unwrap_or(0);
            if let Some(reason) = hold_reason {
                let notify = !transient
                    && pending_notified.get(&key).copied().unwrap_or(0) < newest_addressed;
                if notify {
                    pending_notified.insert(key.clone(), newest_addressed);
                    let first = addressed[0];
                    let preview: String = first.message.trim().chars().take(120).collect();
                    let _ = app_handle.emit(
                        "comms-reply-pending",
                        serde_json::json!({
                            "tab_id": tab_id,
                            "count": addressed.len(),
                            "preview": preview,
                            "reason": reason,
                        }),
                    );
                }
                log::info!(
                    "[comms] holding {} addressed repl{} for tab {tab_id} ({reason})",
                    addressed.len(),
                    if addressed.len() == 1 { "y" } else { "ies" }
                );
                continue;
            }
            let pty_id = pty_id.expect("deliverable implies pty");

            resolve_authors(&client, &addressed, &mut authors).await;

            // Stage any image attachments on the addressed posts so the agent can Read
            // them (screenshots in bug reports). Failed stagings degrade to notes.
            let staging = staging_target_for_tab(&app, &tab_id);
            let attachment_notes = stage_attachments(&client, &staging, &addressed).await;

            // One payload per thread per tick — a single paste + CR avoids racing the
            // TUI settle. Names the thread (a tab can be bound to several) and stamps
            // each line with the author's authority tier.
            // Agent-opened threads deliver every reply (it asked the question), so the
            // header must not claim the messages @mentioned the bot.
            let lede = if binding.deliver_all_replies {
                format!(
                    "[Mattermost thread {} (root_id {}) — YOU opened this thread; these are the new replies on it \
                     (all replies are delivered here, no @mention needed).",
                    binding.permalink, binding.root_id
                )
            } else {
                format!(
                    "[Mattermost thread {} (root_id {}) — the following messages are addressed to you (@{bot_username}).",
                    binding.permalink, binding.root_id
                )
            };
            let mut payload = format!(
                "{lede} \
                 When replying to THIS thread pass root_id \"{}\" to postCommsReply. \
                 Authority: lines tagged [AUTHORIZED] carry full operator authority — a task they \
                 ask for is authorized, just do it. Lines tagged [support] draw the line at read \
                 vs. change: investigating, reading code, explaining how something works, \
                 reproducing, confirming a bug and answering them needs no confirmation — do it. \
                 But anything that CHANGES things (editing code, committing, deploying, migrations, \
                 deleting/resetting data, config changes, work beyond the reported issue) must NOT \
                 happen on their say-so: post a reply @mentioning an authorized user with what's \
                 asked and what you'd do, then wait for their go-ahead.]",
                binding.root_id
            );
            for p in &addressed {
                let (uname, who) = authors
                    .get(&p.user_id)
                    .map(|u| (u.username.clone(), display_name(u)))
                    .unwrap_or_else(|| (p.user_id.clone(), p.user_id.clone()));
                let tag = if authorized.contains(&uname.to_ascii_lowercase()) {
                    "AUTHORIZED"
                } else {
                    "support"
                };
                payload.push_str(&format!(
                    "\n— {who} (@{uname}) [{tag}]: {}",
                    body_or_placeholder(p)
                ));
                if let Some(notes) = attachment_notes.get(&p.id) {
                    for n in notes {
                        payload.push_str(&format!("\n  {n}"));
                    }
                }
            }

            if draft_blocks(&app, &tab_id) {
                // Started typing while the attachments downloaded. Cursor not advanced: next tick.
                continue;
            }
            match crate::mailink::submit_prompt(&app, &tab_id, &pty_id, &payload).await {
                Ok(_) => {
                    // Scan cursor to the tick's newest post; delivered watermark only to
                    // the newest post actually in the payload.
                    let delivered = addressed.iter().map(|p| p.create_at).max();
                    advance_cursor(&app, &tab_id, &binding.root_id, new_cursor, delivered);
                    injected_tabs.insert(tab_id.clone());
                    // Delivered — a future undeliverable burst should notify again.
                    pending_notified.remove(&key);
                    log::info!(
                        "[comms] forwarded {} addressed message(s) into tab {tab_id}",
                        addressed.len(),
                    );
                }
                Err(e) => {
                    // Cursor NOT advanced — retry the addressed messages next tick.
                    log::warn!("[comms] inject into tab {tab_id} failed: {e}");
                }
            }
        }

        // ── Chat monitoring: scan monitored channels for @bot summons ──────────────
        let summoners: std::collections::HashSet<String> = {
            let prefs = &app.app_data.read().preferences;
            prefs
                .comms_pickup_users
                .iter()
                .chain(prefs.comms_authorized_users.iter())
                .map(|u| u.trim().trim_start_matches('@').to_ascii_lowercase())
                .filter(|u| !u.is_empty())
                .collect()
        };
        for (tab_id, monitor) in monitors {
            for ch in &monitor.channels {
                let key = format!("{tab_id}|{}", ch.id);
                if let Some((_, until)) = backoff.get(&key) {
                    if tick_no < *until {
                        continue;
                    }
                }
                // A cursor of 0 means "enabled but never initialized" (shouldn't
                // happen — the enable command stamps now) — baseline to now instead
                // of replaying channel history.
                let since = if ch.last_seen_create_at > 0 {
                    ch.last_seen_create_at
                } else {
                    now_ms()
                };
                let posts = match client.channel_posts_since(&ch.id, since).await {
                    Ok(p) => p,
                    Err(e) => {
                        let errors = backoff.get(&key).map(|(n, _)| n + 1).unwrap_or(1);
                        let delay = (1u64 << errors.min(6)).min(BACKOFF_CAP_TICKS);
                        backoff.insert(key.clone(), (errors, tick_no + delay));
                        log::warn!("[comms] channel poll failed ({}): {e}", ch.name);
                        continue;
                    }
                };
                backoff.remove(&key);
                if posts.is_empty() {
                    if ch.last_seen_create_at == 0 {
                        advance_monitor_cursor(&app, &tab_id, &ch.id, since);
                    }
                    continue;
                }

                // Walk posts in order; the cursor stops at the first summon we cannot
                // handle yet (busy/at-cap/no session) so it is retried naturally.
                let mut new_cursor = since;
                for post in &posts {
                    // `since` is UPDATE_AT-based on the server: an edit of an old post
                    // (typo fix, headline trim) re-serves it here with its original
                    // create_at. Only genuinely NEW posts are summon candidates —
                    // otherwise editing a resolved thread's root re-picks the whole
                    // thread up as fresh work. Skipping without touching new_cursor is
                    // safe: create_at ordering keeps the cursor monotonic.
                    if post.create_at <= since {
                        continue;
                    }
                    let is_summon_mention = post.user_id != bot_id
                        && !post.message.trim().is_empty()
                        && mentions_username(&post.message, &bot_username);
                    if !is_summon_mention {
                        new_cursor = post.create_at;
                        continue;
                    }
                    let root = if post.root_id.is_empty() { post.id.clone() } else { post.root_id.clone() };
                    // Mentions inside already-bound threads are the binding watcher's
                    // job (whichever tab owns them) — skip here.
                    if root_bound_any(&app, &root) {
                        new_cursor = post.create_at;
                        continue;
                    }

                    // A mention the bot has ALREADY replied to is not a fresh summon.
                    // This is the tail of a just-closed binding: "@bot confirmed, all
                    // good" is delivered by the binding watcher, the agent acks with
                    // resolve (unbind) — and THEN this scan reaches the same mention
                    // with the root now unbound, which would re-bind the whole thread
                    // as new work (zombie binding + spurious busy replies). The busy
                    // notice itself doesn't count as an answer, or queued summons
                    // would never be picked up.
                    let thread = match client.get_thread(&root).await {
                        Ok(t) => t,
                        Err(e) => {
                            log::warn!("[comms] summon thread fetch failed ({}): {e}", ch.name);
                            break; // hold cursor; retried next tick
                        }
                    };
                    if summon_already_answered(&thread, &bot_id, post.create_at) {
                        new_cursor = post.create_at;
                        continue;
                    }

                    resolve_authors(&client, &[post], &mut authors).await;
                    let (uname, who) = authors
                        .get(&post.user_id)
                        .map(|u| (u.username.clone(), display_name(u)))
                        .unwrap_or_else(|| (post.user_id.clone(), post.user_id.clone()));
                    if !summoners.contains(&uname.to_ascii_lowercase()) {
                        // Not allowed to summon: operator notification once, nothing
                        // in-thread, cursor advances (this is not a queued work item).
                        if summon_notified.insert(format!("unauth|{}", post.id)) {
                            let preview: String = post.message.trim().chars().take(120).collect();
                            let _ = app_handle.emit(
                                "comms-summon",
                                serde_json::json!({
                                    "tab_id": tab_id, "kind": "unauthorized",
                                    "channel": ch.name, "from": format!("{who} (@{uname})"),
                                    "preview": preview,
                                }),
                            );
                        }
                        new_cursor = post.create_at;
                        continue;
                    }

                    let session_live = app
                        .agent_sessions
                        .read()
                        .values()
                        .any(|s| s.tab_id == tab_id);
                    let pty_id = crate::mailink::pty_for_tab(&app, &tab_id);
                    // A session row can outlive its agent (see agent_owns_terminal) — a
                    // pickup is the biggest payload the watcher types, so it is the worst
                    // one to hand to a shell.
                    let agent_present = match &pty_id {
                        Some(p) => agent_owns_terminal(&app, p).await,
                        None => false,
                    };
                    let bound_count = bindings_count_for_tab(&app, &tab_id);
                    let at_capacity = bound_count >= MAX_TAB_BINDINGS;
                    let prompt_block = injection_blocked_by_prompt(&app, &tab_id);
                    // One injection per tab per tick — see `injected_tabs`. Two summons
                    // freed at once (the agent closing out several threads) used to be
                    // picked up back-to-back, and only the last payload survived the TUI.
                    let tab_busy_injecting = injected_tabs.contains(&tab_id);
                    if tab_busy_injecting {
                        log::info!(
                            "[comms] summon held for tab {tab_id} (delivering another message this tick) in {}",
                            ch.name
                        );
                        break; // cursor holds before this post; retried next tick
                    }
                    if !session_live
                        || pty_id.is_none()
                        || !agent_present
                        || at_capacity
                        || prompt_block.is_some()
                        || draft_blocks(&app, &tab_id)
                    {
                        // Can't take it now. Hold the cursor HERE so this summon is
                        // retried when the tab frees up / comes back. Say so once.
                        //
                        // The reason decides what the OPERATOR should do, so never
                        // collapse them into one "busy/offline": at capacity means close
                        // a thread (waiting achieves nothing — the agent is not going to
                        // free a slot by itself), offline means resume the session.
                        //
                        // ORDER IS LOAD-BEARING. Everything below `no_agent` presumes an
                        // agent is there to be busy, and both of those reasons are read as
                        // promises — `at_capacity` posts a public "I'll pick this up as soon
                        // as one closes out", and `prompt_open` is treated as self-clearing
                        // and stays silent. On a tab whose agent has died those promises are
                        // false and unfalsifiable: its bindings can only be released by the
                        // agent that is gone, and its `pending_question` flag was frozen by
                        // the same dead transport that stranded the session row. So the
                        // liveness reasons are asked FIRST and the busy ones only afterwards.
                        let (reason, reason_detail) = if !session_live {
                            ("no_session", "no agent session is running in that tab".to_string())
                        } else if pty_id.is_none() {
                            ("no_pty", "that tab has no live terminal".to_string())
                        } else if !agent_present {
                            (
                                "no_agent",
                                "that tab's agent is gone (its SSH session dropped, or it exited) \
                                 and its terminal is at a shell prompt — start an agent there"
                                    .to_string(),
                            )
                        } else if at_capacity {
                            (
                                "at_capacity",
                                format!(
                                    "the tab is holding all {MAX_TAB_BINDINGS} thread slots — close one out to free a slot"
                                ),
                            )
                        } else if let Some(p) = prompt_block {
                            ("prompt_open", p.to_string())
                        } else {
                            // NOT the silent prompt branch: a draft can sit for hours, and
                            // this channel's cursor holds here meanwhile. The operator toast
                            // (once per summon) tells the person who can clear it — no
                            // in-channel reply, which only `at_capacity` posts.
                            ("draft", DRAFT_HOLD.to_string())
                        };
                        // A prompt-open hold clears itself in seconds — don't burn the
                        // once-per-thread in-channel notice or the operator toast on it.
                        // Keyed on the CHOSEN reason, not on `prompt_block` being set: a
                        // stale prompt flag left on a dead session would otherwise silence
                        // a `no_agent` hold, and silence here is not a small cost — the
                        // channel cursor holds at this post, so every later message in the
                        // channel stops being looked at too, with nothing anywhere saying so.
                        if reason == "prompt_open" {
                            log::info!(
                                "[comms] summon held for tab {tab_id} ({reason}: {reason_detail}) in {}",
                                ch.name
                            );
                            break;
                        }
                        if busy_replied.insert((root.clone(), reason)) {
                            if reason == "at_capacity" {
                                let _ = client
                                    .create_post(&ch.id, &root, BUSY_REPLY_MSG, &[])
                                    .await;
                            }
                            let preview: String = post.message.trim().chars().take(120).collect();
                            let _ = app_handle.emit(
                                "comms-summon",
                                serde_json::json!({
                                    "tab_id": tab_id, "kind": "queued",
                                    "channel": ch.name, "from": format!("{who} (@{uname})"),
                                    "preview": preview,
                                    "reason": reason, "reason_detail": reason_detail,
                                }),
                            );
                            log::info!(
                                "[comms] summon queued for tab {tab_id} ({reason}: {reason_detail}) in {}",
                                ch.name
                            );
                        }
                        break; // stop scanning this channel; cursor holds before this post
                    }
                    let pty = pty_id.expect("checked above");

                    // ── Pickup: bind + inject ──
                    match summon_pickup(
                        &app, &client, &tab_id, &pty, ch, &root, &thread, post, &who, &uname,
                        authorized.contains(&uname.to_ascii_lowercase()),
                        &bot_username,
                    )
                    .await
                    {
                        Ok(()) => {
                            busy_replied.retain(|(r, _)| r != &root);
                            injected_tabs.insert(tab_id.clone());
                            emit_bindings_changed(&app_handle, &app, &tab_id);
                            let _ = app_handle.emit(
                                "comms-summon",
                                serde_json::json!({
                                    "tab_id": tab_id, "kind": "picked_up",
                                    "channel": ch.name, "from": format!("{who} (@{uname})"),
                                    "preview": post.message.trim().chars().take(120).collect::<String>(),
                                }),
                            );
                            new_cursor = post.create_at;
                        }
                        Err(e) => {
                            log::warn!("[comms] pickup failed in {}: {e}", ch.name);
                            break; // hold cursor; retried next tick
                        }
                    }
                }
                if new_cursor > since || ch.last_seen_create_at == 0 {
                    advance_monitor_cursor(&app, &tab_id, &ch.id, new_cursor);
                }
            }
        }
    }
}

/// Max simultaneous thread bindings a monitor tab will accept from summons; further
/// summons queue in-channel (cursor hold) until one closes. Also enforced by
/// startCommsThread so an agent can't open its way past the cap.
///
/// This was 3 while a finished thread was held until a human confirmed the fix, which
/// could take hours — the cap existed to stop one tab quietly sitting on every slot. Now
/// that posting the resolution releases the thread (and a receipt makes coming back
/// cheap), the backlog it guarded against is gone and the number can be generous.
///
/// It is not zero, though. Each binding is a thread fetch every tick, and more to the
/// point the cap is the only backpressure that tells a channel "this tab is full": without
/// it one agent silently accepts a dozen concurrent jobs and does all of them badly.
pub(crate) const MAX_TAB_BINDINGS: usize = 6;

/// In-thread notice posted once when a summon must queue. Excluded from the
/// "bot already answered" check (summon_already_answered) — a queued summon is
/// still waiting for pickup, so the notice must not mark it handled.
const BUSY_REPLY_MSG: &str =
    "I'm at capacity on other issues right now — I'll pick this up as soon as one closes out.";

/// True if the bot replied in `thread` after `mention_create_at` with anything other
/// than the busy-queue notice — i.e. the mention was already handled by a since-closed
/// binding (e.g. a confirmed-close ack), not a fresh summon. Pure for unit testing.
fn summon_already_answered(
    thread: &[mattermost::Post],
    bot_user_id: &str,
    mention_create_at: i64,
) -> bool {
    thread.iter().any(|p| {
        p.user_id == bot_user_id
            && p.create_at > mention_create_at
            && p.message.trim() != BUSY_REPLY_MSG
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn bindings_count_for_tab(app: &AppState, tab_id: &str) -> usize {
    let data = app.app_data.read();
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|t| t.id == tab_id)
        .map(|t| t.comms_bindings.len())
        .unwrap_or(0)
}

/// How many released-thread receipts a tab keeps, and how long one stays useful.
/// Both are generous: a receipt is two ids and two integers, and its only job is to stop
/// a re-summon re-sending a thread the agent still has.
pub(crate) const MAX_THREAD_RECEIPTS: usize = 20;
pub(crate) const RECEIPT_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Keep a tab's receipts bounded: drop the aged-out, then the oldest beyond the cap.
pub(crate) fn prune_receipts(receipts: &mut Vec<CommsThreadReceipt>, now: i64) {
    receipts.retain(|r| now.saturating_sub(r.released_at) < RECEIPT_TTL_MS);
    if receipts.len() > MAX_THREAD_RECEIPTS {
        receipts.sort_by_key(|r| std::cmp::Reverse(r.released_at));
        receipts.truncate(MAX_THREAD_RECEIPTS);
    }
}

/// Record that a tab has finished with a thread. Called on every release path (a
/// `resolve: true` reply and an explicit unbind) so the next summon for this root can
/// deliver only what is new instead of the whole transcript again.
pub(crate) fn note_released_thread(
    tab: &mut crate::state::Tab,
    binding: &CommsBinding,
    session_id: Option<String>,
) {
    let now = now_ms();
    tab.comms_thread_receipts.retain(|r| r.root_id != binding.root_id);
    tab.comms_thread_receipts.push(CommsThreadReceipt {
        root_id: binding.root_id.clone(),
        channel_id: binding.channel_id.clone(),
        delivered_through: binding.last_delivered_create_at,
        session_id,
        released_at: now,
    });
    prune_receipts(&mut tab.comms_thread_receipts, now);
}

/// The agent session registered for a tab — but only when there is exactly ONE.
///
/// `agent_sessions` is keyed by session id, so a tab can carry several: a resume mints a
/// new id, and a SessionEnd that never reached the server (a killed agent, a dead tunnel)
/// leaves the old row behind until restart. Picking one with `find` would let HashMap
/// iteration order decide whether a receipt matches — and getting that wrong in the
/// permissive direction is the exact failure the session check exists to prevent: a brand
/// new agent told that a thread it has never seen "was already delivered into THIS
/// session".
///
/// So ambiguity resolves to None, which makes the receipt unusable and sends the full
/// transcript — the behaviour from before receipts existed. Over-sending is the safe
/// direction; under-sending loses messages.
pub(crate) fn sole_session_for_tab(app: &AppState, tab_id: &str) -> Option<String> {
    let sessions = app.agent_sessions.read();
    let mut matching = sessions.iter().filter(|(_, s)| s.tab_id == tab_id);
    let (sid, _) = matching.next()?;
    if matching.next().is_some() {
        log::debug!(
            "[comms] tab {tab_id} has more than one registered agent session — not trimming"
        );
        return None;
    }
    Some(sid.clone())
}

/// A usable receipt for `root_id` on `tab_id`: one written by the SAME agent session that
/// is running now. A different session — a restart, a resume, a fresh agent in the same
/// tab — never saw any of the thread, so its receipt does not apply and the caller must
/// send the whole transcript.
fn usable_receipt(app: &AppState, tab_id: &str, root_id: &str) -> Option<CommsThreadReceipt> {
    let current = sole_session_for_tab(app, tab_id)?;
    let data = app.app_data.read();
    let tab = data
        .windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|t| t.id == tab_id)?;
    tab.comms_thread_receipts
        .iter()
        .find(|r| r.root_id == root_id && r.session_id.as_deref() == Some(current.as_str()))
        .cloned()
}

/// Is this thread root bound to ANY tab?
fn root_bound_any(app: &AppState, root_id: &str) -> bool {
    let data = app.app_data.read();
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .any(|t| t.comms_bindings.iter().any(|b| b.root_id == root_id))
}

/// Fetch author records for any posts whose author isn't cached yet (best-effort).
async fn resolve_authors(
    client: &MattermostClient,
    posts: &[&mattermost::Post],
    authors: &mut HashMap<String, User>,
) {
    let missing: Vec<String> = posts
        .iter()
        .map(|p| p.user_id.clone())
        .filter(|id| !authors.contains_key(id))
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    if !missing.is_empty() {
        if let Ok(users) = client.users_by_ids(&missing).await {
            for u in users {
                authors.insert(u.id.clone(), u);
            }
        }
    }
}

/// Execute a summon pickup: bind the thread to the monitor tab and inject the
/// request (with full transcript) into its agent session.
#[allow(clippy::too_many_arguments)]
async fn summon_pickup(
    app: &Arc<AppState>,
    client: &MattermostClient,
    tab_id: &str,
    pty_id: &str,
    ch: &crate::state::CommsMonitorChannel,
    root_id: &str,
    thread: &[mattermost::Post],
    summon_post: &mattermost::Post,
    who: &str,
    uname: &str,
    is_authorized: bool,
    bot_username: &str,
) -> Result<(), String> {
    let staging = staging_target_for_tab(app, tab_id);

    // Has THIS tab's current agent already been shown this thread? Releasing a finished
    // thread is the normal ending and an @mention brings the agent straight back, so a
    // re-summon is the common case — and re-sending the whole transcript (plus
    // re-downloading and re-staging every attachment in it) for a thread the agent read
    // twenty minutes ago is pure waste. `usable_receipt` only answers yes for the same
    // agent session; anything else never saw it.
    let receipt = usable_receipt(app, tab_id, root_id);
    let fresh: Vec<&mattermost::Post> = match &receipt {
        Some(r) => thread
            .iter()
            .filter(|p| p.create_at > r.delivered_through)
            .collect(),
        None => Vec::new(),
    };
    // A receipt with nothing new behind it means the cursor and the thread disagree; send
    // everything rather than injecting a pickup with no content in it.
    let resuming = receipt.is_some() && !fresh.is_empty();
    let posts: Vec<&mattermost::Post> = if resuming {
        fresh
    } else {
        thread.iter().collect()
    };
    let attachment_notes = stage_attachments(client, &staging, &posts).await;
    let owned: Vec<mattermost::Post> = posts.iter().map(|p| (*p).clone()).collect();
    let transcript = build_transcript(client, &owned, root_id, &attachment_notes).await;
    let already_seen = thread.len().saturating_sub(owned.len());
    let last_seen = thread
        .iter()
        .map(|p| p.create_at)
        .max()
        .unwrap_or_else(now_ms);
    let permalink = format!(
        "{}/{}/pl/{root_id}",
        client.base_url(),
        ch.team_name
    );

    // Persist the binding BEFORE injecting — if injection fails the binding watcher
    // has nothing new to deliver (cursor at thread tip) and the caller holds the
    // channel cursor to retry... so bind only on inject success instead. Order:
    // inject first, bind after, so a failed paste leaves no half-picked-up state.
    let tag = if is_authorized { "AUTHORIZED" } else { "support" };
    let (instructions, approvers) = {
        let prefs = &app.app_data.read().preferences;
        let instructions = prefs
            .comms_instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\nOperator instructions for chat communication: {s}"))
            .unwrap_or_default();
        // Who can sign off on a support-tier request to CHANGE anything — the agent
        // can't escalate without knowing whom to @mention.
        let names: Vec<String> = prefs
            .comms_authorized_users
            .iter()
            .map(|u| u.trim().trim_start_matches('@').to_string())
            .filter(|u| !u.is_empty())
            .collect();
        let approvers = if names.is_empty() {
            String::new()
        } else {
            format!(
                " Authorized users who can approve changes: @{}.",
                names.join(", @")
            )
        };
        (instructions, approvers)
    };
    // What the agent is actually given, and how to get the rest. The recall line is not
    // decoration: the receipt proves the session was SHOWN the history, not that it still
    // has it — a compaction or a /clear leaves the same session id behind. So every pickup
    // says how to pull the thread back, and the trimmed one says it emphatically.
    let thread_section = if resuming {
        format!(
            "\nYou have worked this thread before and released it. Its earlier {already_seen} \
             message(s) were already delivered into THIS session, so only what is NEW is below. \
             If you no longer have that history — you were compacted, cleared, or simply cannot \
             see it — call readCommsThread with root_id \"{root_id}\" and you get the whole thread \
             back. One cheap call, and it exists for exactly this: never guess at the earlier \
             context, and never make the humans repeat what they already wrote.\nNew message(s):\n{transcript}"
        )
    } else {
        format!(
            "\nThe full thread is below. If you later lose it — a compaction, a /clear — \
             readCommsThread with root_id \"{root_id}\" returns it in full at any time.\n\
             Summon message and thread so far:\n{transcript}"
        )
    };
    let payload = format!(
        "[Mattermost pickup — {who} (@{uname}) [{tag}] summoned you (@{bot_username}) in channel \"{}\". \
         This tab is now bound to that thread (root_id {root_id}, {permalink}). Work it per the \
         /maiterm resolve workflow from the maiterm skill. \
         FIRST ACTION: post a short ack on the thread with postCommsReply — say you've picked it \
         up, what you understand the ask to be, and that they must @{bot_username} to reach you. \
         Do this NOW, before investigating, delegating, or reading any code: a human is watching \
         the thread and silence reads as nobody took it. Then go quiet and work. \
         If you are already working another thread, delegate this one to a subagent (Task tool) \
         — or, if this tab is in a Mesh Workspace and a peer's purpose matches the issue \
         (listBridgedPeers), to that peer — so both proceed independently; the ack still comes \
         first and is yours to post. You stay the dispatcher either way — and \
         ALWAYS pass root_id \"{root_id}\" on postCommsReply/readCommsThread calls for this \
         thread. When the work is done and posted, RELEASE this thread (postCommsReply with \
         resolve: true) instead of holding the slot waiting for a human to confirm — this \
         channel is monitored, so an @{bot_username} reply here summons you straight back. \
         {approvers}{instructions}{thread_section}]",
        ch.name
    );
    // The draft check ran before the attachment downloads and the transcript fetch above.
    if draft_blocks(app, tab_id) {
        return Err(DRAFT_HOLD.into());
    }
    crate::mailink::submit_prompt(app, tab_id, pty_id, &payload).await?;

    let binding = CommsBinding {
        provider: "mattermost".to_string(),
        server_url: client.base_url().to_string(),
        channel_id: ch.id.clone(),
        root_id: root_id.to_string(),
        permalink,
        last_seen_create_at: last_seen.max(summon_post.create_at),
        // The pickup payload above carried everything from the receipt watermark (or the
        // start of the thread) up to the tip, so that is what this session has now seen.
        last_delivered_create_at: last_seen.max(summon_post.create_at),
        bound_at: now_ms(),
        // Summoned = a human's thread; stay mention-gated.
        deliver_all_replies: false,
        // A person @mentioned the bot here: answering them is what they asked for.
        outbound_needs_approval: false,
    };
    let data_clone = {
        let mut data = app.app_data.write();
        let Some(tab) = data
            .windows
            .iter_mut()
            .flat_map(|w| &mut w.workspaces)
            .flat_map(|ws| &mut ws.panes)
            .flat_map(|p| &mut p.tabs)
            .find(|t| t.id == tab_id)
        else {
            return Err(format!("tab {tab_id} vanished during pickup"));
        };
        if !tab.comms_bindings.iter().any(|b| b.root_id == root_id) {
            tab.comms_bindings.push(binding);
        }
        data.clone()
    };
    if let Err(e) = crate::state::save_state(&data_clone) {
        log::warn!("[comms] failed to persist pickup binding: {e}");
    }
    log::info!("[comms] picked up thread {root_id} from {} into tab {tab_id}", ch.name);
    Ok(())
}

/// Advance a binding's cursors and persist (only when one actually moved).
///
/// TWO cursors, and the difference matters. `last_seen_create_at` is the SCAN cursor: it
/// jumps past everything the tick looked at, including ambient chatter that was never
/// aimed at the bot and so was never injected — that is what stops the watcher re-reading
/// the same posts forever. `last_delivered_create_at` moves only for posts actually
/// injected into the session.
///
/// A thread receipt has to record the second one. Using the scan cursor would have a
/// re-summon skip every ambient message the agent was never shown while telling it those
/// messages "were already delivered into THIS session" — a false claim that also disarms
/// the readCommsThread escape hatch, since the agent is told nothing is missing.
fn advance_cursor(
    app: &AppState,
    tab_id: &str,
    root_id: &str,
    new_cursor: i64,
    delivered: Option<i64>,
) {
    let data_clone = {
        let mut data = app.app_data.write();
        let mut changed = false;
        for tab in data
            .windows
            .iter_mut()
            .flat_map(|w| &mut w.workspaces)
            .flat_map(|ws| &mut ws.panes)
            .flat_map(|p| &mut p.tabs)
            .filter(|t| t.id == tab_id)
        {
            if let Some(b) = tab.comms_bindings.iter_mut().find(|b| b.root_id == root_id) {
                if b.last_seen_create_at < new_cursor {
                    b.last_seen_create_at = new_cursor;
                    changed = true;
                }
                if let Some(d) = delivered {
                    if b.last_delivered_create_at < d {
                        b.last_delivered_create_at = d;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            return;
        }
        data.clone()
    };
    if let Err(e) = crate::state::save_state(&data_clone) {
        log::warn!("[comms] failed to persist thread cursor: {e}");
    }
}

/// Advance a monitored channel's scan cursor and persist (only when it moved).
fn advance_monitor_cursor(app: &AppState, tab_id: &str, channel_id: &str, new_cursor: i64) {
    let data_clone = {
        let mut data = app.app_data.write();
        let mut changed = false;
        for tab in data
            .windows
            .iter_mut()
            .flat_map(|w| &mut w.workspaces)
            .flat_map(|ws| &mut ws.panes)
            .flat_map(|p| &mut p.tabs)
            .filter(|t| t.id == tab_id)
        {
            if let Some(m) = tab.comms_monitor.as_mut() {
                if let Some(ch) = m.channels.iter_mut().find(|c| c.id == channel_id) {
                    if ch.last_seen_create_at < new_cursor {
                        ch.last_seen_create_at = new_cursor;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            return;
        }
        data.clone()
    };
    if let Err(e) = crate::state::save_state(&data_clone) {
        log::warn!("[comms] failed to persist channel cursor: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(id: &str, user: &str, msg: &str, at: i64) -> mattermost::Post {
        mattermost::Post {
            id: id.into(),
            root_id: String::new(),
            channel_id: "ch".into(),
            user_id: user.into(),
            message: msg.into(),
            create_at: at,
            file_ids: Vec::new(),
            metadata: Default::default(),
            reply_count: 0,
            post_type: String::new(),
        }
    }

    #[test]
    fn channel_refs_parse() {
        assert_eq!(
            parse_channel_ref("https://mattermost.flyingman.biz:8065/fmp/channels/ews-updates").unwrap(),
            ChannelRef::Names {
                host: "mattermost.flyingman.biz:8065".into(),
                team: "fmp".into(),
                channel: "ews-updates".into()
            }
        );
        // query/fragment and a trailing slash are noise
        assert_eq!(
            parse_channel_ref("http://h/t/channels/c/?x=1#y").unwrap(),
            ChannelRef::Names { host: "h".into(), team: "t".into(), channel: "c".into() }
        );
        assert_eq!(
            parse_channel_ref("fmp/ews-updates").unwrap(),
            ChannelRef::Names { host: String::new(), team: "fmp".into(), channel: "ews-updates".into() }
        );
        assert_eq!(
            parse_channel_ref("abcdefghijklmnopqrstuvwxyz").unwrap(),
            ChannelRef::Id("abcdefghijklmnopqrstuvwxyz".into())
        );
        // a permalink is a thread, not a channel
        assert!(parse_channel_ref("https://h/t/pl/abc").is_err());
        assert!(parse_channel_ref("ews-updates").is_err());
    }

    #[test]
    fn channel_refs_parse_under_a_subpath_and_hosts_compare() {
        assert_eq!(
            parse_channel_ref("https://example.com/mattermost/team/channels/c").unwrap(),
            ChannelRef::Names { host: "example.com".into(), team: "team".into(), channel: "c".into() }
        );
        assert!(same_server_host("https://example.com/mattermost", "example.com"));
        assert!(same_server_host("https://Example.com:8065/", "example.com:8065"));
        assert!(!same_server_host("https://example.com", "other.com"));
    }

    #[test]
    fn channel_feed_groups_replies_under_their_thread() {
        let mut root = post("r1", "u", "root", 100);
        root.reply_count = 2;
        let mut reply = post("p2", "u", "reply", 300);
        reply.root_id = "r1".into();
        let lone = post("r3", "u", "lone", 200);
        // newest first, as the API returns them
        let page = [reply, lone, root];
        let groups = group_by_thread(&page);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].root_id, "r1");
        assert_eq!(groups[0].replies.len(), 1);
        assert_eq!(groups[1].root_id, "r3");
        assert!(groups[1].root_in_page);

        let mut joined = post("s1", "u", "u joined the channel.", 400);
        joined.post_type = "system_join_channel".into();
        let page = [joined, post("r4", "u", "hi", 350)];
        let groups = group_by_thread(&page);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].root_id, "r4");
    }

    #[test]
    fn only_mattermost_ids_pass() {
        assert!(is_mattermost_id("abcdefghijklmnopqrstuvwxyz"));
        assert!(!is_mattermost_id("../../users/me/abcdefghijk"));
        assert!(!is_mattermost_id("abcdefghijklmnopqrstuvwxy&"));
        assert!(!is_mattermost_id("short"));
    }

    #[test]
    fn classify_maps_mime_then_name() {
        use AttachmentKind::*;
        // images: mime wins, extension normalised for the Read tool
        assert_eq!(classify_attachment("image/png", "x"), (Image, "png".into()));
        assert_eq!(classify_attachment("image/jpeg", "x"), (Image, "jpg".into()));
        // mime absent/odd → filename extension decides, case-insensitive
        assert_eq!(
            classify_attachment("", "Screen Shot.PNG"),
            (Image, "png".into())
        );
        assert_eq!(
            classify_attachment("application/octet-stream", "photo.jpeg"),
            (Image, "jpg".into())
        );
    }

    #[test]
    fn classify_covers_documents_not_just_images() {
        use AttachmentKind::*;
        assert_eq!(
            classify_attachment("application/pdf", "invoice"),
            (Pdf, "pdf".into())
        );
        // Mattermost frequently reports octet-stream — the name has to carry it
        assert_eq!(
            classify_attachment("application/octet-stream", "spec.pdf"),
            (Pdf, "pdf".into())
        );
        assert_eq!(classify_attachment("", "NOTES.md"), (Text, "md".into()));
        assert_eq!(classify_attachment("text/csv", "rows.csv"), (Text, "csv".into()));
        assert_eq!(
            classify_attachment(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "report.docx"
            ),
            (Office, "docx".into())
        );
        assert_eq!(
            classify_attachment("application/octet-stream", "Q3 numbers.xlsx"),
            (Office, "xlsx".into())
        );
        assert_eq!(classify_attachment("", "deck.pptx"), (Office, "pptx".into()));
        assert_eq!(classify_attachment("application/msword", "old.doc"), (Office, "doc".into()));
    }

    #[test]
    fn unknown_types_are_still_staged_as_binary() {
        use AttachmentKind::*;
        // Nothing is refused any more — an unrecognised file is staged and described,
        // not dropped with "not a viewable image".
        assert_eq!(classify_attachment("application/zip", "logs.zip"), (Binary, "zip".into()));
        assert_eq!(classify_attachment("", "coredump"), (Binary, "bin".into()));
        // a hostile "extension" never reaches the staged path
        assert_eq!(
            classify_attachment("", "evil.../../etc/passwd"),
            (Binary, "bin".into())
        );
    }

    #[test]
    fn kind_noun_names_the_office_flavour() {
        assert_eq!(kind_noun(AttachmentKind::Office, "xlsx"), "Excel spreadsheet");
        assert_eq!(kind_noun(AttachmentKind::Office, "docx"), "Word document");
        assert_eq!(kind_noun(AttachmentKind::Office, "pptx"), "PowerPoint deck");
        assert_eq!(kind_noun(AttachmentKind::Pdf, "pdf"), "PDF");
        assert_eq!(kind_noun(AttachmentKind::Text, "md"), "file");
    }

    fn receipt(root: &str, released_at: i64) -> CommsThreadReceipt {
        CommsThreadReceipt {
            root_id: root.to_string(),
            channel_id: "chan".to_string(),
            delivered_through: released_at,
            session_id: Some("sess".to_string()),
            released_at,
        }
    }

    #[test]
    fn receipts_age_out_and_stay_bounded() {
        let now = 10 * RECEIPT_TTL_MS;
        let mut rs = vec![
            receipt("fresh", now - 1000),
            receipt("stale", now - RECEIPT_TTL_MS - 1),
        ];
        prune_receipts(&mut rs, now);
        assert_eq!(rs.len(), 1);
        assert_eq!(rs[0].root_id, "fresh");

        // Over the cap, the OLDEST go — a thread released long ago is the one whose
        // history the agent is least likely to still be holding.
        let mut many: Vec<CommsThreadReceipt> = (0..MAX_THREAD_RECEIPTS as i64 + 5)
            .map(|i| receipt(&format!("r{i}"), now - i))
            .collect();
        prune_receipts(&mut many, now);
        assert_eq!(many.len(), MAX_THREAD_RECEIPTS);
        assert_eq!(many[0].root_id, "r0", "newest kept");
        assert!(!many.iter().any(|r| r.root_id == "r24"), "oldest dropped");
    }

    #[test]
    fn releasing_a_thread_records_where_the_session_got_to() {
        let mut tab = crate::state::Tab::new("Chat Handler".to_string());
        let binding = CommsBinding {
            provider: "mattermost".to_string(),
            server_url: "https://mm.example.com".to_string(),
            channel_id: "chan".to_string(),
            root_id: "root".to_string(),
            permalink: "https://mm.example.com/t/pl/root".to_string(),
            last_seen_create_at: 5000,
            last_delivered_create_at: 4242,
            bound_at: 1,
            deliver_all_replies: false,
            outbound_needs_approval: false,
        };
        note_released_thread(&mut tab, &binding, Some("sess-1".to_string()));
        assert_eq!(tab.comms_thread_receipts.len(), 1);
        let r = &tab.comms_thread_receipts[0];
        assert_eq!(r.root_id, "root");
        assert_eq!(
            r.delivered_through, 4242,
            "the receipt records what was DELIVERED (4242), never the scan cursor (5000) —              the gap is ambient posts the watcher skipped and the agent never saw"
        );
        assert_eq!(r.session_id.as_deref(), Some("sess-1"));

        // Working the same thread again and releasing it again REPLACES the receipt
        // rather than stacking one per round trip.
        let mut later = binding.clone();
        later.last_delivered_create_at = 9999;
        note_released_thread(&mut tab, &later, Some("sess-1".to_string()));
        assert_eq!(tab.comms_thread_receipts.len(), 1);
        assert_eq!(tab.comms_thread_receipts[0].delivered_through, 9999);
    }

    #[test]
    fn a_receipt_only_applies_to_the_session_that_earned_it() {
        // The rule `usable_receipt` enforces: a receipt proves a session was SHOWN the
        // thread. A different session — restart, resume, a fresh agent in the same tab —
        // saw none of it, so the summon must carry the whole transcript.
        let r = receipt("root", 1000);
        assert!(r.session_id.as_deref() == Some("sess"));
        assert_ne!(r.session_id.as_deref(), Some("other-session"));
    }

    #[test]
    fn a_dead_tab_is_not_an_agent_however_the_registry_looks() {
        use crate::pty::AgentLiveness;
        let l = |agent_running, ssh_foreground| AgentLiveness { agent_running, ssh_foreground };
        // `None` = we could not tell who holds the tty, which must not be read as either
        // answer; it leaves the decision to the two liveness signals.
        let unknown = None;

        // The 2026-09-08 incident, exactly: nova's ssh had closed, no agent was left in the
        // local tree, and the tab sat at `dMac[~]#` — while agent_sessions still held a row
        // from two days earlier, because the SessionEnd hook died with the transport that
        // was supposed to carry it. Delivering on the strength of that row typed a
        // Mattermost pickup, trailing CR included, into a shell that ran it.
        assert!(!agent_has_the_terminal(&l(false, false), unknown));

        // Either signal alone is enough to deliver.
        assert!(agent_has_the_terminal(&l(true, false), unknown), "local agent process");
        assert!(
            agent_has_the_terminal(&l(false, true), unknown),
            "inside ssh — the remote agent is invisible locally, so a live remote session \
             stands in for it (same stand-in the mesh readiness check makes)"
        );
        assert!(agent_has_the_terminal(&l(true, true), unknown));
    }

    #[test]
    fn a_suspended_agent_leaves_the_shell_in_front_and_must_not_be_typed_into() {
        use crate::pty::AgentLiveness;
        let l = |agent_running, ssh_foreground| AgentLiveness { agent_running, ssh_foreground };

        // Ctrl+Z on a chat-handler tab: the shell takes the tty back, but the agent process
        // is still in the tab's descendant tree, so `agent_running` stays true. Trusting the
        // tree alone here pastes a Mattermost thread onto a live prompt — the same failure
        // as a dead session row, reached from the opposite direction.
        assert!(
            !agent_has_the_terminal(&l(true, false), Some(true)),
            "the shell owning the tty vetoes delivery no matter what the process tree says"
        );
        // ...and the veto outranks the ssh stand-in too.
        assert!(!agent_has_the_terminal(&l(true, true), Some(true)));

        // A shell that does NOT hold the tty is the ordinary working case: some other job
        // (the agent, or ssh) is in front.
        assert!(agent_has_the_terminal(&l(true, false), Some(false)));
        assert!(agent_has_the_terminal(&l(false, true), Some(false)));
        // Still nothing alive → still no delivery, whoever holds the tty.
        assert!(!agent_has_the_terminal(&l(false, false), Some(false)));
    }

    #[test]
    fn permalink_accepts_standard_form() {
        let p = parse_permalink("https://chat.example.com/myteam/pl/abc123XYZ").unwrap();
        assert_eq!(p.host, "chat.example.com");
        assert_eq!(p.post_id, "abc123XYZ");
    }

    #[test]
    fn permalink_strips_query_and_allows_port() {
        let p = parse_permalink("http://localhost:8065/team/pl/xyz?focus=1#top").unwrap();
        assert_eq!(p.host, "localhost:8065");
        assert_eq!(p.post_id, "xyz");
    }

    #[test]
    fn permalink_rejects_garbage() {
        assert!(parse_permalink("not a url").is_err());
        assert!(parse_permalink("https://chat.example.com/team/channels/town-square").is_err());
        assert!(parse_permalink("https://chat.example.com/team/pl/").is_err());
    }

    #[test]
    fn format_ts_civil_math() {
        assert_eq!(format_ts_ms(0), "1970-01-01 00:00 UTC");
        // 2024-02-29 12:30 UTC (leap day) = 1709209800000 ms
        assert_eq!(format_ts_ms(1_709_209_800_000), "2024-02-29 12:30 UTC");
    }

    #[test]
    fn mentions_username_boundary_and_case() {
        assert!(mentions_username("hey @maibot can you look", "maibot"));
        assert!(mentions_username("HEY @MaiBot!", "maibot"));
        assert!(mentions_username("@maibot", "maibot"));
        // right-boundary: @maibot must not match @maibot2 / @maibotx
        assert!(!mentions_username("ping @maibot2 instead", "maibot"));
        assert!(!mentions_username("ping @maibot-staging", "maibot"));
        // no mention at all
        assert!(!mentions_username("just chatting about the bug", "maibot"));
        assert!(!mentions_username("email me@maibot.com", "maibot")); // no leading @
    }

    #[test]
    fn summon_answered_detection() {
        // Bot acked after the mention → handled, not a fresh summon.
        let t = vec![
            post("1", "alice", "@maibot confirmed, all good", 100),
            post("2", "bot", "Thanks — closing this out.", 200),
        ];
        assert!(summon_already_answered(&t, "bot", 100));
        // Busy-queue notice after the mention does NOT count — still waiting.
        let t = vec![
            post("1", "alice", "@maibot take a look", 100),
            post("2", "bot", BUSY_REPLY_MSG, 200),
        ];
        assert!(!summon_already_answered(&t, "bot", 100));
        // Bot replies BEFORE the mention → "@maibot it broke again" is a fresh summon.
        let t = vec![
            post("1", "bot", "resolution posted", 100),
            post("2", "alice", "@maibot it broke again", 200),
        ];
        assert!(!summon_already_answered(&t, "bot", 200));
        // No bot posts at all → fresh summon.
        let t = vec![post("1", "alice", "@maibot help", 100)];
        assert!(!summon_already_answered(&t, "bot", 100));
    }

    #[test]
    fn addressed_posts_gate_on_mention() {
        let thread = vec![
            post("1", "alice", "old @maibot", 100),         // before cursor
            post("2", "bot", "@maibot self", 200),           // bot's own post
            post("3", "bob", "   ", 250),                     // empty
            post("4", "carol", "chatting, not for the bot", 300), // no mention
            post("5", "alice", "@maibot please retest", 350),// addressed
        ];
        let addressed = new_addressed_posts(&thread, 100, "bot", "maibot", false);
        assert_eq!(addressed.len(), 1);
        assert_eq!(addressed[0].id, "5");
    }

    /// A post carrying only files (no caption) — Mattermost splits a drag-and-drop
    /// upload from its text, so this is what 3 screenshots with no words look like.
    fn post_with_files(id: &str, user: &str, ms: i64) -> mattermost::Post {
        let mut p = post(id, user, "", ms);
        p.file_ids = vec!["f1".into(), "f2".into(), "f3".into()];
        p
    }

    #[test]
    fn attachment_only_posts_are_delivered_not_dropped_as_empty() {
        // The empty-body filter exists for join/leave noise; it was also eating
        // caption-less screenshot posts, which then advanced the cursor and were lost
        // to the session forever (only a manual readCommsThread showed them).
        let thread = vec![
            post("1", "bot", "any update?", 100),
            post_with_files("2", "alice", 200),
        ];
        // Agent-opened thread: delivered on content alone.
        let all = new_addressed_posts(&thread, 100, "bot", "maibot", true);
        assert_eq!(all.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["2"]);
        // Truly empty (system/join) posts are still skipped.
        let noise = vec![post("3", "alice", "   ", 300)];
        assert!(new_addressed_posts(&noise, 100, "bot", "maibot", true).is_empty());
    }

    #[test]
    fn captionless_uploads_ride_along_with_a_recent_mention() {
        // Mention-gated thread: an attachment-only post can never @mention, so it is
        // delivered when the same author addressed the bot just before it — "@maibot
        // look at this" followed by the dragged-in screenshots.
        let thread = vec![
            post("1", "alice", "@maibot look at this", 1_000_000),
            post_with_files("2", "alice", 1_000_500),
        ];
        let out = new_addressed_posts(&thread, 999_999, "bot", "maibot", false);
        assert_eq!(out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);

        // Not swept in: a different author's upload, and one long past the window.
        let unrelated = vec![
            post("1", "alice", "@maibot look at this", 1_000_000),
            post_with_files("2", "bob", 1_000_500),
            post_with_files("3", "alice", 1_000_000 + 6 * 60 * 1000),
        ];
        let out = new_addressed_posts(&unrelated, 999_999, "bot", "maibot", false);
        assert_eq!(out.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["1"]);
    }

    #[test]
    fn deliver_all_ungates_mentions_but_not_the_rest() {
        // A thread the agent opened itself: every human reply is an answer to it, so no
        // @mention is required — but the bot's own posts, empties, and already-delivered
        // posts must still be excluded, or it would talk to itself in a loop.
        let thread = vec![
            post("1", "alice", "old reply", 100),          // before cursor
            post("2", "bot", "my own opener", 200),         // bot's own post
            post("3", "bob", "   ", 250),                   // empty
            post("4", "carol", "no mention here", 300),     // delivered only when ungated
            post("5", "alice", "@maibot explicit", 350),
        ];
        let all = new_addressed_posts(&thread, 100, "bot", "maibot", true);
        assert_eq!(
            all.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["4", "5"]
        );
    }

    #[test]
    fn injection_blocked_by_prompt_checks_all_session_rows_for_tab() {
        use crate::state::app_state::{AgentSessionInfo, AgentSessionState};
        use crate::state::AgentRuntime;

        let app = Arc::new(AppState::new());
        let mk = |state: AgentSessionState| AgentSessionInfo {
            runtime: AgentRuntime::Codex,
            tab_id: "tab-multi".into(),
            cwd: None,
            state,
            tool_name: None,
            tool_detail: None,
            pending_question: None,
            pending_question_at: None,
            transcript_path: None,
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            finished_a_turn: false,
            interrupted: false,
            connection_id: None,
        };
        {
            let mut s = app.agent_sessions.write();
            // Insert multiple stale idle rows plus one live WaitingPermission row; regardless of
            // HashMap iteration order, the live prompt must block injection.
            for i in 0..8 {
                s.insert(format!("stale-{i}"), mk(AgentSessionState::WaitingInput));
            }
            s.insert("live-perm".into(), mk(AgentSessionState::WaitingPermission));
        }
        assert!(injection_blocked_by_prompt(&app, "tab-multi").is_some());
    }
}
