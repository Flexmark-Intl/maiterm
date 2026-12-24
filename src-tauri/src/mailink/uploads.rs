//! maiLink 0.36: audio and video from the phone (docs/mailink-protocol.md, v0.36 changelog).
//!
//! A video is far too big for `POST /message`'s inline base64, so the phone uploads it first:
//! `POST /chats/{tabId}/uploads` takes the raw bytes, which are streamed straight to
//! `<temp>/maiterm-mailink-<uuid>.<ext>` and never held in memory, and answers an `uploadId`.
//! `POST /message` then names it in `uploads`, and its path is typed after the images' paths,
//! the same way. On an SSH tab the file is copied to the host in the background as soon as the
//! upload ends, and the message waits for that copy.
//!
//! - **The name never shapes the path.** The extension comes only from [`MEDIA_EXTS`], picked by
//!   the mime or the name's own extension; `X-Filename` is otherwise only echoed back.
//! - **An id is used once**, by the message that names it, held or typed. An upload no message
//!   names in [`UNSENT_TTL`] is deleted. A sent one stays in temp, like images, for the agent.
//! - **No fixed total deadline.** A copy of 2 GiB to a slow host takes what it takes; what fails
//!   it is [`IDLE_DEADLINE`] with no bytes moving, the upload's and the ssh copy's alike.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::OnceCell;

use super::ApiState;

/// The audio and video the phone may upload, by the extension they are saved under. Frozen with
/// the maiLink app (its picker and its echo-stripping use the same list).
pub const MEDIA_EXTS: &[&str] = &[
    "mp3", "m4a", "aac", "wav", "aiff", "aif", "flac", "ogg", "opus", "caf", "mp4", "m4v", "mov", "webm", "mkv",
];

/// The largest upload, served to the phone as `maxUploadBytes` so it refuses a bigger file
/// before sending a byte.
pub const MAX_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Free space an upload must leave on the temp volume.
const DISK_MARGIN: u64 = 1024 * 1024 * 1024;

/// Unsent uploads one tab may hold.
const MAX_PENDING_PER_TAB: usize = 8;

/// How long an upload waits for a message to name it.
const UNSENT_TTL: Duration = Duration::from_secs(60 * 60);

/// No bytes moving for this long fails an upload or an ssh copy. Turns a hang into a failure; it
/// never limits how long a moving transfer may take.
const IDLE_DEADLINE: Duration = Duration::from_secs(60);

/// One copy of an upload on an ssh host, set once it is there. Shared, so the copy started when
/// the upload ended and the message waiting on it are the same copy. A failed copy leaves it
/// empty, so the next send tries again (the upload stays valid for a retry).
struct RemoteCopy {
    done: Arc<OnceCell<String>>,
    ssh_args: String,
}

struct Upload {
    tab_id: String,
    path: PathBuf,
    ext: &'static str,
    /// When it ended, or last finished a copy: what the hour's expiry counts from.
    at: Instant,
    /// By the host's `host_key`.
    remote: HashMap<String, RemoteCopy>,
    /// Shared with every running copy, which outlives the entry: a send takes the entry out of
    /// [`UPLOADS`] (and may put it back) while a copy runs, and a release removes it.
    life: Arc<Life>,
}

/// What an upload and its running copies both read, wherever the entry is at the time.
#[derive(Default)]
struct Life {
    /// Copies running now. An upload a message is waiting on is never expired under it.
    copying: AtomicUsize,
    /// Released or expired: a running copy stops, and a copy that finished anyway removes its
    /// file from the host.
    cancelled: AtomicBool,
}

static UPLOADS: LazyLock<Mutex<HashMap<String, Upload>>> = LazyLock::new(Default::default);

/// Uploads still arriving, `(tab, announced bytes, bytes written so far)` by id: counted against
/// the per-chat cap and the free space, so parallel uploads can't each see room the others are
/// about to take. Only the part not yet written is reserved: the rest already shows in the free
/// space.
static RECEIVING: LazyLock<Mutex<HashMap<String, (String, u64, Arc<AtomicU64>)>>> = LazyLock::new(Default::default);

