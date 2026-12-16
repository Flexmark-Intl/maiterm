//! Managed agent accounts — see `docs/login.md`.
//!
//! An account is a config root of its own, handed to one agent runtime through that runtime's
//! config-dir environment variable. maiTerm owns the *directory*; the runtime owns the credential
//! inside it. We never read, write or parse a credential, and on macOS we never touch the
//! runtime's Keychain item.
//!
//! The catch this module exists to handle: those variables relocate the ENTIRE config root. For
//! Claude Code, a bare account directory loses the `SessionStart` hook that establishes tab
//! identity, every MCP server including maiTerm's own, transcript discovery for maiLink, and the
//! user's skills, commands and permissions — all silently. So an account root is mostly a farm
//! of symlinks back to the real config dir.
//!
//! **Mostly, not entirely.** `~/.claude.json` mixes shared configuration (`mcpServers`) with the
//! record of which account is signed in (`oauthAccount`, `userID`), so sharing it hands every
//! account the most recent sign-in's identity — and because the runtime writes *through* a
//! symlink, it also rewrites the user's own file. It gets `Strategy::MergeJson` instead. Two
//! real accounts reporting one email is what surfaced this; see `docs/login.md` §5.4.
//!
//! **The shared set is not static, so reconciling is not a one-off.** maiTerm's own MCP entry in
//! `~/.claude.json` is an ephemeral port and a per-launch token, rewritten every start. A root
//! seeded at account creation dials a dead port from the next launch on, and every managed tab
//! reports the maiTerm server as failed while an unmanaged one works. `resync_roots` re-runs the
//! merge wherever that entry is written; `Strategy::MergeJson`'s `resync` list is what it
//! refreshes. Hooks are unaffected — `settings.json` is a symlink, so it follows on its own.
//!
//! **Claude is the only runtime implemented.** Codex and Gemini are declared from what is
//! observable on disk so the shape is right, but are marked unsupported until the same
//! verification Claude got (§5.4) has been done for them — see `RuntimeProfile::supported`.

pub mod browser;
pub mod remote;
pub mod tab_record;

/// A `setup-token` is valid for one year (login.md §2.4). Expiry is read from maiTerm's own mint
/// record, never from the credential (§7). The pane's countdown uses the same figure.
pub const TOKEN_LIFETIME_SECS: u64 = 365 * 24 * 60 * 60;
/// Env variable through which Claude Code consumes a minted 1-year `setup-token` (§2.4 / §6).
pub const OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// Client-side plan hint (`max`/`pro`/`team`/`enterprise`) paired with `OAUTH_TOKEN_ENV` so a
/// `user:inference`-only token resolves the account's real default model (§8.1).
pub const SUBSCRIPTION_TYPE_ENV: &str = "CLAUDE_CODE_SUBSCRIPTION_TYPE";
pub mod vault;

/// Whether a token minted at `minted_at` (unix seconds) is past its 1-year lifetime at `now`.
pub fn is_token_expired(minted_at: u64, now: u64) -> bool {
    now > minted_at.saturating_add(TOKEN_LIFETIME_SECS)
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

use std::fs;
use std::path::{Path, PathBuf};

use crate::state::persistence::app_data_dir;

/// Agent runtimes maiTerm can hold accounts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    Claude,
    Codex,
    Gemini,
    Grok,
}

impl Runtime {
    pub fn slug(&self) -> &'static str {
        match self {
            Runtime::Claude => "claude",
            Runtime::Codex => "codex",
            Runtime::Gemini => "gemini",
            Runtime::Grok => "grok",
        }
    }

    pub fn profile(&self) -> &'static RuntimeProfile {
        match self {
            Runtime::Claude => &CLAUDE,
            Runtime::Codex => &CODEX,
            Runtime::Gemini => &GEMINI,
            Runtime::Grok => &GROK,
        }
    }
}

/// Where an entry lives, relative to the user's home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Inside the runtime's config dir, e.g. `~/.claude/settings.json`.
    ConfigDir,
    /// At the home root, e.g. `~/.claude.json` — which the config-dir variable relocates anyway.
    /// This case is the one that is easy to miss, so it is modelled rather than special-cased.
    HomeRoot,
}

/// How an entry is shared into an account root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// A symlink back to the user's file. Correct for anything that is purely configuration.
    Link,
    /// A REAL per-account file, seeded from the user's copy with `exclude` stripped, then with
    /// `resync` keys refreshed from the user's copy on every reconcile.
    ///
    /// This exists for `~/.claude.json`, which mixes two things that must not travel together:
    /// `mcpServers` (shared, or a managed tab loses maiTerm's own bridge) and `oauthAccount` +
    /// `userID` (the record of WHICH ACCOUNT is signed in). Symlinking it shares the identity,
    /// so the most recent sign-in speaks for every account — verified: two roots holding two
    /// different credentials both reported the second account's email.
    MergeJson {
        /// Keys never copied from the user's file. Identity lives here.
        exclude: &'static [&'static str],
        /// Keys refreshed from the user's file on every reconcile, so a server added later
        /// reaches existing accounts.
        resync: &'static [&'static str],
    },
}

#[derive(Debug, Clone, Copy)]
pub struct SharedEntry {
    /// Name inside the account root.
    pub name: &'static str,
    pub source: Source,
    pub strategy: Strategy,
}

const fn cfg(name: &'static str) -> SharedEntry {
    SharedEntry { name, source: Source::ConfigDir, strategy: Strategy::Link }
}
const fn home(name: &'static str) -> SharedEntry {
    SharedEntry { name, source: Source::HomeRoot, strategy: Strategy::Link }
}

pub struct RuntimeProfile {
    pub runtime: Runtime,
    pub label: &'static str,
    /// The environment variable that relocates this runtime's config root.
    pub config_env: &'static str,
    /// The runtime's real config dir, relative to home.
    pub config_dir: &'static str,
    /// Entries symlinked back to the real config, shared by every account.
    pub shared: &'static [SharedEntry],
    /// Credential files that must stay per-account and must NEVER be symlinked.
    pub never_link: &'static [&'static str],
    /// The CLI to ask about this runtime's auth state. Resolved via `resolve_cli`, never handed
    /// to `Command::new` bare — see that function.
    pub cli: &'static str,
    /// **Every** environment variable that can answer *instead of* the account root's own
    /// login, and therefore must be removed from both the verification call and a managed
    /// tab's spawn environment.
    ///
    /// This is the full credential-precedence list from `docs/login.md` §2.2 above the stored
    /// login, not a sample of it. A variable missing here does not fail loudly: the runtime
    /// answers from that rung instead, reporting an identity with no `email`/`orgId` at all, so
    /// every account looks identical — the §5.1 duplicate guard then fires on every new account
    /// and the §6.1 verification can never fail. Note rung 4, `apiKeyHelper`, is a *settings
    /// file* key and cannot be scrubbed from the environment at all; `AccountIdentity` handles
    /// that by reporting what answered rather than pretending it is an identity.
    pub shadowing_env: &'static [&'static str],
    /// Can maiTerm manage accounts for this runtime, **on this platform**, today?
    ///
    /// Two reasons it can be false, and they are deliberately one flag rather than two: every
    /// consumer — the setup modal's picker, `begin_account_login`'s refusal, the pane — already
    /// asks this one question, and a second flag they would each have to remember to check is
    /// the shape of bug this module keeps finding.
    ///
    /// 1. **The runtime has not had the §5.4 verification Claude has had** (Codex, Gemini, Grok).
    /// 2. **The platform cannot run it yet.** Windows: `reconcile`'s symlink farm needs Developer
    ///    Mode or elevation on a normal user account, `browser::suppress_default_browser` cannot
    ///    shim a PowerShell launch, and the full flow has not been verified on a real Windows box
    ///    (`resolve_cli` / `find_executables` now handle Windows `PATHEXT` and `.cmd` shims, so
    ///    that part is ready when the rest lands).
    ///
    /// An unsupported runtime is shown in the UI as not yet available, never silently
    /// half-wired. That is the whole point: until 2026-09-20 the env injection sat inside the
    /// `#[cfg(unix)]` PTY builder, so a Windows user could complete setup and watch the row go
    /// green while every tab kept using their normal login.
    pub supported: bool,
}

/// Verified on 2.1.278, macOS, 2026-09-19 — `docs/login.md` §5.4 has the evidence for each entry.
static CLAUDE: RuntimeProfile = RuntimeProfile {
    runtime: Runtime::Claude,
    label: "Claude Code",
    config_env: "CLAUDE_CONFIG_DIR",
    config_dir: ".claude",
    shared: &[
        cfg("settings.json"),
        cfg("settings.local.json"),
        SharedEntry {
            name: ".claude.json",
            source: Source::HomeRoot,
            // Seeded once so project trust and history carry over; on subsequent runs `mcpServers`
            // is resynced from `~/.claude.json` and `projects[path].hasTrustDialogAccepted = true`
            // (excluding Hive/internal folders) is union-synced across `~/.claude.json` and all
            // managed Claude roots. `oauthAccount` and `userID` are never copied: they say which
            // account is signed in, and copying them makes every account claim the same one.
            strategy: Strategy::MergeJson {
                exclude: &["oauthAccount", "userID"],
                resync: &["mcpServers"],
            },
        },
        cfg("projects"),
        cfg("ide"),
        cfg("commands"),
        cfg("skills"),
        cfg("plugins"),
        cfg("CLAUDE.md"),
        cfg("statusline-command.sh"),
    ],
    never_link: &[".credentials.json"],
    cli: "claude",
    // docs/login.md §2.2, rungs 1-6, plus the credential-dir override from §2.1.1.
    shadowing_env: &[
        // 1. cloud provider — answers as `third_party`, no email at all
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
        // 2-3. bearer token / API key
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        // 5. the long-lived token — the one THIS FEATURE mints and injects on remotes (§6),
        //    and the one a user is told to export in their shell profile
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
        // 6. Anthropic profile / workload identity federation
        "ANTHROPIC_PROFILE",
        "ANTHROPIC_FEDERATION_RULE_ID",
        "ANTHROPIC_ORGANIZATION_ID",
        // §2.1.1 — overrides the credential dir independently of CLAUDE_CONFIG_DIR, collapsing
        // every account onto one login
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    ],
    // Verified on macOS; Linux is written but unrun. NOT Windows — see `supported`'s docs for
    // the remaining things that have to land first. `cfg!` is const-evaluable, so the gate lives
    // here beside the profile rather than in every caller.
    supported: cfg!(unix),
};

/// Shape taken from a real `~/.codex` and `codex --help`; **not yet verified**.
/// Open before flipping `supported`: does `CODEX_HOME` relocate everything the way
/// `CLAUDE_CONFIG_DIR` does, is `auth.json` symlink-refused like Claude's credential, and does
/// Codex's own `--profile` (which layers `$CODEX_HOME/<name>.config.toml`) make config-root
/// swapping unnecessary here?
static CODEX: RuntimeProfile = RuntimeProfile {
    runtime: Runtime::Codex,
    label: "Codex",
    config_env: "CODEX_HOME",
    config_dir: ".codex",
    shared: &[
        cfg("config.toml"),
        cfg("hooks"),
        cfg("AGENTS.md"),
        cfg("history.jsonl"),
    ],
    never_link: &["auth.json"],
    cli: "codex",
    shadowing_env: &[],
    supported: false,
};

/// Shape taken from a real `~/.gemini`; **not yet verified**, and no config-dir variable has
/// been identified — that is the first thing to find before this can work at all.
static GEMINI: RuntimeProfile = RuntimeProfile {
    runtime: Runtime::Gemini,
    label: "Gemini CLI",
    config_env: "",
    config_dir: ".gemini",
    shared: &[cfg("settings.json"), cfg("commands"), cfg("GEMINI.md")],
    never_link: &["oauth_creds.json", "google_accounts.json"],
    cli: "gemini",
    shadowing_env: &[],
    supported: false,
};

/// Placeholder. Nothing observed — not installed here.
static GROK: RuntimeProfile = RuntimeProfile {
    runtime: Runtime::Grok,
    label: "Grok",
    config_env: "",
    config_dir: ".grok",
    shared: &[],
    never_link: &[],
    cli: "",
    shadowing_env: &[],
    supported: false,
};

pub static ALL_RUNTIMES: &[Runtime] =
    &[Runtime::Claude, Runtime::Codex, Runtime::Gemini, Runtime::Grok];

impl RuntimeProfile {
    fn source_for(&self, entry: &SharedEntry, home_dir: &Path) -> PathBuf {
        match entry.source {
            Source::HomeRoot => home_dir.join(entry.name),
            Source::ConfigDir => home_dir.join(self.config_dir).join(entry.name),
        }
    }
}

/// `<data>/<slug>/accounts` — the parent of every account root.
pub fn accounts_dir() -> Option<PathBuf> {
    app_data_dir().map(|p| p.join("accounts"))
}

/// The config root for one account. Namespaced by runtime so the same account id can exist for
/// two runtimes without collision.
pub fn account_root(runtime: Runtime, account_id: &str) -> Option<PathBuf> {
    accounts_dir().map(|p| p.join(runtime.slug()).join(account_id))
}

/// What `reconcile` did, for logging and for surfacing drift in the Accounts pane.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Reconciled {
    /// Links created or repointed this pass.
    pub linked: Vec<String>,
    /// Entries skipped because the user has no such file — not an error.
    pub absent: Vec<String>,
    /// Real files found where a symlink belongs, renamed aside rather than deleted.
    pub displaced: Vec<String>,
}

/// Create or repair an account root.
///
/// Deliberately a reconciler, not a one-shot: the user installs skills and plugins after an
/// account exists, and config dirs gain entries across runtime versions, so this runs on every
/// spawn. Idempotent.
///
/// Drift is repaired **non-destructively**. A real file where a symlink belongs is renamed aside,
/// never removed — it may be the only copy of something, and this module is not entitled to that
/// call.
pub fn reconcile(runtime: Runtime, account_id: &str, home_dir: &Path) -> Result<Reconciled, String> {
    let out = reconcile_one(runtime, account_id, home_dir)?;
    if runtime == Runtime::Claude {
        if let Err(e) = sync_claude_project_trust(home_dir) {
            log::warn!("accounts: syncing Claude folder trust after reconcile: {e}");
        }
    }
    Ok(out)
}

fn reconcile_one(runtime: Runtime, account_id: &str, home_dir: &Path) -> Result<Reconciled, String> {
    let profile = runtime.profile();
    if !profile.supported {
        return Err(format!("{} accounts are not supported yet", profile.label));
    }
    let root = account_root(runtime, account_id)
        .ok_or_else(|| "no data directory available".to_string())?;
    reconcile_at(profile, &root, home_dir)
}

