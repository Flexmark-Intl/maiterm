//! Strict, unknown-field-preserving protobuf wire-format rebaser for Antigravity (`agy`)
//! conversation metadata blobs.
//!
//! Field numbers verified against installed `agy`'s compiled `FileDescriptorProto`s:
//! - `exa.cortex_pb.CortexWorkspaceMetadata`:
//!   - `1` (string): `workspace_folder_absolute_uri`
//!   - `2` (string): `git_root_absolute_uri`
//! - `exa.cortex_pb.SubagentSpec`:
//!   - `6` (string): `workspace_uri`
//! - `exa.cortex_pb.CortexTrajectoryMetadata` (`conversations/<id>.db` -> `trajectory_metadata_blob`):
//!   - `1` (repeated `CortexWorkspaceMetadata`): `workspaces`
//!   - `7` (repeated string): `workspace_uris`
//!   - `8` (`SubagentSpec`): `subagent_spec`
//! - `exa.jetski_cortex_pb.CascadeTrajectorySummary` (`conversation_summaries.db` -> `raw_summary`):
//!   - `9` (repeated `CortexWorkspaceMetadata`): `workspaces`
//!   - `17` (`CortexTrajectoryMetadata`): `trajectory_metadata`
//! - `jetbox_summaries_pb.SummariesState` (`jetbox_summaries_proto.pb`):
//!   - `1` (repeated map entry `{ 1: string key, 2: CascadeTrajectorySummary value }`): `summaries`
//!
//! Every untouched field (including unknown/future fields) is copied byte-for-byte. Any malformed
//! wire structure or unexpected wire type on a target field fails closed with `Err(())` so callers
//! never overwrite a blob they did not fully understand.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::agents::{local_file_uri_to_path, rebase_file_uri};
use super::case_insensitive;

const MAX_FIELD_NUMBER: u64 = (1 << 29) - 1;
const WIRE_VARINT: u8 = 0;
const WIRE_FIXED64: u8 = 1;
const WIRE_LEN: u8 = 2;
const WIRE_FIXED32: u8 = 5;

struct RawField<'a> {
    field_num: u32,
    wire_type: u8,
    raw: &'a [u8],
    payload: &'a [u8],
}

enum EmittedField<'a> {
    Raw(&'a [u8]),
    Len(u32, Vec<u8>),
}

impl<'a> EmittedField<'a> {
    fn payload<'b>(&'b self, raw_payload: &'a [u8]) -> &'b [u8]
    where
        'a: 'b,
    {
        match self {
            EmittedField::Raw(_) => raw_payload,
            EmittedField::Len(_, v) => v.as_slice(),
        }
    }

    fn write_to(&self, out: &mut Vec<u8>) {
        match self {
            EmittedField::Raw(bytes) => out.extend_from_slice(bytes),
            EmittedField::Len(field_num, bytes) => write_len_field(out, *field_num, bytes),
        }
    }
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, ()> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *buf.get(*pos).ok_or(())?;
        *pos += 1;
        // On the 10th byte (shift == 63), only bit 0 fits in u64 and MSB must be 0.
        if shift == 63 && b > 1 {
            return Err(());
        }
        val |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
    }
    Err(())
}

