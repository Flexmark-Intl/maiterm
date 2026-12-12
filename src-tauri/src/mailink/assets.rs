//! Files an agent sends to a paired phone.
//!
//! An agent calls the `sendFilesToPhone` MCP tool with absolute paths; the bytes are COPIED into
//! a per-install store here, and the phone fetches them over the same authenticated LAN listener
//! as everything else. Two surfaces on the wire: a synthesized `kind: "asset"` turn in the tab's
//! transcript (so a file appears where it was sent, in order), and `GET /assets`, a newest-first
//! list across every tab (the phone's Files view).
//!
//! **Copied, never hardlinked.** A hardlink shares the inode, so an agent that rewrites or
//! truncates the file in place would retroactively change a file someone had already been sent —
//! silently, and unreproducibly. Disk is cheaper than that.
//!
//! **maiTerm decodes nothing.** No image or video crate, no ffprobe shell-out: no dimensions, no
//! duration, no thumbnails, and no thumbnail endpoint. The phone plays a downloaded file from its
//! own container, where the media element is same-origin, so it reads duration/dimensions off
//! `loadedmetadata` and draws its own poster frame — for free, and without maiTerm acquiring a
//! decoder it would then have to keep working on every platform.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Largest single file accepted. Past this the tool REFUSES with the size, rather than staging
/// something the phone would only discover was unreasonable while downloading it.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;

/// Total bytes of stored blobs. Past this the oldest blobs are deleted (see `evict`).
const MAX_STORE_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// How many records the manifest keeps. A record outlives its blob — that is what `available`
/// exists for — but not forever. Dropping the record entirely is the safe direction: transcript
/// turns are BUILT from the manifest, so a dropped record simply stops producing a row, and a
/// dangling reference to a file we know nothing about can never reach the phone.
const MAX_RECORDS: usize = 2000;

/// One stored file, as the wire sees it (`FileAsset` in docs/mailink-protocol.md §4.x).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetRecord {
    pub asset_id: String,
    /// Groups the files of ONE `sendFilesToPhone` call into a single transcript turn.
    pub batch_id: String,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// Epoch ms, when the agent sent it.
    pub ts: u64,
    #[serde(rename = "tabId")]
    pub tab_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Whether the bytes are still on disk. Always present, never inferred by the client from a
    /// failed fetch: a 404 cannot distinguish an eviction from a broken server from an expired
    /// token, and a client forced to guess guesses wrong. `false` renders as a tombstone.
    pub available: bool,
    /// An image the agent showed in a message by its path, fetched for the phone to draw in place
    /// (`POST /chats/{tabId}/image`, protocol 0.18). It belongs to that message, so it is never a
    /// transcript turn of its own and never in the Files list; only `GET /assets/{id}` serves it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
    /// For an `inline` one: the digest of tab, path and content it was stored under, so the same
    /// image asked for again (every re-render) reuses this record instead of copying it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// A file behind a decision card's option (protocol 0.37, `decision_files.rs`). It belongs
    /// to that question, so like `inline` it is never a transcript turn and never in the Files
    /// list; `GET /assets/{id}` serves it, and eviction leaves it alone while the question is
    /// open (`pins`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decision: bool,
}

impl AssetRecord {
    /// Shown as a file the agent SENT: a transcript turn and a Files row.
    fn is_sent(&self) -> bool {
        !self.inline && !self.decision
    }
}

/// One open question's hold on a file: (task id, asset id).
type Pin = (String, String);

/// Where the files open questions hold come from. Registered once at startup by
/// `register_pins` (it reads the app's task rows); absent in unit tests, where nothing is pinned.
static PIN_SOURCE: std::sync::OnceLock<Box<dyn Fn() -> Vec<Pin> + Send + Sync>> = std::sync::OnceLock::new();

pub fn set_pin_source(f: Box<dyn Fn() -> Vec<Pin> + Send + Sync>) {
    let _ = PIN_SOURCE.set(f);
}

/// Every open question's hold on a file. Read BEFORE `LOCK` is taken, never under it: the
/// source reads app state, and a reader that held app state while waiting on `LOCK` would
/// deadlock against a writer queued between the two.
fn pin_pairs() -> Vec<Pin> {
    PIN_SOURCE.get().map(|f| f()).unwrap_or_default()
}