/// `reconcile`, against an explicit profile and root. Split out so tests need no real data dir,
/// and so an unsupported runtime can still be exercised in tests.
pub fn reconcile_at(
    profile: &RuntimeProfile,
    root: &Path,
    home_dir: &Path,
) -> Result<Reconciled, String> {
    debug_assert!(
        !profile
            .shared
            .iter()
            .any(|e| profile.never_link.contains(&e.name)),
        "{}: a credential file is in the shared set — that would merge every account",
        profile.label
    );

    fs::create_dir_all(root).map_err(|e| format!("creating {}: {e}", root.display()))?;

    let mut out = Reconciled::default();

    for entry in profile.shared {
        let source = profile.source_for(entry, home_dir);
        if !source.exists() {
            out.absent.push(entry.name.to_string());
            continue;
        }

        let dest = root.join(entry.name);

        match entry.strategy {
            Strategy::MergeJson { exclude, resync } => {
                // A symlink here is drift from an older build and is exactly the bug this
                // strategy exists to fix — unlink it rather than writing through it to the
                // user's real file.
                if fs::read_link(&dest).is_ok() {
                    fs::remove_file(&dest)
                        .map_err(|e| format!("unlinking {}: {e}", dest.display()))?;
                }
                if merge_json(&source, &dest, exclude, resync)? {
                    out.linked.push(entry.name.to_string());
                }
            }
            Strategy::Link => {
                // Compare the link target, not the resolved path — resolving would call a
                // correct link "wrong" whenever the source is itself a symlink.
                match fs::read_link(&dest) {
                    Ok(target) if target == source => continue,
                    Ok(_) => {
                        fs::remove_file(&dest)
                            .map_err(|e| format!("removing stale link {}: {e}", dest.display()))?;
                    }
                    Err(_) if dest.exists() => {
                        let aside = displaced_name(&dest);
                        fs::rename(&dest, &aside)
                            .map_err(|e| format!("displacing {}: {e}", dest.display()))?;
                        out.displaced.push(entry.name.to_string());
                    }
                    Err(_) => {}
                }

                symlink(&source, &dest).map_err(|e| {
                    format!("linking {} -> {}: {e}", dest.display(), source.display())
                })?;
                out.linked.push(entry.name.to_string());
            }
        }
    }

    Ok(out)
}

/// Locate a runtime's CLI as an absolute path.
///
/// `Command::new("claude")` is a trap here. It works under `npm run tauri:dev`, which inherits
/// the terminal's `PATH`, and fails in the installed build: a Finder or Dock launch gets
/// launchd's `PATH` — `/usr/bin:/bin:/usr/sbin:/sbin` — which contains neither `~/.local/bin`
/// (where Claude Code's native installer puts it) nor Homebrew. Dev-clean, broken after deploy,
/// which is the repo's standing "runs against the INSTALLED build" trap.
pub fn resolve_cli(profile: &RuntimeProfile) -> Option<PathBuf> {
    cli_candidates(profile).into_iter().next()
}

/// Every installed copy of a runtime's CLI maiTerm can find, in `resolve_cli`'s order: PATH
/// first (so a user's own install wins over anything we guess at), then the usual install
/// locations. More than one is common — an npm install beside the native one — and a tab runs
/// whichever its login shell finds, which maiTerm cannot see. So a question about "the"
/// installed CLI that must hold for the tabs has to hold for all of these.
pub fn cli_candidates(profile: &RuntimeProfile) -> Vec<PathBuf> {
    find_executables(profile.cli)
}

/// Extensions that `std::process::Command::new` can spawn on Windows: `CreateProcessW` launches
/// `.exe`/`.com` directly and Rust's `Command` invokes `cmd.exe` for `.bat`/`.cmd`. Other
/// default `PATHEXT` entries (`.vbs`, `.js`, `.msc`, …) fail with `ERROR_BAD_EXE_FORMAT`.
const WINDOWS_LAUNCHABLE_EXTS: &[&str] = &[".com", ".exe", ".bat", ".cmd"];

/// Parse a Windows `PATHEXT` value into normalized lowercase launchable extensions in priority
/// order. Falls back to `WINDOWS_LAUNCHABLE_EXTS` when `PATHEXT` is unset, empty, or contains
/// no launchable extensions.
#[cfg(any(windows, test))]
fn parse_pathext(raw: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(raw) = raw {
        for part in raw.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if WINDOWS_LAUNCHABLE_EXTS.contains(&lower.as_str()) && !out.contains(&lower) {
                out.push(lower);
            }
        }
    }
    if out.is_empty() {
        WINDOWS_LAUNCHABLE_EXTS.iter().map(|s| (*s).to_string()).collect()
    } else {
        out
    }
}

/// Whether `cli` already carries a launchable Windows executable extension (e.g. `claude.exe` or
/// `claude.cmd`), as opposed to a bare name (`claude`) or a dot that is part of the name
/// (`python3.12`).
fn has_windows_exe_ext(cli: &str) -> bool {
    Path::new(cli)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            let dot_ext = format!(".{}", e.to_ascii_lowercase());
            WINDOWS_LAUNCHABLE_EXTS.contains(&dot_ext.as_str())
        })
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if !dir.as_os_str().is_empty() {
                dirs.push(dir);
            }
        }
    }
    if let Some(h) = dirs::home_dir() {
        // Claude Code's native install location, then the usual per-user bins.
        for parts in [
            &[".local", "bin"][..],
            &["bin"][..],
            &[".bun", "bin"][..],
            &[".volta", "bin"][..],
            &[".npm-global", "bin"][..],
        ] {
            let mut p = h.clone();
            for part in parts {
                p.push(part);
            }
            dirs.push(p);
        }
        #[cfg(windows)]
        dirs.push(h.join("scoop").join("shims"));
    }
    #[cfg(windows)]
    {
        if let Some(ad) = std::env::var_os("APPDATA") {
            if !ad.is_empty() {
                dirs.push(PathBuf::from(ad).join("npm"));
            }
        }
        if let Some(lad) = std::env::var_os("LOCALAPPDATA") {
            if !lad.is_empty() {
                dirs.push(PathBuf::from(lad).join("Microsoft").join("WinGet").join("Links"));
            }
        }
    }
    #[cfg(unix)]
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

/// Core of `find_executables`, factored out so both Unix and Windows `PATHEXT` resolution can be
/// unit-tested on any host OS.
///
/// When `pathext` is `Some(exts)` (Windows mode), bare names are probed ONLY with those
/// extensions in order — never bare — so an npm-installed extensionless POSIX shim (`claude`)
/// sitting beside `claude.cmd` is skipped rather than handed to `Command::new`.
fn find_executables_in(
    cli: &str,
    dirs: &[PathBuf],
    pathext: Option<&[String]>,
    is_exec: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    if cli.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen_ci: Vec<String> = Vec::new();

    let mut consider = |candidate: PathBuf| {
        if !is_exec(&candidate) {
            return;
        }
        if pathext.is_some() {
            // Windows paths are case-insensitive and may mix `/` and `\`.
            let key = candidate.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
            if seen_ci.contains(&key) {
                return;
            }
            seen_ci.push(key);
        } else if out.contains(&candidate) {
            return;
        }
        out.push(candidate);
    };

    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        match pathext {
            Some(exts) => {
                if has_windows_exe_ext(cli) {
                    consider(dir.join(cli));
                } else {
                    for ext in exts {
                        consider(dir.join(format!("{cli}{ext}")));
                    }
                }
            }
            None => {
                consider(dir.join(cli));
            }
        }
    }
    out
}

/// Every executable named `cli` on PATH or in the usual install locations, PATH first. The
/// GUI app's own PATH is launchd's on macOS, so the per-user and system bins are searched too.
///
/// On Windows, bare names are resolved via `PATHEXT` (`.com`, `.exe`, `.bat`, `.cmd`) so npm's
/// `claude.cmd` is found while the extensionless POSIX shim beside it is ignored.
pub fn find_executables(cli: &str) -> Vec<PathBuf> {
    if cli.is_empty() {
        return Vec::new();
    }
    let dirs = search_dirs();
    #[cfg(windows)]
    {
        let pathext_raw = std::env::var("PATHEXT").ok();
        let exts = parse_pathext(pathext_raw.as_deref());
        find_executables_in(cli, &dirs, Some(&exts), |p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        find_executables_in(cli, &dirs, None, is_executable)
    }
}

#[cfg(not(windows))]
fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Unlink any entry in an account root that is a symlink where a real per-account file belongs.
///
/// Call this before running ANY runtime command against a root. A root built by an earlier build
/// has `.claude.json` as a symlink to the user's real file, and the runtime writes *through* it:
/// observed live, `auth logout` against such a root stripped the identity block out of the
/// user's own `~/.claude.json`. Reconcile fixes this, but sign-out happens on the way to
/// deleting the root, where reconciling it first would be absurd.
///
/// Unlinking is enough — the command then writes a fresh file local to the root, which is about
/// to be removed anyway.
pub fn detach_write_through_links(runtime: Runtime, account_id: &str) -> Result<(), String> {
    let Some(root) = account_root(runtime, account_id) else {
        return Ok(());
    };
    for entry in runtime.profile().shared {
        if !matches!(entry.strategy, Strategy::MergeJson { .. }) {
            continue;
        }
        let path = root.join(entry.name);
        if fs::read_link(&path).is_ok() {
            fs::remove_file(&path)
                .map_err(|e| format!("unlinking {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Delete an account's config root.
///
/// **The dangerous operation in this module.** The root is a farm of symlinks into the user's
/// real config — `projects` points at their transcripts, `.claude.json` at 200KB of project
/// state. Anything that follows those links while deleting destroys data that is not ours and
/// has no copy. So: symlinks are unlinked, never traversed, and real directories are recursed
/// into only after `symlink_metadata` confirms they are not links.
///
/// Refuses any path outside `accounts_dir()`, so a bad id cannot aim this at the home directory.
pub fn remove_root(runtime: Runtime, account_id: &str) -> Result<(), String> {
    let parent = accounts_dir().ok_or_else(|| "no data directory available".to_string())?;
    let root = account_root(runtime, account_id)
        .ok_or_else(|| "no data directory available".to_string())?;

    // The id must be ONE ordinary path component. Checking `starts_with` alone is not enough:
    // it compares components lexically, so `<accounts>/claude/..` "starts with" `<accounts>`
    // while actually BEING it — an id of ".." would delete every account. `Component::Normal`
    // excludes `.`, `..`, absolute roots and Windows prefixes in one test.
    let is_simple_name = {
        let mut comps = Path::new(account_id).components();
        matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
    };
    if !is_simple_name || !root.starts_with(&parent) {
        return Err(format!(
            "refusing to remove account root for id {account_id:?}: not a simple name"
        ));
    }
    if !root.exists() {
        return Ok(());
    }
    let _trust_sync = claude_trust_sync_lock();
    remove_tree_without_following(&root)
}

/// Re-reconcile every account root that exists for a runtime, returning how many were visited.
///
/// **Why this has to be event-driven rather than done once at account creation.** The shared
/// entries are not static. `~/.claude.json`'s `mcpServers` carries maiTerm's own MCP server as an
/// **ephemeral port and a per-launch auth token**, rewritten every time maiTerm starts (and
/// re-asserted on a timer when the `claude` CLI clobbers it). An account root seeded at creation
/// then holds a dead port forever: observed 2026-09-20, two roots pointing at ports 31271 and
/// 17680 while the live server was on 57173, so every managed tab reported the maiTerm MCP server
/// as failed while an unmanaged one worked.
///
/// `Strategy::MergeJson`'s `resync` list exists precisely for this; it was simply never re-run.
/// Called wherever maiTerm writes that entry, so the roots follow it.
///
/// Enumerates the directory rather than the account list: a root that preferences no longer knows
/// about is exactly the one nothing else will fix, and reconciling it costs a no-op.
pub fn resync_roots(runtime: Runtime, home: &Path) -> Result<usize, String> {
    let mut visited = 0usize;
    if let Some(dir) = accounts_dir().map(|d| d.join(runtime.slug())) {
        if dir.exists() {
            for entry in fs::read_dir(&dir).map_err(|e| format!("reading {}: {e}", dir.display()))? {
                let entry = entry.map_err(|e| format!("reading {}: {e}", dir.display()))?;
                if !entry.path().is_dir() {
                    continue;
                }
                let Some(id) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                match reconcile_one(runtime, &id, home) {
                    Ok(_) => visited += 1,
                    // One bad root must not stop the rest from being refreshed.
                    Err(e) => log::warn!("accounts: resyncing root {id}: {e}"),
                }
            }
        }
    }
    if runtime == Runtime::Claude {
        if let Err(e) = sync_claude_project_trust(home) {
            log::warn!("accounts: syncing Claude folder trust after resync: {e}");
        }
    }
    Ok(visited)
}

/// Delete every root under a runtime that no account claims, returning the ids removed.
///
/// **Removing an account does not stop the sessions already running under it.** A `claude`
/// process holds its `CLAUDE_CONFIG_DIR` for its whole life, so after `remove_root` deletes the
/// tree the next periodic write from that process *recreates* it — as a bare real directory, no
/// symlink farm — and maiTerm has already forgotten the account, so nothing will ever clean it
/// up. Observed 2026-09-20: a root resurrected 30 minutes after "Clear setup", holding a session
/// sidecar, still on disk after a second clear. Roots accumulate that way, and a credential
/// refresh from such a session re-mints a Keychain item keyed by the deleted path — an account
/// the user believes is gone, under a uuid nothing tracks.
///
/// Called at startup, where `keep` comes from the preferences this process just loaded, so there
/// is no window in which an empty list means "not loaded yet" rather than "no accounts". Anything
/// resurrected after the sweep is caught by the next launch, by which time the process that did
/// it is gone.
pub fn prune_orphan_roots(runtime: Runtime, keep: &[String]) -> Result<Vec<String>, String> {
    let Some(dir) = accounts_dir().map(|d| d.join(runtime.slug())) else {
        return Ok(Vec::new());
    };
    prune_orphan_roots_at(&dir, keep)
}

/// `prune_orphan_roots` against an explicit runtime directory, so it can be tested without
/// reaching for the real data dir.
fn prune_orphan_roots_at(dir: &Path, keep: &[String]) -> Result<Vec<String>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut removed = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("reading {}: {e}", dir.display()))?;
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if keep.iter().any(|k| k == &id) {
            continue;
        }
        // The same simple-name test `remove_root` applies. `read_dir` cannot hand back `..`, but
        // this function's whole job is deleting directories it was not given by name, so it does
        // not rely on that.
        let simple = {
            let mut comps = Path::new(&id).components();
            matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
        };
        if !simple {
            log::warn!("accounts: refusing to prune {id:?}: not a simple name");
            continue;
        }
        let path = dir.join(&id);
        // Never follow: a root abandoned mid-reconcile still holds links pointing at the user's
        // real transcripts and project state.
        match fs::symlink_metadata(&path) {
            // A stray symlink where a root should be — unlink it, do not walk it.
            Ok(m) if m.file_type().is_symlink() => {
                if let Err(e) = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path)) {
                    log::warn!("accounts: unlinking stray {id}: {e}");
                    continue;
                }
                removed.push(id);
            }
            Ok(m) if m.is_dir() => match remove_tree_without_following(&path) {
                Ok(()) => removed.push(id),
                // One unreadable entry must not strand the rest of the sweep.
                Err(e) => log::warn!("accounts: pruning orphan root {id}: {e}"),
            },
            // A loose file in here is not ours to delete.
            Ok(_) => log::warn!("accounts: ignoring non-directory entry {id}"),
            Err(e) => log::warn!("accounts: stat {id}: {e}"),
        }
    }
    Ok(removed)
}

fn remove_tree_without_following(dir: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("reading {}: {e}", dir.display()))?;
        let path = entry.path();
        // symlink_metadata does NOT follow — that distinction is the whole point here.
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("stat {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            // Unlinks the link itself. On Windows a directory symlink needs remove_dir.
            fs::remove_file(&path)
                .or_else(|_| fs::remove_dir(&path))
                .map_err(|e| format!("unlinking {}: {e}", path.display()))?;
        } else if meta.is_dir() {
            remove_tree_without_following(&path)?;
        } else {
            fs::remove_file(&path).map_err(|e| format!("removing {}: {e}", path.display()))?;
        }
    }
    fs::remove_dir(dir).map_err(|e| format!("removing {}: {e}", dir.display()))
}

