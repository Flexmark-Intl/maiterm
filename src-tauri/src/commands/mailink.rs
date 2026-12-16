//! Frontend-facing commands for the maiLink mobile companion (docs/mailink-protocol.md).

use std::sync::Arc;

use serde_json::{json, Value};
use tauri::State;

use crate::state::{save_state, AppState};

/// Mint a one-time pairing code and return the QR payload the Preferences UI displays for a
/// phone to scan: `{ v, host, port, fp, code, name }`. Errors if the bridge isn't enabled/up.
#[tauri::command]
pub fn mailink_create_pairing(
    state: State<'_, Arc<AppState>>,
) -> Result<serde_json::Value, String> {
    crate::mailink::create_pairing(&state)
}

/// Persist the maiLink bridge enable flag AND start/stop the live LAN listener immediately, so
/// the toggle takes effect without an app restart. On enable, the listener starts and publishes
/// its (fingerprint, port) so pairing works right away; on disable, it is graceful-shutdown.
#[tauri::command]
pub fn mailink_set_enabled(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<(), String> {
    let data_clone = {
        let mut app_data = state.app_data.write();
        app_data.preferences.mailink_enabled = enabled;
        app_data.clone()
    };
    save_state(&data_clone)?;
    if enabled {
        crate::mailink::start(&state, app)?;
    } else {
        crate::mailink::shutdown(&state);
    }
    Ok(())
}

/// List paired maiLink devices for the Preferences "Paired devices" list. A sanitized view:
/// the device's bearer-token hash and relay capability are backend-only and never returned.
/// Each entry: `{ id, name, push_platform, push_env, has_push, device_model, os_version,
/// created_at, last_seen_at }`,
/// where `has_push` means the device registered both a push token and a relay capability (so
/// the doorbell can ring it).
#[tauri::command]
pub fn mailink_list_devices(state: State<'_, Arc<AppState>>) -> Vec<Value> {
    state
        .app_data
        .read()
        .preferences
        .mailink_devices
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "name": d.name,
                "push_platform": d.push_platform,
                "push_env": d.push_env,
                "has_push": d.push_token.is_some() && d.push_cap.is_some(),
                "device_model": d.device_model,
                "os_version": d.os_version,
                "created_at": d.created_at,
                "last_seen_at": d.last_seen_at,
            })
        })
        .collect()
}

/// Unpair a device: drop its record so its bearer token is no longer accepted on the LAN
/// bridge and the doorbell stops ringing it. Idempotent — removing an unknown id is a no-op
/// success. An already-open WebSocket stays live until it next makes an authed request; new
/// connections are rejected immediately.
#[tauri::command]
pub fn mailink_remove_device(
    state: State<'_, Arc<AppState>>,
    device_id: String,
) -> Result<(), String> {
    let data_clone = {
        let mut app_data = state.app_data.write();
        let before = app_data.preferences.mailink_devices.len();
        app_data
            .preferences
            .mailink_devices
            .retain(|d| d.id != device_id);
        if app_data.preferences.mailink_devices.len() == before {
            return Ok(()); // unknown id — nothing to persist
        }
        app_data.clone()
    };
    save_state(&data_clone)?;
    log::info!("[maiLink] removed device {device_id}");
    Ok(())
}

/// Rename a paired device. A changed name is the human's from then on: the phone's own `device_name`
/// on a later `/push-register` no longer replaces it (re-pairing makes a new record, which
/// starts with the phone's name again). Trimmed and cut like a phone's name; blank is refused.
#[tauri::command]
pub fn mailink_rename_device(
    state: State<'_, Arc<AppState>>,
    device_id: String,
    name: String,
) -> Result<(), String> {
    let name = crate::mailink::clean_device_text(Some(name), crate::mailink::DEVICE_NAME_MAX)
        .ok_or("A device needs a name.")?;
    let data_clone = {
        let mut app_data = state.app_data.write();
        let device = app_data
            .preferences
            .mailink_devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .ok_or("That device is no longer paired.")?;
        // Preferences already filters untouched drafts against the name it showed.
        // A push may have supplied the chosen name meanwhile. Still claim it.
        if device.name == name && device.name_set_on_desktop {
            return Ok(());
        }
        device.name = name;
        device.name_set_on_desktop = true;
        app_data.clone()
    };
    save_state(&data_clone)?;
    log::info!("[maiLink] renamed device {device_id}");
    Ok(())
}

/// The type, size and availability of the files behind a decision card's options, by asset id
/// (`mailink/decision_serve.rs`): the card compares them only when every one is the same kind.
/// Ids that aren't decision files on a question this window shows are left out, as the
/// `decision://` scheme refuses them. Async: it reads the asset manifest from disk.
#[tauri::command]
pub async fn mailink_decision_files(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    asset_ids: Vec<String>,
) -> Result<Vec<crate::mailink::decision_serve::DecisionFileInfo>, String> {
    let state = state.inner().clone();
    let label = window.label().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        use crate::mailink::decision_serve::{file_infos, window_shows_asset};
        file_infos(&asset_ids, |id| window_shows_asset(&state.app_data.read(), &label, id))
    })
    .await
    .map_err(|e| e.to_string())
}

/// v0.32 (docs/mailink-protocol.md §13.6): this window's auto-continue reasons (tab id → the
/// panel's sentence), served as `Chat.queueNote`. The whole map each time: it replaces the
/// window's last one (`mailink/queue.rs`). The reason lives only in the webview's
/// `autoContinueStore`, so the frontend publishes and Rust serves — §13.1.
#[tauri::command]
pub fn publish_queue_notes(window: tauri::Window, notes: std::collections::HashMap<String, String>) -> Result<(), String> {
    crate::mailink::queue::publish(window.label(), notes);
    Ok(())
}

/// v0.32: the auto-continue engine switched a tab's queue off (finished, stopped at the line, or
/// could not go on). Rings the phone's doorbell `kind: "queue"` when no phone is connected;
/// a muted tab or workspace rings nothing (`ring_devices`).
#[tauri::command]
pub fn mailink_ring_queue_stopped(state: State<'_, Arc<AppState>>, tab_id: String) -> Result<(), String> {
    crate::mailink::queue::ring_stopped(&state, &tab_id);
    Ok(())
}