/// The asset ids eviction must keep: every open question's, and those a call in flight has
/// just staged (`Held`).
fn pins() -> std::collections::HashSet<String> {
    let mut ids: std::collections::HashSet<String> = pin_pairs().into_iter().map(|(_, id)| id).collect();
    if let Ok(held) = HELD.lock() {
        ids.extend(held.keys().cloned());
    }
    ids
}

/// Decision files a createTasks/updateTasks call staged, held until the window has answered
/// it. Until then no saved question names them (the window saves its rows after it is
/// called), and eviction takes unclaimed decision files first. Counted per id: two calls may
/// reuse one copy.
static HELD: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
    std::sync::LazyLock::new(Default::default);

/// A call's hold on the files it staged, released on drop: when the call's handler has its
/// answer from the window, however it ends.
#[derive(Default)]
pub struct Held(Vec<String>);

impl Held {
    /// Hold one more id, from the moment staging has it (a reused copy included: its old
    /// question may be answered, which would leave it first in line for eviction).
    pub fn add(&mut self, id: &str) {
        if let Ok(mut held) = HELD.lock() {
            *held.entry(id.to_string()).or_default() += 1;
        }
        self.0.push(id.to_string());
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Ok(mut held) = HELD.lock() {
            for id in &self.0 {
                if let Some(n) = held.get_mut(id) {
                    *n -= 1;
                    if *n == 0 {
                        held.remove(id);
                    }
                }
            }
        }
    }
}

/// Register the pin source from the app's tasks: every asset id on an open question, on live
/// rows and on rows parked with an archived tab (a restored tab brings its question back).
pub fn register_pins(app: std::sync::Weak<crate::state::AppState>) {
    set_pin_source(Box::new(move || {
        let Some(app) = app.upgrade() else { return Default::default() };
        let data = app.app_data.read();
        let mut pins = Vec::new();
        for win in &data.windows {
            for ws in &win.workspaces {
                let parked = ws.archived_tabs.iter().flat_map(|t| t.archived_tasks.iter());
                for task in ws.tasks.iter().chain(parked) {
                    if let Some(b) = task.blocker.as_ref().filter(|_| task.status == "blocked") {
                        pins.extend(b.asset_ids().map(|id| (task.id.clone(), id.to_string())));
                    }
                }
            }
        }
        pins
    }));
}

fn assets_dir() -> Option<PathBuf> {
    super::mailink_dir().map(|d| d.join("assets"))
}

fn index_path() -> Option<PathBuf> {
    assets_dir().map(|d| d.join("index.json"))
}

fn blob_path(asset_id: &str) -> Option<PathBuf> {
    assets_dir().map(|d| d.join(asset_id))
}

/// Serializes every manifest read-modify-write. Sends are rare and human-paced; a single mutex is
/// the right amount of machinery.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Bumped on every successful manifest write. The WS streamer polls THIS rather than the file's
/// mtime: mtime has millisecond granularity, so two writes inside one millisecond compared equal
/// and the second batch was never streamed. A counter cannot tie. Also saves a stat per tick.
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The manifest's current revision. Changes iff something was stored or evicted.
pub fn revision() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::Acquire)
}

fn load_unlocked() -> Vec<AssetRecord> {
    let Some(path) = index_path() else { return Vec::new() };
    let Ok(raw) = std::fs::read(&path) else { return Vec::new() }; // absent = empty store
    match serde_json::from_slice(&raw) {
        Ok(records) => records,
        Err(e) => {
            // NEVER silently default here. Returning an empty Vec would let the next `store` write
            // a one-record manifest over the wreckage, erasing every asset row — and with them
            // every `available:false` tombstone and every transcript turn, since those are BUILT
            // from this file. Move it aside instead: loud, and recoverable by hand.
            let aside = path.with_extension(format!("corrupt.{}.json", super::now_ms()));
            let moved = std::fs::rename(&path, &aside).is_ok();
            log::error!(
                "[maiLink] asset manifest is unreadable ({e}) — {} asset records are unavailable. \
                 The blobs are still on disk. {}",
                raw.len(),
                if moved { format!("Kept the bad file at {}", aside.display()) } else { "Could not move it aside.".into() }
            );
            Vec::new()
        }
    }
}