fn write_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn write_len_field(out: &mut Vec<u8>, field_num: u32, payload: &[u8]) {
    write_varint(out, ((field_num as u64) << 3) | (WIRE_LEN as u64));
    write_varint(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

fn parse_fields(buf: &[u8]) -> Result<Vec<RawField<'_>>, ()> {
    let mut pos = 0usize;
    let mut fields = Vec::new();
    while pos < buf.len() {
        let field_start = pos;
        let tag = read_varint(buf, &mut pos)?;
        let field_num = tag >> 3;
        if field_num == 0 || field_num > MAX_FIELD_NUMBER {
            return Err(());
        }
        let wire_type = (tag & 7) as u8;
        let payload = match wire_type {
            WIRE_VARINT => {
                read_varint(buf, &mut pos)?;
                &buf[0..0]
            }
            WIRE_FIXED64 => {
                if buf.len() - pos < 8 {
                    return Err(());
                }
                pos += 8;
                &buf[0..0]
            }
            WIRE_LEN => {
                let len = usize::try_from(read_varint(buf, &mut pos)?).map_err(|_| ())?;
                if buf.len() - pos < len {
                    return Err(());
                }
                let start = pos;
                pos += len;
                &buf[start..pos]
            }
            WIRE_FIXED32 => {
                if buf.len() - pos < 4 {
                    return Err(());
                }
                pos += 4;
                &buf[0..0]
            }
            // Deprecated proto2 groups (3/4) and invalid wire types (6/7): fail closed.
            _ => return Err(()),
        };
        fields.push(RawField {
            field_num: field_num as u32,
            wire_type,
            raw: &buf[field_start..pos],
            payload,
        });
    }
    Ok(fields)
}

#[derive(Hash, PartialEq, Eq)]
enum DedupKey {
    LocalPath(String),
    LocalOsPath(PathBuf),
    OtherUri(String),
}

/// Canonical deduplication key for a workspace URI.
///
/// Local `file://` URIs (empty host or `localhost`, no query/fragment) are decoded and compared
/// in filesystem path space so equivalent encodings (`file:///c%3A/...`, `file://localhost/...`,
/// percent-hex case, trailing slashes) and Unicode case variants on case-insensitive volumes
/// (`Caf%C3%A9` vs `CAF%C3%89`) match `relocate::strip_root`. Non-`file://` and remote
/// `file://host/...` URIs keep exact case and never probe the filesystem.
fn dedup_uri_key(uri: &str) -> Option<DedupKey> {
    if uri.is_empty() {
        return None;
    }
    if let Some(path) = local_file_uri_to_path(uri) {
        return Some(match path.to_str() {
            Some(s) if case_insensitive(&path) => DedupKey::LocalPath(s.to_lowercase()),
            Some(s) => DedupKey::LocalPath(s.to_string()),
            None => DedupKey::LocalOsPath(path),
        });
    }
    let trimmed = uri.trim_end_matches('/');
    (!trimmed.is_empty()).then(|| DedupKey::OtherUri(trimmed.to_string()))
}

/// Extract field 1 (`workspace_folder_absolute_uri`) from a `CortexWorkspaceMetadata` message
/// using proto3 last-value-wins scalar semantics.
fn extract_workspace_folder_uri(buf: &[u8]) -> Result<Option<String>, ()> {
    let mut last: Option<String> = None;
    for f in parse_fields(buf)? {
        if f.field_num == 1 {
            if f.wire_type != WIRE_LEN {
                return Err(());
            }
            let s = std::str::from_utf8(f.payload).map_err(|_| ())?;
            last = Some(s.to_string());
        }
    }
    Ok(last)
}

/// Rebase `CortexWorkspaceMetadata` (`workspace_folder_absolute_uri` = 1,
/// `git_root_absolute_uri` = 2) using proto3 last-value-wins semantics for singular fields.
pub(super) fn rebase_workspace_meta(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut last_idx_1: Option<usize> = None;
    let mut last_idx_2: Option<usize> = None;
    for (idx, f) in fields.iter().enumerate() {
        if f.field_num == 1 || f.field_num == 2 {
            if f.wire_type != WIRE_LEN {
                return Err(());
            }
            std::str::from_utf8(f.payload).map_err(|_| ())?;
            if f.field_num == 1 {
                last_idx_1 = Some(idx);
            } else {
                last_idx_2 = Some(idx);
            }
        }
    }
    let rb_1 = last_idx_1.and_then(|idx| {
        let s = std::str::from_utf8(fields[idx].payload).ok()?;
        rebase_file_uri(s, old, new).filter(|r| r != s)
    });
    let rb_2 = last_idx_2.and_then(|idx| {
        let s = std::str::from_utf8(fields[idx].payload).ok()?;
        rebase_file_uri(s, old, new).filter(|r| r != s)
    });
    if rb_1.is_none() && rb_2.is_none() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(buf.len());
    for (idx, f) in fields.iter().enumerate() {
        if f.field_num == 1 && rb_1.is_some() {
            if Some(idx) == last_idx_1 {
                write_len_field(&mut out, 1, rb_1.as_ref().unwrap().as_bytes());
            }
            continue;
        }
        if f.field_num == 2 && rb_2.is_some() {
            if Some(idx) == last_idx_2 {
                write_len_field(&mut out, 2, rb_2.as_ref().unwrap().as_bytes());
            }
            continue;
        }
        out.extend_from_slice(f.raw);
    }
    Ok(Some(out))
}

/// Rebase `SubagentSpec` (`workspace_uri` = 6) using proto3 last-value-wins semantics.
fn rebase_subagent_spec(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut last_idx_6: Option<usize> = None;
    for (idx, f) in fields.iter().enumerate() {
        if f.field_num == 6 {
            if f.wire_type != WIRE_LEN {
                return Err(());
            }
            std::str::from_utf8(f.payload).map_err(|_| ())?;
            last_idx_6 = Some(idx);
        }
    }
    let Some(rb_6) = last_idx_6.and_then(|idx| {
        let s = std::str::from_utf8(fields[idx].payload).ok()?;
        rebase_file_uri(s, old, new).filter(|r| r != s)
    }) else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(buf.len());
    for (idx, f) in fields.iter().enumerate() {
        if f.field_num == 6 {
            if Some(idx) == last_idx_6 {
                write_len_field(&mut out, 6, rb_6.as_bytes());
            }
            continue;
        }
        out.extend_from_slice(f.raw);
    }
    Ok(Some(out))
}

/// Rebase `CortexTrajectoryMetadata` (`workspaces` = 1, `workspace_uris` = 7, `subagent_spec` = 8).
///
/// When any workspace entry changes, duplicate `workspaces` (matching on
/// `workspace_folder_absolute_uri`) and duplicate `workspace_uris` are deduplicated while keeping
/// the first occurrence, so the primary workspace at index 0 stays at index 0 even if the new path
/// had already been appended to the list.
pub(super) fn rebase_trajectory_metadata(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut emitted: Vec<EmittedField<'_>> = Vec::with_capacity(fields.len());
    let mut workspaces_changed = false;
    let mut uris_changed = false;
    let mut subagent_changed = false;

    for f in &fields {
        match f.field_num {
            1 => {
                if f.wire_type != WIRE_LEN {
                    return Err(());
                }
                if let Some(rb) = rebase_workspace_meta(f.payload, old, new)? {
                    emitted.push(EmittedField::Len(1, rb));
                    workspaces_changed = true;
                } else {
                    emitted.push(EmittedField::Raw(f.raw));
                }
            }
            7 => {
                if f.wire_type != WIRE_LEN {
                    return Err(());
                }
                let s = std::str::from_utf8(f.payload).map_err(|_| ())?;
                if let Some(rb) = rebase_file_uri(s, old, new).filter(|r| r != s) {
                    emitted.push(EmittedField::Len(7, rb.into_bytes()));
                    uris_changed = true;
                } else {
                    emitted.push(EmittedField::Raw(f.raw));
                }
            }
            8 => {
                if f.wire_type != WIRE_LEN {
                    return Err(());
                }
                if let Some(rb) = rebase_subagent_spec(f.payload, old, new)? {
                    emitted.push(EmittedField::Len(8, rb));
                    subagent_changed = true;
                } else {
                    emitted.push(EmittedField::Raw(f.raw));
                }
            }
            _ => emitted.push(EmittedField::Raw(f.raw)),
        }
    }

    if !workspaces_changed && !uris_changed && !subagent_changed {
        return Ok(None);
    }

    let mut seen_ws: HashSet<DedupKey> = HashSet::new();
    let mut seen_uris: HashSet<DedupKey> = HashSet::new();
    let mut out = Vec::with_capacity(buf.len());

    for (f, e) in fields.iter().zip(emitted.iter()) {
        if f.field_num == 1 && workspaces_changed {
            let payload = e.payload(f.payload);
            if let Some(uri) = extract_workspace_folder_uri(payload)? {
                if let Some(key) = dedup_uri_key(&uri) {
                    if !seen_ws.insert(key) {
                        continue;
                    }
                }
            }
        } else if f.field_num == 7 && uris_changed {
            let payload = e.payload(f.payload);
            let s = std::str::from_utf8(payload).map_err(|_| ())?;
            if let Some(key) = dedup_uri_key(s) {
                if !seen_uris.insert(key) {
                    continue;
                }
            }
        }
        e.write_to(&mut out);
    }
    Ok(Some(out))
}

/// Rebase `CascadeTrajectorySummary` (`workspaces` = 9, `trajectory_metadata` = 17).
pub(super) fn rebase_cascade_summary(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut emitted: Vec<EmittedField<'_>> = Vec::with_capacity(fields.len());
    let mut workspaces_changed = false;
    let mut meta_changed = false;

    for f in &fields {
        match f.field_num {
            9 => {
                if f.wire_type != WIRE_LEN {
                    return Err(());
                }
                if let Some(rb) = rebase_workspace_meta(f.payload, old, new)? {
                    emitted.push(EmittedField::Len(9, rb));
                    workspaces_changed = true;
                } else {
                    emitted.push(EmittedField::Raw(f.raw));
                }
            }
            17 => {
                if f.wire_type != WIRE_LEN {
                    return Err(());
                }
                if let Some(rb) = rebase_trajectory_metadata(f.payload, old, new)? {
                    emitted.push(EmittedField::Len(17, rb));
                    meta_changed = true;
                } else {
                    emitted.push(EmittedField::Raw(f.raw));
                }
            }
            _ => emitted.push(EmittedField::Raw(f.raw)),
        }
    }

    if !workspaces_changed && !meta_changed {
        return Ok(None);
    }

    let mut seen_ws: HashSet<DedupKey> = HashSet::new();
    let mut out = Vec::with_capacity(buf.len());

    for (f, e) in fields.iter().zip(emitted.iter()) {
        if f.field_num == 9 && workspaces_changed {
            let payload = e.payload(f.payload);
            if let Some(uri) = extract_workspace_folder_uri(payload)? {
                if let Some(key) = dedup_uri_key(&uri) {
                    if !seen_ws.insert(key) {
                        continue;
                    }
                }
            }
        }
        e.write_to(&mut out);
    }
    Ok(Some(out))
}

fn rebase_summaries_map_entry(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut out = Vec::with_capacity(buf.len());
    let mut changed = false;
    for f in &fields {
        if f.field_num == 2 {
            if f.wire_type != WIRE_LEN {
                return Err(());
            }
            if let Some(rb) = rebase_cascade_summary(f.payload, old, new)? {
                write_len_field(&mut out, 2, &rb);
                changed = true;
                continue;
            }
        }
        out.extend_from_slice(f.raw);
    }
    Ok(changed.then_some(out))
}

/// Rebase `jetbox_summaries_pb.SummariesState` (`summaries` map = field 1).
pub(super) fn rebase_summaries_state(buf: &[u8], old: &Path, new: &Path) -> Result<Option<Vec<u8>>, ()> {
    let fields = parse_fields(buf)?;
    let mut out = Vec::with_capacity(buf.len());
    let mut changed = false;
    for f in &fields {
        if f.field_num == 1 {
            if f.wire_type != WIRE_LEN {
                return Err(());
            }
            if let Some(rb) = rebase_summaries_map_entry(f.payload, old, new)? {
                write_len_field(&mut out, 1, &rb);
                changed = true;
                continue;
            }
        }
        out.extend_from_slice(f.raw);
    }
    Ok(changed.then_some(out))
}

#[cfg(test)]
pub(super) mod test_util {
    use super::*;

    pub fn encode_string_field(field_num: u32, s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        write_len_field(&mut out, field_num, s.as_bytes());
        out
    }

    pub fn encode_bytes_field(field_num: u32, b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_len_field(&mut out, field_num, b);
        out
    }

    pub fn encode_varint_field(field_num: u32, v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        write_varint(&mut out, ((field_num as u64) << 3) | (WIRE_VARINT as u64));
        write_varint(&mut out, v);
        out
    }

    pub fn encode_workspace_meta(folder_uri: &str, git_root_uri: Option<&str>, branch: Option<&str>) -> Vec<u8> {
        let mut out = encode_string_field(1, folder_uri);
        if let Some(g) = git_root_uri {
            out.extend_from_slice(&encode_string_field(2, g));
        }
        if let Some(b) = branch {
            out.extend_from_slice(&encode_string_field(4, b));
        }
        out
    }

    pub fn decode_workspace_uris(traj_meta: &[u8]) -> (Vec<(Option<String>, Option<String>, Option<String>)>, Vec<String>) {
        let mut workspaces = Vec::new();
        let mut flat = Vec::new();
        for f in parse_fields(traj_meta).unwrap() {
            match f.field_num {
                1 => {
                    let (mut folder, mut git_root, mut branch) = (None, None, None);
                    for wf in parse_fields(f.payload).unwrap() {
                        match wf.field_num {
                            1 => folder = Some(std::str::from_utf8(wf.payload).unwrap().to_string()),
                            2 => git_root = Some(std::str::from_utf8(wf.payload).unwrap().to_string()),
                            4 => branch = Some(std::str::from_utf8(wf.payload).unwrap().to_string()),
                            _ => {}
                        }
                    }
                    workspaces.push((folder, git_root, branch));
                }
                7 => flat.push(std::str::from_utf8(f.payload).unwrap().to_string()),
                _ => {}
            }
        }
        (workspaces, flat)
    }

    pub fn decode_summary_workspaces(summary: &[u8]) -> (Vec<String>, Option<Vec<u8>>) {
        let mut ws = Vec::new();
        let mut meta = None;
        for f in parse_fields(summary).unwrap() {
            match f.field_num {
                9 => {
                    if let Some(u) = extract_workspace_folder_uri(f.payload).unwrap() {
                        ws.push(u);
                    }
                }
                17 => meta = Some(f.payload.to_vec()),
                _ => {}
            }
        }
        (ws, meta)
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[cfg(unix)]
    #[test]
    fn trajectory_metadata_rebases_primary_workspace_dedups_and_keeps_unknown_fields() {
        let (old, new) = (Path::new("/u/IDE/local/homevid"), Path::new("/u/IDE/maiSoft/maiProtect"));
        let ws_old = encode_workspace_meta(
            "file:///u/IDE/local/homevid",
            Some("file:///u/IDE/local/homevid"),
            Some("main"),
        );
        // Simulate an already-broken conversation where `new` was appended at index 1.
        let ws_new_dup = encode_workspace_meta("file:///u/IDE/maiSoft/maiProtect", None, None);
        let ws_other = encode_workspace_meta("file:///u/other", None, Some("dev"));
        let subagent = encode_string_field(1, "research")
            .into_iter()
            .chain(encode_string_field(6, "file:///u/IDE/local/homevid/sub"))
            .collect::<Vec<_>>();
        let unknown_varint = encode_varint_field(99, 123456);
        let unknown_bytes = encode_string_field(100, "untouched-future-field");

        let mut blob = Vec::new();
        blob.extend_from_slice(&encode_bytes_field(1, &ws_old));
        blob.extend_from_slice(&encode_bytes_field(1, &ws_new_dup));
        blob.extend_from_slice(&encode_bytes_field(1, &ws_other));
        blob.extend_from_slice(&encode_string_field(7, "file:///u/IDE/local/homevid"));
        blob.extend_from_slice(&encode_string_field(7, "file:///u/IDE/maiSoft/maiProtect"));
        blob.extend_from_slice(&encode_string_field(7, "file:///u/other"));
        blob.extend_from_slice(&encode_bytes_field(8, &subagent));
        blob.extend_from_slice(&unknown_varint);
        blob.extend_from_slice(&unknown_bytes);

        let updated = rebase_trajectory_metadata(&blob, old, new).unwrap().expect("should rebase");
        let (workspaces, flat) = decode_workspace_uris(&updated);
        assert_eq!(
            workspaces,
            vec![
                (
                    Some("file:///u/IDE/maiSoft/maiProtect".into()),
                    Some("file:///u/IDE/maiSoft/maiProtect".into()),
                    Some("main".into()),
                ),
                (Some("file:///u/other".into()), None, Some("dev".into())),
            ]
        );
        assert_eq!(
            flat,
            vec!["file:///u/IDE/maiSoft/maiProtect", "file:///u/other"]
        );

        // Verify subagent_spec.workspace_uri and unknown fields survived intact.
        let fields = parse_fields(&updated).unwrap();
        let sub_payload = fields.iter().find(|f| f.field_num == 8).unwrap().payload;
        let sub_fields = parse_fields(sub_payload).unwrap();
        assert_eq!(sub_fields.iter().find(|f| f.field_num == 1).unwrap().payload, b"research");
        assert_eq!(
            sub_fields.iter().find(|f| f.field_num == 6).unwrap().payload,
            b"file:///u/IDE/maiSoft/maiProtect/sub"
        );
        assert_eq!(fields.iter().find(|f| f.field_num == 99).unwrap().raw, unknown_varint.as_slice());
        assert_eq!(fields.iter().find(|f| f.field_num == 100).unwrap().raw, unknown_bytes.as_slice());
    }

    #[cfg(unix)]
    #[test]
    fn unchanged_or_sibling_blobs_return_none_and_corrupt_blobs_fail_closed() {
        let (old, new) = (Path::new("/u/IDE/aiTerm"), Path::new("/u/IDE/maiterm"));
        let sib = encode_bytes_field(
            1,
            &encode_workspace_meta("file:///u/IDE/aiTerm-backup", Some("file:///u/IDE/aiTerm-backup"), None),
        );
        assert_eq!(rebase_trajectory_metadata(&sib, old, new), Ok(None));
        assert_eq!(rebase_trajectory_metadata(b"", old, new), Ok(None));

        // Truncated length-delimited field -> Err(())
        assert_eq!(rebase_trajectory_metadata(b"\x0a\x10short", old, new), Err(()));
        // Wrong wire type on field 1 (varint instead of len-delimited) -> Err(())
        assert_eq!(rebase_trajectory_metadata(&encode_varint_field(1, 42), old, new), Err(()));
        // Deprecated proto2 group wire type (3) -> Err(())
        assert_eq!(rebase_trajectory_metadata(&[0x0b], old, new), Err(()));
    }

    #[cfg(unix)]
    #[test]
    fn cascade_summary_and_summaries_state_rebase_nested_fields() {
        let (old, new) = (Path::new("/u/IDE/aiTerm"), Path::new("/u/IDE/maiterm"));
        let ws = encode_workspace_meta("file:///u/IDE/aiTerm", Some("file:///u/IDE/aiTerm"), None);
        let traj = encode_bytes_field(1, &ws);
        let mut summary = encode_string_field(1, "Fix bug");
        summary.extend_from_slice(&encode_varint_field(2, 12));
        summary.extend_from_slice(&encode_bytes_field(9, &ws));
        summary.extend_from_slice(&encode_bytes_field(17, &traj));

        let mut map_entry = encode_string_field(1, "conv-1");
        map_entry.extend_from_slice(&encode_bytes_field(2, &summary));
        let state = encode_bytes_field(1, &map_entry);

        let updated_state = rebase_summaries_state(&state, old, new).unwrap().expect("state updated");
        let entry_payload = parse_fields(&updated_state).unwrap()[0].payload;
        let summary_payload = parse_fields(entry_payload).unwrap().into_iter().find(|f| f.field_num == 2).unwrap().payload;
        let (ws_uris, nested_meta) = decode_summary_workspaces(summary_payload);
        assert_eq!(ws_uris, vec!["file:///u/IDE/maiterm"]);
        let (meta_ws, _) = decode_workspace_uris(&nested_meta.unwrap());
        assert_eq!(meta_ws[0].0.as_deref(), Some("file:///u/IDE/maiterm"));
        assert_eq!(meta_ws[0].1.as_deref(), Some("file:///u/IDE/maiterm"));
    }

    #[cfg(unix)]
    #[test]
    fn dedup_preserves_distinct_remote_uri_case_and_normalizes_equivalent_file_uris() {
        let (old, new) = (Path::new("/u/IDE/old"), Path::new("/u/IDE/Café"));
        let mut blob = Vec::new();
        blob.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("file:///u/IDE/old", None, None)));
        // Equivalent file:// URI with localhost host & lowercase percent-encoding -> must dedup!
        blob.extend_from_slice(&encode_bytes_field(
            1,
            &encode_workspace_meta("file://localhost/u/IDE/Caf%c3%a9/", None, None),
        ));
        // Distinct remote/cloud & remote file://host URIs differing only in case -> BOTH kept!
        blob.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("https://cloud.example/Repo", None, None)));
        blob.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("https://cloud.example/repo", None, None)));
        blob.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("file://linux-nas/share/App", None, None)));
        blob.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("file://linux-nas/share/app", None, None)));
        blob.extend_from_slice(&encode_string_field(7, "file:///u/IDE/old"));
        blob.extend_from_slice(&encode_string_field(7, "file://localhost/u/IDE/Caf%c3%a9"));
        blob.extend_from_slice(&encode_string_field(7, "vscode-remote://ssh-remote+box/srv/App"));
        blob.extend_from_slice(&encode_string_field(7, "vscode-remote://ssh-remote+box/srv/app"));

        let updated = rebase_trajectory_metadata(&blob, old, new).unwrap().expect("should rebase");
        let (workspaces, flat) = decode_workspace_uris(&updated);
        let ws_folders: Vec<&str> = workspaces.iter().filter_map(|w| w.0.as_deref()).collect();
        assert_eq!(
            ws_folders,
            vec![
                "file:///u/IDE/Caf%C3%A9",
                "https://cloud.example/Repo",
                "https://cloud.example/repo",
                "file://linux-nas/share/App",
                "file://linux-nas/share/app",
            ]
        );
        assert_eq!(
            flat,
            vec![
                "file:///u/IDE/Caf%C3%A9",
                "vscode-remote://ssh-remote+box/srv/App",
                "vscode-remote://ssh-remote+box/srv/app",
            ]
        );
        // On case-insensitive volumes (e.g. default macOS APFS), Unicode case variants also dedup
        // because folding happens in decoded path space before percent-encoding.
        if case_insensitive(new) {
            let mut uni = Vec::new();
            uni.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("file:///u/IDE/old", None, None)));
            uni.extend_from_slice(&encode_bytes_field(1, &encode_workspace_meta("file:///u/IDE/CAF%C3%89", None, None)));
            let out = rebase_trajectory_metadata(&uni, old, new).unwrap().expect("should rebase");
            let (ws, _) = decode_workspace_uris(&out);
            assert_eq!(ws.len(), 1);
            assert_eq!(ws[0].0.as_deref(), Some("file:///u/IDE/Caf%C3%A9"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn singular_fields_follow_proto3_last_value_wins() {
        let (old, new) = (Path::new("/u/old"), Path::new("/u/new"));
        // Shadowed field 1 ("/u/old") followed by effective field 1 ("/u/other") -> untouched!
        let mut shadowed = encode_string_field(1, "file:///u/old");
        shadowed.extend_from_slice(&encode_string_field(1, "file:///u/other"));
        assert_eq!(rebase_workspace_meta(&shadowed, old, new), Ok(None));

        // Effective last field 1 matches "/u/old" -> rebased cleanly with shadowed earlier value dropped.
        let mut effective = encode_string_field(1, "file:///u/earlier");
        effective.extend_from_slice(&encode_string_field(1, "file:///u/old"));
        let updated = rebase_workspace_meta(&effective, old, new).unwrap().expect("should rebase");
        let fields = parse_fields(&updated).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].payload, b"file:///u/new");
    }
}
