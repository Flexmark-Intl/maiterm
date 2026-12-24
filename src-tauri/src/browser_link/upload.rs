//! `browserUpload` (docs/browser-link.md §4.1): an agent puts files into a web page through a
//! Chrome tab its human linked. A file sent there leaves the machine through the human's own
//! signed-in browser, so maiTerm, never Chrome, reads each file and decides whether it may go:
//!
//! - **Files that look like secrets are refused outright** (`secret_shaped`): keys, `.env` files,
//!   credential stores, anything under `~/.ssh`. No card offers them.
//! - **Free:** a file in the agent's project (its session's folder, at the git checkout's top
//!   level) or its own scratch folder, or in a folder the human already granted it for that site.
//! - **Anything else is asked** (Darryl, 2026-12-19): one `browser_upload` request whose card lists
//!   every file, its size and the site, and may also ask for a whole folder ("files in x folder"),
//!   which the approval grants to that agent for that site until maiTerm quits.
//!
//! Every path is judged where it really points (a symlink in the project naming `~/.ssh/id_rsa` is
//! the key, not a project file). An ssh tab's files are read on its host over the bridge's own
//! socket, and every upload from one is asked: its project folder is a folder there.
//!
//! **What is approved is what goes.** An asked upload is copied at filing, with a SHA-256 of each
//! copy, into maiTerm's own data folder (never a shared temp dir); the approval uploads that copy
//! only if it still matches, and only if the tab is still on the site the card named.
//!
//! The extension builds real File objects inside the page (driver.js `upload`): Chrome refuses
//! its set-files-by-path to an extension without file access, which a store install lacks.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

use super::{command, links_of, site_of, Link};
use crate::state::AppState;

pub const KIND: &str = "browser_upload";

/// All the files of one upload together. Base64 over the extension's socket and into the page
/// (50 MB measured at 1.6 s in Chrome for Testing).
pub const MAX_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_FILES: usize = 20;
/// One WebSocket frame to the extension: 768 KiB of file, 1 MiB of base64.
const CHUNK_BYTES: usize = 768 * 1024;
/// Reading one file over ssh.
const REMOTE_DEADLINE: Duration = Duration::from_secs(90);

/// The oldest extension that can upload.
const EXTENSION_VERSION: &str = "0.4.0";

/// A folder the human let one agent upload from, to one site, until maiTerm quits.
#[derive(Clone, Debug, PartialEq)]
struct Grant {
    tab_id: String,
    site: String,
    /// The ssh host's key for an ssh tab's folder, `None` for this computer.
    host: Option<String>,
    folder: String,
}

static GRANTS: LazyLock<Mutex<Vec<Grant>>> = LazyLock::new(Default::default);

/// One file the human approved for one agent and one site, as it was then (its SHA-256): until
/// maiTerm quits the same file, unchanged, goes there again without a card, so an upload that
/// failed in the page (or is redone) after its approval doesn't ask a second time.
#[derive(Clone, Debug, PartialEq)]
struct Approved {
    tab_id: String,
    site: String,
    host: Option<String>,
    real: String,
    sha256: String,
}

static APPROVED: LazyLock<Mutex<Vec<Approved>>> = LazyLock::new(Default::default);

/// Held from a sweep through staging and filing, so one upload's sweep never removes another's
/// copies between their being written and their request being filed.
static STAGING: Mutex<()> = Mutex::new(());

/// Where a tab's files are.
#[derive(Clone)]
enum Place {
    Local,
    Remote { host_key: String, ssh_args: String },
}

impl Place {
    fn host(&self) -> Option<String> {
        match self {
            Place::Local => None,
            Place::Remote { host_key, .. } => Some(host_key.clone()),
        }
    }
}

/// One file as read: where it really is, and its bytes.
struct Read {
    given: String,
    real: String,
    bytes: Vec<u8>,
}

/// The page's host and port exactly as the extension's `new URL(url).host` reads it (no user
/// info, no path), "" when the address has none: what the page is checked against just before
/// the files go in. `site_of` is for reading, and filters characters, so it can't be compared.
fn page_host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else { return String::new() };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.rsplit_once('@').map_or(authority, |(_, h)| h).to_string()
}

fn error(msg: impl Into<String>) -> Value {
    json!({ "error": msg.into() })
}

fn name_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into())
}

// ── What may never go ──────────────────────────────────────────────────────────────────────────