/// Releases an arriving upload's reservation however its handler ends.
struct Receiving(String);

impl Drop for Receiving {
    fn drop(&mut self) {
        RECEIVING.lock().remove(&self.0);
    }
}

/// The extension to save a file under, or None when it is not audio or video from the list: the
/// mime's, when it is one of ours, else the name's own extension (iOS reports `.mkv`, `.opus` and
/// `.ogg` as `application/octet-stream` or nothing). Agreed with the maiLink app.
pub fn media_ext(mime: &str, name: Option<&str>) -> Option<&'static str> {
    let mime = mime.trim().to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or("").trim().to_string();
    let named = || {
        name.and_then(|n| n.rsplit_once('.'))
            .map(|(_, ext)| ext.trim().to_ascii_lowercase())
            .and_then(|ext| MEDIA_EXTS.iter().copied().find(|e| *e == ext))
    };
    let by_mime = match mime.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" | "audio/x-mpeg-3" => Some("mp3"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("m4a"),
        "audio/aac" | "audio/x-aac" => Some("aac"),
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Some("wav"),
        "audio/aiff" | "audio/x-aiff" => Some("aiff"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/ogg" | "application/ogg" => Some("ogg"),
        "audio/opus" => Some("opus"),
        "audio/x-caf" => Some("caf"),
        "audio/webm" | "video/webm" => Some("webm"),
        "video/mp4" => Some("mp4"),
        "video/x-m4v" => Some("m4v"),
        "video/quicktime" => Some("mov"),
        "video/x-matroska" => Some("mkv"),
        _ => None,
    };
    by_mime.or_else(named)
}

/// The original name made safe to sit in a path: letters, digits, `.`, `-` and `_`, anything else
/// `_`, at most [`MAX_SAFE_NAME`] characters, its extension dropped (the list's is added).
/// `maiterm-mailink-<uuid>-<this>.<ext>`, so a re-opened thread can say what the file was.
pub fn safe_stem(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    stem.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .take(MAX_SAFE_NAME)
        .collect()
}

const MAX_SAFE_NAME: usize = 60;

/// `X-Filename`, percent-decoded. Only ever echoed back and made safe by [`safe_stem`].
fn decoded_name(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
            let hex = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(bytes[i + 1]) * 16 + hex(bytes[i + 2]));
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

fn refuse(code: StatusCode, reason: &str, detail: String) -> Response {
    (code, Json(json!({ "reason": reason, "detail": detail }))).into_response()
}

/// Free bytes on the volume holding `dir`, asked of that volume alone (listing every disk can
/// take seconds with network volumes mounted). None when it can't be read: the upload goes ahead.
#[cfg(unix)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` a writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(windows)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail: u64 = 0;
    // SAFETY: `wide` is NUL-terminated; the two totals we don't want may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(avail)
}

/// Delete what no message named in time.
fn sweep() {
    let gone = take_expired(&mut UPLOADS.lock(), Instant::now());
    for u in gone {
        log::info!("[maiLink] unsent upload {} deleted after an hour", u.path.display());
        discard(u);
    }
}

/// Take out what no message named within [`UNSENT_TTL`] of `now`. An upload with a copy running
/// (a message waiting on it) is left alone; its clock restarts when the copy ends.
fn take_expired(map: &mut HashMap<String, Upload>, now: Instant) -> Vec<Upload> {
    let stale: Vec<String> = map
        .iter()
        .filter(|(_, u)| u.life.copying.load(Ordering::SeqCst) == 0 && now.saturating_duration_since(u.at) > UNSENT_TTL)
        .map(|(id, _)| id.clone())
        .collect();
    stale.into_iter().filter_map(|id| map.remove(&id)).collect()
}

