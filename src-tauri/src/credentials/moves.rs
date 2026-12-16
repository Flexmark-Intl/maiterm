//! Only explicit Move actions in Preferences or the SSH restore prompt request a login item.
//! Rebuild the eligible list from Rust state on every request. The webview
//! cannot name arbitrary services, supply a destination or receive any value.
use super::{app_data_slug, migration, Record};
use crate::{accounts, mcp_proxy, state::AppState};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Setup,
    Http,
    Client,
    Stdio,
}

#[derive(Serialize)]
pub(crate) struct Candidate {
    kind: Kind,
    id: String,
    label: String,
    #[serde(skip)]
    binding: String,
}

impl Candidate {
    fn address(&self) -> Result<(String, String), String> {
        match self.kind {
            Kind::Setup => Record::ManagedSetup(&self.id),
            Kind::Http => Record::McpHttp(&self.id),
            Kind::Client => Record::McpClientSecret(&self.id),
            Kind::Stdio => Record::McpStdioKey(&self.id),
        }
        .address(app_data_slug())
        .map_err(|e| e.to_string())
    }
}

fn configured(state: &AppState, accounts: bool) -> Vec<Candidate> {
    if app_data_slug() != "com.aiterm.app" {
        return Vec::new();
    }
    if accounts {
        return state
            .app_data
            .read()
            .preferences
            .managed_accounts
            .iter()
            .map(|a| Candidate {
                kind: Kind::Setup,
                id: a.id.clone(),
                label: a.label.clone(),
                binding: String::new(),
            })
            .collect();
    }
    let mut result = Vec::new();
    for s in mcp_proxy::all() {
        let mut add = |kind| {
            result.push(Candidate {
                kind,
                id: s.id.clone(),
                label: s.id.clone(),
                binding: mcp_proxy::secrets::binding(&s),
            })
        };
        if s.is_stdio() {
            if s.stdio.as_ref().is_some_and(|spec| spec.env_key.is_some()) {
                add(Kind::Stdio);
            }
        } else if s.auth == mcp_proxy::AUTH_OAUTH {
            add(Kind::Client);
            add(Kind::Http);
        } else if s.auth == mcp_proxy::AUTH_TOKEN {
            add(Kind::Http);
        }
    }
    result
}

#[tauri::command]
pub(crate) async fn list_keychain_moves(
    state: tauri::State<'_, Arc<AppState>>,
    accounts: bool,
    restore_ssh: Option<Vec<String>>,
) -> Result<Vec<Candidate>, String> {
    let mut candidates = configured(&state, accounts);
    if let Some(commands) = restore_ssh {
        let id = accounts::restore_token_id(&state.app_data.read().preferences, &commands);
        candidates.retain(|c| c.kind == Kind::Setup && Some(&c.id) == id.as_ref());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut result = Vec::new();
        for item in candidates {
            let (service, user) = item.address()?;
            if migration::pending(&service, &user).map_err(|e| e.to_string())? {
                result.push(item);
            }
        }
        Ok(result)
    })
    .await
    .map_err(|_| "Keychain inspection failed".to_owned())?
}

#[tauri::command]
pub(crate) async fn move_keychain_item(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    kind: Kind,
    id: String,
) -> Result<(), String> {
    let item = configured(&state, kind == Kind::Setup)
        .into_iter()
        .find(|item| item.kind == kind && item.id == id)
        .ok_or_else(|| "This item is no longer configured".to_owned())?;
    let (service, user) = item.address()?;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = (kind != Kind::Setup).then(|| mcp_proxy::credential_lock(&id));
        let _guard = lock.as_ref().map(|l| l.lock());
        if kind != Kind::Setup
            && !mcp_proxy::get(&id).is_some_and(|s| mcp_proxy::secrets::binding(&s) == item.binding)
        {
            return Err("The server changed. Check the list again".into());
        }
        let prefix = match kind {
            Kind::Http | Kind::Client => item.binding.as_str(),
            _ => "",
        };
        migration::transfer(&service, &user, prefix).map_err(|e| e.to_string())?;
        if kind == Kind::Setup {
            accounts::vault::after_keychain_move(&id);
            // Other windows may be waiting on the same setup token.
            use tauri::Emitter;
            let _ = app.emit("setup-token-moved", &id);
        } else if kind == Kind::Client {
            mcp_proxy::after_client_secret_move(&id);
        } else {
            mcp_proxy::after_keychain_move(&id);
        }
        Ok(())
    })
    .await
    .map_err(|_| "Keychain move failed".to_owned())?
}
