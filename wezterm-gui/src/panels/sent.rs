//! The messages Ben sent in each pane, read from the prompt box when he
//! presses Enter (`classify::prompt_input`). The classifier finds his turns
//! by their text, so a change in how Claude Code colors them does not lose
//! them (Ben, 2026-12-16: "The color shouldn't be the trigger").

use std::collections::HashMap;
use std::sync::Mutex;

/// The most messages kept per pane; older ones have scrolled far off.
const KEEP: usize = 64;

static SENT: Mutex<Option<HashMap<usize, Vec<String>>>> = Mutex::new(None);

/// Records a message sent in pane `pane`, as `classify::squash` gives it.
pub fn record(pane: usize, text: String) {
    let mut guard = SENT.lock().unwrap();
    let list = guard.get_or_insert_with(HashMap::new).entry(pane).or_default();
    list.retain(|m| *m != text);
    list.push(text);
    if list.len() > KEEP {
        list.remove(0);
    }
}

/// The messages sent in pane `pane`, oldest first.
pub fn for_pane(pane: usize) -> Vec<String> {
    SENT.lock()
        .unwrap()
        .as_ref()
        .and_then(|map| map.get(&pane).cloned())
        .unwrap_or_default()
}

/// Forgets a pane that has closed.
pub fn forget(pane: usize) {
    if let Some(map) = SENT.lock().unwrap().as_mut() {
        map.remove(&pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_each_message_once_and_the_latest_last() {
        let pane = usize::MAX - 1;
        record(pane, "a".into());
        record(pane, "b".into());
        record(pane, "a".into());
        assert_eq!(for_pane(pane), vec!["b".to_string(), "a".to_string()]);
        for k in 0..KEEP + 5 {
            record(pane, k.to_string());
        }
        assert_eq!(for_pane(pane).len(), KEEP);
        forget(pane);
        assert!(for_pane(pane).is_empty());
    }
}