/// Delete an unsent upload: the file here, and any copy of it on an ssh host (a running copy
/// stops and removes its own partial file).
fn discard(u: Upload) {
    u.life.cancelled.store(true, Ordering::SeqCst);
    let _ = std::fs::remove_file(&u.path);
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    for (host_key, copy) in u.remote {
        if let Some(remote) = copy.done.get().cloned() {
            rt.spawn(async move { remove_remote(&host_key, &copy.ssh_args, &remote).await });
        }
    }
}

/// `rm -f` a copy on an ssh host, bounded by [`IDLE_DEADLINE`]. Best effort: logged, not retried.
async fn remove_remote(host_key: &str, ssh_args: &str, remote_path: &str) {
    let quoted = format!("'{}'", remote_path.replace('\'', "'\\''"));
    let argv = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, format!("rm -f {quoted}"));
    let run = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(IDLE_DEADLINE, run).await {
        Ok(Ok(s)) if s.success() => log::info!("[maiLink] removed {host_key}:{remote_path}"),
        other => log::warn!("[maiLink] couldn't remove {host_key}:{remote_path}: {other:?}"),
    }
}

/// Where an upload's copy lands on a host: its own file name, so a re-opened thread names it
/// on a remote tab too.
fn remote_path_for(local: &Path, ext: &str) -> String {
    format!("/tmp/{}", local.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| format!("maiterm-mailink-{}.{ext}", uuid::Uuid::new_v4())))
}

/// `POST /mailink/v1/chats/{tabId}/uploads`.
pub(super) async fn post_upload(
    State(s): State<ApiState>,
    headers: HeaderMap,
    UrlPath(tab_id): UrlPath<String>,
    body: Body,
) -> Response {
    if let Err(code) = super::authorize(&s, &headers) {
        return code.into_response();
    }
    if !super::is_designated(&s.app, &tab_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if super::pty_for_tab(&s.app, &tab_id).is_none() {
        return StatusCode::CONFLICT.into_response();
    }
    if !super::supports_attachments(super::runtime_for_tab(&s.app, &tab_id)) {
        return refuse(StatusCode::CONFLICT, "unsupported_runtime", "This agent can't take attachments yet.".into());
    }
    let Some(len) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok()) else {
        return refuse(StatusCode::LENGTH_REQUIRED, "length_required", "The upload needs a Content-Length.".into());
    };
    if len > MAX_UPLOAD_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "reason": "too_large", "maxUploadBytes": MAX_UPLOAD_BYTES,
            "detail": format!("{} is over the {} limit.", super::assets::human_bytes(len), super::assets::human_bytes(MAX_UPLOAD_BYTES)) }))).into_response();
    }
    let mime = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = headers.get("x-filename").and_then(|v| v.to_str().ok()).map(decoded_name).unwrap_or_default();
    let Some(ext) = media_ext(mime, Some(&name)) else {
        let what = if name.is_empty() { mime.to_string() } else { name.clone() };
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_attachment",
            format!("{what} can't be uploaded. Upload audio or video: {}.", MEDIA_EXTS.join(", ")));
    };
    sweep();
    let id = uuid::Uuid::new_v4().to_string();
    let dir = std::env::temp_dir();
    // Checked and reserved under one lock, so uploads arriving side by side count each other.
    let _reserved = {
        let mut receiving = RECEIVING.lock();
        let waiting = UPLOADS.lock().values().filter(|u| u.tab_id == tab_id).count()
            + receiving.values().filter(|(t, _, _)| *t == tab_id).count();
        if waiting >= MAX_PENDING_PER_TAB {
            return refuse(StatusCode::TOO_MANY_REQUESTS, "too_many_uploads",
                format!("This chat already has {MAX_PENDING_PER_TAB} files waiting to be sent. Send them first."));
        }
        let still_to_come: u64 = receiving.values().map(|(_, n, written)| n.saturating_sub(written.load(Ordering::SeqCst))).sum();
        if free_space(&dir).is_some_and(|free| free < len.saturating_add(still_to_come).saturating_add(DISK_MARGIN)) {
            return refuse(StatusCode::INSUFFICIENT_STORAGE, "no_space", "The computer doesn't have room for this file.".into());
        }
        let written = Arc::new(AtomicU64::new(0));
        receiving.insert(id.clone(), (tab_id.clone(), len, written.clone()));
        (Receiving(id.clone()), written)
    };

    let path = dir.join(file_name(&id, &name, ext));
    if let Err(e) = receive(body, &path, len, &_reserved.1).await {
        let _ = tokio::fs::remove_file(&path).await;
        log::warn!("[maiLink] upload for tab {tab_id} failed: {e}");
        return refuse(StatusCode::BAD_REQUEST, "incomplete_upload", format!("The upload didn't finish: {e}"));
    }
    log::info!("[maiLink] uploaded {len} bytes for tab {tab_id} → {}", path.display());
    UPLOADS.lock().insert(id.clone(), Upload {
        tab_id: tab_id.clone(), path, ext, at: Instant::now(), remote: HashMap::new(), life: Arc::default(),
    });

    // An ssh tab: start the copy to the host now, while the phone writes its caption.
    if let Some((host_key, ssh_args)) = super::tunnel_for_tab(&s.app, &tab_id).filter(|_| super::tab_in_ssh_session(&s.app, &tab_id)) {
        let id = id.clone();
        tokio::spawn(async move {
            if let Err(e) = remote_copy(&id, &host_key, &ssh_args).await {
                log::warn!("[maiLink] copying upload {id} to {host_key} failed: {e}");
            }
        });
    }
    Json(json!({ "uploadId": id, "bytes": len, "ext": ext, "name": name })).into_response()
}