/// Write the manifest so a crash mid-write cannot destroy it.
///
/// `std::fs::write` truncates first, so an interruption anywhere in the span leaves a short or
/// empty file — and this app tracks unclean shutdowns as a recurring event, not a hypothetical.
/// Temp-then-rename makes the replacement atomic: a reader sees the old manifest or the new one.
fn save_unlocked(records: &[AssetRecord]) -> Result<(), String> {
    let dir = assets_dir().ok_or("no data dir")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create assets dir: {e}"))?;
    let path = index_path().ok_or("no data dir")?;
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(records).map_err(|e| format!("serialize index: {e}"))?;
    std::fs::write(&tmp, json).map_err(|e| format!("write index: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("replace index: {e}"))?;
    REVISION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    Ok(())
}

/// Delete the oldest blobs until the store fits, then drop the oldest records past `MAX_RECORDS`.
///
/// Oldest-first rather than least-recently-used on purpose: tracking access would mean writing the
/// manifest on every byte-range request a phone makes while scrubbing a video, which is a lot of
/// disk churn to protect a case (an old file that is still being opened) that a timeline-shaped
/// feature barely has. Eviction only clears `available`; the record stays so the row can say what
/// happened instead of 404ing.
///
/// `pinned`: assets an open question holds (`pins`). Neither pass touches them: a file evicted
/// under an open compare would leave a question that can't be answered by looking. They still
/// count toward the cap, so an over-cap store evicts other files instead.
///
/// **A decision file no open question holds goes first**, before anything the human was sent:
/// its question was answered, or its call was refused by the window, or a re-ask replaced it.
/// Rust copies the files before the window decides and can't see every way a call ends (a
/// refused row inside an `updateTasks`, a duplicate title), so rather than track each call's
/// copies, any copy no question names is simply the cheapest thing to lose.
fn evict(records: &mut Vec<AssetRecord>, pinned: &std::collections::HashSet<String>) {
    let mut live: u64 = records.iter().filter(|r| r.available).map(|r| r.bytes).sum();
    if live > MAX_STORE_BYTES {
        // Unclaimed decision files first, then oldest first.
        let mut order: Vec<usize> = (0..records.len()).collect();
        order.sort_by_key(|&i| (!records[i].decision, records[i].ts));
        for i in order {
            if live <= MAX_STORE_BYTES {
                break;
            }
            if !records[i].available || pinned.contains(&records[i].asset_id) {
                continue;
            }
            if let Some(p) = blob_path(&records[i].asset_id) {
                let _ = std::fs::remove_file(p);
            }
            records[i].available = false;
            live = live.saturating_sub(records[i].bytes);
            log::info!(
                "[maiLink] asset store over cap — evicted {} ({} bytes)",
                records[i].name, records[i].bytes
            );
        }
    }
    if records.len() > MAX_RECORDS {
        records.sort_by_key(|r| r.ts);
        let mut drop_count = records.len() - MAX_RECORDS;
        records.retain(|r| {
            if drop_count == 0 || pinned.contains(&r.asset_id) {
                return true;
            }
            drop_count -= 1;
            if let Some(p) = blob_path(&r.asset_id) {
                let _ = std::fs::remove_file(p);
            }
            false
        });
    }
}

/// One file on its way into the store: already read, not yet recorded.
pub struct Incoming {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Copy a whole SEND into the store as ONE manifest write.
///
/// Batch-at-a-time is not an optimization, it is the correctness requirement. A batch renders as
/// a single transcript turn under one `msg_id` (`asset_{batch_id}`), and the WS streamer's
/// seen-set treats that id as final once emitted. Storing file-by-file published the turn after
/// the first file, then mutated it under the same id — so on any send where two files straddle a
/// tick (every multi-file send on an SSH tab, where each fetch spawns ssh) the phone showed file
/// one and never heard about the rest, while the tool reported them all sent.
///
/// Per-file failures are returned alongside the successes rather than aborting: "send the files"
/// is usually plural and one unreadable path must not discard the others.
pub fn store_batch(
    tab_id: &str,
    batch_id: &str,
    files: Vec<Incoming>,
    caption: Option<&str>,
) -> (Vec<AssetRecord>, Vec<(String, String)>) {
    let mut stored = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let ts = super::now_ms();
    let caption = caption.map(str::to_string).filter(|c| !c.trim().is_empty());

    let dir = match assets_dir() {
        Some(d) => d,
        None => {
            let e = "no data directory".to_string();
            return (stored, files.into_iter().map(|f| (f.name, e.clone())).collect());
        }
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        let e = format!("create assets dir: {e}");
        return (stored, files.into_iter().map(|f| (f.name, e.clone())).collect());
    }

    for file in files {
        let len = file.bytes.len() as u64;
        if len > MAX_FILE_BYTES {
            failed.push((
                file.name.clone(),
                format!(
                    "{} — over the {} limit for a file sent to maiLink",
                    human_bytes(len),
                    human_bytes(MAX_FILE_BYTES)
                ),
            ));
            continue;
        }
        let asset_id = uuid::Uuid::new_v4().to_string();
        let Some(path) = blob_path(&asset_id) else { continue };
        if let Err(e) = std::fs::write(&path, &file.bytes) {
            failed.push((file.name.clone(), format!("could not store it: {e}")));
            continue;
        }
        stored.push(AssetRecord {
            asset_id,
            batch_id: batch_id.to_string(),
            name: file.name.clone(),
            mime: mime_for(&file.name).to_string(),
            bytes: len,
            ts,
            tab_id: tab_id.to_string(),
            caption: caption.clone(),
            available: true,
            inline: false,
            source_key: None,
            decision: false,
        });
    }

    if stored.is_empty() {
        return (stored, failed);
    }
    let pinned = pins();
    match LOCK.lock() {
        Ok(_guard) => {
            let mut records = load_unlocked();
            records.extend(stored.iter().cloned());
            evict(&mut records, &pinned);
            if let Err(e) = save_unlocked(&records) {
                // The blobs are written but unrecorded — say so per file rather than reporting a
                // success the phone will never see.
                log::error!("[maiLink] asset manifest write failed: {e}");
                for r in &stored {
                    let _ = blob_path(&r.asset_id).map(std::fs::remove_file);
                    failed.push((r.name.clone(), format!("could not record it: {e}")));
                }
                stored.clear();
            }
        }
        Err(_) => {
            for r in &stored {
                let _ = blob_path(&r.asset_id).map(std::fs::remove_file);
                failed.push((r.name.clone(), "asset index lock poisoned".to_string()));
            }
            stored.clear();
        }
    }
    (stored, failed)
}

/// Newest-first across every tab, bounded. The phone's Files view.
pub fn list(limit: usize) -> Vec<AssetRecord> {
    let _guard = match LOCK.lock() {
        Ok(g) => g,
        Err(_) => return Vec::new(),
    };
    let mut records: Vec<AssetRecord> = load_unlocked().into_iter().filter(AssetRecord::is_sent).collect();
    records.sort_by(|a, b| b.ts.cmp(&a.ts));
    records.truncate(limit);
    records
}

/// Store an image fetched for a message (`inline`), or hand back the one already stored under the
/// same `source_key` while its bytes are still on disk. One manifest write, under the lock.
pub fn store_inline(tab_id: &str, name: &str, bytes: Vec<u8>, source_key: &str) -> Result<AssetRecord, String> {
    let pinned = pins();
    let _guard = LOCK.lock().map_err(|_| "asset index lock poisoned".to_string())?;
    let mut records = load_unlocked();
    if let Some(r) = records.iter().find(|r| r.inline && r.available && r.source_key.as_deref() == Some(source_key)) {
        if blob_path(&r.asset_id).is_some_and(|p| p.is_file()) {
            return Ok(r.clone());
        }
    }
    let dir = assets_dir().ok_or("no data directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create assets dir: {e}"))?;
    let asset_id = uuid::Uuid::new_v4().to_string();
    let path = blob_path(&asset_id).ok_or("no data directory")?;
    std::fs::write(&path, &bytes).map_err(|e| format!("could not store it: {e}"))?;
    let record = AssetRecord {
        asset_id: asset_id.clone(),
        batch_id: asset_id,
        name: name.to_string(),
        mime: mime_for(name).to_string(),
        bytes: bytes.len() as u64,
        ts: super::now_ms(),
        tab_id: tab_id.to_string(),
        caption: None,
        available: true,
        inline: true,
        source_key: Some(source_key.to_string()),
        decision: false,
    };
    records.push(record.clone());
    evict(&mut records, &pinned);
    if let Err(e) = save_unlocked(&records) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("could not record it: {e}"));
    }
    Ok(record)
}

