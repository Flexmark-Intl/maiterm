//! MCP record formats and validation (docs/mcp-proxy.md §5). The shared credential
//! store owns native addressing and errors. No runtime-owned items are involved.

use super::ProxyServer;
use crate::credentials::{Record, Secret, VaultError};
use serde::{Deserialize, Serialize};

/// A server's credentials. `Debug` is hand-written so a value can't reach a log by accident.
#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Cred {
    /// What goes in `Authorization: Bearer`.
    pub access_token: String,
    /// OAuth only. Rotates on every use (§5), so the new one is stored before the new access
    /// token is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// OAuth only: when the access token expires, in ms since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// OAuth only: the scope the sign-in was granted, as the token response gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// OAuth only: when the access token was issued, in ms since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obtained_at: Option<u64>,
    /// OAuth only: the client the tokens were issued to. A refresh token is bound to it, so it
    /// travels with the tokens rather than being read from the server's config, which a later,
    /// unfinished sign-in may have re-registered under another id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// OAuth only: that client's secret, when the server issued one at registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl std::fmt::Debug for Cred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cred")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "<redacted>"))
            .field("expires_at", &self.expires_at)
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

// An old build may remove a server and reuse its name without seeing the
// protected item. Include the destination and generation inside that item.
// Registration metadata, scopes and sign-in dates change during normal use.
pub(crate) fn binding(server: &ProxyServer) -> String {
    use sha2::{Digest, Sha256};
    let field = |key: &str| server.oauth.as_ref().and_then(|p| p.get(key)).and_then(|v| v.as_str());
    let identity = (&server.id, server.added_at, &server.url, &server.auth,
        field("issuer"), field("token_endpoint"), field("resource"), field("manual_client_id"));
    let bytes = serde_json::to_vec(&identity).expect("strings and integers");
    format!("mcp-v1:{:x}\n", Sha256::digest(bytes))
}

pub(super) fn protected() -> bool {
    cfg!(test) || (cfg!(target_os = "macos") && crate::state::persistence::app_data_slug() == "com.aiterm.app")
}

fn store_document(item: Record<'_>, prefix: &str, cred: &Cred) -> Result<(), VaultError> {
    if cred.access_token.trim().is_empty() {
        return Err(VaultError::Failed { op: "store", detail: "an empty token".into() });
    }
    let doc = serde_json::to_string(cred).map_err(|_| VaultError::Failed { op: "store", detail: "could not encode".into() })?;
    item.store(&Secret::new(format!("{prefix}{doc}")))
}

fn read_document(item: Record<'_>, prefix: &str) -> Result<Option<Cred>, VaultError> {
    let Some(doc) = item.read()? else { return Ok(None) };
    // A different generation (or an unbound protected item) needs a fresh sign-in.
    let Some(raw) = doc.expose().strip_prefix(prefix) else { return Ok(None) };
    serde_json::from_str(raw).map(Some)
        .map_err(|_| VaultError::Failed { op: "read", detail: "the stored credential is unreadable".into() })
}

fn prefix(server: &ProxyServer) -> String {
    if protected() { binding(server) } else { String::new() }
}

pub fn store(server: &ProxyServer, cred: &Cred) -> Result<(), VaultError> {
    store_document(Record::McpHttp(&server.id), &prefix(server), cred)
}

pub fn read(server: &ProxyServer) -> Result<Option<Cred>, VaultError> {
    read_document(Record::McpHttp(&server.id), &prefix(server))
}

/// A manual OAuth client secret uses the access_token field. Registered
/// clients keep their secret with their grant.
pub fn store_client_secret(server: &ProxyServer, secret: &str) -> Result<(), VaultError> {
    store_document(Record::McpClientSecret(&server.id), &prefix(server), &Cred {
        access_token: secret.to_owned(), ..Default::default()
    })
}

pub fn read_client_secret(server: &ProxyServer) -> Result<Option<String>, VaultError> {
    Ok(read_document(Record::McpClientSecret(&server.id), &prefix(server))?.map(|c| c.access_token))
}

/// Attempt every deletion even when the first item is inaccessible. This only
/// removes local copies and never revokes a credential at the provider.
pub fn delete_all(server_id: &str) -> Result<(), VaultError> {
    Record::McpHttp(server_id).delete()
        .and(Record::McpClientSecret(server_id).delete())
        .and(delete_env_key(server_id))
}

/// The shortest key a stdio server takes. Every API key a catalogue route uses is longer, and a
/// short one would make `stdio::scrub` take that text out of everything the child sends ("ul"
/// out of every "result"), and turn up by chance in a command line.
pub const MIN_KEY_LEN: usize = 16;