/// `maiterm-mailink-<uuid>[-<safe stem>].<ext>`: the marker echo-stripping looks for, a unique
/// part, and what the file was called, made safe.
fn file_name(id: &str, name: &str, ext: &str) -> String {
    match safe_stem(name) {
        s if s.is_empty() => format!("maiterm-mailink-{id}.{ext}"),
        s => format!("maiterm-mailink-{id}-{s}.{ext}"),
    }
}

/// `DELETE /mailink/v1/chats/{tabId}/uploads/{uploadId}`: the phone removed the file from its
/// message. Always 204: an unknown, used or expired id (or another chat's, left alone) is gone
/// as far as this chat is concerned.
pub(super) async fn delete_upload(
    State(s): State<ApiState>,
    headers: HeaderMap,
    UrlPath((tab_id, upload_id)): UrlPath<(String, String)>,
) -> Response {
    if let Err(code) = super::authorize(&s, &headers) {
        return code.into_response();
    }
    let gone = {
        let mut map = UPLOADS.lock();
        match map.get(&upload_id) {
            Some(u) if u.tab_id == tab_id => map.remove(&upload_id),
            _ => None,
        }
    };
    if let Some(u) = gone {
        log::info!("[maiLink] upload {upload_id} released by the phone");
        discard(u);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Stream the request body to `path`: exactly `len` bytes, or an error. `written` follows it, for
/// the free-space check of uploads arriving beside it.
async fn receive(body: Body, path: &Path, len: u64, written: &AtomicU64) -> Result<(), String> {
    let mut file = tokio::fs::File::create(path).await.map_err(|e| format!("can't write {}: {e}", path.display()))?;
    let mut stream = body.into_data_stream();
    let mut got: u64 = 0;
    loop {
        let next = tokio::time::timeout(IDLE_DEADLINE, stream.next())
            .await
            .map_err(|_| format!("no bytes arrived for {} s", IDLE_DEADLINE.as_secs()))?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| format!("the connection broke: {e}"))?;
        got += chunk.len() as u64;
        if got > len {
            return Err(format!("more than the {len} bytes announced"));
        }
        file.write_all(&chunk).await.map_err(|e| format!("can't write {}: {e}", path.display()))?;
        written.store(got, Ordering::SeqCst);
    }
    if got != len {
        return Err(format!("{got} of {len} bytes arrived"));
    }
    file.flush().await.map_err(|e| e.to_string())?;
    file.sync_all().await.map_err(|e| e.to_string())
}

/// Copy an upload to an ssh host, once: a second caller waits for the running copy, and after a
/// failed one starts it again.
async fn remote_copy(id: &str, host_key: &str, ssh_args: &str) -> Result<String, String> {
    let (done, local, ext, life) = {
        let mut map = UPLOADS.lock();
        let u = map.get_mut(id).ok_or("the upload is gone")?;
        u.life.copying.fetch_add(1, Ordering::SeqCst);
        let copy = u.remote.entry(host_key.to_string()).or_insert_with(|| RemoteCopy { done: Arc::default(), ssh_args: ssh_args.to_string() });
        (copy.done.clone(), u.path.clone(), u.ext, u.life.clone())
    };
    let result = done
        .get_or_try_init(|| async {
            let remote = remote_path_for(&local, ext);
            push_file_remote(host_key, ssh_args, &local, &remote, &life.cancelled).await?;
            // Released while its last bytes drained: `discard` saw no finished copy to remove.
            if life.cancelled.load(Ordering::SeqCst) {
                remove_remote(host_key, ssh_args, &remote).await;
                return Err("the upload was released".to_string());
            }
            log::info!("[maiLink] copied {} → {host_key}:{remote}", local.display());
            Ok::<_, String>(remote)
        })
        .await
        .cloned();
    // Counted on the shared `Life`, so it comes down whether the entry is in the map, taken by a
    // send, or put back after one.
    life.copying.fetch_sub(1, Ordering::SeqCst);
    if let Some(u) = UPLOADS.lock().get_mut(id) {
        u.at = Instant::now();
    }
    result
}

/// `push_bytes_remote` for a file on disk: streamed, never read into memory, failed only by
/// [`IDLE_DEADLINE`] without progress or by the upload being released. A copy that doesn't
/// finish removes what it wrote on the host.
async fn push_file_remote(host_key: &str, ssh_args: &str, local: &Path, remote_path: &str, cancelled: &AtomicBool) -> Result<(), String> {
    let result = stream_to_host(host_key, ssh_args, local, remote_path, cancelled).await;
    if result.is_err() {
        remove_remote(host_key, ssh_args, remote_path).await;
    }
    result
}

async fn stream_to_host(host_key: &str, ssh_args: &str, local: &Path, remote_path: &str, cancelled: &AtomicBool) -> Result<(), String> {
    let quoted = format!("'{}'", remote_path.replace('\'', "'\\''"));
    let argv = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, format!("cat > {quoted}"));
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&argv)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ssh spawn failed: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no ssh stdin")?;
    let mut file = tokio::fs::File::open(local).await.map_err(|e| format!("can't read {}: {e}", local.display()))?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).await.map_err(|e| format!("can't read {}: {e}", local.display()))?;
        if n == 0 {
            break;
        }
        if cancelled.load(Ordering::SeqCst) {
            return Err("the upload was released".into());
        }
        tokio::time::timeout(IDLE_DEADLINE, stdin.write_all(&buf[..n]))
            .await
            .map_err(|_| format!("{host_key} took nothing for {} s; the copy was stopped", IDLE_DEADLINE.as_secs()))?
            .map_err(|e| format!("streaming to {host_key} failed: {e}"))?;
    }
    drop(stdin); // EOF ends the remote `cat`
    let output = tokio::time::timeout(IDLE_DEADLINE, child.wait_with_output())
        .await
        .map_err(|_| format!("{host_key} didn't finish the copy within {} s of the last byte", IDLE_DEADLINE.as_secs()))?
        .map_err(|e| format!("ssh wait failed: {e}"))?;
    if !output.status.success() {
        return Err(format!("remote write failed (exit {:?}): {}", output.status.code(), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

/// Why `ids` can't be sent to `tab_id`, if they can't: unknown, used, expired or another tab's.
pub(super) fn check(tab_id: &str, ids: &[String]) -> Result<(), String> {
    sweep();
    let map = UPLOADS.lock();
    for id in ids {
        match map.get(id) {
            Some(u) if u.tab_id == tab_id => {}
            Some(_) => return Err("That file was uploaded to another chat.".into()),
            None => return Err("That file is no longer waiting to be sent: upload it again.".into()),
        }
    }
    let mut seen = std::collections::HashSet::new();
    if !ids.iter().all(|id| seen.insert(id)) {
        return Err("The same upload is named twice.".into());
    }
    Ok(())
}

/// The paths to type for `ids` here, in order.
pub(super) fn local_paths(ids: &[String]) -> Result<Vec<String>, String> {
    let map = UPLOADS.lock();
    ids.iter()
        .map(|id| map.get(id).map(|u| u.path.to_string_lossy().to_string()).ok_or_else(|| "That file is no longer waiting to be sent: upload it again.".to_string()))
        .collect()
}

/// The paths to type for `ids` on an ssh host, in order: each upload's copy there, started now
/// if the upload ended while the tab wasn't on that host.
pub(super) async fn remote_paths(ids: &[String], host_key: &str, ssh_args: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(remote_copy(id, host_key, ssh_args).await?);
    }
    Ok(out)
}

/// Uploads a message has used up, kept until it is typed: a typing that fails puts them back.
pub(super) struct Taken(Vec<(String, Upload)>);

impl Taken {
    /// The message typed nothing after all: the uploads wait to be sent again.
    pub(super) fn restore(self) {
        let mut map = UPLOADS.lock();
        for (id, mut u) in self.0 {
            u.at = Instant::now();
            map.insert(id, u);
        }
    }
}

/// Use `ids` up: all of them, or none when one went meanwhile (another message took it).
pub(super) fn take(tab_id: &str, ids: &[String]) -> Option<Taken> {
    let mut map = UPLOADS.lock();
    if !ids.iter().all(|id| map.get(id).is_some_and(|u| u.tab_id == tab_id)) {
        return None;
    }
    Some(Taken(ids.iter().filter_map(|id| map.remove(id).map(|u| (id.clone(), u))).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_comes_from_the_list_by_mime_or_by_name() {
        assert_eq!(media_ext("video/quicktime", Some("IMG_0042.MOV")), Some("mov"));
        assert_eq!(media_ext("video/quicktime", None), Some("mov"));
        assert_eq!(media_ext("audio/mp4", Some("memo.m4a")), Some("m4a"), "the name picks within its kind");
        assert_eq!(media_ext("application/octet-stream", Some("take 3.wav")), Some("wav"));
        assert_eq!(media_ext("", Some("a.flac")), Some("flac"));
        assert_eq!(media_ext("audio/x-aiff", Some("loop.aif")), Some("aiff"), "the mime's when it is one of ours");
        assert_eq!(media_ext("audio/mpeg; charset=binary", None), Some("mp3"));
        assert_eq!(media_ext("application/x-matroska", Some("clip.MKV")), Some("mkv"), "an unknown mime falls to the name");
        assert_eq!(media_ext("application/octet-stream", Some("x.exe")), None);
        assert_eq!(media_ext("image/png", Some("x.png")), None);
        assert_eq!(media_ext("", None), None);
        assert_eq!(media_ext("video/x-msvideo", Some("x.avi")), None, "not on the list");
        for ext in MEDIA_EXTS {
            assert_eq!(media_ext("application/octet-stream", Some(&format!("f.{ext}"))), Some(*ext));
        }
    }

    #[test]
    fn the_name_is_percent_decoded_and_never_a_path() {
        assert_eq!(decoded_name("Voice%20Memo%20%E2%80%94%201.m4a"), "Voice Memo — 1.m4a");
        assert_eq!(decoded_name("bad%2"), "bad%2");
        assert_eq!(decoded_name("100%"), "100%");
        assert_eq!(decoded_name("%E2%8"), "\u{FFFD}%8", "a cut escape never panics");
        assert_eq!(decoded_name("é%zz"), "é%zz");
        let f = file_name("u1", &decoded_name("..%2F..%2Fetc%2Fpasswd.mov"), "mov");
        assert_eq!(f, "maiterm-mailink-u1-______etc_passwd.mov", "never a path");
        assert_eq!(file_name("u1", "Take 3 (final).m4a", "m4a"), "maiterm-mailink-u1-Take_3__final_.m4a");
        assert_eq!(file_name("u1", "", "mp4"), "maiterm-mailink-u1.mp4");
        assert_eq!(safe_stem(&"x".repeat(200)).len(), MAX_SAFE_NAME);
    }

    fn upload(tab: &str, path: PathBuf, at: Instant) -> Upload {
        Upload { tab_id: tab.into(), path, ext: "mp3", at, remote: HashMap::new(), life: Arc::default() }
    }

    #[test]
    fn an_upload_is_sent_once_and_only_to_its_own_chat() {
        let a = format!("t-{}", uuid::Uuid::new_v4());
        let (u1, u2) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
        {
            let mut map = UPLOADS.lock();
            map.insert(u1.clone(), upload(&a, PathBuf::from("/nonexistent/1.mp3"), Instant::now()));
            map.insert(u2.clone(), upload("other-tab", PathBuf::from("/nonexistent/2.mp3"), Instant::now()));
        }
        assert!(check(&a, std::slice::from_ref(&u1)).is_ok());
        assert!(check(&a, &[u1.clone(), u1.clone()]).is_err(), "named twice");
        assert!(check(&a, std::slice::from_ref(&u2)).is_err(), "another chat's");
        assert!(check(&a, &["nope".into()]).is_err());
        assert_eq!(local_paths(std::slice::from_ref(&u1)).unwrap(), vec!["/nonexistent/1.mp3".to_string()]);
        assert!(take(&a, &[u1.clone(), u2.clone()]).is_none(), "all or none");
        assert!(UPLOADS.lock().contains_key(&u1), "a refused take leaves it");
        let taken = take(&a, std::slice::from_ref(&u1)).unwrap();
        assert!(take(&a, std::slice::from_ref(&u1)).is_none(), "used once");
        taken.restore();
        assert!(check(&a, std::slice::from_ref(&u1)).is_ok(), "a typing that failed puts it back");
        let _sent = take(&a, std::slice::from_ref(&u1)).unwrap();
        assert!(check(&a, std::slice::from_ref(&u1)).is_err());
        UPLOADS.lock().remove(&u2);
    }

    /// On its own map and clock: any other test's `check` sweeps the shared one, and could take
    /// the entry and still be deleting its file while this one looks.
    #[test]
    fn an_unsent_upload_is_deleted_after_an_hour() {
        let dir = std::env::temp_dir().join(format!("mailink-uploads-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new, copying) = (dir.join("old.mp3"), dir.join("new.mp3"), dir.join("copying.mp3"));
        for f in [&old, &new, &copying] {
            std::fs::write(f, b"x").unwrap();
        }
        let uploaded = Instant::now();
        let now = uploaded + UNSENT_TTL + Duration::from_secs(1);
        let busy = upload("t", copying.clone(), uploaded);
        busy.life.copying.store(1, Ordering::SeqCst);
        let mut map = HashMap::from([
            ("old".to_string(), upload("t", old.clone(), uploaded)),
            ("new".to_string(), upload("t", new.clone(), now)),
            ("copying".to_string(), busy),
        ]);
        take_expired(&mut map, now).into_iter().for_each(discard);
        assert!(!old.exists() && !map.contains_key("old"));
        assert!(new.exists() && map.contains_key("new"));
        assert!(copying.exists() && map.contains_key("copying"), "a message is waiting on its copy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