/// Every asset sent to one tab, oldest first — the transcript renders these in place.
///
/// One tab, one parse. For anything that wants MANY tabs, use `by_tab`: calling this in a loop
/// re-reads and re-parses the whole manifest per tab, which is the O(tabs × filesystem) shape that
/// produced the chat-list storm.
pub fn for_tab(tab_id: &str) -> Vec<AssetRecord> {
    let _guard = match LOCK.lock() {
        Ok(g) => g,
        Err(_) => return Vec::new(),
    };
    let mut records: Vec<AssetRecord> =
        load_unlocked().into_iter().filter(|r| r.tab_id == tab_id && r.is_sent()).collect();
    records.sort_by_key(|r| r.ts);
    records
}

/// Every asset, grouped by tab, oldest first within each — ONE read and ONE parse for the whole
/// roster. The connect-time seed and the WS streamer both walk every designated tab, and at the
/// 2000-record cap that is a ~500KB parse each if they ask per tab.
pub fn by_tab() -> std::collections::HashMap<String, Vec<AssetRecord>> {
    let mut out: std::collections::HashMap<String, Vec<AssetRecord>> =
        std::collections::HashMap::new();
    let Ok(_guard) = LOCK.lock() else { return out };
    let mut records: Vec<AssetRecord> = load_unlocked().into_iter().filter(AssetRecord::is_sent).collect();
    records.sort_by_key(|r| r.ts);
    for r in records {
        out.entry(r.tab_id.clone()).or_default().push(r);
    }
    out
}