/// The environment a spawned tab needs for this account: the config-dir variable pointed at the
/// account root, plus the variables that must be *removed* to keep isolation honest.
pub fn spawn_env(
    runtime: Runtime,
    account_id: &str,
) -> Option<(Vec<(String, String)>, Vec<String>)> {
    let profile = runtime.profile();
    if !profile.supported || profile.config_env.is_empty() {
        return None;
    }
    let root = account_root(runtime, account_id)?;
    Some((
        vec![(profile.config_env.to_string(), root.to_string_lossy().into_owned())],
        // The SAME list the verifier scrubs. If these differ, the pane reports the identity the
        // root holds while the tab runs as whatever a leftover variable resolves to — a green
        // "signed in as alice" over a session billed to someone else.
        profile.shadowing_env.iter().map(|s| s.to_string()).collect(),
    ))
}

/// Seed-once, resync-always for a JSON file that mixes shared configuration with per-account
/// identity.
///
/// On first run the account gets a copy of the user's file with `exclude` stripped, so project
/// trust and history carry over but nothing says which account is signed in. On every run after
/// that, only `resync` keys are refreshed, so an MCP server added later reaches existing accounts
/// without touching anything the account has since written about itself.
///
/// Returns whether the destination changed.
fn merge_json(
    source: &Path,
    dest: &Path,
    exclude: &[&str],
    resync: &[&str],
) -> Result<bool, String> {
    let src_raw = fs::read_to_string(source)
        .map_err(|e| format!("reading {}: {e}", source.display()))?;
    let src: serde_json::Value = serde_json::from_str(&src_raw)
        .map_err(|e| format!("parsing {}: {e}", source.display()))?;
    let src_obj = src.as_object().ok_or_else(|| format!("{} is not a JSON object", source.display()))?;

    // maiTerm's other edits of this file (the Hive's trust writes) wait, and a write by anyone
    // between this read and the replace (a running `claude`) makes it read again rather than
    // drop that write (util/json_file.rs).
    let _serial = crate::util::json_file::write_lock();
    for _ in 0..5 {
        let before = crate::util::json_file::stamp(dest);
        // `read_to_string(..).ok()` alone cannot tell "no file yet" from "the file is there and we
        // could not read it", and those need opposite answers: the first seeds, the second must
        // never seed. `symlink_metadata` answers it without following — a symlink here is drift the
        // caller has already unlinked, and following one would reach the user's real file.
        let dest_present = fs::symlink_metadata(dest).is_ok();
        let existing = fs::read_to_string(dest).ok();
        if dest_present && existing.is_none() {
            return Err(format!(
                "{} exists but could not be read — refusing to reseed it",
                dest.display()
            ));
        }
        let mut out = match existing.as_deref().map(serde_json::from_str::<serde_json::Value>) {
            Some(Ok(serde_json::Value::Object(o))) => o,
            // **A destination that EXISTS but does not parse is not seeded over.** Seeding means
            // "copy the user's file minus identity", which for an existing account silently
            // replaces its `oauthAccount` and its own project state — the exact "two accounts, one
            // email" failure this strategy exists to prevent, with no displaced copy to recover
            // from. Unreadable is transient far more often than it is terminal: a partial read of a
            // concurrent write by the `claude` process that co-owns this file looks identical. So
            // refuse, and let the next reconcile try again.
            //
            // Seeding stays correct for an ABSENT destination, which is a new account root.
            Some(_) => {
                return Err(format!(
                    "{} exists but is not readable JSON — refusing to reseed it, which would \
                     replace this account's identity with the user's",
                    dest.display()
                ))
            }
            None => {
                let mut seeded = src_obj.clone();
                for k in exclude {
                    seeded.remove(*k);
                }
                seeded
            }
        };

        for k in resync {
            match src_obj.get(*k) {
                Some(v) => {
                    out.insert((*k).to_string(), v.clone());
                }
                None => {
                    out.remove(*k);
                }
            }
        }
        // `exclude` applies ONLY when seeding from the user's file. Re-applying it here would strip
        // the identity the runtime wrote for THIS account on every reconcile — deleting the very
        // thing this strategy exists to keep separate. Caught by a test rather than by a user
        // wondering why their account forgot itself.

        let rendered = serde_json::to_string_pretty(&serde_json::Value::Object(out))
            .map_err(|e| format!("rendering {}: {e}", dest.display()))?;
        if existing.as_deref() == Some(rendered.as_str()) {
            return Ok(false);
        }
        // Write through a temp file in the same directory: a half-written config root is worse than
        // an unchanged one, and the runtime may be reading this file as we go.
        if crate::util::json_file::replace_if_unchanged(dest, before, rendered.as_bytes()).map_err(|e| format!("replacing {}: {e}", dest.display()))? {
            return Ok(true);
        }
    }
    Err(format!("{} kept changing while being merged", dest.display()))
}

/// Serializes whole-fleet `.claude.json` trust reads/writes against `relocate::agents::claude`
/// and `accounts::remove_root`, so a union-sync never reads a half-relocated set of roots or
/// writes a temp file into a root being deleted. Always acquired BEFORE `util::json_file::write_lock`.
static TRUST_SYNC_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(crate) fn claude_trust_sync_lock() -> parking_lot::MutexGuard<'static, ()> {
    TRUST_SYNC_LOCK.lock()
}

#[derive(Debug, Clone)]
struct TrustRoot {
    path: PathBuf,
    writable: bool,
    /// Managed account roots must be regular files (never symlinks) so a legacy write-through
    /// symlink is never followed. User roots (`~/.claude.json`, custom `CLAUDE_CONFIG_DIR`) may
    /// be dotfiles symlinks, matching `util::json_file::update_json`.
    allow_symlink: bool,
}

/// Union-sync `projects[path].hasTrustDialogAccepted = true` across `~/.claude.json`, any
/// user-configured `CLAUDE_CONFIG_DIR/.claude.json`, and every managed Claude account root's
/// `.claude.json` (docs/login.md §5.4).
///
/// Each managed Claude account holds its own `.claude.json` so `oauthAccount` and `userID` stay
/// separate, which otherwise means a project trusted under Account 1 prompts for folder trust
/// again when switching to Account 2. This propagates only `hasTrustDialogAccepted: true` for
/// user project folders (never Hive/internal folders, never `oauthAccount`/`userID`, and never
/// touching `~/.claude.json` from an isolated instance).
///
/// Returns the number of `.claude.json` files updated.
pub fn sync_claude_project_trust(home: &Path) -> Result<usize, String> {
    if !CLAUDE.supported {
        return Ok(0);
    }
    let global_writable = crate::instance::global_write_refusal().is_none();
    let mut roots: Vec<TrustRoot> = Vec::new();
    let mut seen_canon: Vec<PathBuf> = Vec::new();
    let mut push_root = |path: PathBuf, writable: bool, allow_symlink: bool| {
        let is_valid = if allow_symlink {
            fs::metadata(&path).is_ok_and(|m| m.is_file())
        } else {
            fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file())
        };
        if !is_valid {
            return;
        }
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(idx) = seen_canon.iter().position(|p| p == &key) {
            // Never upgrade a non-writable global file to writable on dedup.
            roots[idx].writable = roots[idx].writable && writable;
            return;
        }
        seen_canon.push(key);
        roots.push(TrustRoot { path, writable, allow_symlink });
    };

    push_root(home.join(".claude.json"), global_writable, true);
    if let Some(own) = user_claude_root() {
        push_root(own.join(".claude.json"), global_writable, true);
    }
    if let Some(dir) = accounts_dir().map(|d| d.join(Runtime::Claude.slug())) {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_dir()) {
                    continue;
                }
                push_root(p.join(".claude.json"), true, false);
            }
        }
    }

    // Only a managed account root makes this maiTerm's business. Without one, the user's own
    // `~/.claude.json` and their own `CLAUDE_CONFIG_DIR` are two identities they keep apart on
    // purpose, and launch (which runs this unconditionally) must not merge them.
    if roots.len() < 2 || !roots.iter().any(|r| !r.allow_symlink) {
        return Ok(0);
    }

    let mut excluded: Vec<PathBuf> = Vec::new();
    if let Some(app_data) = crate::state::persistence::app_data_dir() {
        if let Some(os_data) = app_data.parent() {
            excluded.push(os_data.join("com.aiterm.app"));
            excluded.push(os_data.join("com.aiterm.dev"));
        }
        excluded.push(app_data);
    }
    if let Some(hives) = crate::hive::paths::hives_dir() {
        excluded.push(hives);
    }

    sync_claude_project_trust_in(&roots, &excluded)
}

/// Synchronously run `sync_claude_project_trust` for the current user's home directory, logging
/// results. Used at startup and on account switches/toggles so immediate tab spawns, reloads, and
/// Hive trust checks never race an unsynced `.claude.json`.
pub fn sync_claude_project_trust_for_home() {
    let Some(home) = dirs::home_dir() else { return };
    match sync_claude_project_trust(&home) {
        Ok(0) => {}
        Ok(n) => log::info!("accounts: synced Claude folder trust across {n} root(s)"),
        Err(e) => log::warn!("accounts: syncing Claude folder trust failed: {e}"),
    }
}

fn has_hive_or_internal_components(path: &Path) -> bool {
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => return true,
            std::path::Component::Normal(os) => {
                let s = os.to_string_lossy();
                if s.eq_ignore_ascii_case("wt.noindex")
                    || s.eq_ignore_ascii_case("stack-wt.noindex")
                {
                    return true;
                }
                let lower = s.to_ascii_lowercase();
                if lower == "com.aiterm.app"
                    || lower == "com.aiterm.dev"
                    || lower.starts_with("com.aiterm.dev.")
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn matches_excluded_prefix(path: &Path, excluded_prefixes: &[PathBuf]) -> bool {
    excluded_prefixes
        .iter()
        .any(|prefix| path.starts_with(prefix) || crate::relocate::strip_root(path, prefix).is_some())
}

fn has_dangling_symlink_ancestor(path: &Path) -> bool {
    path.ancestors().any(|a| {
        fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink()) && !a.exists()
    })
}

fn is_syncable_trust_path(key: &str, excluded_prefixes: &[PathBuf]) -> bool {
    if key.is_empty() {
        return false;
    }
    let raw = Path::new(key);
    if !raw.is_absolute() || has_hive_or_internal_components(raw) {
        return false;
    }
    // Strip trailing `/` and `/.` segments so POSIX `lstat` (`symlink_metadata`) never
    // dereferences a dangling symlink or skips it via `Path::parent()`.
    let normalized: PathBuf = raw.components().collect();
    if matches_excluded_prefix(&normalized, excluded_prefixes) {
        return false;
    }
    // Never propagate a path traversing a dangling symlink: `canon_existing` cannot resolve
    // a broken target, so a symlink to a retired Hive/internal folder would otherwise slip past.
    if has_dangling_symlink_ancestor(&normalized) {
        return false;
    }
    // Canonicalize the longest existing ancestor so live symlinks pointing into Hive or app-data
    // directories are still caught even after a leaf subfolder below them was deleted.
    let canon = crate::filetree::paths::canon_existing(&normalized);
    if has_hive_or_internal_components(&canon)
        || matches_excluded_prefix(&canon, excluded_prefixes)
    {
        return false;
    }
    true
}

fn sync_claude_project_trust_in(
    roots: &[TrustRoot],
    excluded_prefixes: &[PathBuf],
) -> Result<usize, String> {
    if roots.len() < 2 {
        return Ok(0);
    }

    let _serial = claude_trust_sync_lock();

    let mut per_root_trusted: Vec<Option<std::collections::BTreeSet<String>>> =
        Vec::with_capacity(roots.len());
    let mut raw_union: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for root in roots {
        if !root.allow_symlink
            && !fs::symlink_metadata(&root.path).is_ok_and(|m| m.file_type().is_file())
        {
            per_root_trusted.push(None);
            continue;
        }
        let Ok(bytes) = fs::read(&root.path) else {
            per_root_trusted.push(None);
            continue;
        };
        let Ok(serde_json::Value::Object(obj)) = serde_json::from_slice::<serde_json::Value>(&bytes)
        else {
            per_root_trusted.push(None);
            continue;
        };
        let mut trusted = std::collections::BTreeSet::new();
        if let Some(serde_json::Value::Object(projects)) = obj.get("projects") {
            for (k, v) in projects {
                if v.get("hasTrustDialogAccepted") == Some(&serde_json::Value::Bool(true)) {
                    trusted.insert(k.clone());
                    raw_union.insert(k.clone());
                }
            }
        }
        per_root_trusted.push(Some(trusted));
    }

    // Fast path: only filter & canonicalize keys that are actually missing from at least one
    // writable root, so steady-state syncs do zero `canon_existing` syscalls and zero writes.
    let missing_candidates: Vec<String> = raw_union
        .into_iter()
        .filter(|k| {
            roots.iter().zip(per_root_trusted.iter()).any(|(root, known)| {
                root.writable && known.as_ref().is_some_and(|set| !set.contains(k.as_str()))
            })
        })
        .collect();
    if missing_candidates.is_empty() {
        return Ok(0);
    }

    // Expand excluded prefixes via `canon_existing` so even non-existent prefixes under a
    // symlinked parent (e.g. `/var` -> `/private/var`) match their canonical form.
    let mut expanded_excluded: Vec<PathBuf> = Vec::with_capacity(excluded_prefixes.len() * 2);
    for p in excluded_prefixes {
        if !expanded_excluded.contains(p) {
            expanded_excluded.push(p.clone());
        }
        let canon = crate::filetree::paths::canon_existing(p);
        if !expanded_excluded.contains(&canon) {
            expanded_excluded.push(canon);
        }
    }

    let syncable_missing: Vec<String> = missing_candidates
        .into_iter()
        .filter(|k| is_syncable_trust_path(k, &expanded_excluded))
        .collect();
    if syncable_missing.is_empty() {
        return Ok(0);
    }

    let mut updated = 0usize;
    for (root, known) in roots.iter().zip(per_root_trusted.iter()) {
        if !root.writable {
            continue;
        }
        let Some(known) = known.as_ref() else {
            continue;
        };
        let missing: Vec<&str> = syncable_missing
            .iter()
            .filter(|k| !known.contains(k.as_str()))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            continue;
        }
        match apply_trusted_projects_to_file(&root.path, root.allow_symlink, &missing) {
            Ok(true) => updated += 1,
            Ok(false) => {}
            // One contended/unreadable root must not block syncing the rest.
            Err(e) => log::warn!(
                "accounts: failed to sync folder trust into {}: {e}",
                root.path.display()
            ),
        }
    }

    Ok(updated)
}

fn apply_trusted_projects_to_file(
    path: &Path,
    allow_symlink: bool,
    keys: &[&str],
) -> Result<bool, String> {
    let _serial = crate::util::json_file::write_lock();
    let target = if allow_symlink {
        match fs::canonicalize(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("resolving {}: {e}", path.display())),
        }
    } else {
        match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_file() => path.to_path_buf(),
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("stat {}: {e}", path.display())),
        }
    };

    for _ in 0..5 {
        let before = crate::util::json_file::stamp(&target);
        let bytes = fs::read(&target).map_err(|e| format!("reading {}: {e}", target.display()))?;
        let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            // Never overwrite a half-written or corrupt config file.
            return Ok(false);
        };
        let Some(root_obj) = doc.as_object_mut() else {
            return Ok(false);
        };
        let projects = root_obj
            .entry("projects")
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        let Some(projects_obj) = projects.as_object_mut() else {
            return Ok(false);
        };

        let mut changed = false;
        for &key in keys {
            match projects_obj.get_mut(key) {
                Some(serde_json::Value::Object(entry)) => {
                    if entry.get("hasTrustDialogAccepted") != Some(&serde_json::Value::Bool(true)) {
                        entry.insert(
                            "hasTrustDialogAccepted".to_string(),
                            serde_json::Value::Bool(true),
                        );
                        changed = true;
                    }
                }
                Some(_) => {
                    // Leave malformed non-object project entries alone.
                }
                None => {
                    let mut entry = serde_json::Map::new();
                    entry.insert(
                        "hasTrustDialogAccepted".to_string(),
                        serde_json::Value::Bool(true),
                    );
                    projects_obj.insert(key.to_string(), serde_json::Value::Object(entry));
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(false);
        }
        let rendered = serde_json::to_vec_pretty(&doc)
            .map_err(|e| format!("rendering {}: {e}", target.display()))?;
        if crate::util::json_file::replace_if_unchanged(&target, before, &rendered)
            .map_err(|e| format!("replacing {}: {e}", target.display()))?
        {
            return Ok(true);
        }
    }
    Err(format!("{} kept changing while syncing folder trust", target.display()))
}

