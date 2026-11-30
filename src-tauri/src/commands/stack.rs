//! Workspace stack — the suggester and repo stack files (docs/stack.md §8, §15).
//!
//! `suggest_stack(cwd)` reads the files a project already uses to say what it runs and
//! offers rows to import: `maiterm.yml` / `solo.yml` first, then `package.json` scripts,
//! a `Procfile`, compose services, `justfile` recipes and `Makefile` targets. No shell-outs,
//! no YAML crate, and filesystem work runs on the blocking pool.

use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use tauri::{State, WebviewWindow};

use crate::stack::repo_file::{
    self, DetectedRepoStack, ExportServiceChoice, RepoFileKind, SaveStackPreview,
    MAITERM_FILE_NAMES, SOLO_FILE_NAMES,
};
use crate::state::{AppState, Service};

#[derive(Debug, Clone, Serialize)]
pub struct StackSuggestion {
    pub name: String,
    pub command: String,
    pub cwd: String,
    /// Where it came from, for the checklist: "maiterm.yml", "solo.yml", "package.json",
    /// "Procfile", "compose", "justfile", "Makefile".
    pub source: String,
    /// Pre-ticked in the import checklist: declared repo stack rows, or dev/start-shaped ones.
    pub recommended: bool,
    /// Optional metadata carried by `maiterm.yml` / `solo.yml` declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_pattern: Option<String>,
}

fn plain_suggestion(
    name: String,
    command: String,
    cwd: String,
    source: impl Into<String>,
    recommended: bool,
) -> StackSuggestion {
    StackSuggestion {
        name,
        command,
        cwd,
        source: source.into(),
        recommended,
        env: Vec::new(),
        auto_start: None,
        restart: None,
        ready_pattern: None,
    }
}

fn from_repo_file(
    dir: &Path,
    names: &[&str],
    kind: RepoFileKind,
    recommend: bool,
    seen: &mut HashSet<String>,
    out: &mut Vec<StackSuggestion>,
) -> bool {
    for &file in names {
        let Some(text) = repo_file::read_repo_file_bounded(&dir.join(file)) else { continue };
        let parsed = repo_file::parse_repo_stack(&text, kind);
        let mut added = false;
        for svc in parsed {
            let Some(resolved_cwd) = repo_file::resolve_repo_cwd(dir, svc.rel_cwd.as_deref()) else {
                continue;
            };
            let norm = Service::normalize_name(&svc.name);
            if !seen.insert(norm) {
                continue;
            }
            out.push(StackSuggestion {
                name: svc.name,
                command: svc.command,
                cwd: resolved_cwd.display().to_string(),
                source: file.to_string(),
                recommended: recommend,
                env: svc.env,
                auto_start: svc.auto_start,
                restart: svc.restart,
                ready_pattern: svc.ready_pattern,
            });
            added = true;
        }
        if added {
            return true;
        }
    }
    false
}

fn looks_like_a_service(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["dev", "start", "serve", "watch", "storybook", "preview", "run", "up"]
        .iter()
        .any(|k| n == *k || n.starts_with(&format!("{k}:")) || n.starts_with(&format!("{k}-")) || n.ends_with(&format!(":{k}")) || n.ends_with(&format!("-{k}")))
}

fn is_recommended(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "dev" || n == "start" || n == "serve" || n == "up"
}

fn package_manager(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        "bun"
    } else if dir.join("yarn.lock").exists() {
        "yarn"
    } else {
        "npm"
    }
}

fn from_package_json(dir: &Path, out: &mut Vec<StackSuggestion>) {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else { return };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let Some(scripts) = json.get("scripts").and_then(|s| s.as_object()) else { return };
    let pm = package_manager(dir);
    for (name, _) in scripts {
        if !looks_like_a_service(name) {
            continue;
        }
        out.push(plain_suggestion(
            name.clone(),
            format!("{pm} run {name}"),
            dir.display().to_string(),
            "package.json",
            is_recommended(name),
        ));
    }
}

fn from_procfile(dir: &Path, out: &mut Vec<StackSuggestion>) {
    let Ok(text) = std::fs::read_to_string(dir.join("Procfile")) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, cmd)) = line.split_once(':') else { continue };
        let (name, cmd) = (name.trim(), cmd.trim());
        if name.is_empty() || cmd.is_empty() {
            continue;
        }
        out.push(plain_suggestion(
            name.to_string(),
            cmd.to_string(),
            dir.display().to_string(),
            "Procfile",
            true,
        ));
    }
}