/// Folders whose every file is a credential or close to one.
const SECRET_DIRS: [&str; 10] = [".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".password-store", "keychains", ".gcloud", ".1password"];
/// Whole file names.
const SECRET_NAMES: [&str; 16] = [
    ".vault-token", ".credentials.json", ".netrc", ".npmrc", ".pypirc", ".git-credentials", ".pgpass", ".htpasswd", "credentials", "credentials.json",
    "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".my.cnf", "service-account.json",
];
/// File extensions.
const SECRET_EXTS: [&str; 9] = ["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk", "ovpn"];

/// Why a path looks like a secret, or `None`. Judged on every path a file is known by (the one
/// the agent gave and the one it resolves to), so neither a symlink nor a rename gets one past.
pub(crate) fn secret_shaped(path: &str) -> Option<&'static str> {
    let lower = path.replace('\\', "/").to_lowercase();
    let parts: Vec<&str> = lower.split('/').filter(|p| !p.is_empty()).collect();
    let Some(name) = parts.last() else { return None };
    for (i, p) in parts.iter().enumerate() {
        if SECRET_DIRS.contains(p) {
            return Some("it is in a folder that holds credentials");
        }
        if *p == ".config" && parts.get(i + 1).is_some_and(|n| matches!(*n, "gcloud" | "gh" | "op" | "doctl")) {
            return Some("it is in a folder that holds credentials");
        }
    }
    if SECRET_NAMES.contains(name) {
        return Some("its name is a credential file's");
    }
    let sample = matches!(name.rsplit('.').next(), Some("example" | "sample" | "template" | "dist"));
    if *name == ".env" || name.starts_with(".envrc") || name.ends_with(".env") || (name.starts_with(".env.") && !sample) {
        return Some("it is an environment file, which holds secrets");
    }
    if let Some(ext) = name.rsplit_once('.').map(|(_, e)| e) {
        if SECRET_EXTS.contains(&ext) {
            return Some("its kind of file holds keys or certificates");
        }
    }
    None
}

// ── Where it may go without asking ──────────────────────────────────────────────────────────────

/// Is `inner` inside `outer` (or the same folder), by whole components?
fn within(inner: &str, outer: &str) -> bool {
    Path::new(inner).starts_with(Path::new(outer))
}

/// A folder too wide to be a project or a grant: the root, the home folder or above it.
fn too_wide(folder: &str) -> bool {
    let p = Path::new(folder);
    if p.parent().is_none() {
        return true;
    }
    match dirs::home_dir().and_then(|h| std::fs::canonicalize(&h).ok().or(Some(h))) {
        Some(home) => home.starts_with(p),
        None => false,
    }
}

/// The agent's own folders on this computer: each of its sessions' project (the git checkout's top
/// level, else the folder it started in) and Claude's scratch folder for that session. A project
/// that is the home folder or wider frees nothing.
async fn free_roots(state: &Arc<AppState>, tab_id: &str) -> (Vec<String>, Vec<String>) {
    let sessions: Vec<(String, Option<String>)> =
        state.agent_sessions.read().iter().filter(|(_, s)| s.tab_id == tab_id).map(|(id, s)| (id.clone(), s.cwd.clone())).collect();
    let mut projects = Vec::new();
    for cwd in sessions.iter().filter_map(|(_, c)| c.clone()) {
        let top = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new(crate::util::proc::program("git")).args(["rev-parse", "--show-toplevel"]).current_dir(&cwd).kill_on_drop(true).output(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or(cwd);
        if let Ok(real) = std::fs::canonicalize(&top) {
            let real = real.to_string_lossy().to_string();
            if !too_wide(&real) && !projects.contains(&real) {
                projects.push(real);
            }
        }
    }
    (projects, sessions.into_iter().map(|(id, _)| id).collect())
}

/// Claude's scratch folder for one of these sessions: `<tmp>/claude-<uid>/<project>/<session>/scratchpad`.
fn in_scratchpad(real: &str, sessions: &[String]) -> bool {
    let parts: Vec<&str> = real.split('/').collect();
    let under_tmp = ["/tmp/claude-", "/private/tmp/claude-"].iter().any(|p| real.starts_with(p));
    under_tmp && parts.windows(2).any(|w| sessions.iter().any(|s| !s.is_empty() && w[0] == s) && w[1] == "scratchpad")
}

fn granted(tab_id: &str, site: &str, host: &Option<String>, real: &str) -> Option<String> {
    GRANTS
        .lock()
        .iter()
        .find(|g| g.tab_id == tab_id && g.site == site && &g.host == host && within(real, &g.folder))
        .map(|g| g.folder.clone())
}

fn approved(tab_id: &str, site: &str, host: &Option<String>, real: &str, bytes: &[u8]) -> bool {
    let list = APPROVED.lock();
    let mine: Vec<&Approved> = list.iter().filter(|a| a.tab_id == tab_id && a.site == site && &a.host == host && a.real == real).collect();
    // Hashed only when there is an approval to compare with.
    !mine.is_empty() && {
        let sha = sha256_hex(bytes);
        mine.iter().any(|a| a.sha256 == sha)
    }
}

// ── Reading ────────────────────────────────────────────────────────────────────────────────────

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Run a short script on the tab's host over the bridge's own ssh socket. The login shell is
/// handed only `sh -s` and the script comes on stdin, where only POSIX `sh` reads it: a tcsh or
/// fish login shell can't parse it (as `mailink/inline_image.rs` does).
async fn remote_sh(host_key: &str, ssh_args: &str, script: String) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncWriteExt;
    let argv = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, "sh -s");
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&argv)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ssh could not start: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("ssh has no stdin")?;
    let out = tokio::time::timeout(REMOTE_DEADLINE, async move {
        stdin.write_all(script.as_bytes()).await.map_err(|e| format!("could not send the request: {e}"))?;
        drop(stdin);
        child.wait_with_output().await.map_err(|e| format!("ssh failed: {e}"))
    })
    .await
    .map_err(|_| format!("reading it from {host_key} took over {} s", REMOTE_DEADLINE.as_secs()))??;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if why.is_empty() { format!("the host answered exit {:?}", out.status.code()) } else { why });
    }
    Ok(out.stdout)
}

