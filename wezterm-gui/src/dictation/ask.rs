//! The session box (Ben, 2026-12-17: "I hold down a button, and then I see
//! this same kind of fill happening over, like a pop-out from the Loupe menu
//! bar icon. And then when I release, it sends, and then it can just pop up
//! that response"). A hold of right Option with right Command (keys.rs
//! `held_after`) dictates into a small box that hangs from LoupeHUD's menu
//! bar gem instead of typing into whatever has the keyboard; at the release
//! LoupeHUD sends the words to Ben's dedicated Claude session and shows its
//! reply in the same box (LoupeHUD `AskBox.swift`).
//!
//! Loupe tells LoupeHUD with a distributed notification, `NOTIFICATION`,
//! whose userInfo has `pid` (Loupe's, which LoupeHUD was given as
//! LOUPE_PID), `state` and `text`, the words heard so far: "listening" at
//! the start, with no words yet, and again each time the words change;
//! then once "send", with the final words, or "cancelled" (a key or mouse
//! button pressed during the hold, an error, or nothing heard).
//!
//! This is the state alone, without the posting, so that it can be tested.

pub const NOTIFICATION: &str = "com.bbdaniels.loupe.ask";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Listening,
    Send,
    Cancelled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Listening => "listening",
            State::Send => "send",
            State::Cancelled => "cancelled",
        }
    }
}

/// One hold's words on their way to the box; `post` tells LoupeHUD.
pub struct AskBox<P: FnMut(State, &str)> {
    post: P,
    text: String,
    ended: bool,
}

impl<P: FnMut(State, &str)> AskBox<P> {
    /// Open the box, empty.
    pub fn open(mut post: P) -> Self {
        post(State::Listening, "");
        Self {
            post,
            text: String::new(),
            ended: false,
        }
    }

    /// The words heard so far are now `text`.
    pub fn heard(&mut self, text: &str) {
        if !self.ended && text != self.text {
            self.text = text.to_string();
            (self.post)(State::Listening, &self.text);
        }
    }

    /// The words heard so far.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The hold is over: send the words, unless it was cancelled or nothing
    /// was heard. Once.
    pub fn end(&mut self, cancelled: bool) {
        if self.ended {
            return;
        }
        self.ended = true;
        if cancelled || self.text.trim().is_empty() {
            (self.post)(State::Cancelled, "");
        } else {
            (self.post)(State::Send, self.text.trim());
        }
    }
}

/// A box dropped before its end (an early return, a panic) is cancelled, so
/// LoupeHUD never keeps one that listens for good.
impl<P: FnMut(State, &str)> Drop for AskBox<P> {
    fn drop(&mut self) {
        self.end(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn posts(run: impl FnOnce(&mut AskBox<&mut dyn FnMut(State, &str)>)) -> Vec<(State, String)> {
        let seen = RefCell::new(Vec::new());
        let mut post = |state: State, text: &str| seen.borrow_mut().push((state, text.to_string()));
        let mut ask: AskBox<&mut dyn FnMut(State, &str)> = AskBox::open(&mut post);
        run(&mut ask);
        drop(ask);
        seen.into_inner()
    }

    fn told(state: State, text: &str) -> (State, String) {
        (state, text.to_string())
    }

    #[test]
    fn the_box_opens_empty_fills_and_sends_once() {
        let seen = posts(|ask| {
            ask.heard("pull this");
            ask.heard("pull this");
            ask.heard("pull this page in ");
            ask.end(false);
            ask.heard("later words");
            ask.end(false);
        });
        assert_eq!(
            seen,
            [
                told(State::Listening, ""),
                told(State::Listening, "pull this"),
                told(State::Listening, "pull this page in "),
                told(State::Send, "pull this page in"),
            ]
        );
    }

    #[test]
    fn a_cancel_or_silence_sends_nothing() {
        let cancelled = posts(|ask| {
            ask.heard("pull this");
            ask.end(true);
        });
        assert_eq!(cancelled.last(), Some(&told(State::Cancelled, "")));
        let silent = posts(|ask| ask.end(false));
        assert_eq!(
            silent,
            [told(State::Listening, ""), told(State::Cancelled, "")]
        );
    }

    #[test]
    fn a_box_dropped_before_its_end_is_cancelled() {
        let seen = posts(|ask| ask.heard("pull"));
        assert_eq!(seen.last(), Some(&told(State::Cancelled, "")));
    }
}