/// Store (or replace) the key a stdio server's child gets in its environment. Trimmed by
/// `Secret::new`, so what is checked is what is stored.
pub fn store_env_key(server_id: &str, key: &Secret) -> Result<(), VaultError> {
    if key.expose().chars().count() < MIN_KEY_LEN {
        return Err(VaultError::Failed { op: "store", detail: "that doesn't look like a whole key".into() });
    }
    if key.expose().chars().any(|c| c.is_control()) {
        return Err(VaultError::Failed { op: "store", detail: "a key with a line break or control character in it".into() });
    }
    Record::McpStdioKey(server_id).store(key)
}

pub fn read_env_key(server_id: &str) -> Result<Option<Secret>, VaultError> {
    Record::McpStdioKey(server_id).read()
}

pub fn delete_env_key(server_id: &str) -> Result<(), VaultError> {
    Record::McpStdioKey(server_id).delete()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_mcp_formats_round_trip_beside_a_managed_account() {
        use crate::accounts::vault;
        let id = uuid::Uuid::new_v4().to_string();
        let setup = Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        vault::store(&id, &setup).unwrap();
        let doc = r#"{"access_token":"access","refresh_token":"refresh","client_id":"id","client_secret":"registered"}"#;
        Record::McpHttp(&id).store(&Secret::new(doc)).unwrap();
        store_document(Record::McpClientSecret(&id), "", &Cred { access_token: "manual".into(), ..Default::default() }).unwrap();
        store_env_key(&id, &Secret::new("stdio-0123456789")).unwrap();
        let grant = read_document(Record::McpHttp(&id), "").unwrap().unwrap();
        assert_eq!(grant.client_secret.as_deref(), Some("registered"));
        store_document(Record::McpHttp(&id), "", &grant).unwrap();
        assert_eq!(Record::McpHttp(&id).read().unwrap().unwrap().expose(), doc);
        assert_eq!(Record::McpClientSecret(&id).read().unwrap().unwrap().expose(), r#"{"access_token":"manual"}"#);
        assert_eq!(Record::McpStdioKey(&id).read().unwrap().unwrap().expose(), "stdio-0123456789");
        assert!(read_document(Record::McpHttp(&format!("{id}#client")), "").is_err());
        delete_all(&id).unwrap();
        delete_all(&id).unwrap();
        assert!(read_document(Record::McpHttp(&id), "").unwrap().is_none());
        assert!(read_document(Record::McpClientSecret(&id), "").unwrap().is_none());
        assert!(read_env_key(&id).unwrap().is_none());
        assert_eq!(vault::read(&id).unwrap().unwrap().expose(), setup.expose());
        vault::delete(&id).unwrap();
    }

    #[test]
    fn a_bad_document_stays_redacted_and_one_failed_delete_does_not_skip_others() {
        let id = uuid::Uuid::new_v4().to_string();
        let http = Record::McpHttp(&id);
        http.store(&Secret::new(r#"{"expires_at":"CANARY"}"#)).unwrap();
        let err = read_document(http, "").unwrap_err();
        assert!(matches!(err, VaultError::Failed { op: "read", .. }));
        assert!(!format!("{err:?} {err}").contains("CANARY"));
        store_document(Record::McpClientSecret(&id), "", &Cred { access_token: "manual".into(), ..Default::default() }).unwrap();
        store_env_key(&id, &Secret::new("stdio-0123456789")).unwrap();
        http.fail_next(keyring::Error::NoDefaultStore);
        assert!(matches!(delete_all(&id), Err(VaultError::Unavailable(_))));
        assert!(http.read().unwrap().is_some());
        assert!(read_document(Record::McpClientSecret(&id), "").unwrap().is_none());
        assert!(read_env_key(&id).unwrap().is_none());
        delete_all(&id).unwrap();
    }

    #[test]
    fn a_key_is_kept_apart_from_the_servers_own_item_and_refuses_line_breaks() {
        assert!(store_env_key("k-test", &Secret::new("")).is_err());
        let e = store_env_key("k-test", &Secret::new("VALUE-short")).unwrap_err();
        assert!(e.to_string().contains("whole key") && !e.to_string().contains("VALUE-"), "{e}");
        assert!(read_env_key("k-test").unwrap().is_none(), "a short key is not stored");
        let e = store_env_key("k-test", &Secret::new("VALUE-1\nVALUE-2")).unwrap_err();
        assert!(!e.to_string().contains("VALUE-"), "{e}");
        store_env_key("k-test", &Secret::new("  VALUE-K-0123456789 \n")).unwrap();
        assert_eq!(read_env_key("k-test").unwrap().unwrap().expose(), "VALUE-K-0123456789");
        delete_env_key("k-test").unwrap();
        assert!(read_env_key("k-test").unwrap().is_none());
        delete_env_key("k-test").unwrap();
    }

    #[test]
    fn a_cred_never_prints_its_tokens() {
        let c = Cred {
            access_token: "VALUE-A".into(),
            refresh_token: Some("VALUE-R".into()),
            expires_at: Some(1),
            client_secret: Some("VALUE-C".into()),
            ..Default::default()
        };
        let shown = format!("{c:?}");
        assert!(!shown.contains("VALUE-"), "{shown}");
    }
}