/// What a path really names on the tab's host, checked to be a folder (`dir`) or a file.
const REMOTE_RESOLVE: &str = r#"p=$(realpath -- {P} 2>/dev/null || readlink -f -- {P} 2>/dev/null); [ -n "$p" ] || { echo 'it does not exist' >&2; exit 3; }"#;

async fn read_remote(host_key: &str, ssh_args: &str, path: &str, budget: u64) -> Result<Read, String> {
    let script = format!(
        "{}\n[ -f \"$p\" ] || {{ echo 'it is not a regular file' >&2; exit 4; }}\nprintf '%s\\0' \"$p\"\nexec head -c {} < \"$p\"\n",
        REMOTE_RESOLVE.replace("{P}", &shell_quote(path)),
        budget + 1
    );
    let out = remote_sh(host_key, ssh_args, script).await?;
    let nul = out.iter().position(|b| *b == 0).ok_or("the host's answer made no sense")?;
    let real = String::from_utf8_lossy(&out[..nul]).to_string();
    let bytes = out[nul + 1..].to_vec();
    if bytes.len() as u64 > budget {
        return Err(too_big());
    }
    Ok(Read { given: path.to_string(), real, bytes })
}

fn too_big() -> String {
    format!(
        "together the files are over {}, the most one upload takes",
        crate::mailink::assets::human_bytes(MAX_TOTAL_BYTES)
    )
}