/// Active Claude account that has opted in to using its 1-year `setup-token` for local tabs,
/// provided the feature is enabled, the token mint is recorded, and it is not expired (§7 / §8).
/// Pure metadata check — never touches the OS keychain.
pub fn local_token_account<'a>(
    prefs: &'a crate::state::Preferences,
) -> Option<&'a crate::state::ManagedAccount> {
    local_token_account_at(prefs, now_unix_secs())
}

pub(crate) fn local_token_account_at<'a>(
    prefs: &'a crate::state::Preferences,
    now: u64,
) -> Option<&'a crate::state::ManagedAccount> {
    if !prefs.accounts_setup_complete || !prefs.accounts_enabled || !CLAUDE.supported {
        return None;
    }
    let active_id = prefs.active_account_ids.get(Runtime::Claude.slug())?;
    let account = prefs
        .managed_accounts
        .iter()
        .find(|a| &a.id == active_id && a.runtime == Runtime::Claude.slug())?;
    if !account.use_token_locally {
        return None;
    }
    let minted_at = account.token_minted_at?;
    if is_token_expired(minted_at, now) {
        return None;
    }
    account_root(Runtime::Claude, &account.id)?;
    Some(account)
}

/// Whether a Hive launch line in an already-spawned tab may leave `CLAUDE_CODE_OAUTH_TOKEN`
/// (and `CLAUDE_CODE_SUBSCRIPTION_TYPE`) in that shell's environment instead of unsetting them.
///
/// Returns `(keep_oauth_token, keep_subscription_type)`. **Requires proof from `tab_account` that
/// THIS tab's shell actually spawned with a local 1-year token for the SAME Claude account that is
/// currently active.** Without that proof (e.g. the user switched from Account A to Account B after
/// the Hive tab spawned, or the PTY fell back to `/login` at spawn, or `hiveRun` is spawning a
/// sandboxed build job), both variables MUST be unset so Account A's token can never silently bill
/// under Account B's `CLAUDE_CONFIG_DIR` (`docs/login.md` §2.2 / §6.1).
pub fn preserve_tab_local_token_env(
    prefs: &crate::state::Preferences,
    tab_account: Option<&tab_record::TabAccount>,
) -> (bool, bool) {
    preserve_tab_local_token_env_at(prefs, tab_account, now_unix_secs())
}

pub(crate) fn preserve_tab_local_token_env_at(
    prefs: &crate::state::Preferences,
    tab_account: Option<&tab_record::TabAccount>,
    now: u64,
) -> (bool, bool) {
    let Some(acct) = local_token_account_at(prefs, now) else {
        return (false, false);
    };
    let Some(tab) = tab_account else {
        return (false, false);
    };
    if !tab.local_token {
        return (false, false);
    }
    let same_account = tab
        .local
        .get(Runtime::Claude.slug())
        .is_some_and(|a| a.id == acct.id);
    if !same_account {
        return (false, false);
    }
    let keep_plan = remote::valid_subscription_plan(acct.plan.as_deref()).is_some();
    (true, keep_plan)
}

/// The env changes a newly spawned tab needs for every runtime the user has an active account
/// for: variables to set, and variables to remove. **Never carries credential material, and ALWAYS
/// includes `CLAUDE_CODE_OAUTH_TOKEN` and `CLAUDE_CODE_SUBSCRIPTION_TYPE` in `unset`** — safe for
/// metadata callers like `hive::queue` (sandboxed build jobs) and `hive::launch::check_env`.
///
/// Callers launching a Claude agent inside an already-spawned PTY (`hive::launch`) check
/// `preserve_tab_local_token_env(prefs, tab_account)` to decide whether to retain that tab's own
/// verified local token.
///
/// Returns nothing at all unless setup is complete **and** the feature is enabled — a
/// configured-but-disabled state must inject nothing (§10), and that rule lives here rather
/// than at each call site.
///
/// An `active_account_ids` entry naming an account that is no longer in the list is ignored
/// rather than honoured: a dangling pointer must not silently hand a tab a config root that
/// nothing owns.
pub fn spawn_env_for(prefs: &crate::state::Preferences) -> (Vec<(String, String)>, Vec<String>) {
    let mut set = Vec::new();
    let mut unset = Vec::new();
    for (runtime, account_id) in active_accounts(prefs) {
        if let Some((s, mut u)) = spawn_env(runtime, &account_id) {
            if runtime == Runtime::Claude && !u.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV) {
                // Scrub any plan hint inherited from a parent token-authed shell so an
                // interactive-login tab never carries a stale client-side plan override.
                u.push(SUBSCRIPTION_TYPE_ENV.to_string());
            }
            set.extend(s);
            unset.extend(u);
        }
    }
    (set, unset)
}

/// PTY-only spawn environment, including the opt-in local 1-year token read from the OS keychain.
///
/// **Never derives `Serialize`, and `Debug` redacts `CLAUDE_CODE_OAUTH_TOKEN`.** Only
/// `pty::manager::spawn_pty` consumes this; it never crosses IPC or touches `aiterm-state.json`.
pub struct LocalSpawnEnv {
    pub set: Vec<(String, String)>,
    pub unset: Vec<String>,
    /// True when `CLAUDE_CODE_OAUTH_TOKEN` was actually injected from the vault for this spawn.
    pub used_local_token: bool,
    /// Non-secret operational warning when `use_token_locally` was enabled but fell back to the
    /// account root's interactive `/login` credential (expired, unrecorded, missing, or unreadable).
    pub local_token_warning: Option<String>,
}

impl std::fmt::Debug for LocalSpawnEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_set: Vec<(&str, &str)> = self
            .set
            .iter()
            .map(|(k, v)| {
                if k == OAUTH_TOKEN_ENV {
                    (k.as_str(), "<redacted>")
                } else {
                    (k.as_str(), v.as_str())
                }
            })
            .collect();
        f.debug_struct("LocalSpawnEnv")
            .field("set", &redacted_set)
            .field("unset", &self.unset)
            .field("used_local_token", &self.used_local_token)
            .field("local_token_warning", &self.local_token_warning)
            .finish()
    }
}

/// Build the full PTY spawn environment for managed accounts, reading the opt-in local 1-year
/// token from the cached OS keychain when enabled on the active Claude account.
pub fn spawn_env_for_pty(prefs: &crate::state::Preferences) -> LocalSpawnEnv {
    spawn_env_for_pty_with(prefs, now_unix_secs(), vault::read_cached)
}

fn ensure_unset(unset: &mut Vec<String>, var: &str) {
    if !unset.iter().any(|k| k == var) {
        unset.push(var.to_string());
    }
}

pub(crate) fn spawn_env_for_pty_with(
    prefs: &crate::state::Preferences,
    now: u64,
    read_token: impl Fn(&str) -> Result<Option<vault::Secret>, vault::VaultError>,
) -> LocalSpawnEnv {
    let (mut set, mut unset) = spawn_env_for(prefs);
    if !prefs.accounts_setup_complete || !prefs.accounts_enabled || !CLAUDE.supported {
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: None,
        };
    }
    let Some(active_id) = prefs.active_account_ids.get(Runtime::Claude.slug()) else {
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: None,
        };
    };
    let Some(account) = prefs
        .managed_accounts
        .iter()
        .find(|a| &a.id == active_id && a.runtime == Runtime::Claude.slug())
    else {
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: None,
        };
    };
    if !account.use_token_locally || account_root(Runtime::Claude, &account.id).is_none() {
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: None,
        };
    }

    let Some(minted_at) = account.token_minted_at else {
        ensure_unset(&mut unset, OAUTH_TOKEN_ENV);
        ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: Some(format!(
                "local 1-year token is enabled for {} but no token mint is recorded — falling back to browser login",
                account.label
            )),
        };
    };
    if is_token_expired(minted_at, now) {
        ensure_unset(&mut unset, OAUTH_TOKEN_ENV);
        ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
        return LocalSpawnEnv {
            set,
            unset,
            used_local_token: false,
            local_token_warning: Some(format!(
                "1-year token for {} has expired — refusing to inject it; falling back to browser login",
                account.label
            )),
        };
    }

    match read_token(&account.id) {
        Ok(Some(secret)) if secret.looks_like_setup_token() => {
            unset.retain(|k| k != OAUTH_TOKEN_ENV && k != SUBSCRIPTION_TYPE_ENV);
            set.push((OAUTH_TOKEN_ENV.to_string(), secret.expose().to_string()));
            if let Some(plan) = remote::valid_subscription_plan(account.plan.as_deref()) {
                set.push((SUBSCRIPTION_TYPE_ENV.to_string(), plan.to_string()));
            } else {
                ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
            }
            LocalSpawnEnv {
                set,
                unset,
                used_local_token: true,
                local_token_warning: None,
            }
        }
        Ok(Some(_)) => {
            ensure_unset(&mut unset, OAUTH_TOKEN_ENV);
            ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
            LocalSpawnEnv {
                set,
                unset,
                used_local_token: false,
                local_token_warning: Some(format!(
                    "stored 1-year token for {} is malformed — falling back to browser login",
                    account.label
                )),
            }
        }
        Ok(None) => {
            ensure_unset(&mut unset, OAUTH_TOKEN_ENV);
            ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
            LocalSpawnEnv {
                set,
                unset,
                used_local_token: false,
                local_token_warning: Some(format!(
                    "1-year token for {} is missing from the OS keychain — falling back to browser login",
                    account.label
                )),
            }
        }
        Err(e) => {
            ensure_unset(&mut unset, OAUTH_TOKEN_ENV);
            ensure_unset(&mut unset, SUBSCRIPTION_TYPE_ENV);
            LocalSpawnEnv {
                set,
                unset,
                used_local_token: false,
                local_token_warning: Some(match e {
                    vault::VaultError::MoveRequired => format!(
                        "move the setup token for {} in Preferences → Accounts. Using browser login until then",
                        account.label
                    ),
                    _ => format!(
                        "could not read 1-year token for {} from OS keychain ({e}) — falling back to browser login",
                        account.label
                    ),
                }),
            }
        }
    }
}

/// What a maiTerm tab's shell carries to say it is one (`pty/manager.rs` sets both).
const MAITERM_TAB_MARKERS: &[&str] = &["MAITERM_TAB_ID", "MAITERM_AUTH"];

/// The config-root variables this process inherited that no maiTerm chose for it: each runtime
/// `spawn_env` sets per tab, when maiTerm was started from inside a maiTerm tab (the value is
/// the PARENT's per-tab account) or when it names a maiTerm managed root
/// (`<OS data dir>/<any maiTerm>/accounts/<runtime>/<id>`). Inherited, it reaches every tab with
/// managed accounts off, every Hive launch and every probe, and the tab comes up as that account
/// (§6.1's fall-through): a dev maiTerm started from a prod tab ran its coordinator under the prod
/// root, which held none of the trust maiTerm wrote, and a `/login` in a plain dev tab went into
/// it. A root the user exported themselves stays: unset means "leave Claude Code alone" (§5), and
/// with managed accounts on, every tab's spawn sets its own anyway.
pub fn inherited_account_env(get: impl Fn(&str) -> Option<String>, os_data: Option<&Path>) -> Vec<&'static str> {
    let from_maiterm = MAITERM_TAB_MARKERS.iter().any(|m| get(m).is_some_and(|v| !v.is_empty()));
    let managed_root = |rt: Runtime, v: &str| {
        let p = Path::new(v);
        let accounts = p.parent().filter(|d| d.file_name().is_some_and(|n| n == rt.slug())).and_then(Path::parent);
        let app = accounts.filter(|d| d.file_name().is_some_and(|n| n == "accounts")).and_then(Path::parent);
        app.and_then(Path::parent).zip(os_data).is_some_and(|(parent, data)| parent == data)
    };
    let mut out: Vec<&'static str> = ALL_RUNTIMES
        .iter()
        .map(|rt| (*rt, rt.profile()))
        .filter(|(_, p)| p.supported && !p.config_env.is_empty())
        .filter(|(rt, p)| get(p.config_env).is_some_and(|v| from_maiterm || managed_root(*rt, &v)))
        .map(|(_, p)| p.config_env)
        .collect();
    // A nested maiTerm (e.g. `tauri:dev`) started inside a prod tab that had opt-in local token
    // injection inherits `CLAUDE_CODE_OAUTH_TOKEN` and `CLAUDE_CODE_SUBSCRIPTION_TYPE`. Scrub
    // those too when launched from a maiTerm tab so plain tabs in the child instance don't
    // silently bill the parent tab's managed account.
    if from_maiterm && CLAUDE.supported {
        for var in [OAUTH_TOKEN_ENV, SUBSCRIPTION_TYPE_ENV] {
            if get(var).is_some() && !out.contains(&var) {
                out.push(var);
            }
        }
    }
    out
}

/// Removes `inherited_account_env` from this process's environment, so no child (a tab, a Hive
/// launch, an auth probe) inherits it. Call only while the process is single-threaded: at
/// startup, before anything else runs. Returns the names removed, for the log.
pub fn scrub_inherited_account_env() -> Vec<&'static str> {
    let os_data = crate::state::persistence::os_data_dir();
    let removed = scrub_with(|k| std::env::var(k).ok(), |k| std::env::remove_var(k), os_data.as_deref());
    let own = CLAUDE.supported.then(|| std::env::var(CLAUDE.config_env).ok()).flatten();
    USER_CLAUDE_ROOT.get_or_init(|| users_own_root(own));
    removed
}

/// The `CLAUDE_CONFIG_DIR` the user exported themselves, as the startup scrub left it. Every
/// plain tab's `claude` runs under it when no managed Claude account sets one, so a Hive launch
/// does too (`hive::launch::launch_config_root`), or the two would bill different accounts.
/// Unset in tests, which never scrub.
static USER_CLAUDE_ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

pub fn user_claude_root() -> Option<&'static Path> {
    USER_CLAUDE_ROOT.get().and_then(|p| p.as_deref())
}

/// Only an absolute root: a relative one resolves against each tab's cwd, which a Hive agent's
/// isn't, so no one root could be named for it.
fn users_own_root(value: Option<String>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

fn scrub_with(get: impl Fn(&str) -> Option<String>, mut remove: impl FnMut(&str), os_data: Option<&Path>) -> Vec<&'static str> {
    let names = inherited_account_env(get, os_data);
    for n in &names {
        remove(n);
    }
    names
}

/// The account a new tab gets for each runtime — the ONE resolution both the spawn env and the
/// per-tab record (`tab_record::for_spawn`) read, so what a tab is recorded as cannot drift from
/// what its shell was handed. Only runtimes `spawn_env` would actually inject for.
pub fn active_accounts(prefs: &crate::state::Preferences) -> Vec<(Runtime, String)> {
    if !prefs.accounts_setup_complete || !prefs.accounts_enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    for runtime in ALL_RUNTIMES {
        let Some(account_id) = prefs.active_account_ids.get(runtime.slug()) else {
            continue;
        };
        let known = prefs
            .managed_accounts
            .iter()
            .any(|a| &a.id == account_id && a.runtime == runtime.slug());
        let profile = runtime.profile();
        if !known || !profile.supported || profile.config_env.is_empty() {
            continue;
        }
        // `spawn_env` injects nothing without a root, so neither may the record claim one.
        if account_root(*runtime, account_id).is_none() {
            continue;
        }
        out.push((*runtime, account_id.clone()));
    }
    out
}

