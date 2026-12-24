//! Files behind a decision card's options (protocol 0.37, docs/tasks.md §3.1.4).
//!
//! An agent offers logo variants, mixes or video takes as the options of one question, each
//! with a `file`. maiTerm copies each file into the maiLink asset store BEFORE the question is
//! asked, so the phone can put them side by side (images) or on one timeline (audio, video). The
//! copy is a `decision` asset: never a transcript turn, never in the Files list, kept from
//! eviction while its question is open (`assets::pins`).
//!
//! **Staging happens here, in Rust, before the call reaches the window.** createTasks and
//! updateTasks are answered by the window's task store, which cannot read an ssh host. So
//! `stage_blocker_files` rewrites the arguments on their way through: each option keeps its
//! `file` and gains an `asset_id`. An `asset_id` the agent wrote itself is removed first, or an
//! agent could put any stored file (another tab's) on its card.
//!
//! **A file that can't be staged refuses the whole ask.** A compare with a hole in it is worse
//! than an error the agent can act on, and the refusal names the file and why.
//!
//! **Copied straight to disk, one file at a time.** sendFilesToPhone reads each file into memory,
//! which for six video takes would be gigabytes resident. Here a local file is `fs::copy`'d and a
//! remote one streams from `ssh cat` into its blob, stopped at the size limit.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::assets;
use crate::state::AppState;

/// The whole staging of one call. The agent's MCP client gives up at about 60 s, and the window
/// still has to apply the call after this (server.rs gives it what is left of the task-tool
/// budget): past it the ask is refused with words to act on.
pub const STAGE_DEADLINE: Duration = Duration::from_secs(30);

/// Blobs one call wrote, deleted on drop unless the call recorded them. A request dropped
/// mid-staging (the agent cancelled, the app quit) drops this with it; blobs in no manifest
/// are otherwise never counted or deleted. `cancelled` tells a local copy still running on the
/// blocking pool to delete what it wrote when it finishes.
#[derive(Default)]
struct Created {
    ids: Mutex<Vec<String>>,
    /// Every id this call has (new and reused), held from eviction until the call is answered.
    held: Mutex<assets::Held>,
    cancelled: std::sync::atomic::AtomicBool,
    recorded: std::sync::atomic::AtomicBool,
}

impl Created {
    /// A blob this call wrote: deleted if the call doesn't record it, and held meanwhile.
    fn push(&self, id: &str) -> Result<(), String> {
        self.ids.lock().map_err(|_| "staging lock poisoned".to_string())?.push(id.to_string());
        self.hold(id)
    }
    fn hold(&self, id: &str) -> Result<(), String> {
        self.held.lock().map_err(|_| "staging lock poisoned".to_string())?.add(id);
        Ok(())
    }
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }
    fn discard(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Release);
        let ids = self.ids.lock().map(|v| v.clone()).unwrap_or_default();
        assets::discard_blobs(ids.iter().map(String::as_str));
    }
}

/// Discards on drop unless the staging recorded its files.
struct DiscardOnDrop(Arc<Created>);

impl Drop for DiscardOnDrop {
    fn drop(&mut self) {
        if !self.0.recorded.load(std::sync::atomic::Ordering::Acquire) {
            self.0.discard();
        }
    }
}

/// Every option object in a createTasks (`tasks[].blocker.options[]`) or updateTasks
/// (`updates[].blocker.options[]`) call.
fn option_objects(args: &mut Value) -> Vec<&mut serde_json::Map<String, Value>> {
    let mut out = Vec::new();
    let Some(obj) = args.as_object_mut() else { return out };
    for (key, list) in obj.iter_mut() {
        if key != "tasks" && key != "updates" {
            continue;
        }
        let Some(rows) = list.as_array_mut() else { continue };
        for row in rows {
            let Some(opts) = row.get_mut("blocker").and_then(|b| b.get_mut("options")).and_then(Value::as_array_mut) else {
                continue;
            };
            out.extend(opts.iter_mut().filter_map(Value::as_object_mut));
        }
    }
    out
}