fn read_local(path: &str, budget: u64) -> Result<Read, String> {
    let real = std::fs::canonicalize(path).map_err(|e| format!("it can't be read: {e}"))?;
    let meta = std::fs::metadata(&real).map_err(|e| format!("it can't be read: {e}"))?;
    if !meta.is_file() {
        return Err(if meta.is_dir() { "it is a folder: name its files, or ask for the folder with allow_folder".into() } else { "it is not a regular file".into() });
    }
    if meta.len() > budget {
        return Err(too_big());
    }
    use std::io::Read as _;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(&real)
        .and_then(|f| f.take(budget + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("it can't be read: {e}"))?;
    if bytes.len() as u64 > budget {
        return Err(too_big());
    }
    Ok(Read { given: path.to_string(), real: real.to_string_lossy().to_string(), bytes })
}

async fn read_file(place: &Place, path: &str, budget: u64) -> Result<Read, String> {
    match place {
        Place::Local => {
            let p = path.to_string();
            tokio::task::spawn_blocking(move || read_local(&p, budget)).await.map_err(|e| e.to_string())?
        }
        Place::Remote { host_key, ssh_args } => read_remote(host_key, ssh_args, path, budget).await,
    }
}

async fn resolve_folder(place: &Place, path: &str) -> Result<String, String> {
    let real = match place {
        Place::Local => {
            let real = std::fs::canonicalize(path).map_err(|e| format!("it can't be read: {e}"))?;
            if !real.is_dir() {
                return Err("it is not a folder".into());
            }
            real.to_string_lossy().to_string()
        }
        Place::Remote { host_key, ssh_args } => {
            let script = format!(
                "{}\n[ -d \"$p\" ] || {{ echo 'it is not a folder' >&2; exit 4; }}\nprintf '%s' \"$p\"",
                REMOTE_RESOLVE.replace("{P}", &shell_quote(path))
            );
            String::from_utf8_lossy(&remote_sh(host_key, ssh_args, script).await?).to_string()
        }
    };
    if real.is_empty() || too_wide(&real) || (place.host().is_some() && real.matches('/').count() < 3) {
        return Err("it is too wide to grant: name the folder the files are in".into());
    }
    Ok(real)
}

// ── Staging what the human approves ─────────────────────────────────────────────────────────────

fn staging_root() -> Option<PathBuf> {
    crate::state::persistence::app_data_dir().map(|d| d.join("browser-upload"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Remove every staged folder no open upload request points at: denied, lapsed, lost in a restart.
fn sweep() {
    let Some(root) = staging_root() else { return };
    let Ok(entries) = std::fs::read_dir(&root) else { return };
    let open: std::collections::HashSet<String> = crate::agent_requests::open_of_kind(KIND)
        .iter()
        .filter_map(|r| r.args.get("staged_dir").and_then(Value::as_str).map(str::to_string))
        .collect();
    for e in entries.flatten() {
        if !open.contains(&e.file_name().to_string_lossy().to_string()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn drop_staged(dir: &str) {
    if let Some(root) = staging_root() {
        let _ = std::fs::remove_dir_all(root.join(dir));
    }
}

fn stage(files: &[Read]) -> Result<(String, Vec<Value>), String> {
    let root = staging_root().ok_or("maiTerm has no data folder")?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let dir = root.join(&id);
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if let Err(e) = std::fs::write(dir.join(i.to_string()), &f.bytes) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.to_string());
        }
        out.push(json!({ "copy": i.to_string(), "name": name_of(&f.real), "size": f.bytes.len(), "sha256": sha256_hex(&f.bytes), "source": f.real }));
    }
    Ok((id, out))
}

// ── Into the page ──────────────────────────────────────────────────────────────────────────────

struct Outgoing {
    name: String,
    bytes: Vec<u8>,
}

/// Send the files to the extension in pieces, then have it put them where the agent said.
/// `host` (`page_host`) is where the files may go: the extension checks the page is still there just before
/// it fills anything, since a navigation can land while the pieces are on their way.
async fn deliver(state: &Arc<AppState>, tab_id: &str, link: &Link, files: &[Outgoing], at: &Value, drop: bool, host: &str) -> Result<Value, String> {
    let upload_id = uuid::Uuid::new_v4().simple().to_string();
    let b64 = base64::engine::general_purpose::STANDARD;
    let too_old = |m: &str| {
        if m.contains("Unknown action") {
            format!(
                "The maiTerm Chrome extension in {} is too old to upload files. Ask your human to update it to {EXTENSION_VERSION} or newer (chrome://extensions, Update).",
                link.browser
            )
        } else {
            m.to_string()
        }
    };
    for (i, f) in files.iter().enumerate() {
        // An empty file still sends one piece, so the extension counts it.
        let pieces: Vec<&[u8]> = if f.bytes.is_empty() { vec![&[][..]] } else { f.bytes.chunks(CHUNK_BYTES).collect() };
        for piece in pieces {
            command(state, tab_id, link, "uploadChunk", json!({ "uploadId": upload_id, "file": i, "data": b64.encode(piece) }))
                .await
                .map_err(|e| too_old(&e.message))?;
        }
    }
    let meta: Vec<Value> =
        files.iter().map(|f| json!({ "name": f.name, "type": crate::mailink::assets::mime_for(&f.name), "size": f.bytes.len() })).collect();
    let mut args = json!({ "uploadId": upload_id, "files": meta, "drop": drop, "site": host });
    if let Some(r) = at.as_str() {
        args["ref"] = Value::String(r.to_string());
    }
    command(state, tab_id, link, "upload", args).await.map_err(|e| too_old(&e.message))
}

// ── The tool ───────────────────────────────────────────────────────────────────────────────────

fn place_of(state: &Arc<AppState>, tab_id: &str) -> Result<Place, String> {
    match crate::comms::staging_target_for_tab(state, tab_id) {
        crate::comms::StagingTarget::Local => Ok(Place::Local),
        crate::comms::StagingTarget::Remote { host_key, ssh_args } => Ok(Place::Remote { host_key, ssh_args }),
        crate::comms::StagingTarget::Unavailable => {
            Err("This ssh tab has no live maiTerm bridge right now, so its files can't be read. Nothing was uploaded; try again once the bridge is back.".into())
        }
    }
}

/// `browserUpload` on a link already picked. `at` is the bare ref (`e42`) or null.
pub(super) async fn run(state: &Arc<AppState>, app: &AppHandle, tab_id: &str, link: &Link, arguments: &Value, at: Value) -> Value {
    let paths: Vec<String> = match arguments.get("paths") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => {
            let mut v = Vec::new();
            for p in a {
                match p.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) if !v.iter().any(|x: &String| x == s) => v.push(s.to_string()),
                    Some(_) => {}
                    None => return error("paths must be a list of absolute file paths."),
                }
            }
            v
        }
        Some(_) => return error("paths must be a list of absolute file paths."),
    };
    let folder = arguments.get("allow_folder").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let drop = arguments.get("drop").and_then(Value::as_bool).unwrap_or(false);
    let reason = arguments.get("reason").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(500).collect::<String>());
    if paths.is_empty() && folder.is_none() {
        return error("Name the files to upload in paths (absolute paths), or ask for a folder with allow_folder.");
    }
    if paths.len() > MAX_FILES {
        return error(format!("One upload takes at most {MAX_FILES} files."));
    }
    if drop && at.is_null() {
        return error("drop needs ref: the drop zone, from browserSnapshot.");
    }
    if let Some(p) = paths.iter().chain(folder.iter()).find(|p| !p.starts_with('/') && !Path::new(p).is_absolute()) {
        return error(format!("{p} is not an absolute path. Nothing was uploaded."));
    }
    for p in paths.iter().chain(folder.iter()) {
        if let Some(why) = secret_shaped(p) {
            return error(format!("{p} looks like a secret ({why}), and maiTerm never uploads one. Nothing was uploaded."));
        }
    }
    // The extension refuses these too, but only after files were read and (if asked) a card was shown:
    // a page with no host (file://, about:blank, a data: or blob: page) can't be told apart from another.
    if page_host(&link.url).is_empty() {
        return error("This tab isn't on a web site (it has no host, like a file:// or about:blank page), and maiTerm uploads only to a page on a site. Nothing was uploaded.");
    }
    let place = match place_of(state, tab_id) {
        Ok(p) => p,
        Err(e) => return error(e),
    };
    let site = site_of(&link.url);

    let mut read = Vec::new();
    let mut total = 0u64;
    for p in &paths {
        let r = match read_file(&place, p, MAX_TOTAL_BYTES - total).await {
            Ok(r) => r,
            Err(e) => return error(format!("{p} can't be uploaded: {e}. Nothing was uploaded.")),
        };
        if let Some(why) = secret_shaped(&r.real) {
            return error(format!("{p} is {} and looks like a secret ({why}), and maiTerm never uploads one. Nothing was uploaded.", r.real));
        }
        total += r.bytes.len() as u64;
        read.push(r);
    }
    let folder_real = match &folder {
        None => None,
        Some(f) => match resolve_folder(&place, f).await {
            Ok(real) if secret_shaped(&format!("{real}/x")).is_some() => {
                return error(format!("{f} holds credentials, and maiTerm never uploads from there. Nothing was asked."))
            }
            Ok(real) => Some(real),
            Err(e) => return error(format!("{f} can't be granted: {e}. Nothing was asked.")),
        },
    };

    // Free: every file in the agent's own folders or a folder granted for this site, and no
    // folder asked for.
    let host = place.host();
    let free = folder_real.is_none() && {
        let (projects, sessions) = if host.is_none() { free_roots(state, tab_id).await } else { (Vec::new(), Vec::new()) };
        read.iter().all(|r| {
            (host.is_none() && (projects.iter().any(|p| within(&r.real, p)) || in_scratchpad(&r.real, &sessions)))
                || granted(tab_id, &site, &host, &r.real).is_some()
                || approved(tab_id, &site, &host, &r.real, &r.bytes)
        })
    };
    if free {
        let out: Vec<Outgoing> = read.into_iter().map(|r| Outgoing { name: name_of(&r.real), bytes: r.bytes }).collect();
        return match deliver(state, tab_id, link, &out, &at, drop, &page_host(&link.url)).await {
            Ok(Value::Object(mut o)) => {
                o.insert("tab".into(), Value::String(link.handle.clone()));
                Value::Object(o)
            }
            Ok(other) => json!({ "tab": link.handle, "result": other }),
            Err(e) => json!({ "tab": link.handle, "error": e }),
        };
    }
    // What the files would go into is checked before the human is asked, so a call that is going
    // to fail (no field, two fields and no ref, several files for a one-file field, a stale ref)
    // never puts a card in front of them. An extension older than the check skips it.
    if !read.is_empty() {
        let mut args = json!({ "drop": drop, "site": page_host(&link.url), "count": read.len() });
        if let Some(r) = at.as_str() {
            args["ref"] = Value::String(r.to_string());
        }
        if let Err(e) = command(state, tab_id, link, "uploadCheck", args).await {
            if !e.message.contains("Unknown action") {
                return json!({ "tab": link.handle, "error": format!("{} Nothing was uploaded and your human wasn't asked.", e.message.trim_end().trim_end_matches(" Nothing was uploaded.")) });
            }
        }
    }
    file_request(state, app, tab_id, link, &place, &site, read, folder_real, at, drop, reason)
}