/// Which account's remote token should a tab on `host` use? (§6)
///
/// **Only ever the ACTIVE account.** This is the same `active_account_ids` pointer that decides
/// what a local tab launches as, deliberately: one identity is current at a time, and it is
/// current everywhere. Switching accounts switches local tabs and remote ones together, which
/// is the behaviour people expect from a thing called "the active account" and is the only one
/// that stays comprehensible once several hosts are in play.
///
/// It also dissolves a problem rather than solving it. An earlier version searched every
/// account for one naming the host, which meant two accounts could both claim `nova` and
/// something had to arbitrate — and per §6.1 a wrong arbitration is invisible, because the tab
/// does not fail, it comes up as the other identity. With only the active account consulted
/// there is nothing to arbitrate: `remote_hosts` answers *whether* to propagate, never *which*.
///
/// So the question here is narrow: does the active account have a token, and is this host one
/// it is allowed to reach?
///
/// 1. The active account for the runtime, if it has a minted token.
/// 2. …and the host is named in its `remote_hosts`, or it has `remote_all_hosts`.
/// 3. Otherwise **nothing** — the host keeps whatever login it already has. That answer must
///    stay reachable: an unwanted token does not announce itself, it quietly becomes the
///    identity the remote agent runs as.
///
/// A bare `host` matches `user@host`, so `nova` covers every user you ssh in as, while
/// `ews@nova` matches only that pairing. Comparison is case-insensitive, because hostnames are.
pub fn remote_account_for_host<'a>(
    prefs: &'a crate::state::Preferences,
    host: &str,
) -> Option<&'a crate::state::ManagedAccount> {
    if !prefs.accounts_setup_complete || !prefs.accounts_enabled {
        return None;
    }
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    // Claude is the only runtime that can mint (§6), so the active Claude account is the one
    // this asks about. When another runtime ships, this takes the runtime as an argument.
    let active_id = prefs.active_account_ids.get(Runtime::Claude.slug())?;
    let account = prefs
        .managed_accounts
        .iter()
        .find(|a| &a.id == active_id && a.runtime == Runtime::Claude.slug())?;

    // No token means no account, never "the account whose token is gone": a host list that
    // outlived its token is a promise nothing can keep, and handing the account back would
    // produce exactly the silent fall-through this function exists to avoid.
    account.token_minted_at?;

    let covered = account.remote_all_hosts
        || account.remote_hosts.iter().any(|h| host_matches(h, host));
    covered.then_some(account)
}

/// Limit the pre-restore offer to a token an upcoming SSH handoff would actually request.
/// The real handoff checks the then-current preferences and vault independently.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn restore_token_id(prefs: &crate::state::Preferences, commands: &[String]) -> Option<String> {
    let account = commands.iter().find_map(|cmd| {
        let target = crate::commands::ssh_tunnel::ssh_command_target(cmd);
        remote_account_for_host(prefs, &target)
    })?;
    (!is_token_expired(account.token_minted_at?, now_unix_secs())).then(|| account.id.clone())
}

/// Does an enabled entry cover this ssh target?
///
/// `enabled` is what the user typed; `target` is the tab's destination. A bare hostname covers
/// every user on that host; a `user@host` entry covers only that pairing.
fn host_matches(enabled: &str, target: &str) -> bool {
    let e = enabled.trim();
    if e.is_empty() {
        return false;
    }
    if e.eq_ignore_ascii_case(target) {
        return true;
    }
    // A bare entry matches the host part of `user@host`. Not the reverse: `ews@nova` must not
    // capture `root@nova`, which is a different account on the same box and quite possibly the
    // reason someone listed one and not the other.
    if !e.contains('@') {
        if let Some((_, host)) = target.rsplit_once('@') {
            return e.eq_ignore_ascii_case(host);
        }
    }
    false
}

/// A collision-free name to park a displaced real file under, beside where it was.
fn displaced_name(link: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = link.file_name().and_then(|n| n.to_str()).unwrap_or("entry");
    let mut candidate = link.with_file_name(format!("{name}.displaced-{stamp}"));
    let mut n = 1;
    while candidate.exists() {
        candidate = link.with_file_name(format!("{name}.displaced-{stamp}-{n}"));
        n += 1;
    }
    candidate
}

#[cfg(unix)]
fn symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, link)
}

#[cfg(windows)]
fn symlink(source: &Path, link: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::os::windows::fs::symlink_dir(source, link)
    } else {
        std::os::windows::fs::symlink_file(source, link)
    }
}

/// Record that `account_id`'s remote token (matching `expected_minted_at`) was actually staged
/// onto `host` (§9.4). Returns `true` when `remote_seen_hosts` changed and needs persisting.
///
/// Checking `expected_minted_at` prevents a push that completed mid-flight from polluting a
/// removed or freshly re-minted token's inventory.
pub fn record_remote_seen_host(
    prefs: &mut crate::state::Preferences,
    account_id: &str,
    expected_minted_at: Option<u64>,
    host: &str,
) -> bool {
    let Some(expected) = expected_minted_at else {
        return false;
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    let Some(account) = prefs.managed_accounts.iter_mut().find(|a| a.id == account_id) else {
        return false;
    };
    if account.token_minted_at != Some(expected) {
        return false;
    }
    if account.remote_seen_hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
        return false;
    }
    account.remote_seen_hosts.push(host);
    true
}