/// Top-level `services:` keys of a compose file, without a YAML parser: the block's direct
/// children are the lines indented by exactly one level that end in `:`.
fn compose_services(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_services = false;
    let mut child_indent: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            in_services = line.trim_end_matches(':') == "services" && line.ends_with(':');
            child_indent = None;
            continue;
        }
        if !in_services {
            continue;
        }
        let ci = *child_indent.get_or_insert(indent);
        if indent == ci {
            if let Some(name) = line.trim().strip_suffix(':') {
                if !name.is_empty() && !name.contains(' ') {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

fn from_compose(dir: &Path, out: &mut Vec<StackSuggestion>) {
    for file in ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"] {
        let Ok(text) = std::fs::read_to_string(dir.join(file)) else { continue };
        let names = compose_services(&text);
        if names.is_empty() {
            return;
        }
        for name in &names {
            out.push(plain_suggestion(
                name.clone(),
                format!("docker compose up {name}"),
                dir.display().to_string(),
                "compose",
                false,
            ));
        }
        out.push(plain_suggestion(
            "compose".into(),
            "docker compose up".into(),
            dir.display().to_string(),
            "compose",
            true,
        ));
        return;
    }
}

/// `name:` / `name args:` at column 0 — justfile recipes and Makefile targets share the shape.
fn recipe_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in text.lines() {
        if line.starts_with(|c: char| c.is_whitespace()) || line.starts_with('#') || line.starts_with('.') {
            continue;
        }
        let Some((head, _)) = line.split_once(':') else { continue };
        if head.contains('=') {
            continue;
        }
        let name = head.split_whitespace().next().unwrap_or("").trim();
        if name.is_empty() || name.contains('$') || name.contains('%') || name.contains('(') {
            continue;
        }
        names.push(name.to_string());
    }
    names
}

fn from_recipes(dir: &Path, file: &str, runner: &str, source: &str, out: &mut Vec<StackSuggestion>) {
    let Ok(text) = std::fs::read_to_string(dir.join(file)) else { return };
    for name in recipe_names(&text) {
        if !looks_like_a_service(&name) {
            continue;
        }
        out.push(plain_suggestion(
            name.clone(),
            format!("{runner} {name}"),
            dir.display().to_string(),
            source,
            is_recommended(&name),
        ));
    }
}

pub fn suggest_for_dir(dir: &Path) -> Vec<StackSuggestion> {
    let mut out = Vec::new();
    let mut declared_names = HashSet::new();
    let has_maiterm = from_repo_file(
        dir,
        MAITERM_FILE_NAMES,
        RepoFileKind::Maiterm,
        true,
        &mut declared_names,
        &mut out,
    );
    let has_solo = from_repo_file(
        dir,
        SOLO_FILE_NAMES,
        RepoFileKind::Solo,
        !has_maiterm,
        &mut declared_names,
        &mut out,
    );
    let has_repo_file = has_maiterm || has_solo;

    let mut fallback = Vec::new();
    from_package_json(dir, &mut fallback);
    from_procfile(dir, &mut fallback);
    from_compose(dir, &mut fallback);
    from_recipes(dir, "justfile", "just", "justfile", &mut fallback);
    from_recipes(dir, "Justfile", "just", "justfile", &mut fallback);
    from_recipes(dir, "Makefile", "make", "Makefile", &mut fallback);

    // When `maiterm.yml` or `solo.yml` already declared the project's stack, keep
    // heuristic entries below unticked and drop exact normalized-name duplicates so
    // Import pre-ticks the declared stack cleanly.
    for mut item in fallback {
        if has_repo_file {
            if declared_names.contains(&Service::normalize_name(&item.name)) {
                continue;
            }
            item.recommended = false;
        }
        out.push(item);
    }
    out
}

#[tauri::command]
pub async fn suggest_stack(cwd: String) -> Result<Vec<StackSuggestion>, String> {
    // The modal prefills the tab's cwd as displayed (`~/…`) and people type it the same
    // way; `Path` does not expand it, and the rows carry this dir as their service cwd.
    let cwd = Service::expand_cwd(&cwd);
    tauri::async_runtime::spawn_blocking(move || suggest_for_dir(Path::new(&cwd)))
        .await
        .map_err(|e| format!("suggester failed to run: {e}"))
}

/// Detect a `maiterm.yml` or `solo.yml` in `cwd` (walking up to the git root) so an
/// empty-stack workspace can offer a one-click import without watching files or overriding state.
/// Ignores remote OSC 7 hostnames (matching `filetree::place::osc_is_local`) while accepting
/// local shells that report the machine's own hostname in OSC 7.
#[tauri::command]
pub async fn detect_repo_stack_file(
    cwd: String,
    cwd_host: Option<String>,
) -> Result<Option<DetectedRepoStack>, String> {
    let cwd = Service::expand_cwd(&cwd);
    if cwd.is_empty() {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let local_host = crate::filetree::place::local_hostname();
        if !crate::filetree::place::osc_is_local(cwd_host.as_deref(), &local_host) {
            return None;
        }
        repo_file::detect_repo_stack(Path::new(&cwd))
    })
    .await
    .map_err(|e| format!("repo stack detection failed: {e}"))
}