/// Check each option's `file` / `start_at` and strip any agent-written `asset_id`. Returns the
/// distinct paths to stage, in the order first named.
fn validate(args: &mut Value) -> Result<Vec<String>, String> {
    let mut paths: Vec<String> = Vec::new();
    for o in option_objects(args) {
        o.remove("asset_id");
        let file = match o.get("file") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.trim().starts_with('/') => Some(s.trim().to_string()),
            Some(_) => {
                return Err("blocker.options[].file must be an absolute path to one file (on the ssh host for an ssh tab). Nothing was asked.".into())
            }
        };
        match o.get("start_at") {
            None | Some(Value::Null) => {}
            Some(v) => {
                let ok = v.as_f64().is_some_and(|s| s.is_finite() && s >= 0.0);
                if !ok {
                    return Err("blocker.options[].start_at is seconds into that option's file, a number 0 or more. Nothing was asked.".into());
                }
                if file.is_none() {
                    return Err("blocker.options[].start_at goes with a file: it says where in that file the shared moment starts. Nothing was asked.".into());
                }
            }
        }
        if let Some(f) = file {
            o.insert("file".into(), Value::String(f.clone()));
            if !paths.contains(&f) {
                paths.push(f);
            }
        }
    }
    Ok(paths)
}

/// One staged file: the asset id, and whether this call wrote it (vs reused an unchanged copy).
#[derive(Debug)]
struct Staged {
    id: String,
    record: Option<assets::AssetRecord>,
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

fn too_big(len: u64) -> String {
    format!(
        "{} is over the {} limit for a file on a decision card",
        assets::human_bytes(len),
        assets::human_bytes(assets::MAX_FILE_BYTES)
    )
}

/// A local file: reused when an unchanged copy (same tab, path, size, mtime) is still stored.
fn stage_local(tab_id: &str, path: &str, created: &Created) -> Result<Staged, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("could not read it: {e}"))?;
    if !meta.is_file() {
        return Err(if meta.is_dir() { "that is a folder, not a file".into() } else { "that is not a regular file".into() });
    }
    if meta.len() > assets::MAX_FILE_BYTES {
        return Err(too_big(meta.len()));
    }
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key: String = Sha256::digest(format!("{tab_id}\0{path}\0{}\0{mtime}", meta.len()).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if let Some(r) = assets::find_decision(&key) {
        created.hold(&r.asset_id)?;
        return Ok(Staged { id: r.asset_id, record: None });
    }
    let (id, blob) = assets::new_blob()?;
    created.push(&id)?;
    let copied = std::fs::copy(path, &blob).map_err(|e| format!("could not copy it: {e}"));
    if created.is_cancelled() {
        // The request went away while this copy ran: its cleanup has already been and gone.
        let _ = std::fs::remove_file(&blob);
        return Err("the request was cancelled".into());
    }
    let copied = copied?;
    if copied > assets::MAX_FILE_BYTES {
        return Err(too_big(copied)); // it grew while being copied
    }
    let record = assets::decision_record(id.clone(), tab_id, &file_name(path), copied, Some(key));
    Ok(Staged { id, record: Some(record) })
}

