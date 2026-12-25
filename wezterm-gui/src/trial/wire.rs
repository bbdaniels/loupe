//! Wire (`loupe_trial_wire`): one session's result is sent as another
//! session's prompt, and the link is drawn between their tabs.
//!
//! `wire.connect`, from the tab whose results are to go on, asks for the
//! number of the tab they go to (1 is the leftmost of the window) and wires
//! the two sessions. Each time the first session's turn ends (the HUD's
//! light goes from working or holding to idle), Loupe reads the session's
//! transcript (`transcript_for`) and sends the text of its last reply, after
//! `loupe_trial_wire_prompt` and cut to `loupe_trial_wire_max_chars`, to the
//! second session through `send_when_idle`. A link is drawn from the first
//! tab to the second (`TabLink`); a click on it shows the second tab.
//! `wire.cut` takes away every wire to or from the front tab. A wire not
//! made (no such tab, the same tab, one wired already, or a loop) is said
//! for a few seconds on the tab it was asked from.
//!
//! One session may be wired to several, and several to one; a wire that
//! would close a loop (A to B and B to A, or longer) is refused, so results
//! cannot go round for ever. Only a turn that ends after the wire was made
//! is sent, and each reply once.
//!
//! The result is read from the transcript, so a session whose transcript is
//! not on this machine (run over ssh) sends nothing, and its tab shows
//! "Wire: no result". Two sessions in one folder share a transcript folder,
//! and the newest file there is taken to be the one whose turn just ended.

use super::{
    activate_tab, cancel_sends, panes_of_tab, refresh_windows, run_job, send_when_idle,
    session_cwd, transcript_for, waiting, window_and_tab_of_pane, ActionContext, ActionSpec, Badge,
    Feature, Hit, Notices, Place, Refusal, Sent, SessionEvent, SessionState, TabLink, Tick,
    Transcript,
};
use chrono::{DateTime, Utc};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use mux::Mux;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub struct Wire;
pub static FEATURE: Wire = Wire;

const NAME: &str = "wire";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "wire.connect",
        brief: "Wire this tab's results to another tab",
        doc: "Asks for a tab's number, then sends the result of each turn of this tab's Claude session to that tab's session as a prompt",
        keys: &[],
    },
    ActionSpec {
        name: "wire.cut",
        brief: "Cut the wires of this tab",
        doc: "Takes away every wire to or from this tab, with any result still waiting to go",
        keys: &[],
    },
];

/// How long after a turn ends its transcript is read, so that the reply's
/// last lines are written. A guess: the HUD's light changes on Claude Code's
/// Stop hook, which runs once the reply is written.
const READ_AFTER: Duration = Duration::from_millis(1500);

const LINK_COLOR: (u8, u8, u8) = (0xa7, 0x8b, 0xfa);
const BUSY_COLOR: &str = "#fb923c";
const STUCK_COLOR: &str = "#f87171";

/// Where a wire's last result stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// Wired; no turn has ended since.
    Connected,
    /// A result waits in the outbox of the wire's second session.
    Waiting,
    /// The last result went.
    Sent,
    /// The last result was pasted and left unsubmitted, or refused.
    NotSent,
    /// A turn ended, and no result of it was found in the transcript.
    NoResult,
}

/// One wire: the results of pane `from`'s session go to pane `to`'s.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Link {
    id: u64,
    from: PaneId,
    to: PaneId,
    /// When it was made: a reply older than this is not sent.
    since: DateTime<Utc>,
    /// The id of the last reply sent on it.
    last: Option<String>,
    status: Status,
}

/// Why a wire was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refused {
    SamePane,
    Exists,
    Loop,
}

impl Refused {
    /// The refusal in a few words, for the tab's badge.
    fn words(self) -> &'static str {
        match self {
            Refused::SamePane => "that is this tab",
            Refused::Exists => "wired already",
            Refused::Loop => "would close a loop",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Refused::SamePane => "That is this tab.",
            Refused::Exists => "These two tabs are wired already.",
            Refused::Loop => {
                "That tab's results already come back to this tab, so this wire would close a loop."
            }
        }
    }
}

/// A turn's result as read from the transcript: its reply's id, time and
/// text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Result_ {
    id: String,
    at: Option<DateTime<Utc>>,
    text: String,
}