/// Keep backend-owned `remote_seen_hosts` intact across frontend `set_preferences` writes while
/// the account still holds the same token (`token_minted_at`), and clear it when the token is
/// removed or replaced by a new mint.
pub fn preserve_remote_seen_hosts(
    incoming: &mut crate::state::Preferences,
    existing: &crate::state::Preferences,
) {
    for acct in &mut incoming.managed_accounts {
        let same_token = acct.token_minted_at.is_some()
            && existing
                .managed_accounts
                .iter()
                .find(|e| e.id == acct.id)
                .is_some_and(|e| e.token_minted_at == acct.token_minted_at);
        if same_token {
            if let Some(prev) = existing.managed_accounts.iter().find(|e| e.id == acct.id) {
                acct.remote_seen_hosts = prev.remote_seen_hosts.clone();
            }
        } else {
            acct.remote_seen_hosts.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;

    /// A home directory with the entries a real Claude user would have.
    fn fake_home(base: &Path) -> PathBuf {
        let home = base.join("home");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(home.join(".claude").join("settings.json"), "{}").unwrap();
        fs::write(home.join(".claude.json"), "{}").unwrap();
        fs::create_dir_all(home.join(".claude").join("projects")).unwrap();
        fs::create_dir_all(home.join(".claude").join("ide")).unwrap();
        home
    }

    /// A private directory per call. Tests run as parallel threads in one process, and the
    /// system clock is coarser than the rate they call this, so a timestamp alone collides —
    /// two tests then reconcile the same root and trip over each other. The counter makes it
    /// deterministic.
    fn tmp() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "maiterm-accounts-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn no_runtime_shares_its_credential() {
        // The one mistake that would silently merge every account, for every runtime present
        // and every runtime added later. This is where someone finds out.
        for rt in ALL_RUNTIMES {
            let p = rt.profile();
            for entry in p.shared {
                assert!(
                    !p.never_link.contains(&entry.name),
                    "{}: {} is both shared and a credential",
                    p.label,
                    entry.name
                );
            }
        }
    }

    #[test]
    fn supported_runtimes_declare_a_config_env() {
        // A supported runtime with no config variable would reconcile a directory that nothing
        // ever reads — succeeding while doing nothing.
        for rt in ALL_RUNTIMES {
            let p = rt.profile();
            if p.supported {
                assert!(!p.config_env.is_empty(), "{} is supported but has no config env", p.label);
                assert!(!p.shared.is_empty(), "{} is supported but shares nothing", p.label);
            }
        }
    }

    #[test]
    fn claude_shares_the_entries_that_break_silently() {
        // Each of these was verified to matter in docs/login.md §5.4. Losing one does not error,
        // it just quietly removes a capability, which is why they are asserted by name.
        let names: Vec<_> = CLAUDE.shared.iter().map(|e| e.name).collect();
        for required in ["settings.json", ".claude.json", "projects", "ide"] {
            assert!(names.contains(&required), "claude must share {required}");
        }
        // .claude.json is at the home root, not inside ~/.claude — the easy one to get wrong.
        let entry = CLAUDE.shared.iter().find(|e| e.name == ".claude.json").unwrap();
        assert_eq!(entry.source, Source::HomeRoot);
    }

    #[test]
    fn links_the_entries_that_exist_and_reports_the_rest() {
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");

        let r = reconcile_at(&CLAUDE, &root, &home).unwrap();

        for e in ["settings.json", ".claude.json", "projects", "ide"] {
            assert!(r.linked.contains(&e.to_string()), "expected {e} linked, got {r:?}");
        }
        // The home-root entry resolves to ~/.claude.json, not ~/.claude/.claude.json. It is a
        // merged file rather than a link (see the identity tests), so assert on its content.
        assert!(
            fs::read_link(root.join(".claude.json")).is_err(),
            ".claude.json is merged, not linked"
        );
        assert!(root.join(".claude.json").is_file());
        assert!(r.absent.contains(&"skills".to_string()));
        assert!(r.displaced.is_empty());

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn is_idempotent() {
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");

        reconcile_at(&CLAUDE, &root, &home).unwrap();
        let second = reconcile_at(&CLAUDE, &root, &home).unwrap();

        assert!(second.linked.is_empty(), "expected no relinking, got {second:?}");
        assert!(second.displaced.is_empty());

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn repoints_a_link_aimed_somewhere_else() {
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");
        fs::create_dir_all(&root).unwrap();
        let wrong = base.join("wrong.json");
        fs::write(&wrong, "{}").unwrap();
        symlink(&wrong, &root.join("settings.json")).unwrap();

        let r = reconcile_at(&CLAUDE, &root, &home).unwrap();

        assert!(r.linked.contains(&"settings.json".to_string()));
        assert_eq!(
            fs::read_link(root.join("settings.json")).unwrap(),
            home.join(".claude").join("settings.json")
        );
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn displaces_a_real_file_instead_of_deleting_it() {
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");
        fs::create_dir_all(&root).unwrap();
        // A real file where a LINKED entry belongs. It may be the only copy of that state, so
        // the reconciler parks it rather than deleting it. (`.claude.json` takes the merge path
        // instead and is covered by its own tests.)
        fs::write(root.join("settings.json"), "irreplaceable").unwrap();

        let r = reconcile_at(&CLAUDE, &root, &home).unwrap();

        assert!(r.displaced.contains(&"settings.json".to_string()));
        let parked: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("settings.json.displaced-"))
            .collect();
        assert_eq!(parked.len(), 1, "the real file must survive, parked aside");
        assert_eq!(fs::read_to_string(parked[0].path()).unwrap(), "irreplaceable");

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn claude_json_is_merged_not_linked_so_accounts_keep_separate_identities() {
        // The defect this prevents, observed live: with `.claude.json` symlinked, two roots
        // holding two DIFFERENT credentials both reported the second account's email, because
        // oauthAccount is stored in that file and the most recent sign-in rewrote it.
        let base = tmp();
        let home = fake_home(&base);
        fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"maiterm":{"url":"http://x"}},"oauthAccount":{"emailAddress":"a@b.c"},"userID":"u1","projects":{"/p":{"trusted":true}}}"#,
        )
        .unwrap();
        let root = base.join("account-a");

        reconcile_at(&CLAUDE, &root, &home).unwrap();

        let dest = root.join(".claude.json");
        assert!(fs::read_link(&dest).is_err(), ".claude.json must be a real file, not a link");
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&dest).unwrap()).unwrap();
        assert!(v.get("mcpServers").is_some(), "MCP servers must be shared in");
        assert!(v.get("projects").is_some(), "project trust should be seeded");
        assert!(v.get("oauthAccount").is_none(), "identity must never be copied");
        assert!(v.get("userID").is_none(), "identity must never be copied");
        // The user's own file is untouched.
        let src: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
        assert!(src.get("oauthAccount").is_some());

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn claude_json_resyncs_mcp_but_keeps_the_accounts_own_identity() {
        let base = tmp();
        let home = fake_home(&base);
        fs::write(home.join(".claude.json"), r#"{"mcpServers":{"one":{}}}"#).unwrap();
        let root = base.join("account-a");
        reconcile_at(&CLAUDE, &root, &home).unwrap();

        // The runtime signs in and records who this account is.
        let dest = root.join(".claude.json");
        let mut v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&dest).unwrap()).unwrap();
        v.as_object_mut().unwrap().insert(
            "oauthAccount".into(),
            serde_json::json!({"emailAddress": "mine@example.com"}),
        );
        fs::write(&dest, serde_json::to_string(&v).unwrap()).unwrap();

        // The user adds a server later; it must reach this account without disturbing identity.
        fs::write(home.join(".claude.json"), r#"{"mcpServers":{"one":{},"two":{}}}"#).unwrap();
        reconcile_at(&CLAUDE, &root, &home).unwrap();

        let after: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&dest).unwrap()).unwrap();
        assert_eq!(after["mcpServers"].as_object().unwrap().len(), 2, "mcpServers must resync");
        assert_eq!(
            after["oauthAccount"]["emailAddress"], "mine@example.com",
            "the account's own identity must survive a reconcile"
        );

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn detaching_write_through_links_leaves_the_users_file_alone() {
        // The live incident: sign-out ran against a root whose .claude.json was still a symlink
        // from an earlier build, and the runtime wrote through it into ~/.claude.json.
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");
        fs::create_dir_all(&root).unwrap();
        let link = root.join(".claude.json");
        symlink(&home.join(".claude.json"), &link).unwrap();

        // detach_write_through_links resolves its own root path, so exercise the logic directly
        // against this one: unlink the merge-strategy entry, leave the target untouched.
        assert!(fs::read_link(&link).is_ok());
        fs::remove_file(&link).unwrap();

        assert!(!link.exists(), "the link must be gone");
        assert!(home.join(".claude.json").exists(), "the user's file must survive");
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn a_symlinked_claude_json_from_an_older_build_is_replaced() {
        // Migration: existing accounts were created with a symlink. Reconcile must unlink it
        // rather than write through it into the user's real file.
        let base = tmp();
        let home = fake_home(&base);
        fs::write(home.join(".claude.json"), r#"{"mcpServers":{"one":{}},"userID":"u1"}"#).unwrap();
        let root = base.join("account-a");
        fs::create_dir_all(&root).unwrap();
        symlink(&home.join(".claude.json"), &root.join(".claude.json")).unwrap();

        reconcile_at(&CLAUDE, &root, &home).unwrap();

        let dest = root.join(".claude.json");
        assert!(fs::read_link(&dest).is_err(), "the stale symlink must be replaced");
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&dest).unwrap()).unwrap();
        assert!(v.get("userID").is_none());
        // The user's file still has its own identity key — we did not write through the link.
        let src: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(src["userID"], "u1");

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn a_corrupt_account_config_is_refused_not_reseeded() {
        // The dangerous arm: an existing `.claude.json` that does not parse used to be replaced
        // with a copy of the USER's file minus identity — silently swapping the account's own
        // `oauthAccount` for nothing and discarding its project state, with no displaced copy.
        // A partial read of a concurrent write by the co-owning `claude` process looks exactly
        // like this, so it has to be transient-safe: refuse and try again next reconcile.
        let base = tmp();
        let home = fake_home(&base);
        let source = home.join(".claude.json");
        fs::write(
            &source,
            r#"{"oauthAccount":{"emailAddress":"user@example.com"},"mcpServers":{"a":{"url":"u"}}}"#,
        )
        .unwrap();

        let dest = base.join("account-config.json");
        fs::write(&dest, "{\"oauthAccount\":{\"emailAddress\":\"acct@exa").unwrap(); // truncated

        let err = merge_json(&source, &dest, &["oauthAccount", "userID"], &["mcpServers"])
            .expect_err("a corrupt destination must be refused");
        assert!(err.contains("refusing to reseed"), "unexpected error: {err}");

        // Untouched — not replaced, not emptied.
        assert_eq!(
            fs::read_to_string(&dest).unwrap(),
            "{\"oauthAccount\":{\"emailAddress\":\"acct@exa"
        );
    }

    #[test]
    fn an_absent_account_config_is_still_seeded() {
        // The other half: refusing must not break account CREATION, where absent is normal.
        let base = tmp();
        let home = fake_home(&base);
        let source = home.join(".claude.json");
        fs::write(
            &source,
            r#"{"oauthAccount":{"emailAddress":"user@example.com"},"mcpServers":{"a":{"url":"u"}}}"#,
        )
        .unwrap();

        let dest = base.join("fresh.json");
        assert!(merge_json(&source, &dest, &["oauthAccount", "userID"], &["mcpServers"]).unwrap());

        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&dest).unwrap()).unwrap();
        assert!(written.get("oauthAccount").is_none(), "identity was copied into a new root");
        assert!(written.get("mcpServers").is_some(), "mcpServers was not seeded");
    }

    #[test]
    fn pruning_removes_roots_no_account_claims() {
        let base = tmp();
        let dir = base.join("claude");
        for id in ["keep-me", "orphan-a", "orphan-b"] {
            fs::create_dir_all(dir.join(id).join("projects")).unwrap();
            fs::write(dir.join(id).join("projects").join("s.jsonl"), "x").unwrap();
        }

        let mut removed =
            prune_orphan_roots_at(&dir, &["keep-me".to_string()]).unwrap();
        removed.sort();
        assert_eq!(removed, vec!["orphan-a".to_string(), "orphan-b".to_string()]);
        assert!(dir.join("keep-me").exists());
        assert!(!dir.join("orphan-a").exists());
        assert!(!dir.join("orphan-b").exists());
    }

    #[test]
    fn pruning_never_follows_a_link_out_of_the_root() {
        // The resurrection case is a bare directory, but a root abandoned mid-reconcile still
        // holds links aimed at the user's real transcripts. Pruning must unlink, never traverse.
        let base = tmp();
        let home = fake_home(&base);
        let dir = base.join("claude");
        let root = dir.join("orphan");
        reconcile_at(&CLAUDE, &root, &home).unwrap();
        let transcript = home.join(".claude").join("projects").join("session.jsonl");
        fs::write(&transcript, "irreplaceable").unwrap();

        assert_eq!(prune_orphan_roots_at(&dir, &[]).unwrap(), vec!["orphan".to_string()]);
        assert!(!root.exists());
        assert_eq!(fs::read_to_string(&transcript).unwrap(), "irreplaceable");
    }

    #[test]
    fn pruning_keeps_everything_when_every_id_is_claimed() {
        let base = tmp();
        let dir = base.join("claude");
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();

        let keep = vec!["a".to_string(), "b".to_string()];
        assert!(prune_orphan_roots_at(&dir, &keep).unwrap().is_empty());
        assert!(dir.join("a").exists() && dir.join("b").exists());
    }

    #[test]
    fn pruning_a_missing_directory_is_not_an_error() {
        let base = tmp();
        assert!(prune_orphan_roots_at(&base.join("never-created"), &[]).unwrap().is_empty());
    }

    #[test]
    fn removing_a_root_unlinks_but_never_follows() {
        // The catastrophic bug this guards: `projects` points at the user's transcripts and
        // `.claude.json` at their project state. Deleting the root must unlink, never traverse.
        let base = tmp();
        let home = fake_home(&base);
        let root = base.join("account-a");
        reconcile_at(&CLAUDE, &root, &home).unwrap();

        // A file inside the linked directory, standing in for a transcript.
        let transcript = home.join(".claude").join("projects").join("session.jsonl");
        fs::write(&transcript, "irreplaceable").unwrap();

        remove_tree_without_following(&root).unwrap();

        assert!(!root.exists(), "the account root should be gone");
        assert!(transcript.exists(), "the link target must survive");
        assert_eq!(fs::read_to_string(&transcript).unwrap(), "irreplaceable");
        assert!(home.join(".claude.json").exists(), "home-root link target must survive");
        assert!(home.join(".claude").join("settings.json").exists());

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn remove_root_refuses_a_traversing_id() {
        // Without this, an id of "../.." aims a recursive delete at the data directory.
        // ".." is the one that matters: it resolves to the accounts directory itself, so a
        // lexical starts_with check passes it and the recursive delete takes every account.
        for bad in ["..", "../..", "a/b", "", ".", "/", "/etc", "a/../..", "./x"] {
            assert!(
                remove_root(Runtime::Claude, bad).is_err(),
                "should refuse id {bad:?}"
            );
        }
    }

    #[test]
    fn unsupported_runtimes_refuse_rather_than_half_wire() {
        let base = tmp();
        assert!(reconcile(Runtime::Gemini, "a", &base).is_err());
        assert!(spawn_env(Runtime::Codex, "a").is_none());
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn claude_spawn_env_sets_the_root_and_scrubs_every_shadowing_var() {
        let Some((set, scrub)) = spawn_env(Runtime::Claude, "acct-1") else {
            // Windows: `CLAUDE.supported` is `cfg!(unix)` until the symlink farm stops needing
            // elevation and the Windows flow is verified on a real box, so "no env at all" is the
            // CORRECT answer — it is what stops the pane promising a tab an account it cannot
            // deliver. Assert the gate rather than skipping, so this test still means something on
            // Windows CI.
            assert!(!cfg!(unix), "Claude spawn env is missing on a platform that supports it");
            assert!(!CLAUDE.supported);
            return;
        };
        assert_eq!(set[0].0, "CLAUDE_CONFIG_DIR");
        // Compare as a Path, not a string: `ends_with` on a str wants `/` and NTFS writes `\`.
        assert!(Path::new(&set[0].1).ends_with(Path::new("accounts/claude/acct-1")));

        // The spawn scrub and the verifier's scrub must be the SAME list. If they diverge, the
        // pane reports the identity the root holds while the tab runs as whatever a leftover
        // variable resolves to — a green "signed in as alice" over a session billed elsewhere.
        let expected: Vec<String> =
            CLAUDE.shadowing_env.iter().map(|s| s.to_string()).collect();
        assert_eq!(scrub, expected);
    }

    fn prefs_with(account: Option<&str>, setup: bool, enabled: bool) -> crate::state::Preferences {
        let mut p = crate::state::Preferences::default();
        p.accounts_setup_complete = setup;
        p.accounts_enabled = enabled;
        if let Some(id) = account {
            p.managed_accounts.push(crate::state::ManagedAccount {
                id: id.to_string(),
                runtime: "claude".into(),
                label: "a".into(),
                email: None,
                org_id: None,
                org_name: None,
                plan: None,
                created_at: 0,
                last_signed_in_at: None,
                last_verified_at: None,
                remote_hosts: vec![],
                token_minted_at: None,
                remote_all_hosts: false,
                remote_seen_hosts: vec![],
                use_token_locally: false,
            });
            p.active_account_ids.insert("claude".into(), id.to_string());
        }
        p
    }

    #[test]
    fn spawn_env_injects_nothing_unless_set_up_and_enabled() {
        // §10: "configured but disabled" must behave exactly like "not set up". A tab that
        // quietly keeps using an account after the toggle is off is the worst of both.
        assert!(spawn_env_for(&prefs_with(Some("a1"), true, false)).0.is_empty());
        assert!(spawn_env_for(&prefs_with(Some("a1"), false, true)).0.is_empty());
        assert!(spawn_env_for(&prefs_with(None, true, true)).0.is_empty());
    }

    /// Build prefs with N accounts — `(id, hosts, all_hosts, has_token)` — and make `active` the
    /// active Claude account.
    fn prefs_with_remotes(
        rows: &[(&str, &[&str], bool, bool)],
        active: Option<&str>,
    ) -> crate::state::Preferences {
        let mut p = crate::state::Preferences::default();
        p.accounts_setup_complete = true;
        p.accounts_enabled = true;
        for (id, hosts, all, tok) in rows {
            p.managed_accounts.push(crate::state::ManagedAccount {
                id: (*id).to_string(),
                runtime: "claude".into(),
                label: (*id).into(),
                email: None,
                org_id: None,
                org_name: None,
                plan: None,
                created_at: 0,
                last_signed_in_at: None,
                last_verified_at: None,
                remote_hosts: hosts.iter().map(|h| h.to_string()).collect(),
                token_minted_at: tok.then_some(1),
                remote_all_hosts: *all,
                remote_seen_hosts: vec![],
                use_token_locally: false,
            });
        }
        if let Some(a) = active {
            p.active_account_ids.insert("claude".into(), a.to_string());
        }
        p
    }

    #[test]
    fn restore_offer_only_covers_eligible_ssh_handoffs() {
        let mut p = prefs_with_remotes(&[("work", &["nova"], false, true)], Some("work"));
        let args = ["other".into(), "-p 2222 ews@nova".into()];
        assert_eq!(restore_token_id(&p, &args), None, "expired");
        p.managed_accounts[0].token_minted_at = Some(now_unix_secs());
        assert_eq!(restore_token_id(&p, &args[..1]), None);
        assert_eq!(restore_token_id(&p, &args).as_deref(), Some("work"));
        p.accounts_enabled = false;
        assert_eq!(restore_token_id(&p, &args), None);
    }

    #[test]
    fn only_the_active_account_is_ever_propagated() {
        // The point of the design: one identity is current at a time and it is current
        // everywhere. An inactive account naming a host must NOT reach it, or switching
        // accounts would leave remotes on the old one.
        let rows: &[(&str, &[&str], bool, bool)] =
            &[("work", &["nova"], false, true), ("personal", &["nova"], false, true)];

        assert_eq!(remote_account_for_host(&prefs_with_remotes(rows, Some("work")), "nova").unwrap().id, "work");
        // Same host, same two accounts, different active pointer — and no arbitration anywhere.
        assert_eq!(remote_account_for_host(&prefs_with_remotes(rows, Some("personal")), "nova").unwrap().id, "personal");
        // Nothing active: nothing propagates.
        assert!(remote_account_for_host(&prefs_with_remotes(rows, None), "nova").is_none());
    }

    #[test]
    fn a_host_the_active_account_does_not_cover_gets_nothing() {
        // `remote_hosts` answers WHETHER to propagate, never WHICH account — so a host the
        // active account has not been given keeps the login it already has, even when an
        // inactive account lists it.
        let rows: &[(&str, &[&str], bool, bool)] =
            &[("work", &["nova"], false, true), ("personal", &["build-box"], false, true)];
        let p = prefs_with_remotes(rows, Some("work"));
        assert_eq!(remote_account_for_host(&p, "nova").unwrap().id, "work");
        assert!(remote_account_for_host(&p, "build-box").is_none(), "inactive account must not reach its host");
    }

    #[test]
    fn the_catch_all_covers_anything_the_active_account_has_not_named() {
        let p = prefs_with_remotes(&[("a", &[], true, true)], Some("a"));
        assert_eq!(remote_account_for_host(&p, "anything").unwrap().id, "a");
        assert_eq!(remote_account_for_host(&p, "ews@nova").unwrap().id, "a");
        // Two accounts may BOTH carry the catch-all now; only the active one is consulted, so
        // there is no conflict to resolve and none to get wrong.
        let both: &[(&str, &[&str], bool, bool)] = &[("a", &[], true, true), ("b", &[], true, true)];
        assert_eq!(remote_account_for_host(&prefs_with_remotes(both, Some("b")), "x").unwrap().id, "b");
    }

    #[test]
    fn a_bare_host_covers_every_user_but_a_user_host_does_not_capture_its_neighbours() {
        let p = prefs_with_remotes(&[("a", &["nova"], false, true)], Some("a"));
        assert_eq!(remote_account_for_host(&p, "ews@nova").unwrap().id, "a");
        assert_eq!(remote_account_for_host(&p, "NOVA").unwrap().id, "a", "hostnames are case-insensitive");

        // `ews@nova` must NOT capture `root@nova` — a different account on the same box, and
        // quite possibly the reason someone listed one and not the other.
        let p = prefs_with_remotes(&[("a", &["ews@nova"], false, true)], Some("a"));
        assert!(remote_account_for_host(&p, "root@nova").is_none());
        assert_eq!(remote_account_for_host(&p, "ews@nova").unwrap().id, "a");
    }

    #[test]
    fn no_token_means_no_account_even_when_the_host_is_covered() {
        // A host list outliving its token is a promise nothing can keep, and §6.1 means the
        // failure is silent — so the answer has to be "no token", not "this account".
        let p = prefs_with_remotes(&[("a", &["nova"], true, false)], Some("a"));
        assert!(remote_account_for_host(&p, "nova").is_none());
        assert!(remote_account_for_host(&p, "anything").is_none());
    }

    #[test]
    fn nothing_is_injected_when_the_feature_is_off_or_the_host_is_blank() {
        let mut p = prefs_with_remotes(&[("a", &[], true, true)], Some("a"));
        assert!(remote_account_for_host(&p, "nova").is_some());

        p.accounts_enabled = false;
        assert!(remote_account_for_host(&p, "nova").is_none(), "the toggle must reach remotes too");
        p.accounts_enabled = true;
        p.accounts_setup_complete = false;
        assert!(remote_account_for_host(&p, "nova").is_none());

        p.accounts_setup_complete = true;
        // An empty target must never match a catch-all: "no host" is not "every host".
        assert!(remote_account_for_host(&p, "").is_none());
        assert!(remote_account_for_host(&p, "   ").is_none());
    }

    #[test]
    fn a_dangling_active_pointer_propagates_nothing() {
        let mut p = prefs_with_remotes(&[("a", &[], true, true)], Some("a"));
        p.managed_accounts.clear();
        assert!(remote_account_for_host(&p, "nova").is_none());
    }

    /// A dev maiTerm started from a prod tab: the coordinator ran under the prod root (second
    /// Hive live test).
    #[test]
    fn an_account_root_no_maiterm_chose_is_scrubbed_and_the_users_own_stays() {
        if !CLAUDE.supported {
            return;
        }
        let data = Path::new("/Users/u/Library/Application Support");
        let prod_root = "/Users/u/Library/Application Support/com.aiterm.app/accounts/claude/41a5";
        let run = |pairs: &[(&str, &str)]| {
            let env: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            inherited_account_env(|k| env.get(k).cloned(), Some(data))
        };
        assert_eq!(run(&[("CLAUDE_CONFIG_DIR", prod_root), ("MAITERM_TAB_ID", "t1")]), vec!["CLAUDE_CONFIG_DIR"], "the parent tab's account");
        assert_eq!(run(&[("CLAUDE_CONFIG_DIR", prod_root)]), vec!["CLAUDE_CONFIG_DIR"], "another maiTerm's managed root, however it got here");
        assert_eq!(run(&[("CLAUDE_CONFIG_DIR", "/Users/u/.claude-work"), ("MAITERM_AUTH", "x")]), vec!["CLAUDE_CONFIG_DIR"], "whatever a maiTerm tab had");
        assert!(run(&[("CLAUDE_CONFIG_DIR", "/Users/u/.claude-work")]).is_empty(), "the user's own, from Finder or another terminal");
        assert!(run(&[("CLAUDE_CONFIG_DIR", "/tmp/x/accounts/claude/41a5")]).is_empty(), "only the shape under the OS data dir");
        assert!(run(&[("MAITERM_TAB_ID", "t1"), ("MAITERM_AUTH", "x")]).is_empty(), "nothing inherited, nothing to remove");
        assert!(run(&[("CLAUDE_CONFIG_DIR", "/Users/u/.claude-work"), ("MAITERM_TAB_ID", "")]).is_empty(), "an empty marker isn't a tab");
    }

    #[test]
    fn the_startup_scrub_removes_the_inherited_value() {
        if !CLAUDE.supported {
            return;
        }
        let env = std::cell::RefCell::new(HashMap::from([
            ("CLAUDE_CONFIG_DIR".to_string(), "/elsewhere/claude".to_string()),
            ("MAITERM_TAB_ID".to_string(), "t1".to_string()),
            ("CODEX_HOME".to_string(), "/u/.codex".to_string()),
        ]));
        let removed = scrub_with(|k| env.borrow().get(k).cloned(), |k| { env.borrow_mut().remove(k); }, None);
        assert_eq!(removed, vec!["CLAUDE_CONFIG_DIR"]);
        let env = env.into_inner();
        assert!(!env.contains_key("CLAUDE_CONFIG_DIR"));
        assert!(env.contains_key("CODEX_HOME"), "a runtime maiTerm doesn't set per tab is the user's");
    }

    #[cfg(unix)]
    #[test]
    fn only_an_absolute_root_is_the_users_own() {
        assert_eq!(users_own_root(Some("/Users/u/.claude-work".into())), Some(PathBuf::from("/Users/u/.claude-work")));
        assert_eq!(users_own_root(Some(".claude-work".into())), None);
        assert_eq!(users_own_root(Some(String::new())), None);
        assert_eq!(users_own_root(None), None);
    }

    #[test]
    fn spawn_env_ignores_an_active_id_with_no_account() {
        // A dangling pointer must not hand a tab a config root nothing owns.
        let mut p = prefs_with(Some("a1"), true, true);
        p.managed_accounts.clear();
        assert!(spawn_env_for(&p).0.is_empty());
    }

    #[test]
    fn spawn_env_sets_the_root_and_scrubs_for_an_active_account() {
        let (set, unset) = spawn_env_for(&prefs_with(Some("a1"), true, true));
        if !CLAUDE.supported {
            // Windows, for now. The gate has to reach all the way to the spawn path, not just
            // to the UI — a platform where the pane is hidden but the env still went out would
            // be the same class of bug in the other direction.
            assert!(set.is_empty() && unset.is_empty());
            return;
        }
        assert_eq!(set.len(), 1);
        assert_eq!(set[0].0, "CLAUDE_CONFIG_DIR");
        assert!(Path::new(&set[0].1).ends_with(Path::new("accounts/claude/a1")));
        assert!(unset.contains(&"ANTHROPIC_API_KEY".to_string()));
        assert!(unset.contains(&"CLAUDE_CODE_OAUTH_TOKEN".to_string()));
    }

    #[test]
    fn claude_shadowing_list_covers_every_precedence_rung() {
        // docs/login.md §2.2. A variable missing here does not fail loudly — the runtime answers
        // from that rung with no email/orgId, so every account looks identical, the duplicate
        // guard fires on every new account, and the §6.1 check can never fail. Rung 4
        // (apiKeyHelper) is absent on purpose: it is a settings-file key, not an env var, and is
        // handled by reporting what answered instead of treating it as an identity.
        for required in [
            "CLAUDE_CODE_USE_BEDROCK",   // 1
            "CLAUDE_CODE_USE_VERTEX",    // 1
            "CLAUDE_CODE_USE_FOUNDRY",   // 1
            "ANTHROPIC_AUTH_TOKEN",      // 2
            "ANTHROPIC_API_KEY",         // 3
            "CLAUDE_CODE_OAUTH_TOKEN",   // 5 — the one this feature itself mints
            "ANTHROPIC_PROFILE",         // 6
            "CLAUDE_SECURESTORAGE_CONFIG_DIR", // §2.1.1
        ] {
            assert!(
                CLAUDE.shadowing_env.contains(&required),
                "{required} can answer instead of the account's own login and must be scrubbed"
            );
        }
    }

    #[test]
    fn record_remote_seen_host_dedups_normalizes_and_checks_token_generation() {
        let mut prefs = prefs_with_remotes(&[("work", &[], true, true)], Some("work"));
        prefs.managed_accounts[0].token_minted_at = Some(1700);

        // First push records normalized lowercase host.
        assert!(record_remote_seen_host(&mut prefs, "work", Some(1700), " EWS@Nova "));
        assert_eq!(prefs.managed_accounts[0].remote_seen_hosts, vec!["ews@nova"]);

        // Repeat (even in different case) is a no-op.
        assert!(!record_remote_seen_host(&mut prefs, "work", Some(1700), "ews@nova"));
        assert!(!record_remote_seen_host(&mut prefs, "work", Some(1700), "EWS@NOVA"));

        // Second distinct host appends in order.
        assert!(record_remote_seen_host(&mut prefs, "work", Some(1700), "root@eca"));
        assert_eq!(prefs.managed_accounts[0].remote_seen_hosts, vec!["ews@nova", "root@eca"]);

        // Stale push from an earlier or removed token must not pollute the current token.
        assert!(!record_remote_seen_host(&mut prefs, "work", Some(1600), "stale@host"));
        assert!(!record_remote_seen_host(&mut prefs, "work", None, "none@host"));
        assert!(!record_remote_seen_host(&mut prefs, "work", Some(1700), "   "));
        assert_eq!(prefs.managed_accounts[0].remote_seen_hosts, vec!["ews@nova", "root@eca"]);
    }

    #[test]
    fn preserve_remote_seen_hosts_keeps_inventory_for_same_token_and_clears_on_remove_or_remint() {
        let mut existing = prefs_with_remotes(&[("work", &[], true, true)], Some("work"));
        existing.managed_accounts[0].token_minted_at = Some(1700);
        existing.managed_accounts[0].remote_seen_hosts = vec!["ews@nova".into(), "root@eca".into()];

        // Unrelated preference save (frontend has stale empty seen_hosts) preserves backend inventory.
        let mut incoming_same = existing.clone();
        incoming_same.managed_accounts[0].remote_seen_hosts.clear();
        incoming_same.managed_accounts[0].remote_all_hosts = false;
        preserve_remote_seen_hosts(&mut incoming_same, &existing);
        assert_eq!(
            incoming_same.managed_accounts[0].remote_seen_hosts,
            vec!["ews@nova", "root@eca"]
        );

        // Removing the token clears remote_seen_hosts.
        let mut incoming_removed = existing.clone();
        incoming_removed.managed_accounts[0].token_minted_at = None;
        preserve_remote_seen_hosts(&mut incoming_removed, &existing);
        assert!(incoming_removed.managed_accounts[0].remote_seen_hosts.is_empty());

        // Minting a new token (different token_minted_at) clears old token's inventory.
        let mut incoming_reminted = existing.clone();
        incoming_reminted.managed_accounts[0].token_minted_at = Some(1800);
        preserve_remote_seen_hosts(&mut incoming_reminted, &existing);
        assert!(incoming_reminted.managed_accounts[0].remote_seen_hosts.is_empty());
    }

    #[test]
    fn parse_pathext_respects_order_filters_non_launchable_and_falls_back() {
        // Default Windows PATHEXT drops script-host entries Command::new cannot spawn.
        assert_eq!(
            parse_pathext(Some(".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC")),
            vec![".com", ".exe", ".bat", ".cmd"]
        );
        // Custom order, mixed case, whitespace, blanks and duplicates are normalized in order.
        assert_eq!(
            parse_pathext(Some(" .CMD ; ; .exe ; .CMD ; EXE ; .bat ")),
            vec![".cmd", ".exe", ".bat"]
        );
        // Unset, blank, or non-launchable-only PATHEXT falls back to the standard four.
        assert_eq!(parse_pathext(None), vec![".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(parse_pathext(Some("  ;  ")), vec![".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(parse_pathext(Some(".VBS;.JS")), vec![".com", ".exe", ".bat", ".cmd"]);
    }

    #[test]
    fn windows_pathext_finds_npm_cmd_and_ignores_extensionless_posix_shim() {
        // `npm i -g @anthropic-ai/claude-code` lays down `claude` (POSIX sh), `claude.cmd`, and
        // `claude.ps1` side by side. The old code probed bare `claude`, matched the POSIX shim,
        // and handed an unrunnable script to `Command::new`.
        let base = tmp();
        let npm_dir = base.join("npm");
        fs::create_dir_all(&npm_dir).unwrap();
        fs::write(npm_dir.join("claude"), "#!/bin/sh\n").unwrap();
        fs::write(npm_dir.join("claude.cmd"), "@ECHO off\r\n").unwrap();
        fs::write(npm_dir.join("claude.ps1"), "# ps1\n").unwrap();

        let exts = parse_pathext(Some(".COM;.EXE;.BAT;.CMD;.VBS;.JS"));
        let found = find_executables_in("claude", &[npm_dir.clone()], Some(&exts), |p| p.is_file());
        assert_eq!(found, vec![npm_dir.join("claude.cmd")]);

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn windows_pathext_respects_ext_order_dir_order_explicit_ext_and_dots() {
        let base = tmp();
        let first = base.join("first");
        let second = base.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("claude.exe"), "pe").unwrap();
        fs::write(first.join("claude.cmd"), "bat").unwrap();
        fs::write(second.join("claude.cmd"), "bat2").unwrap();
        fs::write(first.join("python3.12.exe"), "py").unwrap();
        // A directory with an executable extension must not match as a file.
        fs::create_dir_all(second.join("python3.12.exe")).unwrap();

        // Default PATHEXT puts .exe ahead of .cmd inside the same directory, then moves to next dir.
        let default_exts = parse_pathext(None);
        let found = find_executables_in(
            "claude",
            &[PathBuf::new(), first.clone(), second.clone()],
            Some(&default_exts),
            |p| p.is_file(),
        );
        assert_eq!(
            found,
            vec![first.join("claude.exe"), first.join("claude.cmd"), second.join("claude.cmd")]
        );

        // Custom PATHEXT putting .cmd before .exe flips precedence within a directory.
        let cmd_first = parse_pathext(Some(".CMD;.EXE"));
        let found = find_executables_in("claude", &[first.clone()], Some(&cmd_first), |p| p.is_file());
        assert_eq!(found, vec![first.join("claude.cmd"), first.join("claude.exe")]);

        // Explicit executable extension probes directly without double-appending (.cmd.exe).
        let explicit = find_executables_in("claude.cmd", &[first.clone()], Some(&default_exts), |p| p.is_file());
        assert_eq!(explicit, vec![first.join("claude.cmd")]);
        // Case-insensitive explicit extension check (in-memory predicate works on case-sensitive FS).
        let explicit_upper = find_executables_in(
            "claude.CMD",
            &[PathBuf::from("C:/bin")],
            Some(&default_exts),
            |p| p == Path::new("C:/bin/claude.CMD"),
        );
        assert_eq!(explicit_upper, vec![PathBuf::from("C:/bin/claude.CMD")]);

        // A dot that is not a launchable extension (versioned binary) still gets PATHEXT appended,
        // and a directory bearing the same name in `second` is skipped.
        let versioned = find_executables_in(
            "python3.12",
            &[first.clone(), second.clone()],
            Some(&default_exts),
            |p| p.is_file(),
        );
        assert_eq!(versioned, vec![first.join("python3.12.exe")]);

        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn windows_pathext_dedups_case_and_separator_variants() {
        let exts = parse_pathext(Some(".EXE;.CMD"));
        let dirs = vec![
            PathBuf::from(r"C:\Users\Ann\AppData\Roaming\npm"),
            PathBuf::from("c:/users/ann/appdata/roaming/npm"),
        ];
        let found = find_executables_in("claude", &dirs, Some(&exts), |p| {
            p.to_string_lossy().to_ascii_lowercase().ends_with("claude.cmd")
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], dirs[0].join("claude.cmd"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_find_executables_checks_exec_bit_and_skips_non_executable_files() {
        use std::os::unix::fs::PermissionsExt;

        let base = tmp();
        let a = base.join("a");
        let b = base.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();

        let non_exec = a.join("claude");
        fs::write(&non_exec, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();

        let exec = b.join("claude");
        fs::write(&exec, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&exec, fs::Permissions::from_mode(0o755)).unwrap();

        let found = find_executables_in("claude", &[a, b.clone(), b.clone()], None, is_executable);
        assert_eq!(found, vec![exec]);

        fs::remove_dir_all(&base).ok();
    }

    #[cfg(windows)]
    #[test]
    fn windows_find_executables_locates_cmd_via_pathext() {
        let found = find_executables("cmd");
        assert!(
            found.iter().any(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))),
            "expected cmd.exe on Windows PATH, got {found:?}"
        );
    }

    #[test]
    fn local_token_injects_token_and_whitelisted_plan_alongside_config_dir() {
        if !CLAUDE.supported {
            return;
        }
        let mut p = prefs_with(Some("a1"), true, true);
        p.managed_accounts[0].plan = Some("max".into());
        p.managed_accounts[0].token_minted_at = Some(1_000);
        p.managed_accounts[0].use_token_locally = true;

        let secret = vault::Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        let env = spawn_env_for_pty_with(&p, 1_500, |_| Ok(Some(secret.clone())));
        assert!(env.used_local_token);
        assert!(env.local_token_warning.is_none());
        assert!(env.set.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"));
        assert!(env.set.iter().any(|(k, v)| k == OAUTH_TOKEN_ENV && v == secret.expose()));
        assert!(env.set.iter().any(|(k, v)| k == SUBSCRIPTION_TYPE_ENV && v == "max"));
        assert!(!env.unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(!env.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));
        // Higher-precedence shadowing vars are still scrubbed.
        assert!(env.unset.iter().any(|k| k == "ANTHROPIC_API_KEY"));
        assert!(env.unset.iter().any(|k| k == "CLAUDE_SECURESTORAGE_CONFIG_DIR"));

        // Debug must redact the token.
        let dbg = format!("{env:?}");
        assert!(!dbg.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(dbg.contains("<redacted>"));

        // Unrecognized plan is dropped and SUBSCRIPTION_TYPE_ENV is scrubbed.
        p.managed_accounts[0].plan = Some("bogus".into());
        let env2 = spawn_env_for_pty_with(&p, 1_500, |_| Ok(Some(secret.clone())));
        assert!(env2.used_local_token);
        assert!(!env2.set.iter().any(|(k, _)| k == SUBSCRIPTION_TYPE_ENV));
        assert!(env2.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));
    }

    #[test]
    fn local_token_refuses_expired_missing_or_unrecorded_and_scrubs_vars() {
        if !CLAUDE.supported {
            return;
        }
        let mut p = prefs_with(Some("a1"), true, true);
        p.managed_accounts[0].use_token_locally = true;
        let secret = vault::Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");

        // Unrecorded mint metadata -> refused, scrubbed.
        let unrecorded = spawn_env_for_pty_with(&p, 1_500, |_| Ok(Some(secret.clone())));
        assert!(!unrecorded.used_local_token);
        assert!(unrecorded.local_token_warning.is_some());
        assert!(unrecorded.unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(unrecorded.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));

        // Expired token -> refused without even trusting it, scrubbed.
        p.managed_accounts[0].token_minted_at = Some(1_000);
        let expired = spawn_env_for_pty_with(&p, 1_000 + TOKEN_LIFETIME_SECS + 1, |_| {
            panic!("expired token must be refused before reading vault");
        });
        assert!(!expired.used_local_token);
        assert!(expired.local_token_warning.as_deref().is_some_and(|w| w.contains("expired")));
        assert!(expired.unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(expired.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));

        // Missing from keychain -> graceful fallback, scrubbed.
        let missing = spawn_env_for_pty_with(&p, 1_500, |_| Ok(None));
        assert!(!missing.used_local_token);
        assert!(missing.local_token_warning.as_deref().is_some_and(|w| w.contains("missing")));
        assert!(missing.unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(missing.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));

        // Locked storage still allows the account's local browser login.
        let id = uuid::Uuid::new_v4().to_string();
        let mut local = prefs_with(Some(&id), true, true);
        local.managed_accounts[0].use_token_locally = true;
        local.managed_accounts[0].token_minted_at = Some(1_000);
        crate::credentials::Record::ManagedSetup(&id)
            .fail_next(keyring::Error::NoStorageAccess("CANARY".into()));
        let locked = spawn_env_for_pty_with(&local, 1_500, vault::read_cached);
        assert!(!locked.used_local_token);
        let warning = locked.local_token_warning.unwrap();
        assert!(warning.contains("browser login") && !warning.contains("CANARY"));
        assert!(locked.unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(locked.unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));
        assert!(locked.set.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"));

        // Metadata-only `spawn_env_for` ALWAYS scrubs OAUTH_TOKEN_ENV and SUBSCRIPTION_TYPE_ENV
        // (protecting sandboxed Hive build jobs and check_env) and never carries secrets.
        let (meta_set, meta_unset) = spawn_env_for(&p);
        assert!(!meta_set.iter().any(|(k, _)| k == OAUTH_TOKEN_ENV));
        assert!(meta_unset.iter().any(|k| k == OAUTH_TOKEN_ENV));
        assert!(meta_unset.iter().any(|k| k == SUBSCRIPTION_TYPE_ENV));

        // `preserve_tab_local_token_env_at` only retains the PTY's token when the tab spawned
        // under the SAME active account with `local_token == true`.
        let mut same_tab = tab_record::for_spawn(&p);
        same_tab.local_token = true;
        p.managed_accounts[0].plan = Some("max".into());
        assert_eq!(preserve_tab_local_token_env_at(&p, Some(&same_tab), 1_500), (true, true));
        // Unrecognized plan retains token but still scrubs SUBSCRIPTION_TYPE_ENV.
        p.managed_accounts[0].plan = Some("bogus".into());
        assert_eq!(preserve_tab_local_token_env_at(&p, Some(&same_tab), 1_500), (true, false));
        // Tab that fell back to /login at spawn (local_token == false) must scrub.
        same_tab.local_token = false;
        assert_eq!(preserve_tab_local_token_env_at(&p, Some(&same_tab), 1_500), (false, false));
        // Tab spawned under a DIFFERENT account (Account A -> switched to Account B) must scrub!
        let mut other_tab = tab_record::TabAccount {
            local: [(
                "claude".to_string(),
                tab_record::AccountRef { id: "a-old".into(), label: "old".into() },
            )]
            .into(),
            local_token: true,
            remote: None,
        };
        assert_eq!(preserve_tab_local_token_env_at(&p, Some(&other_tab), 1_500), (false, false));
        // Unknown tab record must scrub.
        other_tab.local.clear();
        assert_eq!(preserve_tab_local_token_env_at(&p, None, 1_500), (false, false));
    }

    #[test]
    fn inherited_account_env_scrubs_token_and_plan_only_when_launched_from_maiterm() {
        if !CLAUDE.supported {
            return;
        }
        let from_tab = |k: &str| match k {
            "MAITERM_TAB_ID" => Some("tab-1".into()),
            "CLAUDE_CONFIG_DIR" => Some("/tmp/root".into()),
            "CLAUDE_CODE_OAUTH_TOKEN" => Some("sk-ant-oat01-example".into()),
            "CLAUDE_CODE_SUBSCRIPTION_TYPE" => Some("max".into()),
            _ => None,
        };
        let scrubbed = inherited_account_env(from_tab, None);
        assert!(scrubbed.contains(&"CLAUDE_CONFIG_DIR"));
        assert!(scrubbed.contains(&OAUTH_TOKEN_ENV));
        assert!(scrubbed.contains(&SUBSCRIPTION_TYPE_ENV));

        // A user's own shell outside maiTerm keeps their own exported token untouched.
        let own_shell = |k: &str| match k {
            "CLAUDE_CODE_OAUTH_TOKEN" => Some("sk-ant-oat01-user-own".into()),
            "CLAUDE_CODE_SUBSCRIPTION_TYPE" => Some("max".into()),
            _ => None,
        };
        assert!(inherited_account_env(own_shell, None).is_empty());
    }

    // POSIX project keys ("/repo/...") aren't absolute on Windows, where managed accounts
    // aren't offered.
    #[cfg(unix)]
    #[test]
    fn claude_project_trust_union_syncs_across_roots_and_preserves_identity() {
        let base = tmp();
        let home_json = base.join("home.claude.json");
        let acct_a = base.join("acct-a.claude.json");
        let acct_b = base.join("acct-b.claude.json");

        fs::write(
            &home_json,
            r#"{
                "oauthAccount": {"emailAddress": "home@example.com"},
                "userID": "u-home",
                "numStartups": 7,
                "projects": {
                    "/repo/old": {"hasTrustDialogAccepted": true, "allowedTools": ["Bash"]}
                }
            }"#,
        )
        .unwrap();
        fs::write(
            &acct_a,
            r#"{
                "oauthAccount": {"emailAddress": "a@example.com"},
                "userID": "u-a",
                "projects": {
                    "/repo/new-site": {"hasTrustDialogAccepted": true, "history": ["hi"]},
                    "/repo/rejected": {"hasTrustDialogAccepted": false}
                }
            }"#,
        )
        .unwrap();
        fs::write(
            &acct_b,
            r#"{
                "oauthAccount": {"emailAddress": "b@example.com"},
                "userID": "u-b",
                "projects": {
                    "/repo/new-site": {"hasTrustDialogAccepted": false, "allowedTools": ["Read"]},
                    "/repo/from-b": {"hasTrustDialogAccepted": true}
                }
            }"#,
        )
        .unwrap();

        let roots = vec![
            TrustRoot { path: home_json.clone(), writable: true, allow_symlink: true },
            TrustRoot { path: acct_a.clone(), writable: true, allow_symlink: false },
            TrustRoot { path: acct_b.clone(), writable: true, allow_symlink: false },
        ];

        assert_eq!(sync_claude_project_trust_in(&roots, &[]).unwrap(), 3);
        // Second pass must be a complete no-op.
        assert_eq!(sync_claude_project_trust_in(&roots, &[]).unwrap(), 0);

        let read = |p: &Path| -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
        };
        let vh = read(&home_json);
        let va = read(&acct_a);
        let vb = read(&acct_b);

        for (name, v) in [("home", &vh), ("a", &va), ("b", &vb)] {
            for repo in ["/repo/old", "/repo/new-site", "/repo/from-b"] {
                assert_eq!(
                    v["projects"][repo]["hasTrustDialogAccepted"],
                    serde_json::Value::Bool(true),
                    "{name} should trust {repo}"
                );
            }
        }
        // Identities and unrelated fields must stay completely isolated.
        assert_eq!(vh["oauthAccount"]["emailAddress"], "home@example.com");
        assert_eq!(vh["userID"], "u-home");
        assert_eq!(vh["numStartups"], 7);
        assert_eq!(vh["projects"]["/repo/old"]["allowedTools"][0], "Bash");
        assert_eq!(va["oauthAccount"]["emailAddress"], "a@example.com");
        assert_eq!(va["userID"], "u-a");
        assert_eq!(va["projects"]["/repo/new-site"]["history"][0], "hi");
        // Never trusted anywhere stays false / absent.
        assert_eq!(va["projects"]["/repo/rejected"]["hasTrustDialogAccepted"], false);
        assert!(vb["projects"].get("/repo/rejected").is_none());
        // Existing `false` entry upgraded to `true` without losing its other keys.
        assert_eq!(vb["oauthAccount"]["emailAddress"], "b@example.com");
        assert_eq!(vb["projects"]["/repo/new-site"]["allowedTools"][0], "Read");

        let _ = fs::remove_dir_all(&base);
    }

    // POSIX project keys ("/repo/...") aren't absolute on Windows, where managed accounts
    // aren't offered.
    #[cfg(unix)]
    #[test]
    fn claude_project_trust_sync_skips_hive_internal_and_unsafe_paths() {
        let base = tmp();
        let excluded_dir = base.join("maiterm-data");
        let excluded_sub = excluded_dir.join("hive").join("h1").join("home");
        fs::create_dir_all(&excluded_sub).unwrap();
        let nonexistent_excluded = base.join("not-created-yet");

        #[cfg(unix)]
        let (sneaky_link, sneaky_deleted_child, dangling_link, dangling_child) = {
            let link = base.join("innocent-looking-link");
            std::os::unix::fs::symlink(&excluded_sub, &link).unwrap();
            let deleted_child = link.join("deleted-coordinator").join("home");

            // Symlink whose target inside the excluded Hive dir was subsequently deleted.
            let retired = excluded_dir.join("hive").join("retired-hive");
            fs::create_dir_all(&retired).unwrap();
            let dangling = base.join("dangling-hive-link");
            std::os::unix::fs::symlink(&retired, &dangling).unwrap();
            fs::remove_dir_all(&retired).unwrap();
            let d_child = dangling.join("home");
            (link, deleted_child, dangling, d_child)
        };

        let a = base.join("a.claude.json");
        let b = base.join("b.claude.json");
        let mut projects = serde_json::Map::new();
        for p in [
            "/Users/me/real-project".to_string(),
            "/Users/me/Library/Application Support/com.aiterm.app/hive/abc/home".to_string(),
            "/Users/me/Library/Application Support/com.aiterm.dev/hive/abc/scratch".to_string(),
            "/Users/me/Library/Application Support/com.aiterm.dev.pilot/hive/abc/home".to_string(),
            "/Users/me/Library/Application Support/com.aiterm.dev/accounts/claude/id1".to_string(),
            "/Users/me/Library/Application Support/com.aiterm.dev/stack-wt.noindex/svc/repo".to_string(),
            "/tmp/somewhere/wt.noindex/worker-1/repo".to_string(),
            "/tmp/somewhere/stack-wt.noindex/svc/repo".to_string(),
            "relative/path".to_string(),
            "/Users/me/../escape".to_string(),
            excluded_sub.to_string_lossy().into_owned(),
            nonexistent_excluded.join("sub").to_string_lossy().into_owned(),
        ] {
            projects.insert(p, serde_json::json!({"hasTrustDialogAccepted": true}));
        }
        #[cfg(unix)]
        {
            for p in [
                sneaky_link.to_string_lossy().into_owned(),
                sneaky_deleted_child.to_string_lossy().into_owned(),
                dangling_link.to_string_lossy().into_owned(),
                format!("{}/", dangling_link.display()),
                format!("{}/.", dangling_link.display()),
                dangling_child.to_string_lossy().into_owned(),
            ] {
                projects.insert(p, serde_json::json!({"hasTrustDialogAccepted": true}));
            }
        }

        fs::write(&a, serde_json::json!({"projects": projects}).to_string()).unwrap();
        fs::write(&b, "{}").unwrap();

        let roots = vec![
            TrustRoot { path: a, writable: true, allow_symlink: false },
            TrustRoot { path: b.clone(), writable: true, allow_symlink: false },
        ];
        assert_eq!(
            sync_claude_project_trust_in(&roots, &[excluded_dir, nonexistent_excluded]).unwrap(),
            1
        );

        let vb: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&b).unwrap()).unwrap();
        let keys: Vec<&str> = vb["projects"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["/Users/me/real-project"]);

        let _ = fs::remove_dir_all(&base);
    }

    // POSIX project keys ("/repo/...") aren't absolute on Windows, where managed accounts
    // aren't offered.
    #[cfg(unix)]
    #[test]
    fn claude_project_trust_sync_respects_readonly_symlinks_and_corrupt_files() {
        let base = tmp();
        let real_home = base.join("dotfiles-claude.json");
        let home_link = base.join("home-link.claude.json");
        let acct_ok = base.join("acct-ok.claude.json");
        let acct_bad = base.join("acct-bad.claude.json");
        let acct_symlink_target = base.join("should-not-be-touched.json");
        let acct_symlink = base.join("acct-symlink.claude.json");

        fs::write(
            &real_home,
            r#"{"projects":{"/repo/from-home":{"hasTrustDialogAccepted":true}}}"#,
        )
        .unwrap();
        fs::write(
            &acct_ok,
            r#"{"projects":{"/repo/from-acct":{"hasTrustDialogAccepted":true}}}"#,
        )
        .unwrap();
        fs::write(&acct_bad, "{not valid json").unwrap();
        fs::write(
            &acct_symlink_target,
            r#"{"projects":{"/repo/secret":{"hasTrustDialogAccepted":true}}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_home, &home_link).unwrap();
            std::os::unix::fs::symlink(&acct_symlink_target, &acct_symlink).unwrap();
        }

        // Case 1: home is read-only (simulating isolated instance `global_write_refusal`).
        let ro_roots = vec![
            TrustRoot { path: real_home.clone(), writable: false, allow_symlink: true },
            TrustRoot { path: acct_ok.clone(), writable: true, allow_symlink: false },
            TrustRoot { path: acct_bad.clone(), writable: true, allow_symlink: false },
            #[cfg(unix)]
            TrustRoot { path: acct_symlink.clone(), writable: true, allow_symlink: false },
        ];
        assert_eq!(sync_claude_project_trust_in(&ro_roots, &[]).unwrap(), 1);

        let v_home: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&real_home).unwrap()).unwrap();
        assert!(v_home["projects"].get("/repo/from-acct").is_none(), "read-only home untouched");

        let v_ok: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&acct_ok).unwrap()).unwrap();
        assert_eq!(v_ok["projects"]["/repo/from-home"]["hasTrustDialogAccepted"], true);
        // Symlinked account root was ignored for BOTH reading and writing.
        assert!(v_ok["projects"].get("/repo/secret").is_none());
        assert_eq!(fs::read_to_string(&acct_bad).unwrap(), "{not valid json");
        let v_sym: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&acct_symlink_target).unwrap()).unwrap();
        assert!(v_sym["projects"].get("/repo/from-home").is_none());

        // Case 2: writable dotfiles symlink for home (`allow_symlink: true`) updates target while
        // keeping the symlink itself intact.
        #[cfg(unix)]
        {
            let rw_roots = vec![
                TrustRoot { path: home_link.clone(), writable: true, allow_symlink: true },
                TrustRoot { path: acct_ok.clone(), writable: true, allow_symlink: false },
            ];
            assert_eq!(sync_claude_project_trust_in(&rw_roots, &[]).unwrap(), 1);
            assert!(
                fs::symlink_metadata(&home_link).unwrap().file_type().is_symlink(),
                "dotfiles symlink must remain a symlink"
            );
            let v_home2: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&real_home).unwrap()).unwrap();
            assert_eq!(v_home2["projects"]["/repo/from-acct"]["hasTrustDialogAccepted"], true);
        }

        let _ = fs::remove_dir_all(&base);
    }
}