/// The record and the bytes' path, if the asset exists AND still has its blob.
pub fn resolve(asset_id: &str) -> Option<(AssetRecord, PathBuf)> {
    let _guard = LOCK.lock().ok()?;
    let record = load_unlocked().into_iter().find(|r| r.asset_id == asset_id)?;
    if !record.available {
        return None;
    }
    let path = blob_path(asset_id)?;
    path.is_file().then_some((record, path))
}

/// Records by id, for serving the files on a decision card: one manifest read per question,
/// none for a question without files (empty `ids`). Unknown ids are simply absent.
pub fn by_ids(ids: &std::collections::HashSet<&str>) -> std::collections::HashMap<String, AssetRecord> {
    if ids.is_empty() {
        return Default::default();
    }
    let Ok(_guard) = LOCK.lock() else { return Default::default() };
    load_unlocked().into_iter().filter(|r| ids.contains(r.asset_id.as_str())).map(|r| (r.asset_id.clone(), r)).collect()
}

/// A decision file already stored under `source_key` whose bytes are still on disk: a re-ask
/// of the same question with an unchanged file reuses it rather than copying it again.
pub fn find_decision(source_key: &str) -> Option<AssetRecord> {
    let _guard = LOCK.lock().ok()?;
    let r = load_unlocked().into_iter().find(|r| r.decision && r.available && r.source_key.as_deref() == Some(source_key))?;
    blob_path(&r.asset_id).is_some_and(|p| p.is_file()).then_some(r)
}

/// A fresh asset id and the path its bytes go to, the directory made. The caller writes the
/// file there, then records it with `record_decisions` (or removes it with `discard_blobs`).
pub fn new_blob() -> Result<(String, PathBuf), String> {
    let dir = assets_dir().ok_or("no data directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create assets dir: {e}"))?;
    let id = uuid::Uuid::new_v4().to_string();
    let path = blob_path(&id).ok_or("no data directory")?;
    Ok((id, path))
}