#[allow(clippy::too_many_arguments)]
fn file_request(
    state: &Arc<AppState>,
    app: &AppHandle,
    tab_id: &str,
    link: &Link,
    place: &Place,
    site: &str,
    read: Vec<Read>,
    folder: Option<String>,
    at: Value,
    drop: bool,
    reason: Option<String>,
) -> Value {
    let Some(window) = crate::claude_code::server::find_window_for_tab(state, tab_id) else {
        return error("Your tab isn't in any maiTerm window, so there is nowhere to ask. Nothing was uploaded.");
    };
    let _staging = STAGING.lock();
    sweep();
    let (staged_dir, staged) = if read.is_empty() {
        (None, Vec::new())
    } else {
        match stage(&read) {
            Ok((d, s)) => (Some(d), s),
            Err(e) => return error(format!("The files couldn't be copied for your human to approve: {e}. Nothing was uploaded.")),
        }
    };
    let host_word = match place {
        Place::Local => String::new(),
        Place::Remote { host_key, .. } => format!(" on {host_key}"),
    };
    let summary = match (read.len(), &folder) {
        (0, Some(f)) => format!("Let this agent upload files from {f}{host_word} to {site}"),
        (1, _) => format!("Upload {} to {site}", name_of(&read[0].real)),
        (n, _) => format!("Upload {n} files to {site}"),
    };
    let mut effects = Vec::new();
    if !read.is_empty() {
        effects.push(format!("Into the Chrome tab {} ({}), signed in as you.", link.handle, link.browser));
        for r in &read {
            let named = if r.given != r.real { format!(" (the agent named it {})", r.given) } else { String::new() };
            effects.push(format!("{} ({}), from {}{host_word}{named}.", name_of(&r.real), crate::mailink::assets::human_bytes(r.bytes.len() as u64), r.real));
        }
        effects.push(match (at.as_str(), drop) {
            (Some(r), true) => format!("Dropped onto the drop zone {r} the agent picked on the page."),
            (Some(r), false) => format!("Into the file field or upload button {r} the agent picked on the page."),
            (None, _) => "Into the page's file field.".into(),
        });
        effects.push("What goes is a copy made now: a change to the files after this doesn't.".into());
        effects.push(format!("Only if the tab is still on {site} when you approve."));
        effects.push(format!(
            "Approving also lets this agent upload {} again to {site}, unchanged, without asking, until maiTerm quits.",
            if read.len() == 1 { "this file" } else { "these files" }
        ));
    }
    if let Some(f) = &folder {
        effects.push(format!(
            "Approving {}lets this agent upload any file in {f}{host_word} and its subfolders to {site} without asking, until maiTerm quits. Files that look like secrets are refused there too.",
            if read.is_empty() { "" } else { "also " }
        ));
    }
    let args = json!({
        "handle": link.handle,
        "chrome_tab_id": link.chrome_tab_id,
        "site": site,
        "page_host": page_host(&link.url),
        "host": place.host(),
        "ref": at,
        "drop": drop,
        "files": staged,
        "staged_dir": staged_dir,
        "folder": folder,
    });
    match crate::agent_requests::file(app, state, tab_id, &window, KIND, args, summary, effects, reason) {
        Ok(r) => json!({
            "tab": link.handle,
            "status": "awaiting_approval",
            "request_id": r.id,
            "summary": r.summary,
            "note": "Nothing is uploaded yet: these files are outside your project folder, so your human approves or denies the upload on a card in maiTerm or in maiLink, and you are told the outcome in this tab. getRequestStatus reads it meanwhile. Don't ask them in chat: only the card counts. Several files go on one card, and allow_folder asks for a whole folder for this site.",
        }),
        Err(e) => {
            if let Some(d) = &staged_dir {
                drop_staged(d);
            }
            error(e)
        }
    }
}