/// A file on the tab's ssh host, streamed from `cat` into its blob over the bridge's own
/// ControlMaster socket. Stopped (and the ssh killed) past the size limit.
async fn stage_remote(
    tab_id: &str,
    host_key: &str,
    ssh_args: &str,
    path: &str,
    created: &Created,
) -> Result<Staged, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (id, blob) = assets::new_blob()?;
    created.push(&id)?;
    let quoted = format!("'{}'", path.replace('\'', "'\\''"));
    let argv = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, format!("cat < {quoted}"));
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ssh spawn failed: {e}"))?;
    let mut out = child.stdout.take().ok_or("no ssh stdout")?;
    let mut file = tokio::fs::File::create(&blob).await.map_err(|e| format!("could not store it: {e}"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = out.read(&mut buf).await.map_err(|e| format!("reading it from {host_key} failed: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > assets::MAX_FILE_BYTES {
            let _ = child.start_kill();
            return Err(format!("it is over the {} limit for a file on a decision card", assets::human_bytes(assets::MAX_FILE_BYTES)));
        }
        file.write_all(&buf[..n]).await.map_err(|e| format!("could not store it: {e}"))?;
    }
    file.flush().await.map_err(|e| format!("could not store it: {e}"))?;
    let output = child.wait_with_output().await.map_err(|e| format!("ssh wait failed: {e}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if why.is_empty() { format!("could not read it on {host_key}") } else { format!("could not read it on {host_key}: {why}") });
    }
    let record = assets::decision_record(id.clone(), tab_id, &file_name(path), total, None);
    Ok(Staged { id, record: Some(record) })
}

/// Stage every option file in an agent's createTasks / updateTasks call and write each option's
/// `asset_id`. `Err` is the refusal the agent reads; nothing reaches the window then. `Ok` is
/// the hold on the staged files: the caller keeps it until the window has answered the call,
/// since until then no saved question names them. Copies the window never asks with (a refused
/// row, a duplicate title) are simply unclaimed after that, and eviction takes them first.
pub async fn stage_blocker_files(state: &Arc<AppState>, tab_id: &str, args: &mut Value) -> Result<assets::Held, String> {
    let paths = validate(args)?;
    if paths.is_empty() {
        return Ok(assets::Held::default());
    }
    // A tab kept out of maiLink has no phone to compare on. The question still goes in, and the
    // answer still names each file.
    if !super::is_designated(state, tab_id) {
        return Ok(assets::Held::default());
    }
    let target = crate::comms::staging_target_for_tab(state, tab_id);
    if matches!(target, crate::comms::StagingTarget::Unavailable) {
        return Err("This ssh tab has no live maiTerm bridge right now, so the option files can't be copied for the human to compare. Nothing was asked; try again once the tab's bridge is back.".into());
    }

    let created: Arc<Created> = Arc::default();
    let guard = DiscardOnDrop(Arc::clone(&created));
    let work = {
        let created = Arc::clone(&created);
        let tab = tab_id.to_string();
        let paths = paths.clone();
        async move {
            let mut staged: Vec<(String, Staged)> = Vec::new();
            for path in paths {
                let one = match &target {
                    crate::comms::StagingTarget::Remote { host_key, ssh_args } => {
                        stage_remote(&tab, host_key, ssh_args, &path, &created).await
                    }
                    _ => {
                        let (t, p, c) = (tab.clone(), path.clone(), Arc::clone(&created));
                        tokio::task::spawn_blocking(move || stage_local(&t, &p, &c))
                            .await
                            .unwrap_or_else(|e| Err(format!("copy task failed: {e}")))
                    }
                };
                match one {
                    Ok(s) => staged.push((path, s)),
                    Err(e) => return Err(format!("{path}: {e}. Nothing was asked.")),
                }
            }
            Ok(staged)
        }
    };
    let result = match tokio::time::timeout(STAGE_DEADLINE, work).await {
        Ok(r) => r,
        Err(_) => Err(format!(
            "Copying the option files took longer than {} s, so nothing was asked. Offer fewer or smaller files (a shorter clip, a lower-resolution render).",
            STAGE_DEADLINE.as_secs()
        )),
    };
    // Any Err below drops `guard`, which deletes what this call wrote.
    let staged = result?;
    let new: Vec<assets::AssetRecord> = staged.iter().filter_map(|(_, s)| s.record.clone()).collect();
    let reused: Vec<String> = staged.iter().filter(|(_, s)| s.record.is_none()).map(|(_, s)| s.id.clone()).collect();
    // The rows this call re-asks: their current questions' files stop counting against the cap.
    let replacing: Vec<String> = args
        .get("updates")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|r| r.get("blocker").is_some_and(|b| !b.is_null()))
                .filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Err(e) = assets::record_decisions(&new, &reused, &replacing) {
        return Err(format!("The option files could not be kept: {e}. Nothing was asked."));
    }
    created.recorded.store(true, std::sync::atomic::Ordering::Release);
    drop(guard);
    for o in option_objects(args) {
        let Some(path) = o.get("file").and_then(Value::as_str).map(str::to_string) else { continue };
        if let Some((_, s)) = staged.iter().find(|(p, _)| *p == path) {
            o.insert("asset_id".into(), Value::String(s.id.clone()));
        }
    }
    log::info!("[maiLink] staged {} decision file(s) for tab {tab_id} ({} copied, {} reused)", staged.len(), new.len(), reused.len());
    let held = created.held.lock().map(|mut h| std::mem::take(&mut *h)).unwrap_or_default();
    Ok(held)
}

/// Whether a task-tool call names any option file (cheap check before anything async).
pub fn names_option_files(args: &Value) -> bool {
    ["tasks", "updates"].iter().any(|list| {
        args.get(*list).and_then(Value::as_array).is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("blocker").and_then(|b| b.get("options")).and_then(Value::as_array).is_some_and(|opts| {
                    opts.iter().any(|o| o.get("file").is_some_and(|f| !f.is_null()) || o.get("asset_id").is_some() || o.get("start_at").is_some())
                })
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_agent_written_asset_id_never_survives() {
        // Otherwise an agent could put any stored file — another tab's — on its own card.
        let mut args = json!({ "updates": [{ "id": "t", "blocker": { "kind": "decision", "question": "Which?",
            "options": [{ "label": "A", "asset_id": "someone-elses" }, { "label": "B", "file": " /x/b.wav ", "start_at": 3.5 }] } }] });
        let paths = validate(&mut args).unwrap();
        assert_eq!(paths, vec!["/x/b.wav".to_string()]);
        let opts = &args["updates"][0]["blocker"]["options"];
        assert!(opts[0].get("asset_id").is_none());
        assert_eq!(opts[1]["file"], "/x/b.wav", "trimmed");
    }

    #[test]
    fn bad_file_and_start_at_shapes_are_refused_with_words() {
        let refuse = |o: Value| {
            let mut a = json!({ "tasks": [{ "title": "t", "blocker": { "kind": "decision", "question": "Q", "options": [o] } }] });
            validate(&mut a).unwrap_err()
        };
        assert!(refuse(json!({ "label": "A", "file": "relative.png" })).contains("absolute"));
        assert!(refuse(json!({ "label": "A", "file": ["/a", "/b"] })).contains("absolute"));
        assert!(refuse(json!({ "label": "A", "file": "/a.wav", "start_at": -1 })).contains("0 or more"));
        assert!(refuse(json!({ "label": "A", "start_at": 2 })).contains("goes with a file"));
    }

    #[test]
    fn one_path_named_twice_is_staged_once() {
        let mut a = json!({ "tasks": [{ "title": "t", "blocker": { "kind": "decision", "question": "Q",
            "options": [{ "label": "A", "file": "/a.png" }, { "label": "B", "file": "/a.png" }, { "label": "C", "file": "/c.png" }] } }] });
        assert_eq!(validate(&mut a).unwrap(), vec!["/a.png".to_string(), "/c.png".to_string()]);
        assert!(names_option_files(&a));
        assert!(!names_option_files(&json!({ "tasks": [{ "title": "t" }] })));
    }

    #[test]
    fn a_dropped_staging_deletes_what_it_wrote() {
        // A request dropped mid-staging leaves blobs in no manifest, which nothing would ever
        // count or delete.
        let created: Arc<Created> = Arc::default();
        let (id, blob) = assets::new_blob().unwrap();
        std::fs::write(&blob, b"partial").unwrap();
        created.push(&id).unwrap();
        drop(DiscardOnDrop(Arc::clone(&created)));
        assert!(!blob.exists(), "deleted on drop");
        assert!(created.is_cancelled(), "a copy still running deletes its own file when it ends");

        let kept: Arc<Created> = Arc::default();
        let (id, blob) = assets::new_blob().unwrap();
        std::fs::write(&blob, b"whole").unwrap();
        kept.push(&id).unwrap();
        kept.recorded.store(true, std::sync::atomic::Ordering::Release);
        drop(DiscardOnDrop(Arc::clone(&kept)));
        assert!(blob.exists(), "a recorded staging keeps its files");
        assets::discard_blobs([id.as_str()]);
    }

    #[test]
    fn a_local_file_is_copied_once_and_reused_while_unchanged() {
        let _serial = assets::tests::MANIFEST_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("maiterm-decision-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("take1.wav");
        std::fs::write(&src, b"RIFF....").unwrap();
        let path = src.to_string_lossy().to_string();
        let created = Created::default();
        let first = stage_local("tab-decision-test", &path, &created).unwrap();
        let rec = first.record.clone().expect("copied");
        assert!(rec.decision && rec.mime == "audio/wav" && rec.bytes == 8);
        assets::record_decisions(&[rec], &[], &[]).unwrap();
        let again = stage_local("tab-decision-test", &path, &created).unwrap();
        assert!(again.record.is_none(), "unchanged file reuses the stored copy");
        assert_eq!(again.id, first.id);
        assert!(stage_local("tab-decision-test", dir.to_str().unwrap(), &created).unwrap_err().contains("folder"));
        assets::discard_blobs([first.id.as_str()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
