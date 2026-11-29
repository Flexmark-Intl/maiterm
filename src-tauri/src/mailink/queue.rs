//! Auto-continue as the phone sees it (docs/mailink-protocol.md §13.6, docs/tasks-run-order.md).
//!
//! The switch and the stop line are `Tab` fields, read straight from Rust state. The REASON the
//! queue is paused or stopped ("Paused: the agent stopped with … still Active.") lives only in a
//! window's `autoContinueStore`, in memory — so, the §13.1 rule, the frontend publishes it here
//! (`publish_queue_notes`, `stores/queueNotes.svelte.ts`) and Rust serves the last one. Kept in
//! a static rather than on `AppState`: it is a few short strings, dies with the process as the
//! frontend's copy does, and nothing but this module reads it.

use crate::state::AppState;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::LazyLock;

/// window label → (tab id → note). A publish REPLACES its window's map, so a note cleared in
/// the webview is cleared here, and a reloaded webview's first (empty) publish drops the old ones.
static NOTES: LazyLock<RwLock<HashMap<String, HashMap<String, String>>>> = LazyLock::new(Default::default);

/// Longer than any sentence the engine writes; a cap so a publish can't grow the roster.
const MAX_NOTE_CHARS: usize = 400;

pub(crate) fn publish(window_label: &str, notes: HashMap<String, String>) {
    let notes = notes
        .into_iter()
        .filter(|(_, n)| !n.trim().is_empty())
        .map(|(t, n)| (t, n.chars().take(MAX_NOTE_CHARS).collect()))
        .collect();
    NOTES.write().insert(window_label.to_string(), notes);
}

/// The note for a tab in a window, if its window published one.
pub(crate) fn note_for(window_label: &str, tab_id: &str) -> Option<String> {
    NOTES.read().get(window_label)?.get(tab_id).cloned()
}

/// The engine switched a tab's queue off (finished, stopped at the line, or could not go on):
/// queue a `queue` ring for the doorbell loop, which knows coverage and holds the relay client.
/// Only for a tab the phone may see, and only while maiLink runs (a queued ring for a loop that
/// isn't running is discarded at its start anyway). Mute is checked where every ring is, in
/// `ring_devices`.
pub(crate) fn ring_stopped(app: &AppState, tab_id: &str) {
    if app.mailink_info.read().is_none() {
        return;
    }
    let Some(title) = super::designated_tabs(app).into_iter().find(|t| t.tab_id == tab_id).map(|t| t.title) else {
        return;
    };
    let mut q = app.mailink_pending_rings.lock();
    q.push((tab_id.to_string(), title, "queue"));
    if q.len() > super::overlord::MAX_PENDING_RINGS {
        let drop = q.len() - super::overlord::MAX_PENDING_RINGS;
        q.drain(..drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_publish_replaces_its_windows_notes_only() {
        publish("q-win-a", HashMap::from([("t1".into(), "Paused: x".into()), ("t2".into(), "  ".into())]));
        publish("q-win-b", HashMap::from([("t3".into(), "Queue finished.".into())]));
        assert_eq!(note_for("q-win-a", "t1").as_deref(), Some("Paused: x"));
        assert_eq!(note_for("q-win-a", "t2"), None, "a blank note is no note");
        publish("q-win-a", HashMap::new());
        assert_eq!(note_for("q-win-a", "t1"), None, "cleared in the webview, cleared here");
        assert_eq!(note_for("q-win-b", "t3").as_deref(), Some("Queue finished."), "another window's stay");
        assert_eq!(note_for("q-win-b", "t1"), None, "looked up in the tab's own window");
    }

    #[test]
    fn a_long_note_is_capped() {
        publish("q-win-c", HashMap::from([("t".into(), "x".repeat(1000))]));
        assert_eq!(note_for("q-win-c", "t").unwrap().chars().count(), MAX_NOTE_CHARS);
    }
}