fn workspace_stack_snapshot(
    state: &Arc<AppState>,
    window_label: &str,
    workspace_id: &str,
) -> Result<(Vec<Service>, Vec<String>), String> {
    let data = state.app_data.read();
    let ws = data
        .window(window_label)
        .and_then(|w| w.workspaces.iter().find(|ws| ws.id == workspace_id))
        .ok_or_else(|| "Workspace not found".to_string())?;
    let mut candidate_dirs: Vec<String> = ws
        .stack
        .iter()
        .filter(|s| !s.is_job() && s.shared_from.is_none() && !s.cwd.is_empty())
        .map(|s| s.cwd.clone())
        .collect();
    for pane in &ws.panes {
        for tab in &pane.tabs {
            if let Some(ref c) = tab.last_cwd {
                candidate_dirs.push(c.clone());
            } else if let Some(ref c) = tab.restore_cwd {
                candidate_dirs.push(c.clone());
            }
        }
    }
    Ok((ws.stack.clone(), candidate_dirs))
}

#[tauri::command]
pub async fn default_stack_export_dir(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
) -> Result<String, String> {
    let (_, dirs) = workspace_stack_snapshot(&state, window.label(), &workspace_id)?;
    tauri::async_runtime::spawn_blocking(move || repo_file::default_export_dir_for(&dirs))
        .await
        .map_err(|e| format!("failed to resolve export directory: {e}"))
}

#[tauri::command]
pub async fn preview_save_stack_file(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    dir: String,
    choices: Vec<ExportServiceChoice>,
) -> Result<SaveStackPreview, String> {
    let (services, _) = workspace_stack_snapshot(&state, window.label(), &workspace_id)?;
    tauri::async_runtime::spawn_blocking(move || repo_file::preview_export(&dir, &services, &choices))
        .await
        .map_err(|e| format!("failed to preview maiterm.yml: {e}"))?
}

#[tauri::command]
pub async fn save_stack_file(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    dir: String,
    choices: Vec<ExportServiceChoice>,
) -> Result<String, String> {
    let (services, _) = workspace_stack_snapshot(&state, window.label(), &workspace_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let preview = repo_file::preview_export(&dir, &services, &choices)?;
        if preview.included_count == 0 {
            return Err("Select at least one eligible service to save".to_string());
        }
        repo_file::write_maiterm_yml(&preview.dir, &preview.yaml)
    })
    .await
    .map_err(|e| format!("failed to save maiterm.yml: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_cwd_never_keeps_a_tilde() {
        // `cd '~/x'` is a literal to every shell; the modals prefill and people type `~/…`.
        let home = dirs::home_dir().unwrap();
        assert_eq!(crate::state::Service::expand_cwd("~/DATA/IDE"), home.join("DATA/IDE").to_string_lossy());
        assert_eq!(crate::state::Service::expand_cwd(" ~ "), home.to_string_lossy());
        assert_eq!(crate::state::Service::expand_cwd("/abs/path"), "/abs/path");
        assert_eq!(crate::state::Service::expand_cwd("~user/x"), "~user/x");
    }

    #[test]
    fn compose_services_reads_the_top_level_block_only() {
        let text = "version: '3'\nservices:\n  web:\n    image: x\n    ports:\n      - 80:80\n  db:\n    image: pg\nvolumes:\n  data:\n";
        assert_eq!(compose_services(text), vec!["web", "db"]);
    }

    #[test]
    fn compose_services_tolerates_tabs_and_comments() {
        let text = "services:\n  # the app\n  api:\n    build: .\n\n  worker:\n    build: .\n";
        assert_eq!(compose_services(text), vec!["api", "worker"]);
    }

    #[test]
    fn recipe_names_skip_variables_and_indented_lines() {
        let text = "CC = gcc\n.PHONY: all\nall: dev\ndev:\n\tnpm run dev\nserve args: build\n\t./serve\n";
        assert_eq!(recipe_names(text), vec!["all", "dev", "serve"]);
    }

    #[test]
    fn service_shaped_names() {
        assert!(looks_like_a_service("dev"));
        assert!(looks_like_a_service("dev:web"));
        assert!(looks_like_a_service("storybook"));
        assert!(looks_like_a_service("test:watch"));
        assert!(!looks_like_a_service("build"));
        assert!(!looks_like_a_service("lint"));
        assert!(is_recommended("dev") && !is_recommended("test:watch"));
    }

    #[test]
    fn suggest_for_dir_prioritizes_maiterm_yml_and_unticks_fallback_package_json() {
        let dir = std::env::temp_dir().join(format!("maiterm-suggest-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"dev":"vite","storybook":"storybook dev"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("maiterm.yml"),
            "services:\n  dev:\n    command: npm run dev\n    auto_start: false\n    restart: on_crash\n",
        )
        .unwrap();

        let rows = suggest_for_dir(&dir);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "dev");
        assert_eq!(rows[0].source, "maiterm.yml");
        assert!(rows[0].recommended);
        assert_eq!(rows[0].auto_start, Some(false));
        assert_eq!(rows[0].restart.as_deref(), Some("on_crash"));
        // package.json's `dev` was deduped; `storybook` remains unticked below.
        assert_eq!(rows[1].name, "storybook");
        assert_eq!(rows[1].source, "package.json");
        assert!(!rows[1].recommended);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