/// Delete blobs written by `new_blob` that were never recorded.
pub fn discard_blobs<'a>(ids: impl IntoIterator<Item = &'a str>) {
    for id in ids {
        if let Some(p) = blob_path(id) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// A decision file's record, before it is stored.
pub fn decision_record(asset_id: String, tab_id: &str, name: &str, bytes: u64, source_key: Option<String>) -> AssetRecord {
    AssetRecord {
        batch_id: asset_id.clone(),
        asset_id,
        name: name.to_string(),
        mime: mime_for(name).to_string(),
        bytes,
        ts: super::now_ms(),
        tab_id: tab_id.to_string(),
        caption: None,
        available: true,
        inline: false,
        source_key,
        decision: true,
    }
}

/// Most bytes open questions may hold. Pinned files still count toward `MAX_STORE_BYTES`, so
/// without a cap open questions could fill the store, and every file sent after that would be
/// evicted the moment it was stored. With it, at least 6 GB stays for everything else.
pub const MAX_PINNED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Record one question's newly copied files as ONE manifest write. `keep` are ids the same
/// question reuses: pinned for this write (the question naming them is not saved yet) and made
/// newest, so eviction reaches them last in the moment before it is.
///
/// Refused, nothing written, when open questions would then hold more than `MAX_PINNED_BYTES`.
/// `replacing`: the task ids this call re-asks. Their current questions' files are about to
/// stop being held, so they don't count against the cap (a re-ask of six takes would otherwise
/// be counted twice and refused).
pub fn record_decisions(new: &[AssetRecord], keep: &[String], replacing: &[String]) -> Result<(), String> {
    if new.is_empty() && keep.is_empty() {
        return Ok(());
    }
    let pairs = pin_pairs();
    // Other calls in flight hold their copies too: kept, and counted against the cap.
    let held: Vec<String> = HELD.lock().map(|h| h.keys().cloned().collect()).unwrap_or_default();
    let mut pinned: std::collections::HashSet<String> = pairs.iter().map(|(_, id)| id.clone()).collect();
    pinned.extend(held.iter().cloned());
    pinned.extend(new.iter().map(|r| r.asset_id.clone()));
    pinned.extend(keep.iter().cloned());
    let mut counted: std::collections::HashSet<String> =
        pairs.into_iter().filter(|(task, _)| !replacing.contains(task)).map(|(_, id)| id).collect();
    counted.extend(held);
    counted.extend(keep.iter().cloned());
    let _guard = LOCK.lock().map_err(|_| "asset index lock poisoned".to_string())?;
    let mut records = load_unlocked();
    let held: u64 = records.iter().filter(|r| r.available && counted.contains(&r.asset_id)).map(|r| r.bytes).sum::<u64>()
        + new.iter().map(|r| r.bytes).sum::<u64>();
    if held > MAX_PINNED_BYTES {
        return Err(format!(
            "open questions would hold {} of files, over the {} kept for comparing. Answer or withdraw an older question with files, or offer smaller files",
            human_bytes(held),
            human_bytes(MAX_PINNED_BYTES)
        ));
    }
    let now = super::now_ms();
    for r in records.iter_mut().filter(|r| keep.contains(&r.asset_id)) {
        r.ts = now;
    }
    records.extend(new.iter().cloned());
    evict(&mut records, &pinned);
    save_unlocked(&records)
}


/// Extension → MIME, because maiTerm has no `mime_guess` and this does not justify one.
///
/// The type matters for two things only: the phone deciding whether it can preview inline, and the
/// `Content-Type` on the bytes response. Anything unrecognized is `application/octet-stream`,
/// which routes the file to the share sheet — the correct outcome for "we don't know what this
/// is", and never a wrong claim about what it is.
pub fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "aiff" | "aif" => "audio/aiff",
        "caf" => "audio/x-caf",
        "pdf" => "application/pdf",
        "txt" | "log" | "text" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "ts" | "tsx" | "jsx" => "text/plain",
        "rs" | "py" | "go" | "rb" | "sh" | "toml" | "swift" | "kt" | "java" | "c" | "h"
        | "cpp" | "hpp" | "sql" => "text/plain",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        _ => "application/octet-stream",
    }
}