/// Carry out an approved upload from what was stored at filing (the window's executor calls it).
pub async fn carry_out(state: &Arc<AppState>, id: &str) -> Result<String, String> {
    let r = crate::agent_requests::get(id).ok_or("the request is gone")?;
    if r.kind != KIND || r.status != "approved" {
        return Err("only an approved upload is carried out".into());
    }
    let a = &r.args;
    let staged_dir = a.get("staged_dir").and_then(Value::as_str).map(str::to_string);
    let result = carry_out_inner(state, &r.tab_id, a, staged_dir.as_deref()).await;
    let _staging = STAGING.lock();
    if let Some(d) = &staged_dir {
        drop_staged(d);
    }
    sweep();
    result
}

async fn carry_out_inner(state: &Arc<AppState>, tab_id: &str, a: &Value, staged_dir: Option<&str>) -> Result<String, String> {
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let (handle, site) = (s("handle"), s("site"));
    let host = a.get("host").and_then(Value::as_str).map(str::to_string);
    let chrome_tab_id = a.get("chrome_tab_id").and_then(Value::as_i64);
    let link = links_of(tab_id)
        .into_iter()
        .find(|l| l.handle == handle && Some(l.chrome_tab_id) == chrome_tab_id)
        .ok_or_else(|| format!("the Chrome tab {handle} is no longer linked to the agent, so nothing was uploaded"))?;
    let now = site_of(&link.url);
    if now != site {
        return Err(format!("the tab {handle} is on {now} now, not {site} as the card said, so nothing was uploaded: ask again"));
    }
    let mut said = Vec::new();
    let files = a.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
    if !files.is_empty() {
        let dir = staging_root().zip(staged_dir).map(|(r, d)| r.join(d)).ok_or("the copies are gone, so nothing was uploaded: ask again")?;
        let mut out = Vec::new();
        for f in &files {
            let name = f.get("name").and_then(Value::as_str).unwrap_or("file").to_string();
            let copy = f.get("copy").and_then(Value::as_str).unwrap_or_default();
            let bytes = std::fs::read(dir.join(copy)).map_err(|_| format!("the copy of {name} is gone, so nothing was uploaded: ask again"))?;
            if Some(sha256_hex(&bytes).as_str()) != f.get("sha256").and_then(Value::as_str) {
                return Err(format!("the copy of {name} changed after the card was shown, so nothing was uploaded: ask again"));
            }
            out.push(Outgoing { name, bytes });
        }
        // The human approved these files for this site, whatever the page does with them next: a
        // retry (another ref, the page fixed) goes without a second card, as the card said.
        {
            let mut list = APPROVED.lock();
            for f in &files {
                let (Some(real), Some(sha256)) = (f.get("source").and_then(Value::as_str), f.get("sha256").and_then(Value::as_str)) else { continue };
                let ap = Approved { tab_id: tab_id.to_string(), site: site.clone(), host: host.clone(), real: real.to_string(), sha256: sha256.to_string() };
                if !list.contains(&ap) {
                    list.push(ap);
                }
            }
        }
        let at = a.get("ref").cloned().unwrap_or(Value::Null);
        let drop = a.get("drop").and_then(Value::as_bool).unwrap_or(false);
        // The page's exact host when the card was filed: the extension checks the page against it.
        let host_then = a.get("page_host").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| page_host(&link.url));
        let v = deliver(state, tab_id, &link, &out, &at, drop, &host_then).await.map_err(|e| {
            format!(
                // Part of a picker upload may have gone in (the message names it): only the rest is resent.
                "{} {} still approved for {site}: fix what went wrong and call browserUpload again with only what didn't go into the page. An approved file that hasn't changed needs no new card",
                e.trim_end(),
                if out.len() == 1 { "The file is" } else { "The files are" }
            )
        })?;
        let names: Vec<&str> = out.iter().map(|f| f.name.as_str()).collect();
        let how = match v.get("how").and_then(Value::as_str) {
            Some("drop") => "dropped onto the drop zone",
            Some("picker") => "put into the file picker the page opened",
            _ => "put into the page's file field",
        };
        let mut line = format!("{} {how} in tab {handle} on {site}", names.join(", "));
        if let Some(n) = v.get("note").and_then(Value::as_str) {
            line.push_str(&format!(" ({n})"));
        }
        said.push(line);
    }
    // Granted once what the card also asked to upload has gone, so a failed upload grants nothing
    // the agent isn't told about.
    if let Some(folder) = a.get("folder").and_then(Value::as_str) {
        let g = Grant { tab_id: tab_id.to_string(), site: site.clone(), host, folder: folder.to_string() };
        let mut grants = GRANTS.lock();
        if !grants.contains(&g) {
            grants.push(g);
        }
        said.push(format!("you may now upload any file in {folder} to {site} without asking, until maiTerm quits"));
    }
    Ok(said.join("; "))
}

