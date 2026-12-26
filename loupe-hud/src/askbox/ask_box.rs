//! `AskBox`: the session box under the menu bar gem (Ben, 2026-12-17). He
//! holds right Option with right Command anywhere on the Mac and speaks; the
//! words fill a small box hanging from the gem; on release they go to one
//! dedicated Claude session, and its reply shows in the same box.
//!
//! Loupe posts the distributed notification [`NAME`] with userInfo `pid`
//! (its own), `state` ("listening", "send" or "cancelled") and `text` (the
//! words so far; the final words on "send"), from
//! wezterm-gui/src/dictation/ask.rs. The words reach the session, and its
//! reply comes back, through the gate's own `ask` and `result`
//! (~/bin/pi-gate); a session that is not there is started through the
//! gate's `launch`.
//!
//! This is the state, the message and the reading of the gate's answers
//! alone; [`super::watch`] observes and shows the box, and
//! [`super::session`] runs the gate. Ported from
//! helpers/LoupeHUD/Services/AskBox.swift.

use super::{info_pid, UserInfo};
use crate::procs::{json_int, swift_string_cmp};
use crate::sessions::link::SessionLink;
use crate::sessions::{char_count, prefix, swift_has_prefix, swift_has_suffix, trim_ws};
use serde_json::Value;
use std::cmp::Ordering;
use unicode_segmentation::UnicodeSegmentation;

/// `AskBox.name`: the distributed notification Loupe posts.
pub const NAME: &str = "com.bbdaniels.loupe.ask";
/// The dedicated session: `rc-ask` in this Mac's gate, started in the vault,
/// where what he pulls in is filed.
pub const SESSION: &str = "ask";
/// The session's tmux session on the gate (`"rc-" + session`), defined once
/// in [`crate::terminal`], which WezTerm's titles read.
pub const TMUX_SESSION: &str = crate::terminal::ASK_TMUX_SESSION;
/// The title of the session's tab in Loupe.
pub const TAB_TITLE: &str = crate::terminal::ASK_TAB_TITLE;
pub const FOLDER: &str = "obsidian";
/// The gate refuses a longer message (pi-gate `MAX_MESSAGE`).
pub const MAX_MESSAGE: usize = 4000;

/// `AskBox.isBoxSession`, ported with slice S3 where the vault's project
/// list first needed it; one implementation.
// Re-exported for the panel, which will ask it of the session list.
#[allow(unused_imports)]
pub use crate::vault::service::is_box_session;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Hidden,
    /// The keys are held; the words so far.
    Listening(String),
    /// Released; the words are on their way to the session.
    Sending(String),
    /// The session has the words and is working.
    Working(String),
    Reply { question: String, text: String },
    /// The session waits on a permission. `id` is the request's, which Allow
    /// and Deny pass to the gate; without one it is answered in the
    /// session's tab.
    Approval { question: String, request: String, id: Option<String> },
    Failed { question: String, reason: String },
}

/// What was in front of Ben when the hold began.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub app: Option<String>,
    /// In Helium, the tab's title and address.
    pub title: Option<String>,
    pub address: Option<String>,
}

impl Context {
    pub fn app(app: &str) -> Self {
        Context { app: Some(app.to_string()), ..Default::default() }
    }