/// Every wire. Pure: the feature feeds it Ben's wiring, the results read,
/// what became of each prompt, and the panes that went.
#[derive(Default)]
struct Wires {
    links: Vec<Link>,
    next_id: u64,
}

impl Wires {
    /// Whether results go, over one wire or several, from `a` to `b`.
    fn reaches(&self, a: PaneId, b: PaneId) -> bool {
        let mut seen = HashSet::new();
        let mut todo = vec![a];
        while let Some(p) = todo.pop() {
            if p == b {
                return true;
            }
            if seen.insert(p) {
                todo.extend(self.links.iter().filter(|l| l.from == p).map(|l| l.to));
            }
        }
        false
    }

    /// Wires `from` to `to`, made at `now`: the new wire's id.
    fn connect(&mut self, from: PaneId, to: PaneId, now: DateTime<Utc>) -> Result<u64, Refused> {
        if from == to {
            return Err(Refused::SamePane);
        }
        if self.links.iter().any(|l| l.from == from && l.to == to) {
            return Err(Refused::Exists);
        }
        if self.reaches(to, from) {
            return Err(Refused::Loop);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.links.push(Link {
            id,
            from,
            to,
            since: now,
            last: None,
            status: Status::Connected,
        });
        Ok(id)
    }

    /// Takes away every wire to or from one of `panes`: those taken.
    fn cut(&mut self, panes: &[PaneId]) -> Vec<Link> {
        let (cut, keep) = self
            .links
            .drain(..)
            .partition(|l| panes.contains(&l.from) || panes.contains(&l.to));
        self.links = keep;
        cut
    }

    /// Whether pane `pane`'s results go anywhere.
    fn is_source(&self, pane: PaneId) -> bool {
        self.links.iter().any(|l| l.from == pane)
    }

    /// A turn of pane `from` ended, and `result` is what was read of it:
    /// the wires to send it on, with their second panes. Each wire sends a
    /// reply once, and none older than itself.
    fn turn_ended(&mut self, from: PaneId, result: Option<&Result_>) -> Vec<(u64, PaneId)> {
        let mut send = vec![];
        for link in self.links.iter_mut().filter(|l| l.from == from) {
            let fresh = result.filter(|r| r.at.map_or(true, |at| at >= link.since));
            match fresh {
                None => link.status = Status::NoResult,
                Some(r) if link.last.as_deref() == Some(r.id.as_str()) => {}
                Some(r) => {
                    link.last = Some(r.id.clone());
                    link.status = Status::Waiting;
                    send.push((link.id, link.to));
                }
            }
        }
        send
    }

    /// What became of the result sent on wire `id`.
    fn sent(&mut self, id: u64, result: &Result<(), Refusal>) {
        if let Some(link) = self.links.iter_mut().find(|l| l.id == id) {
            link.status = match result {
                Ok(()) => Status::Sent,
                Err(_) => Status::NotSent,
            };
        }
    }

    fn link(&self, id: u64) -> Option<&Link> {
        self.links.iter().find(|l| l.id == id)
    }

    /// The badge of a tab holding `panes`, with `waits` telling whether a
    /// wire's result waits in a pane's outbox: a result waiting or not sent
    /// shows on the tab it goes to, a turn with no result on the tab it
    /// came from.
    fn badge(&self, panes: &[PaneId], waits: impl Fn(PaneId, u64) -> bool) -> Option<Badge> {
        let mine = |l: &&Link| panes.contains(&l.to);
        let badge = |text: &str, color: &str| Badge {
            text: text.to_string(),
            color: Some(color.to_string()),
        };
        if self.links.iter().filter(mine).any(|l| waits(l.to, l.id)) {
            return Some(badge("Wire: result waits", BUSY_COLOR));
        }
        if self
            .links
            .iter()
            .filter(mine)
            .any(|l| l.status == Status::NotSent)
        {
            return Some(badge("Wire: not sent", STUCK_COLOR));
        }
        if self
            .links
            .iter()
            .any(|l| panes.contains(&l.from) && l.status == Status::NoResult)
        {
            return Some(badge("Wire: no result", STUCK_COLOR));
        }
        None
    }
}

/// The prompt for `result`: `prefix` with `{folder}` filled, a blank line,
/// then the result, cut to `max` characters with a note when longer.
fn wire_prompt(prefix: &str, folder: &str, result: &str, max: usize) -> String {
    let result = result.trim();
    let count = result.chars().count();
    let body = if count > max {
        let kept: String = result.chars().take(max).collect();
        format!(
            "{}\n\n[Cut here by the wire: {} more characters of this result are in the \
             other session's last reply.]",
            kept.trim_end(),
            count - max
        )
    } else {
        result.to_string()
    };
    format!("{}\n\n{body}", prefix.replace("{folder}", folder))
}

/// The tab Ben named by `answer`, its number from 1 among `count` tabs: its
/// index.
fn tab_index(answer: &str, count: usize) -> Option<usize> {
    let n: usize = answer.trim().trim_start_matches('#').parse().ok()?;
    (1..=count).contains(&n).then(|| n - 1)
}

/// Whether a session going from `from` to `to` ended a turn.
fn ends_turn(from: SessionState, to: SessionState) -> bool {
    to == SessionState::Idle && matches!(from, SessionState::Working | SessionState::Holding)
}

/// The result of the last turn in `transcript`.
fn result_of(transcript: &Transcript) -> Option<Result_> {
    transcript.last_result().map(|r| Result_ {
        id: r.id.clone(),
        at: r.at,
        text: r.text.clone(),
    })
}

/// Reads pane `pane`'s transcript for its last turn's result. Blocks: run
/// in `run_job`.
fn read_result(pane: PaneId) -> Option<Result_> {
    std::thread::sleep(READ_AFTER);
    let path = transcript_for(pane)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => result_of(&Transcript::parse(&text)),
        Err(err) => {
            log::debug!("Loupe wire: reading {}: {err:#}", path.display());
            None
        }
    }
}