/// Sizes as a human reads them, for refusal messages an agent will relay to a person.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn rec(id: &str, ts: u64, bytes: u64, available: bool) -> AssetRecord {
        AssetRecord {
            asset_id: id.into(),
            batch_id: "b".into(),
            name: format!("{id}.bin"),
            mime: "application/octet-stream".into(),
            bytes,
            ts,
            tab_id: "tab".into(),
            caption: None,
            available,
            inline: false,
            source_key: None,
            decision: false,
        }
    }

    /// Tests that read `revision()` or write the real manifest run one at a time: the revision
    /// is process-wide, so another test's write between `before` and the check moves it.
    pub(crate) static MANIFEST_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn none() -> std::collections::HashSet<String> {
        Default::default()
    }

    #[test]
    fn an_open_questions_files_survive_both_eviction_passes() {
        // A file evicted under an open compare leaves a question nobody can answer by looking.
        let pinned: std::collections::HashSet<String> = ["old".to_string()].into();
        let mut records = vec![
            rec("old", 1_000, MAX_STORE_BYTES, true),
            rec("mid", 1_500, MAX_STORE_BYTES, true),
            rec("new", 2_000, 1, true),
        ];
        evict(&mut records, &pinned);
        assert!(records[0].available, "the pinned oldest file is kept");
        assert!(!records[1].available, "the next oldest goes instead");

        let mut many: Vec<AssetRecord> =
            (0..MAX_RECORDS + 2).map(|i| rec(&format!("a{i}"), i as u64, 1, true)).collect();
        let pinned: std::collections::HashSet<String> = ["a0".to_string()].into();
        evict(&mut many, &pinned);
        assert_eq!(many.len(), MAX_RECORDS);
        assert_eq!(many[0].asset_id, "a0", "the pinned record is not trimmed");
        assert_eq!(many[1].asset_id, "a3", "the trim takes the next oldest instead");
    }

    #[test]
    fn open_questions_cannot_hold_more_than_their_share() {
        let _serial = MANIFEST_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // Over the cap: refused before anything is written, so later sends keep their room.
        let huge = decision_record("never-written".into(), "tab-cap-test", "big.mov", MAX_PINNED_BYTES + 1, None);
        let before = revision();
        assert!(record_decisions(&[huge], &[], &[]).unwrap_err().contains("kept for comparing"));
        assert_eq!(revision(), before, "nothing written");

        // Another call's copies, held in flight, count too (and so are never evicted by this one).
        let (id, blob) = new_blob().unwrap();
        std::fs::write(&blob, b"x").unwrap();
        record_decisions(&[decision_record(id.clone(), "tab-cap-test", "a.png", 1, None)], &[], &[]).unwrap();
        let mut other = Held::default();
        other.add(&id);
        let at_cap = decision_record("never-written-2".into(), "tab-cap-test", "b.mov", MAX_PINNED_BYTES, None);
        assert!(record_decisions(&[at_cap], &[], &[]).is_err(), "the held byte tips it over");
        drop(other);
        discard_blobs([id.as_str()]);

    }

    #[test]
    fn a_call_in_flight_holds_its_copies_until_it_is_answered() {
        // Before the window saves the question nothing names these copies, and unclaimed
        // decision files are evicted first. Two calls reusing one copy hold it twice.
        let mut a = Held::default();
        let mut b = Held::default();
        a.add("held-test-1");
        b.add("held-test-1");
        assert!(pins().contains("held-test-1"));
        drop(a);
        assert!(pins().contains("held-test-1"), "still held by the other call");
        drop(b);
        assert!(!pins().contains("held-test-1"));
    }

    #[test]
    fn an_unclaimed_decision_file_goes_before_anything_the_human_was_sent() {
        // A decision copy no open question holds (answered, refused, replaced) is the cheapest
        // thing to lose, even when it is newer than the sent file.
        let mut sent = rec("sent", 1_000, MAX_STORE_BYTES - 10, true);
        sent.decision = false;
        let mut stale = rec("stale", 2_000, MAX_STORE_BYTES, true);
        stale.decision = true;
        let mut held = rec("held", 3_000, 1, true);
        held.decision = true;
        let mut records = vec![sent, stale, held];
        let pinned: std::collections::HashSet<String> = ["held".to_string()].into();
        evict(&mut records, &pinned);
        assert!(records[0].available, "the sent file stays");
        assert!(!records[1].available, "the unclaimed decision copy goes first");
        assert!(records[2].available, "an open question's file stays");
    }

    #[test]
    fn decision_files_are_never_listed_as_sent_files() {
        let mut r = rec("d", 1, 1, true);
        assert!(r.is_sent());
        r.decision = true;
        assert!(!r.is_sent(), "a decision file is neither a transcript turn nor a Files row");
    }

    #[test]
    fn an_evicted_asset_keeps_its_record_so_the_row_can_say_so() {
        // The whole point of `available`: the transcript turn is permanent, the bytes are not, and
        // a client that had to infer this from a 404 could not tell an eviction from a broken
        // server or an expired token.
        let mut records = vec![
            rec("old", 1_000, MAX_STORE_BYTES, true),
            rec("new", 2_000, MAX_STORE_BYTES, true),
        ];
        evict(&mut records, &none());
        assert_eq!(records.len(), 2, "records survive eviction");
        assert!(!records[0].available, "the oldest blob goes first");
        assert!(records[1].available, "the newest is kept");
    }

    #[test]
    fn the_manifest_itself_is_bounded_and_drops_from_the_old_end() {
        // A record outlives its blob but not forever. Dropping it entirely is safe in a way
        // keeping a dangling id is not: transcript turns are BUILT from these records, so a
        // dropped record produces no row rather than a row pointing at nothing.
        let mut records: Vec<AssetRecord> =
            (0..MAX_RECORDS + 5).map(|i| rec(&format!("a{i}"), i as u64, 1, true)).collect();
        evict(&mut records, &none());
        assert_eq!(records.len(), MAX_RECORDS);
        assert_eq!(records[0].asset_id, "a5", "the five oldest are gone");
    }

    #[test]
    fn an_unknown_extension_never_claims_a_type_it_cannot_know() {
        assert_eq!(mime_for("clip.MOV"), "video/quicktime", "case-insensitive");
        assert_eq!(mime_for("shot.png"), "image/png");
        assert_eq!(mime_for("notes.md"), "text/markdown");
        // No extension, and an extension we don't know, both fall to octet-stream — which routes
        // the file to the phone's share sheet instead of a preview that would fail.
        assert_eq!(mime_for("Makefile"), "application/octet-stream");
        assert_eq!(mime_for("archive.sbjkt"), "application/octet-stream");
    }

    #[test]
    fn a_whole_send_lands_in_one_manifest_write() {
        let _serial = MANIFEST_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // The defect this replaced: storing file-by-file bumped the revision per FILE, and the
        // batch renders as ONE transcript turn under one msg_id. The streamer emitted that turn
        // after file one and then skipped it as already-seen when files two and three arrived —
        // so a multi-file send showed one file on the phone while the tool reported them all.
        let before = revision();
        let (stored, failed) = store_batch(
            "tab-batch-test",
            "batch-1",
            vec![
                Incoming { name: "a.txt".into(), bytes: b"one".to_vec() },
                Incoming { name: "b.txt".into(), bytes: b"two".to_vec() },
            ],
            Some("two files"),
        );
        assert_eq!(stored.len(), 2);
        assert!(failed.is_empty());
        assert_eq!(
            revision(),
            before + 1,
            "one send is one revision, however many files it carried"
        );
        // Same batch id and timestamp, so they group into a single turn.
        assert_eq!(stored[0].batch_id, stored[1].batch_id);
        assert_eq!(stored[0].ts, stored[1].ts);
        assert_eq!(stored[0].caption.as_deref(), Some("two files"));

        // Clean up: these are real files under the per-install dir.
        for r in &stored {
            if let Some(p) = blob_path(&r.asset_id) {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    #[test]
    fn a_send_that_stores_nothing_wakes_nobody() {
        // The revision is what the WS streamer polls. A call that stored nothing must not move
        // it, or every connected phone re-walks the roster for a change that isn't there.
        let _serial = MANIFEST_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let before = revision();
        let (stored, failed) = store_batch("tab-empty-test", "batch-3", Vec::new(), None);
        assert!(stored.is_empty() && failed.is_empty());
        assert_eq!(revision(), before, "no write, no revision");
    }

    #[test]
    fn refusal_messages_read_like_a_person_wrote_them() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(human_bytes(MAX_FILE_BYTES), "1.0 GB");
    }
}