    /// The app, the tab's title in quotes and its address, as one line; nil
    /// when nothing was read.
    pub fn in_front(&self) -> Option<String> {
        let mut parts = vec![];
        if let Some(app) = self.app.as_deref().filter(|s| !s.is_empty()) {
            parts.push(app.to_string());
        }
        if let Some(title) = self.title.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("\"{title}\""));
        }
        if let Some(address) = self.address.as_deref().filter(|s| !s.is_empty()) {
            parts.push(address.to_string());
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A hold began: capture what is in front now.
    Began,
    /// The keys came up with words: send them. `hold` names the hold, so
    /// that an answer to an earlier one is not shown over a later one.
    Send { words: String, hold: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Working,
    Reply(String),
    /// What the session asks leave for, and the request's id.
    Approval(String, Option<String>),
    Failed(String),
}

/// The box's state.
#[derive(Clone, Debug)]
pub struct AskBox {
    /// The Loupe whose notifications count; nil counts any.
    pub loupe_pid: Option<i32>,
    phase: Phase,
    hold: u64,
}

impl AskBox {
    pub fn new(loupe_pid: Option<i32>) -> Self {
        AskBox { loupe_pid, phase: Phase::Hidden, hold: 0 }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn hold(&self) -> u64 {
        self.hold
    }

    pub fn receive(&mut self, info: Option<&UserInfo>) -> Option<Event> {
        let info = info?;
        let state = info.get("state").and_then(Value::as_str)?;
        if let Some(want) = self.loupe_pid {
            if info_pid(info) != Some(want) {
                return None;
            }
        }
        let text = info.get("text").and_then(Value::as_str).unwrap_or("");
        match state {
            "listening" => {
                if let Phase::Listening(_) = self.phase {
                    self.phase = Phase::Listening(text.to_string());
                    return None;
                }
                self.hold += 1;
                self.phase = Phase::Listening(text.to_string());
                Some(Event::Began)
            }
            "send" => {
                let Phase::Listening(_) = self.phase else { return None };
                let words = trim_ws(text);
                if words.is_empty() {
                    self.phase = Phase::Hidden;
                    return None;
                }
                self.phase = Phase::Sending(words.to_string());
                Some(Event::Send { words: words.to_string(), hold: self.hold })
            }
            "cancelled" => {
                if let Phase::Listening(_) = self.phase {
                    self.phase = Phase::Hidden;
                }
                None
            }
            _ => None,
        }
    }

    /// What the gate or the session said about the words of `hold`. An
    /// answer to an earlier hold, or one that comes after the box was
    /// closed, changes nothing.
    pub fn settle(&mut self, hold: u64, outcome: Outcome) {
        if hold != self.hold {
            return;
        }
        let question = match &self.phase {
            Phase::Sending(q) | Phase::Working(q) => q.clone(),
            Phase::Approval { question, .. } => question.clone(),
            _ => return,
        };
        self.phase = match outcome {
            Outcome::Working => Phase::Working(question),
            Outcome::Reply(text) => Phase::Reply { question, text },
            Outcome::Approval(request, id) => Phase::Approval { question, request, id },
            Outcome::Failed(reason) => Phase::Failed { question, reason },
        };
    }

    /// Ben clicked the box away.
    pub fn close(&mut self) {
        self.phase = Phase::Hidden;
    }
}

// MARK: The message

/// The words, then one bracketed line saying what was in front of him. The
/// words are cut, never the line, when the two pass the gate's limit. Words
/// typed in the HUD's Ask tab say so in place of that line.
///
/// Kept from Swift: the room is counted in characters (grapheme clusters),
/// and words that end in "\r" make one character of it with the "\n" that
/// follows, so such a message comes out one character short of the limit.
pub fn message(words: &str, context: &Context, typed: bool) -> String {
    let line = if typed {
        "[Typed in the Ask tab of LoupeHUD.]".to_string()
    } else if let Some(front) = context.in_front() {
        format!("[Spoken through the session box. In front: {front}]")
    } else {
        "[Spoken through the session box.]".to_string()
    };
    let room = MAX_MESSAGE.saturating_sub(char_count(&line) + 2);
    prefix(words, room) + "\n\n" + &line
}

/// The session's first message, sent on the gate's stdin at `launch`.
pub const BRIEF: &str = "This is Ben's ask session. Anywhere on the Mac he holds right Option with right Command and speaks. Loupe transcribes his words, and they arrive here as Claude Duet messages, each followed by one bracketed line that says what was in front of him: the app and, in Helium, the tab's title and address.\n\
\n\
The words are dictated, so read through transcription slips; a message he typed in LoupeHUD's Ask tab says so in its bracketed line and names nothing in front. His spoken words are the instruction: answer the question, or do what he asks. Answer through the reply tool in a few plain sentences, because the answer shows in a small box under the menu bar, and when you took an action, reply with one line that says what was done. When he asks to pull in, keep or look at what is in front of him, read the page at the address given. Anything kept goes into the vault as the obsidian-vault skill says. The gates in CLAUDE.md hold here as everywhere.\n\
\n\
This message needs no answer.";

// MARK: The gate

pub fn ask_arguments() -> Vec<String> {
    vec!["ask".into(), SESSION.into()]
}

pub fn launch_arguments() -> Vec<String> {
    ["launch", SESSION, "--dir", FOLDER, "--prompt"].map(String::from).to_vec()
}

pub fn result_arguments(ask_id: i64) -> Vec<String> {
    vec!["result".into(), SESSION.into(), ask_id.to_string(), "45".into()]
}

pub fn approve_arguments(request_id: &str, allow: bool) -> Vec<String> {
    vec!["approve".into(), SESSION.into(), request_id.into(), (if allow { "allow" } else { "deny" }).into()]
}

/// A permission request's id as the gate takes it (pi-gate `REQUEST_ID`:
/// five lowercase letters, never l); nil for anything else.
///
/// Kept from Swift: the test is on characters compared as strings, so a
/// letter with a combining mark that has no precomposed form (b and U+0301)
/// lies between "a" and "z" and passes; the gate then refuses it.
pub fn request_id(raw: Option<&Value>) -> Option<String> {
    let id = raw?.as_str()?;
    let graphemes: Vec<&str> = id.graphemes(true).collect();
    let ok = graphemes.len() == 5
        && graphemes.iter().all(|g| {
            swift_string_cmp(g, "a") != Ordering::Less
                && swift_string_cmp(g, "z") != Ordering::Greater
                && swift_string_cmp(g, "l") != Ordering::Equal
        });
    ok.then(|| id.to_string())
}

/// `JSONSerialization.jsonObject(with:) as? [String: Any]` with a Bool `ok`.
/// As in the earlier slices, NSNumber's bridging of 1 and 0 to a Bool is
/// not reproduced: `"ok": 1` is not an answer.
fn gate_object(stdout: &[u8]) -> Option<(serde_json::Map<String, Value>, bool)> {
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(stdout) else { return None };
    let ok = obj.get("ok")?.as_bool()?;
    Some((obj, ok))
}

fn error_of(obj: &serde_json::Map<String, Value>) -> String {
    obj.get("error").and_then(Value::as_str).unwrap_or("no reason given").to_string()
}

const DID_NOT_RUN: &str = "the gate (~/bin/pi-gate) did not run";
const NOT_AN_ANSWER: &str = "the gate did not answer as it does";

/// Why the gate did not take a verdict; nil when it took it.
pub fn verdict_refused(stdout: Option<&[u8]>) -> Option<String> {
    let Some(stdout) = stdout else { return Some(DID_NOT_RUN.into()) };
    let Some((obj, ok)) = gate_object(stdout) else { return Some(NOT_AN_ANSWER.into()) };
    if ok { None } else { Some(error_of(&obj)) }
}

/// `AskBox.link`: the session's link, which opens its tab.
pub fn link() -> String {
    format!("{}://{}/mac/{}", SessionLink::SCHEME, SessionLink::KIND, SESSION)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Asked(i64),
    /// No such session in the gate: launch it, then ask again.
    NoSession,
    /// The session is inside a turn, or its channel is starting: ask again.
    Busy(String),
    Failed(String),
}

/// The gate's answer to `ask`, read; nil stdout is a gate that did not run.
pub fn asked(stdout: Option<&[u8]>) -> Asked {
    let Some(stdout) = stdout else { return Asked::Failed(DID_NOT_RUN.into()) };
    let Some((obj, ok)) = gate_object(stdout) else { return Asked::Failed(NOT_AN_ANSWER.into()) };
    if ok {
        return match obj.get("ask_id").and_then(json_int) {
            Some(id) => Asked::Asked(id),
            None => Asked::Failed("the gate gave no ask number".into()),
        };
    }
    let error = error_of(&obj);
    if swift_has_prefix(&error, "no session") {
        return Asked::NoSession;
    }
    if swift_has_prefix(&error, "the session is working") || swift_has_suffix(&error, "is still starting") {
        return Asked::Busy(error);
    }
    Asked::Failed(error)
}

/// The gate's answer to `result`, read.
pub fn result(stdout: Option<&[u8]>) -> Outcome {
    let Some(stdout) = stdout else { return Outcome::Failed(DID_NOT_RUN.into()) };
    let Some((obj, ok)) = gate_object(stdout) else { return Outcome::Failed(NOT_AN_ANSWER.into()) };
    if !ok {
        return Outcome::Failed(error_of(&obj));
    }
    match obj.get("state").and_then(Value::as_str) {
        Some("working") => Outcome::Working,
        Some("replied") => Outcome::Reply(obj.get("reply").and_then(Value::as_str).unwrap_or("").to_string()),
        Some("lost") => Outcome::Failed("the session restarted and lost the message".into()),
        Some("exited") => Outcome::Failed("the session has exited".into()),
        Some("approval") => {
            let request = obj.get("request").and_then(Value::as_object);
            let field = |k: &str| request.and_then(|r| r.get(k)).and_then(Value::as_str);
            let tool = field("tool_name").unwrap_or("an action");
            let what = field("description").unwrap_or("");
            // What the tool would be run with, so that Allow is given on
            // sight of it.
            let preview = trim_ws(field("input_preview").unwrap_or(""));
            let mut text = if what.is_empty() { tool.to_string() } else { format!("{tool}: {what}") };
            if !preview.is_empty() {
                text += "\n";
                text += &prefix(preview, 600);
            }
            Outcome::Approval(text, request_id(request.and_then(|r| r.get("request_id"))))
        }
        _ => Outcome::Failed("the gate named no state".into()),
    }
}

// MARK: Helium's tab

/// The tab of Helium's debugging list (`/json/list`) that Ben has in front:
/// the page whose title the window's title carries. With no window title to
/// go by (no Accessibility) no tab is named: the list's first page is the
/// newest tab, not the one in front (probed 2026-12-17).
///
/// As Swift's `max(by:)` does, the first of equally long titles wins. The
/// list must be an array of objects only (`as? [[String: Any]]`); one entry
/// of another kind names no tab.
pub fn tab(in_list: &[u8], window_title: Option<&str>) -> Option<(String, String)> {
    let Ok(Value::Array(list)) = serde_json::from_slice::<Value>(in_list) else { return None };
    let mut entries = vec![];
    for e in &list {
        entries.push(e.as_object()?);
    }
    let pages: Vec<(String, String)> = entries
        .into_iter()
        .filter_map(|entry| {
            if entry.get("type").and_then(Value::as_str) != Some("page") {
                return None;
            }
            let address = entry.get("url").and_then(Value::as_str)?;
            if !(swift_has_prefix(address, "http://")
                || swift_has_prefix(address, "https://")
                || swift_has_prefix(address, "file://"))
            {
                return None;
            }
            let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
            Some((title.to_string(), address.to_string()))
        })
        .collect();
    let window_title = window_title.filter(|t| !t.is_empty())?;
    let mut best: Option<(String, String)> = None;
    for page in pages {
        if page.0.is_empty() || !swift_has_prefix(window_title, &page.0) {
            continue;
        }
        // The longest title wins, so that "Loupe" does not take "Loupe notes".
        if best.as_ref().is_none_or(|b| char_count(&b.0) < char_count(&page.0)) {
            best = Some(page);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::gate::SessionHost;
    use crate::sessions::test_support::foundation_json;
    use serde_json::json;

    fn info(state: &str, text: &str, pid: &str) -> UserInfo {
        json!({ "state": state, "text": text, "pid": pid }).as_object().unwrap().clone()
    }

    fn i(state: &str, text: &str) -> UserInfo {
        info(state, text, "4242")
    }

    fn obj(v: Value) -> UserInfo {
        v.as_object().unwrap().clone()
    }

    fn js(v: Value) -> Vec<u8> {
        foundation_json(&v).into_bytes()
    }

    fn send(words: &str, hold: u64) -> Option<Event> {
        Some(Event::Send { words: words.into(), hold })
    }

    #[test]
    fn a_hold_fills_the_box_and_the_release_sends_the_words() {
        let mut b = AskBox::new(Some(4242));
        assert_eq!(b.receive(Some(&i("listening", ""))), Some(Event::Began));
        assert_eq!(b.phase(), &Phase::Listening("".into()));
        assert_eq!(b.receive(Some(&i("listening", "what is"))), None);
        assert_eq!(b.phase(), &Phase::Listening("what is".into()));
        assert_eq!(b.receive(Some(&i("send", " what is this page \n"))), send("what is this page", 1));
        assert_eq!(b.phase(), &Phase::Sending("what is this page".into()));
    }

    #[test]
    fn a_cancel_or_a_release_with_no_words_closes_the_box() {
        let mut b = AskBox::new(Some(4242));
        let _ = b.receive(Some(&i("listening", "wh")));
        assert_eq!(b.receive(Some(&i("cancelled", ""))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
        let _ = b.receive(Some(&i("listening", "")));
        assert_eq!(b.receive(Some(&i("send", "  "))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
    }

    #[test]
    fn another_loupe_does_not_fill_the_box() {
        let mut b = AskBox::new(Some(4242));
        assert_eq!(b.receive(Some(&info("listening", "hello", "7"))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
        assert_eq!(b.receive(Some(&obj(json!({"state": "listening", "text": "hello"})))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
    }

    #[test]
    fn a_send_with_no_hold_before_it_sends_nothing() {
        let mut b = AskBox::new(None);
        assert_eq!(b.receive(Some(&i("send", "hello"))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
    }

    #[test]
    fn no_user_info_or_no_state_changes_nothing() {
        let mut b = AskBox::new(None);
        assert_eq!(b.receive(None), None);
        assert_eq!(b.receive(Some(&obj(json!({"text": "hello"})))), None);
        assert_eq!(b.receive(Some(&obj(json!({"state": 1})))), None);
        assert_eq!(b.phase(), &Phase::Hidden);
        assert_eq!(b.hold(), 0);
    }

    #[test]
    fn the_reply_shows_under_the_question() {
        let mut b = AskBox::new(None);
        let _ = b.receive(Some(&i("listening", "")));
        let _ = b.receive(Some(&i("send", "keep this page")));
        b.settle(1, Outcome::Working);
        assert_eq!(b.phase(), &Phase::Working("keep this page".into()));
        b.settle(1, Outcome::Approval("Bash: git push".into(), Some("abcde".into())));
        assert_eq!(
            b.phase(),
            &Phase::Approval {
                question: "keep this page".into(),
                request: "Bash: git push".into(),
                id: Some("abcde".into())
            }
        );
        b.settle(1, Outcome::Reply("Filed.".into()));
        assert_eq!(b.phase(), &Phase::Reply { question: "keep this page".into(), text: "Filed.".into() });
    }

    #[test]
    fn an_answer_to_an_earlier_hold_or_after_a_close_is_not_shown() {
        let mut b = AskBox::new(None);
        let _ = b.receive(Some(&i("listening", "")));
        let _ = b.receive(Some(&i("send", "first")));
        assert_eq!(b.receive(Some(&i("listening", "sec"))), Some(Event::Began));
        b.settle(1, Outcome::Reply("to the first".into()));
        assert_eq!(b.phase(), &Phase::Listening("sec".into()));
        let _ = b.receive(Some(&i("send", "second")));
        b.close();
        b.settle(2, Outcome::Reply("to the second".into()));
        assert_eq!(b.phase(), &Phase::Hidden);
    }

    #[test]
    fn a_cancel_does_not_close_a_reply_being_read() {
        let mut b = AskBox::new(None);
        let _ = b.receive(Some(&i("listening", "")));
        let _ = b.receive(Some(&i("send", "first")));
        b.settle(1, Outcome::Reply("answer".into()));
        let _ = b.receive(Some(&i("cancelled", "")));
        assert_eq!(b.phase(), &Phase::Reply { question: "first".into(), text: "answer".into() });
    }

    #[test]
    fn the_message_carries_what_was_in_front() {
        let context = Context {
            app: Some("Helium".into()),
            title: Some("A page".into()),
            address: Some("https://example.org/a".into()),
        };
        assert_eq!(
            message("keep this", &context, false),
            "keep this\n\n[Spoken through the session box. In front: Helium, \"A page\", https://example.org/a]"
        );
        assert_eq!(message("hello", &Context::default(), false), "hello\n\n[Spoken through the session box.]");
        assert_eq!(
            message("hello", &Context::app("Preview"), false),
            "hello\n\n[Spoken through the session box. In front: Preview]"
        );
    }

    #[test]
    fn a_long_message_is_cut_to_the_gates_limit_and_keeps_the_line() {
        let m = message(&"a".repeat(5000), &Context::app("Helium"), false);
        assert_eq!(char_count(&m), MAX_MESSAGE);
        assert!(m.ends_with("[Spoken through the session box. In front: Helium]"));
    }

    #[test]
    fn words_cut_after_a_carriage_return_come_out_one_character_short() {
        let line = "[Spoken through the session box.]";
        let room = MAX_MESSAGE - line.len() - 2;
        let words = "a".repeat(room - 1) + "\r" + &"a".repeat(1000);
        let m = message(&words, &Context::default(), false);
        assert!(m.starts_with(&("a".repeat(room - 1) + "\r\n\n[")));
        assert_eq!(char_count(&m), MAX_MESSAGE - 1, "\"\\r\\n\" is one character");
    }

    #[test]
    fn the_brief_is_three_paragraphs_with_no_trailing_newline() {
        let paragraphs: Vec<&str> = BRIEF.split("\n\n").collect();
        assert_eq!(paragraphs.len(), 3);
        assert!(paragraphs[0].starts_with("This is Ben's ask session. Anywhere on the Mac"));
        assert!(paragraphs[1].ends_with("The gates in CLAUDE.md hold here as everywhere."));
        assert_eq!(paragraphs[2], "This message needs no answer.");
        assert!(!BRIEF.contains("  ") && !BRIEF.contains("\n "));
    }

    #[test]
    fn the_gates_answer_to_an_ask() {
        assert_eq!(asked(Some(&js(json!({"ok": true, "ask_id": 12})))), Asked::Asked(12));
        assert_eq!(asked(Some(&js(json!({"ok": false, "error": "no session rc-ask"})))), Asked::NoSession);
        assert_eq!(
            asked(Some(&js(json!({"ok": false, "error": "the session is working; ask again when its turn ends"})))),
            Asked::Busy("the session is working; ask again when its turn ends".into())
        );
        assert_eq!(
            asked(Some(&js(json!({"ok": false, "error": "the session's channel is still starting"})))),
            Asked::Busy("the session's channel is still starting".into())
        );
        assert_eq!(
            asked(Some(&js(json!({"ok": false, "error": "rc-ask has exited; stop it and launch it again"})))),
            Asked::Failed("rc-ask has exited; stop it and launch it again".into())
        );
        assert_eq!(asked(None), Asked::Failed("the gate (~/bin/pi-gate) did not run".into()));
        assert_eq!(asked(Some(b"nonsense")), Asked::Failed("the gate did not answer as it does".into()));
    }

    #[test]
    fn an_ask_answer_without_its_number_or_its_reason_says_so() {
        assert_eq!(asked(Some(&js(json!({"ok": true})))), Asked::Failed("the gate gave no ask number".into()));
        assert_eq!(asked(Some(&js(json!({"ok": true, "ask_id": "12"})))), Asked::Failed("the gate gave no ask number".into()));
        assert_eq!(asked(Some(&js(json!({"ok": false})))), Asked::Failed("no reason given".into()));
        assert_eq!(asked(Some(&js(json!({"ok": 1, "ask_id": 12})))), Asked::Failed(NOT_AN_ANSWER.into()));
        assert_eq!(asked(Some(&js(json!([1])))), Asked::Failed(NOT_AN_ANSWER.into()));
    }

    #[test]
    fn the_gates_answer_to_a_result() {
        assert_eq!(result(Some(&js(json!({"ok": true, "ask_id": 3, "state": "working"})))), Outcome::Working);
        assert_eq!(
            result(Some(&js(json!({"ok": true, "ask_id": 3, "state": "replied", "reply": "Done."})))),
            Outcome::Reply("Done.".into())
        );
        assert_eq!(
            result(Some(&js(json!({"ok": true, "ask_id": 3, "state": "lost"})))),
            Outcome::Failed("the session restarted and lost the message".into())
        );
        assert_eq!(
            result(Some(&js(json!({"ok": true, "ask_id": 3, "state": "exited"})))),
            Outcome::Failed("the session has exited".into())
        );
        assert_eq!(
            result(Some(&js(json!({"ok": true, "ask_id": 3, "state": "approval",
                "request": {"request_id": "abcde", "tool_name": "Bash", "description": "git push"}})))),
            Outcome::Approval("Bash: git push".into(), Some("abcde".into()))
        );
        assert_eq!(result(Some(&js(json!({"ok": false, "error": "no such ask"})))), Outcome::Failed("no such ask".into()));
    }

    #[test]
    fn a_result_with_no_state_or_a_bare_approval_is_read_as_swift_reads_it() {
        assert_eq!(result(Some(&js(json!({"ok": true})))), Outcome::Failed("the gate named no state".into()));
        assert_eq!(result(Some(&js(json!({"ok": true, "state": "replied"})))), Outcome::Reply("".into()));
        assert_eq!(result(Some(&js(json!({"ok": true, "state": "approval"})))), Outcome::Approval("an action".into(), None));
        let long = "x".repeat(700);
        let Outcome::Approval(text, _) = result(Some(&js(json!({"ok": true, "state": "approval",
            "request": {"input_preview": long}})))) else { panic!() };
        assert_eq!(text, format!("an action\n{}", "x".repeat(600)));
        assert_eq!(result(None), Outcome::Failed(DID_NOT_RUN.into()));
        assert_eq!(result(Some(b"x")), Outcome::Failed(NOT_AN_ANSWER.into()));
    }

    #[test]
    fn the_gate_is_called_for_the_one_session() {
        assert_eq!(ask_arguments(), ["ask", "ask"]);
        assert_eq!(launch_arguments(), ["launch", "ask", "--dir", "obsidian", "--prompt"]);
        assert_eq!(result_arguments(7), ["result", "ask", "7", "45"]);
        let link = SessionLink::parse(&link()).unwrap();
        assert_eq!(link.tmux_session(), "rc-ask");
        assert_eq!(link.session_host(), SessionHost::Mac);
        assert_eq!(format!("rc-{SESSION}"), TMUX_SESSION, "tmuxSession is \"rc-\" + session");
    }

    #[test]
    fn heliums_tab_is_the_one_the_window_names() {
        let list = js(json!([
            {"type": "page", "title": "Loupe", "url": "https://example.org/loupe"},
            {"type": "service_worker", "title": "Worker", "url": "https://example.org/sw.js"},
            {"type": "page", "title": "Loupe notes", "url": "https://example.org/notes"},
            {"type": "page", "title": "Extension", "url": "chrome-extension://abc/page.html"},
        ]));
        let named = tab(&list, Some("Loupe notes - Helium"));
        assert_eq!(named.map(|t| t.1).as_deref(), Some("https://example.org/notes"));
        assert_eq!(tab(&list, Some("Something else")), None);
        assert_eq!(tab(&list, None), None);
        assert_eq!(tab(b"x", None), None);
    }

    #[test]
    fn of_two_tabs_with_one_title_the_first_wins_and_a_stray_entry_names_none() {
        let list = js(json!([
            {"type": "page", "title": "Notes", "url": "https://example.org/first"},
            {"type": "page", "title": "Notes", "url": "file:///tmp/second.html"},
        ]));
        assert_eq!(tab(&list, Some("Notes - Helium")).map(|t| t.1).as_deref(), Some("https://example.org/first"));
        assert_eq!(tab(&list, Some("")), None);
        let stray = js(json!([{"type": "page", "title": "Notes", "url": "https://example.org/"}, 3]));
        assert_eq!(tab(&stray, Some("Notes - Helium")), None);
    }

    #[test]
    fn typed_words_say_they_were_typed_and_name_nothing_in_front() {
        let context = Context {
            app: Some("Helium".into()),
            title: Some("A page".into()),
            address: Some("https://example.org/".into()),
        };
        assert_eq!(message("hello", &context, true), "hello\n\n[Typed in the Ask tab of LoupeHUD.]");
        assert_eq!(context.in_front().as_deref(), Some("Helium, \"A page\", https://example.org/"));
        assert_eq!(Context::default().in_front(), None);
        let empty = Context { app: Some("".into()), title: Some("".into()), address: None };
        assert_eq!(empty.in_front(), None);
    }

    #[test]
    fn only_the_mac_gate_session_named_ask_is_the_box_session() {
        assert!(is_box_session(Some(SessionHost::Mac), Some("rc-ask")));
        assert!(!is_box_session(Some(SessionHost::IMac), Some("rc-ask")));
        assert!(!is_box_session(Some(SessionHost::Mac), Some("rc-asking")));
        assert!(!is_box_session(None, None));
    }

    #[test]
    fn a_permission_carries_its_request_id_and_what_would_run() {
        let out = js(json!({"ok": true, "ask_id": 3, "state": "approval",
            "request": {"request_id": "abcde", "tool_name": "Bash",
                        "description": "push", "input_preview": " git push origin dance\n"}}));
        assert_eq!(result(Some(&out)), Outcome::Approval("Bash: push\ngit push origin dance".into(), Some("abcde".into())));
        assert_eq!(request_id(Some(&json!("abcde"))).as_deref(), Some("abcde"));
        for bad in [json!("abcle"), json!("abcd"), json!("abcdef"), json!("ABCDE"), json!("abc-e"), json!(5)] {
            assert_eq!(request_id(Some(&bad)), None, "{bad}");
        }
        assert_eq!(request_id(None), None);
        assert_eq!(approve_arguments("abcde", true), ["approve", "ask", "abcde", "allow"]);
        assert_eq!(approve_arguments("abcde", false), ["approve", "ask", "abcde", "deny"]);
    }

    #[test]
    fn a_request_id_is_tested_on_characters_as_swift_tests_it() {
        // Five characters, each between "a" and "z" as strings compare.
        assert_eq!(request_id(Some(&json!("ab\u{301}cde"))).as_deref(), Some("ab\u{301}cde"));
        assert_eq!(request_id(Some(&json!("abcd\u{e9}"))), None, "\u{e9} sorts after z");
    }

    #[test]
    fn a_verdict_the_gate_did_not_take_says_why() {
        assert_eq!(verdict_refused(Some(&js(json!({"ok": true, "request_id": "abcde"})))), None);
        assert_eq!(
            verdict_refused(Some(&js(json!({"ok": false, "error": "no such request"})))).as_deref(),
            Some("no such request")
        );
        assert!(verdict_refused(None).is_some());
        assert!(verdict_refused(Some(b"x")).is_some());
        assert_eq!(verdict_refused(Some(&js(json!({"ok": false})))).as_deref(), Some("no reason given"));
    }
}
