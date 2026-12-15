//! A shared link follows a container's stable id, including when it has no agents.
//! Only the same agents the popup would offer individually may use it.
use crate::state::{AppData, Tab};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
    Tab,
    Workspace,
    Window,
}

impl Scope {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Workspace => "workspace",
            Self::Window => "window",
        }
    }
}

pub(super) fn offered(t: &Tab) -> bool {
    t.runtime.is_some() && !t.is_service_tab()
        && (t.hive_role.is_none() || t.hive_role.as_deref() == Some(crate::hive::ROLE_COORDINATOR))
}

#[derive(Serialize)]
pub(super) struct SharedTarget<'a> {
    pub scope: Scope,
    pub id: &'a str,
    pub name: &'a str,
    pub window: &'a str,
    #[serde(skip)]
    pub members: Vec<String>,
    pub agents: usize,
}

/// The picker, membership checks and Chrome group names all use the same source.
pub(super) fn shared_targets(data: &AppData) -> Vec<SharedTarget<'_>> {
    let mut targets = Vec::new();
    for w in data.windows.iter().filter(|w| w.label != "preferences" && w.label != "help") {
        let window = w.name.as_deref().unwrap_or(&w.label);
        let mut all = Vec::new();
        for ws in &w.workspaces {
            let members: Vec<_> = ws.panes.iter().flat_map(|p| &p.tabs)
                .filter(|t| offered(t)).map(|t| t.id.clone()).collect();
            all.extend(members.iter().cloned());
            targets.push(SharedTarget {
                scope: Scope::Workspace, id: &ws.id, name: &ws.name, window, agents: members.len(), members,
            });
        }
        targets.push(SharedTarget {
            scope: Scope::Window, id: &w.id, name: window, window, agents: all.len(), members: all,
        });
    }
    targets
}