/// How long a wire not made is said on its tab.
static NOTICES: Notices = Notices::new(Duration::from_secs(8));

lazy_static::lazy_static! {
    static ref WIRES: Mutex<Wires> = Mutex::new(Wires::default());
}

fn wires() -> MutexGuard<'static, Wires> {
    WIRES.lock().unwrap_or_else(|e| e.into_inner())
}

fn tab_of(pane: PaneId) -> Option<TabId> {
    window_and_tab_of_pane(pane).map(|(_, tab)| tab)
}

/// The folder of pane `pane`'s session, by its last name, for the prompt.
fn folder_name(pane: PaneId) -> String {
    session_cwd(pane)
        .and_then(|cwd| cwd.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "another tab".to_string())
}

/// Takes away `links`, and any result of theirs still waiting.
fn drop_links(links: Vec<Link>) {
    for link in links {
        cancel_sends(NAME, link.to, Some(link.id));
    }
}

/// Asks Ben which tab pane `from`'s results go to, and wires it.
fn connect(from: PaneId, ctx: &mut ActionContext) {
    let Some((window, own_tab)) = window_and_tab_of_pane(from) else {
        return;
    };
    let Some(mux) = Mux::try_get() else {
        return;
    };
    let tabs: Vec<(TabId, Option<PaneId>, String)> = match mux.get_window(window) {
        Some(w) => w
            .iter_tabs()
            .map(|tab| {
                let pane = tab.get_active_pane();
                let title = pane.as_ref().map(|p| p.get_title()).unwrap_or_default();
                (tab.tab_id(), pane.map(|p| p.pane_id()), title)
            })
            .collect(),
        None => return,
    };
    let mut description = "Wire this tab's results to which tab?\n".to_string();
    for (i, (tab, _, title)) in tabs.iter().enumerate() {
        let here = if *tab == own_tab { "  (this tab)" } else { "" };
        description.push_str(&format!("  {}  {title}{here}\n", i + 1));
    }
    ctx.read_line(&description, "Tab number: ", move |answer| {
        let Some(answer) = answer else {
            return;
        };
        let Some(to) = tab_index(&answer, tabs.len()).and_then(|i| tabs[i].1) else {
            log::warn!("Loupe wire: no tab numbered {answer:?}");
            NOTICES.show(from, "no such tab".to_string(), Instant::now());
            refresh_windows();
            return;
        };
        let made = wires().connect(from, to, Utc::now());
        match made {
            Ok(_) => log::info!("Loupe wire: pane {from} wired to pane {to}"),
            Err(refused) => {
                log::warn!("Loupe wire: {}", refused.text());
                NOTICES.show(from, refused.words().to_string(), Instant::now());
            }
        }
        refresh_windows();
    });
}