#[tauri::command]
pub async fn browser_upload_carry_out(state: tauri::State<'_, Arc<AppState>>, id: String) -> Result<String, String> {
    carry_out(&state, &id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_refused_by_folder_name_and_kind() {
        for p in [
            "/Users/a/.ssh/config",
            "/Users/a/.ssh/anything.txt",
            "/Users/a/proj/.env",
            "/Users/a/proj/.env.production",
            "/Users/a/.aws/credentials",
            "/Users/a/.config/gcloud/application_default_credentials.json",
            "/Users/a/proj/certs/server.KEY",
            "/Users/a/proj/id_ed25519",
            "/Users/a/.git-credentials",
            "/Users/a/Library/Keychains/login.keychain-db",
            "/Users/a/vault.kdbx",
            "/Users/a/proj/.envrc",
            "/Users/a/proj/.envrc.local",
            "/Users/a/proj/docker/prod.env",
            "/Users/a/.claude/.credentials.json",
        ] {
            assert!(secret_shaped(p).is_some(), "{p} should be refused");
        }
        for p in [
            "/Users/a/proj/.env.example",
            "/Users/a/proj/report.pdf",
            "/Users/a/proj/id_ed25519.pub",
            "/Users/a/proj/keys.txt",
            "/Users/a/proj/environment.md",
            "/Users/a/proj/monkey.png",
        ] {
            assert!(secret_shaped(p).is_none(), "{p} should be allowed");
        }
    }

    #[test]
    fn the_page_host_is_read_as_the_browser_reads_it() {
        assert_eq!(page_host("http://my_app.localhost:3000/x?y#z"), "my_app.localhost:3000");
        assert_eq!(page_host("https://user:pw@example.com/a"), "example.com");
        assert_eq!(page_host("file:///x.html"), "");
        assert_eq!(page_host("about:blank"), "");
    }

    #[test]
    fn within_is_by_whole_folders() {
        assert!(within("/a/proj/x.txt", "/a/proj"));
        assert!(within("/a/proj", "/a/proj"));
        assert!(!within("/a/project2/x.txt", "/a/proj"));
    }

    #[test]
    fn an_approval_is_for_that_file_unchanged_one_agent_one_site() {
        let (path, bytes) = ("/elsewhere/approved-test/a.pdf", b"the approved bytes".as_slice());
        APPROVED.lock().push(Approved { tab_id: "t1".into(), site: "meta.com".into(), host: None, real: path.into(), sha256: sha256_hex(bytes) });
        assert!(approved("t1", "meta.com", &None, path, bytes));
        assert!(!approved("t1", "meta.com", &None, path, b"changed since"), "the file changed");
        assert!(!approved("t2", "meta.com", &None, path, bytes), "another agent");
        assert!(!approved("t1", "evil.com", &None, path, bytes), "another site");
        assert!(!approved("t1", "meta.com", &Some("me@host".into()), path, bytes), "another computer");
        assert!(!approved("t1", "meta.com", &None, "/elsewhere/approved-test/b.pdf", bytes), "another file");
    }

    #[test]
    fn only_the_sessions_own_scratchpad_is_free() {
        let s = vec!["a37bd517-a446".to_string()];
        assert!(in_scratchpad("/private/tmp/claude-503/-Users-x/a37bd517-a446/scratchpad/out.png", &s));
        assert!(!in_scratchpad("/private/tmp/claude-503/-Users-x/other-session/scratchpad/out.png", &s));
        assert!(!in_scratchpad("/Users/x/a37bd517-a446/scratchpad/out.png", &s), "only under Claude's temp folder");
        assert!(!in_scratchpad("/private/tmp/claude-503/-Users-x/a37bd517-a446/scratchpad/out.png", &[String::new()]));
    }

    #[test]
    fn the_root_and_the_home_folder_are_too_wide() {
        assert!(too_wide("/"));
        let home = dirs::home_dir().unwrap();
        let home = std::fs::canonicalize(&home).unwrap_or(home);
        assert!(too_wide(&home.to_string_lossy()));
        assert!(too_wide(&home.parent().unwrap().to_string_lossy()));
        assert!(!too_wide(&home.join("proj").to_string_lossy()));
    }

    #[test]
    fn a_grant_is_for_one_agent_one_site_one_place() {
        GRANTS.lock().push(Grant { tab_id: "t1".into(), site: "example.com".into(), host: None, folder: "/data/invoices".into() });
        assert!(granted("t1", "example.com", &None, "/data/invoices/2026/a.pdf").is_some());
        assert!(granted("t2", "example.com", &None, "/data/invoices/a.pdf").is_none(), "another agent");
        assert!(granted("t1", "evil.com", &None, "/data/invoices/a.pdf").is_none(), "another site");
        assert!(granted("t1", "example.com", &Some("me@host".into()), "/data/invoices/a.pdf").is_none(), "another computer");
        assert!(granted("t1", "example.com", &None, "/data/invoices-old/a.pdf").is_none());
    }
}