impl Feature for Wire {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_wire
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        match action {
            "wire.connect" => connect(pane, ctx),
            "wire.cut" => {
                let panes = tab_of(pane).map(panes_of_tab).unwrap_or_else(|| vec![pane]);
                let cut = wires().cut(&panes);
                drop_links(cut);
                refresh_windows();
            }
            _ => {}
        }
    }

    fn on_session(&self, event: &SessionEvent) {
        if event.to == SessionState::NoSession {
            let cut = wires().cut(&[event.pane]);
            drop_links(cut);
            refresh_windows();
            return;
        }
        if !ends_turn(event.from, event.to) || !wires().is_source(event.pane) {
            return;
        }
        let from = event.pane;
        run_job(
            move || read_result(from),
            move |result| {
                let send = wires().turn_ended(from, result.as_ref());
                if let Some(result) = result.filter(|_| !send.is_empty()) {
                    let config = config::configuration();
                    let prompt = wire_prompt(
                        &config.loupe_trial_wire_prompt,
                        &folder_name(from),
                        &result.text,
                        config.loupe_trial_wire_max_chars,
                    );
                    for (id, to) in send {
                        log::info!("Loupe wire: pane {from}'s result goes to pane {to}");
                        send_when_idle(NAME, to, id, &prompt, Place::Last);
                    }
                }
                refresh_windows();
            },
        );
    }

    fn on_tick(&self, tick: &Tick) {
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        NOTICES.forget(pane);
        let cut = wires().cut(&[pane]);
        drop_links(cut);
    }

    fn on_sent(&self, sent: &Sent) {
        if let Err(refusal) = &sent.result {
            log::warn!(
                "Loupe wire: pane {}: a result was not sent: {refusal:?}",
                sent.pane
            );
        }
        wires().sent(sent.prompt.tag, &sent.result);
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let waiting_tags: Vec<(PaneId, u64)> = panes
            .iter()
            .flat_map(|p| waiting(NAME, *p).into_iter().map(move |o| (*p, o.tag)))
            .collect();
        if let Some(text) = NOTICES.text(panes, Instant::now()) {
            return Some(Badge {
                text: format!("Wire: {text}"),
                color: Some(STUCK_COLOR.to_string()),
            });
        }
        wires().badge(panes, |pane, id| waiting_tags.contains(&(pane, id)))
    }

    fn tab_links(&self) -> Vec<TabLink> {
        let links = wires().links.clone();
        links
            .into_iter()
            .filter_map(|l| {
                Some(TabLink {
                    id: l.id,
                    from: tab_of(l.from)?,
                    to: tab_of(l.to)?,
                    rgb: LINK_COLOR,
                })
            })
            .filter(|l| l.from != l.to)
            .collect()
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        let to = wires().link(hit.mark).map(|l| l.to);
        if let Some(tab) = to.and_then(tab_of) {
            if let Err(err) = activate_tab(tab) {
                log::warn!("Loupe wire: showing the wired tab: {err:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().into()
    }

    fn result(id: &str, when: &str) -> Result_ {
        Result_ {
            id: id.to_string(),
            at: Some(at(when)),
            text: format!("The text of {id}."),
        }
    }

    const MADE: &str = "2026-12-25T10:00:00Z";

    #[test]
    fn a_wire_is_made_once_between_two_panes() {
        let mut w = Wires::default();
        assert_eq!(w.connect(1, 2, at(MADE)), Ok(0));
        assert_eq!(w.connect(1, 2, at(MADE)), Err(Refused::Exists));
        assert_eq!(w.connect(1, 1, at(MADE)), Err(Refused::SamePane));
        assert_eq!(w.connect(1, 3, at(MADE)), Ok(1));
        assert_eq!(w.connect(4, 2, at(MADE)), Ok(2));
        assert!(w.is_source(1));
        assert!(!w.is_source(2));
    }

    #[test]
    fn a_wire_that_would_close_a_loop_is_refused() {
        let mut w = Wires::default();
        w.connect(1, 2, at(MADE)).unwrap();
        w.connect(2, 3, at(MADE)).unwrap();
        assert_eq!(w.connect(2, 1, at(MADE)), Err(Refused::Loop));
        assert_eq!(w.connect(3, 1, at(MADE)), Err(Refused::Loop));
        // Two paths to one pane are no loop.
        assert!(w.connect(1, 3, at(MADE)).is_ok());
        assert!(Refused::Loop.text().contains("loop"));
    }

    #[test]
    fn a_wire_not_made_is_said_in_a_few_words_on_its_tab() {
        let mut w = Wires::default();
        assert_eq!(w.connect(1, 1, at(MADE)), Err(Refused::SamePane));
        for refused in [Refused::SamePane, Refused::Exists, Refused::Loop] {
            let words = refused.words();
            assert!(words.len() <= 24 && !words.ends_with('.'), "{}", words);
        }
        let t0 = Instant::now();
        NOTICES.show(41, Refused::Loop.words().to_string(), t0);
        assert_eq!(
            NOTICES.text(&[40, 41], t0).as_deref(),
            Some("would close a loop")
        );
        assert_eq!(NOTICES.text(&[40, 41], t0 + Duration::from_secs(9)), None);
        NOTICES.forget(41);
    }

    #[test]
    fn a_turns_result_goes_on_every_wire_from_its_pane_once() {
        let mut w = Wires::default();
        let a = w.connect(1, 2, at(MADE)).unwrap();
        let b = w.connect(1, 3, at(MADE)).unwrap();
        w.connect(4, 2, at(MADE)).unwrap();
        let r = result("msg_1", "2026-12-25T10:05:00Z");
        assert_eq!(w.turn_ended(1, Some(&r)), vec![(a, 2), (b, 3)]);
        assert_eq!(w.link(a).unwrap().status, Status::Waiting);
        // The same reply read again, after a turn with no new text, goes
        // nowhere.
        assert!(w.turn_ended(1, Some(&r)).is_empty());
        let r = result("msg_2", "2026-12-25T10:09:00Z");
        assert_eq!(w.turn_ended(1, Some(&r)).len(), 2);
        // A pane with no wire from it sends nothing.
        assert!(w.turn_ended(2, Some(&r)).is_empty());
    }

    #[test]
    fn a_reply_older_than_its_wire_is_not_sent() {
        let mut w = Wires::default();
        let a = w.connect(1, 2, at(MADE)).unwrap();
        let old = result("msg_0", "2026-12-25T09:59:00Z");
        assert!(w.turn_ended(1, Some(&old)).is_empty());
        assert_eq!(w.link(a).unwrap().status, Status::NoResult);
        // A reply with no time is taken as new.
        let untimed = Result_ { at: None, ..old };
        assert_eq!(w.turn_ended(1, Some(&untimed)), vec![(a, 2)]);
    }

    #[test]
    fn a_turn_with_no_result_shows_on_the_tab_it_came_from() {
        let mut w = Wires::default();
        w.connect(1, 2, at(MADE)).unwrap();
        assert!(w.turn_ended(1, None).is_empty());
        let none = |_: PaneId, _: u64| false;
        assert_eq!(w.badge(&[1], none).unwrap().text, "Wire: no result");
        assert_eq!(w.badge(&[2], none), None);
    }

    #[test]
    fn the_badge_follows_the_result_on_the_tab_it_goes_to() {
        let mut w = Wires::default();
        let a = w.connect(1, 2, at(MADE)).unwrap();
        let none = |_: PaneId, _: u64| false;
        assert_eq!(w.badge(&[1], none), None);
        assert_eq!(w.badge(&[2], none), None);
        w.turn_ended(1, Some(&result("msg_1", "2026-12-25T10:05:00Z")));
        let waits = |pane: PaneId, id: u64| pane == 2 && id == a;
        let badge = w.badge(&[2, 7], waits).unwrap();
        assert_eq!(badge.text, "Wire: result waits");
        assert_eq!(badge.color.as_deref(), Some(BUSY_COLOR));
        assert_eq!(w.badge(&[1], waits), None);
        w.sent(a, &Err(Refusal::NotSubmitted));
        assert_eq!(w.badge(&[2], none).unwrap().text, "Wire: not sent");
        w.sent(a, &Ok(()));
        assert_eq!(w.link(a).unwrap().status, Status::Sent);
        assert_eq!(w.badge(&[2], none), None);
    }

    #[test]
    fn cutting_a_tab_takes_its_wires_both_ways() {
        let mut w = Wires::default();
        w.connect(1, 2, at(MADE)).unwrap();
        w.connect(3, 1, at(MADE)).unwrap();
        w.connect(3, 4, at(MADE)).unwrap();
        let cut: Vec<(PaneId, PaneId)> = w.cut(&[1, 9]).iter().map(|l| (l.from, l.to)).collect();
        assert_eq!(cut, vec![(1, 2), (3, 1)]);
        assert_eq!(w.links.len(), 1);
        // Once cut, the loop it would have closed may be wired.
        assert!(w.connect(2, 1, at(MADE)).is_ok());
        // Ids are never used again.
        assert_eq!(w.connect(5, 6, at(MADE)), Ok(4));
    }

    #[test]
    fn the_prompt_carries_the_folder_and_the_result() {
        let prompt = wire_prompt(
            "From {folder}:",
            "loupe",
            "\n Two tests fail.\n\n- one\n- two\n",
            100,
        );
        assert_eq!(prompt, "From loupe:\n\nTwo tests fail.\n\n- one\n- two");
    }

    #[test]
    fn a_long_result_is_cut_and_says_so() {
        let prompt = wire_prompt("From {folder}:", "x", "abcdefghij", 4);
        assert_eq!(
            prompt,
            "From x:\n\nabcd\n\n[Cut here by the wire: 6 more characters of this result are \
             in the other session's last reply.]"
        );
        // Characters, not bytes, are counted.
        assert!(wire_prompt("", "x", "ééééé", 5).ends_with("ééééé"));
    }

    #[test]
    fn the_default_prompt_names_the_folder() {
        let config = Config::default_config();
        let prompt = wire_prompt(
            &config.loupe_trial_wire_prompt,
            "loupe",
            "Done.",
            config.loupe_trial_wire_max_chars,
        );
        assert_eq!(
            prompt,
            "Ben wired the session in loupe to you: it finished a turn, and its result \
             follows. Take it up in your own work.\n\nDone."
        );
        assert_eq!(config.loupe_trial_wire_max_chars, 8000);
    }

    #[test]
    fn a_tab_is_named_by_its_number_from_one() {
        assert_eq!(tab_index("1", 3), Some(0));
        assert_eq!(tab_index(" #3 ", 3), Some(2));
        assert_eq!(tab_index("4", 3), None);
        assert_eq!(tab_index("0", 3), None);
        assert_eq!(tab_index("two", 3), None);
        assert_eq!(tab_index("", 3), None);
    }

    #[test]
    fn a_turn_ends_when_a_working_or_holding_session_goes_idle() {
        use SessionState::*;
        assert!(ends_turn(Working, Idle));
        assert!(ends_turn(Holding, Idle));
        assert!(!ends_turn(NoSession, Idle));
        assert!(!ends_turn(Idle, Working));
        assert!(!ends_turn(Working, Holding));
    }

    /// A transcript as Claude Code writes it: the result read from it is
    /// the last turn's last text, and a later prompt with no reply yet
    /// leaves none.
    #[test]
    fn the_result_is_read_from_a_transcript() {
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"run the tests"},"timestamp":"2026-12-25T10:01:00.000Z","origin":{"kind":"human"}}"#,
            r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"text","text":"Running them."}]},"timestamp":"2026-12-25T10:01:01.000Z"}"#,
            r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"tool_use","id":"toolu_a","name":"Bash","input":{}}]},"timestamp":"2026-12-25T10:01:01.500Z"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_a","type":"tool_result","content":"ok"}]},"timestamp":"2026-12-25T10:01:30.000Z"}"#,
            r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"text","text":"All 187 tests pass."}]},"timestamp":"2026-12-25T10:01:31.000Z"}"#,
            r#"{"type":"system","subtype":"turn_duration","timestamp":"2026-12-25T10:01:31.200Z"}"#,
        ];
        let t = Transcript::parse(&lines.join("\n"));
        assert_eq!(
            result_of(&t),
            Some(Result_ {
                id: "msg_2".to_string(),
                at: Some(at("2026-12-25T10:01:31Z")),
                text: "All 187 tests pass.".to_string(),
            })
        );
        let mut t = t;
        t.add_line(r#"{"type":"user","message":{"role":"user","content":"now the docs"},"timestamp":"2026-12-25T10:02:00.000Z","origin":{"kind":"human"}}"#);
        assert_eq!(result_of(&t), None);
    }
}
