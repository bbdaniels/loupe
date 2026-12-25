//! Morning open (`loupe_trial_morning_open`): opens one tab per Ready card
//! on the vault board and sends each tab its card.
//!
//! `morning_open.open` runs `loupe_trial_morning_open_board_command` (by
//! default the board's own parser over every project's `Tasks.md`), which
//! lists the Ready cards as JSON lines, shows Ben the list, and on his Enter
//! opens a tab per card in the card's folder on
//! `loupe_trial_morning_open_command` (`claude`), then sends each tab
//! `loupe_trial_morning_open_prompt` and its card through `send_when_idle`.
//! Typing part of a project's name or a card's title first opens only the
//! cards that match.
//!
//! A card whose project names no folder that exists on this machine is left
//! out, and so is a card whose tab is open already, so a second
//! `morning_open.open` opens only what is new. Each tab carries a badge with
//! its card's title while its card waits, once it went, or when it was not
//! sent. Nothing opens on its own at start: Ben runs the action.

use super::{
    first_window, in_window, login_shell_args, refresh_windows, run_command, run_job,
    send_when_idle, spawn_tab, waiting, window_and_tab_of_pane, ActionContext, ActionSpec, Badge,
    CommandOutput, Feature, NewTab, Place, Refusal, Sent,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use mux::window::WindowId as MuxWindowId;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

pub struct MorningOpen;
pub static FEATURE: MorningOpen = MorningOpen;

const NAME: &str = "morning_open";

const ACTIONS: &[ActionSpec] = &[ActionSpec {
    name: "morning_open.open",
    brief: "Open a tab for each Ready card on the board",
    doc: "Lists the Ready cards of the vault board, then opens a Claude session in each card's folder and sends it its card",
    keys: &[],
}];

/// The tag of the one prompt each opened tab is sent.
const TAG_CARD: u64 = 0;

/// How long the board's listing may run. A guess: the default reads about
/// forty `Tasks.md` files in well under a second.
const LISTING_LIMIT: Duration = Duration::from_secs(60);

/// How many cards the confirmation lists by name.
const LIST_AT_MOST: usize = 30;

/// How much of a card's title its tab's badge shows.
const BADGE_TITLE_CHARS: usize = 32;

const BUSY_COLOR: &str = "#fb923c";
const STUCK_COLOR: &str = "#f87171";
const DONE_COLOR: &str = "#60a5fa";

/// One Ready card, as the board's listing gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
struct Card {
    #[serde(default)]
    project: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    card: String,
}

impl Card {
    /// The name the card goes by in the list and on its tab.
    fn name(&self) -> &str {
        if self.title.is_empty() {
            &self.card
        } else {
            &self.title
        }
    }

    /// What tells two cards apart: an open tab's card is not opened again.
    fn key(&self) -> String {
        format!("{}\n{}", self.project, self.name())
    }
}

/// The board's listing, read: the cards to open, those with no folder here,
/// and how many lines were not cards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Listing {
    cards: Vec<Card>,
    no_folder: Vec<Card>,
    bad_lines: usize,
}

/// Reads the listing the board command printed, one JSON card per line;
/// blank lines are skipped, and a line that is not a card with text counts
/// as bad.
fn parse_listing(stdout: &str) -> Listing {
    let mut listing = Listing::default();
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match serde_json::from_str::<Card>(line) {
            Ok(card) if !card.card.trim().is_empty() => {
                if card.cwd.trim().is_empty() {
                    listing.no_folder.push(card);
                } else {
                    listing.cards.push(card);
                }
            }
            _ => listing.bad_lines += 1,
        }
    }
    listing
}

/// The cards to open for Ben's answer: all on a blank answer, else those
/// whose project or title holds it, case aside; never a card whose key is
/// in `open`, which has a tab already.
fn choose<'a>(cards: &'a [Card], answer: &str, open: &HashSet<String>) -> Vec<&'a Card> {
    let answer = answer.trim().to_lowercase();
    cards
        .iter()
        .filter(|c| !open.contains(&c.key()))
        .filter(|c| {
            answer.is_empty()
                || c.project.to_lowercase().contains(&answer)
                || c.title.to_lowercase().contains(&answer)
        })
        .collect()
}

/// The prompt a card's tab is sent: `prefix`, its `{project}` filled, then
/// the card, all on one line, as every prompt sent is pasted.
fn card_prompt(prefix: &str, card: &Card) -> String {
    let project = if card.project.is_empty() {
        "this"
    } else {
        &card.project
    };
    let text = format!("{} {}", prefix.replace("{project}", project), card.card);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What Ben is shown before anything opens: the cards, and what is left
/// out and why.
fn confirmation(listing: &Listing, new: &[&Card]) -> String {
    let projects: HashSet<&str> = new.iter().map(|c| c.project.as_str()).collect();
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut text = format!(
        "{} Ready card{} in {} project{} to open:\n",
        new.len(),
        plural(new.len()),
        projects.len(),
        plural(projects.len()),
    );
    for card in new.iter().take(LIST_AT_MOST) {
        text.push_str(&format!("  {}: {}\n", card.project, card.name()));
    }
    if new.len() > LIST_AT_MOST {
        text.push_str(&format!("  and {} more\n", new.len() - LIST_AT_MOST));
    }
    let open = listing.cards.len() - new.len();
    if open > 0 {
        text.push_str(&format!("Left out, their tabs open already: {open}\n"));
    }
    if !listing.no_folder.is_empty() {
        let names: Vec<String> = listing
            .no_folder
            .iter()
            .map(|c| format!("{}: {}", c.project, c.name()))
            .collect();
        text.push_str(&format!(
            "Left out, no folder of their project on this machine: {}\n",
            names.join("; ")
        ));
    }
    if listing.bad_lines > 0 {
        text.push_str(&format!(
            "Lines of the listing that were not cards: {}\n",
            listing.bad_lines
        ));
    }
    text
}

/// Why the listing gave nothing to open, or `None` when it ran well.
fn listing_failure(output: &anyhow::Result<CommandOutput>) -> Option<String> {
    match output {
        Err(err) => Some(format!("The board's listing did not start: {err:#}")),
        Ok(out) if out.timed_out => Some(format!(
            "The board's listing ran past {} seconds and was stopped.",
            LISTING_LIMIT.as_secs()
        )),
        Ok(out) if !out.success() => Some(format!(
            "The board's listing failed (exit {:?}): {}",
            out.status,
            out.stderr.trim()
        )),
        Ok(_) => None,
    }
}

/// Where an opened tab's card stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Waiting,
    Sent,
    NotSent,
}

#[derive(Clone, Debug)]
struct Opened {
    key: String,
    title: String,
    status: Status,
}

/// `title` cut to `BADGE_TITLE_CHARS`, at a word's end where there is one.
fn short(title: &str) -> String {
    if title.chars().count() <= BADGE_TITLE_CHARS {
        return title.to_string();
    }
    let cut: String = title.chars().take(BADGE_TITLE_CHARS).collect();
    let cut = match cut.rfind(' ') {
        Some(at) if at > 0 => &cut[..at],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end())
}

/// An opened tab's badge; `waits` when its card is still in the outbox.
fn status_badge(opened: &Opened, waits: bool) -> Badge {
    let title = short(&opened.title);
    let (text, color) = match (opened.status, waits) {
        (_, true) | (Status::Waiting, _) => (format!("Card waits: {title}"), BUSY_COLOR),
        (Status::Sent, false) => (format!("Card: {title}"), DONE_COLOR),
        (Status::NotSent, false) => (format!("Card not sent: {title}"), STUCK_COLOR),
    };
    Badge {
        text,
        color: Some(color.to_string()),
    }
}

/// The tabs opened and the cards they hold, the cards whose tabs are being
/// opened, and whether the board is being listed.
#[derive(Default)]
struct State {
    opened: HashMap<PaneId, Opened>,
    opening: HashSet<String>,
    listing: bool,
}

impl State {
    /// The keys of the cards with a tab open or opening.
    fn open_keys(&self) -> HashSet<String> {
        self.opened
            .values()
            .map(|o| o.key.clone())
            .chain(self.opening.iter().cloned())
            .collect()
    }
}

lazy_static::lazy_static! {
    static ref STATE: Mutex<State> = Mutex::new(State::default());
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Opens a tab for `card` in mux window `window`, on `command`, and puts
/// its prompt in the outbox.
fn open_card(window: MuxWindowId, card: Card, command: &str, prefix: &str) {
    let key = card.key();
    state().opening.insert(key.clone());
    let prompt = card_prompt(prefix, &card);
    let title = card.name().to_string();
    let tab = NewTab {
        cwd: Some(card.cwd),
        args: Some(login_shell_args(command)),
    };
    spawn_tab(
        window,
        tab,
        Box::new(move |spawned| {
            state().opening.remove(&key);
            match spawned {
                Ok(pane) => {
                    let opened = Opened {
                        key,
                        title,
                        status: Status::Waiting,
                    };
                    state().opened.insert(pane, opened);
                    send_when_idle(NAME, pane, TAG_CARD, &prompt, Place::First);
                }
                Err(err) => {
                    log::error!("Loupe morning_open: opening a tab for {title:?}: {err:#}");
                }
            }
            refresh_windows();
        }),
    );
}

/// Shows Ben the listing, or why there is none, and opens the cards he
/// chooses in mux window `window`.
fn confirm_and_open(
    ctx: &mut ActionContext,
    window: MuxWindowId,
    listing: Result<Listing, String>,
) {
    let listing = match listing {
        Ok(listing) => listing,
        Err(failure) => {
            ctx.read_line(
                &format!("Morning open: {failure}"),
                "Press Enter to close: ",
                |_| {},
            );
            return;
        }
    };
    let new = choose(&listing.cards, "", &state().open_keys());
    let mut description = confirmation(&listing, &new);
    if new.is_empty() {
        description.push_str("Nothing to open.");
        ctx.read_line(&description, "Press Enter to close: ", |_| {});
        return;
    }
    description.push_str(
        "Enter opens them all; or type part of a project's name or a card's title to open \
         only those.",
    );
    ctx.read_line(&description, "Open: ", move |answer| {
        let Some(answer) = answer else {
            return;
        };
        let config = config::configuration();
        let chosen: Vec<Card> = choose(&listing.cards, &answer, &state().open_keys())
            .into_iter()
            .cloned()
            .collect();
        log::info!("Loupe morning_open: opening {} cards", chosen.len());
        for card in chosen {
            open_card(
                window,
                card,
                &config.loupe_trial_morning_open_command,
                &config.loupe_trial_morning_open_prompt,
            );
        }
    });
}

impl Feature for MorningOpen {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_morning_open
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        if action != "morning_open.open" {
            return;
        }
        let pane = ctx.pane;
        let Some(window) = pane
            .and_then(window_and_tab_of_pane)
            .map(|(window, _)| window)
            .or_else(first_window)
        else {
            return;
        };
        {
            let mut st = state();
            if st.listing {
                return;
            }
            st.listing = true;
        }
        let command = config::configuration()
            .loupe_trial_morning_open_board_command
            .clone();
        run_job(
            move || run_command(&command, None, LISTING_LIMIT),
            move |output| {
                state().listing = false;
                let listing = match listing_failure(&output) {
                    Some(failure) => Err(failure),
                    None => Ok(output.map(|o| parse_listing(&o.stdout)).unwrap_or_default()),
                };
                if !in_window(window, pane, move |ctx| {
                    confirm_and_open(ctx, window, listing)
                }) {
                    log::warn!("Loupe morning_open: the window that asked is gone");
                }
            },
        );
    }

    fn on_pane_closed(&self, pane: PaneId) {
        state().opened.remove(&pane);
    }

    fn on_sent(&self, sent: &Sent) {
        let mut st = state();
        if sent.result == Err(Refusal::NoPane) {
            st.opened.remove(&sent.pane);
            return;
        }
        let Some(opened) = st.opened.get_mut(&sent.pane) else {
            return;
        };
        opened.status = match &sent.result {
            Ok(()) => Status::Sent,
            Err(refusal) => {
                log::warn!(
                    "Loupe morning_open: pane {}: the card was not sent: {refusal:?}",
                    sent.pane
                );
                Status::NotSent
            }
        };
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let opened: Vec<(PaneId, Opened)> = {
            let st = state();
            panes
                .iter()
                .filter_map(|p| Some((*p, st.opened.get(p)?.clone())))
                .collect()
        };
        opened.first().map(|(pane, opened)| {
            let waits = waiting(NAME, *pane).iter().any(|o| o.tag == TAG_CARD);
            status_badge(opened, waits)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(project: &str, title: &str, cwd: &str) -> Card {
        Card {
            project: project.to_string(),
            title: title.to_string(),
            cwd: cwd.to_string(),
            card: format!("{title}: do it"),
        }
    }

    /// Lines as the default board command prints them (shortened from its
    /// run over the vault on 2026-12-25), a card with no folder, a card with
    /// no text, a line that is not JSON, a card with only a folder and text,
    /// and a blank line.
    const LISTING: &str = r#"{"project": "Loupe", "title": "One table of light colors", "cwd": "/Users/bbdaniels/Projects/loupe", "card": "One table of light colors: build the runner's design."}
{"project": "CV", "title": "One papers registry in the CV repository", "cwd": "", "card": "One papers registry in the CV repository: build the tracked registry."}
{"project": "Qutub India", "title": "Network map slides", "cwd": "/Users/bbdaniels/Projects/qutub-india", "card": "Network map slides: put the During and After three-tier maps in the deck.", "extra": 1}

{"project": "Loupe", "title": "Empty", "cwd": "/tmp", "card": "  "}
Traceback (most recent call last):
{"cwd": "/tmp", "card": "A card with no project"}
"#;

    #[test]
    fn the_listing_is_read_into_cards_left_out_cards_and_bad_lines() {
        let listing = parse_listing(LISTING);
        let names: Vec<&str> = listing.cards.iter().map(|c| c.name()).collect();
        assert_eq!(
            names,
            [
                "One table of light colors",
                "Network map slides",
                "A card with no project"
            ]
        );
        assert_eq!(
            listing.cards[1].cwd,
            "/Users/bbdaniels/Projects/qutub-india"
        );
        assert_eq!(listing.no_folder.len(), 1);
        assert_eq!(listing.no_folder[0].project, "CV");
        assert_eq!(listing.bad_lines, 2);
    }

    #[test]
    fn an_empty_listing_has_nothing() {
        assert_eq!(parse_listing(""), Listing::default());
        assert_eq!(parse_listing("\n\n"), Listing::default());
    }

    #[test]
    fn a_blank_answer_chooses_every_card_not_open() {
        let cards = vec![
            card("Loupe", "Colors", "/a"),
            card("Qutub India", "Maps", "/b"),
            card("Qutub India", "Vouchers", "/b"),
        ];
        let mut open = HashSet::new();
        assert_eq!(choose(&cards, "", &open).len(), 3);
        open.insert(cards[1].key());
        let names: Vec<&str> = choose(&cards, "  ", &open)
            .iter()
            .map(|c| c.name())
            .collect();
        assert_eq!(names, ["Colors", "Vouchers"]);
    }

    #[test]
    fn an_answer_chooses_by_project_or_title_case_aside() {
        let cards = vec![
            card("Loupe", "Colors", "/a"),
            card("Qutub India", "Maps", "/b"),
            card("Qutub India", "Vouchers", "/b"),
        ];
        let open = HashSet::new();
        let names = |answer: &str| -> Vec<String> {
            choose(&cards, answer, &open)
                .iter()
                .map(|c| c.name().to_string())
                .collect()
        };
        assert_eq!(names("qutub"), ["Maps", "Vouchers"]);
        assert_eq!(names(" COLOR "), ["Colors"]);
        assert!(names("nothing like it").is_empty());
    }

    #[test]
    fn two_cards_of_one_title_in_two_projects_are_two_cards() {
        assert_ne!(card("A", "Same", "/a").key(), card("B", "Same", "/a").key());
    }

    #[test]
    fn the_prompt_fills_the_project_and_is_one_line() {
        let mut c = card("Qutub India", "Maps", "/b");
        c.card = "Maps: put the maps\nin the deck.  Open parts: one; two.".to_string();
        let prompt = card_prompt(
            "Open a work session on the {project} project, then do this card:",
            &c,
        );
        assert_eq!(
            prompt,
            "Open a work session on the Qutub India project, then do this card: Maps: put the \
             maps in the deck. Open parts: one; two."
        );
        assert!(!prompt.contains('\n'));
        assert!(!prompt.contains("  "));
        c.project.clear();
        assert!(card_prompt("On the {project} project:", &c).starts_with("On the this project:"));
    }

    #[test]
    fn the_default_prompt_reads_as_a_sentence_before_the_card() {
        let config = Config::default_config();
        let prompt = card_prompt(
            &config.loupe_trial_morning_open_prompt,
            &card("Loupe", "Colors", "/a"),
        );
        assert_eq!(
            prompt,
            "Open a work session on the Loupe project, then do this card from the Ready \
             column of its board: Colors: do it"
        );
    }

    #[test]
    fn the_confirmation_counts_and_says_what_is_left_out() {
        let listing = parse_listing(LISTING);
        let mut open = HashSet::new();
        open.insert(listing.cards[0].key());
        let new = choose(&listing.cards, "", &open);
        let text = confirmation(&listing, &new);
        assert!(text.starts_with("2 Ready cards in 2 projects to open:\n"));
        assert!(text.contains("  Qutub India: Network map slides\n"));
        assert!(!text.contains("One table of light colors"));
        assert!(text.contains("Left out, their tabs open already: 1\n"));
        assert!(text.contains(
            "Left out, no folder of their project on this machine: CV: One papers registry \
             in the CV repository\n"
        ));
        assert!(text.contains("not cards: 2\n"));
    }

    #[test]
    fn a_long_confirmation_lists_some_cards_and_counts_the_rest() {
        let cards: Vec<Card> = (0..LIST_AT_MOST + 3)
            .map(|i| card("P", &format!("Card {i}"), "/a"))
            .collect();
        let listing = Listing {
            cards,
            ..Listing::default()
        };
        let new = choose(&listing.cards, "", &HashSet::new());
        let text = confirmation(&listing, &new);
        let head = format!("{} Ready cards in 1 project to open:", LIST_AT_MOST + 3);
        assert!(text.starts_with(&head));
        assert!(text.contains("  and 3 more\n"));
        assert_eq!(text.lines().count(), 1 + LIST_AT_MOST + 1);
    }

    #[test]
    fn a_failed_listing_says_why() {
        let out = |status, timed_out| {
            Ok(CommandOutput {
                status,
                stdout: String::new(),
                stderr: "No module named board\n".to_string(),
                timed_out,
            })
        };
        assert_eq!(listing_failure(&out(Some(0), false)), None);
        assert_eq!(
            listing_failure(&out(Some(1), false)).unwrap(),
            "The board's listing failed (exit Some(1)): No module named board"
        );
        assert!(listing_failure(&out(None, true))
            .unwrap()
            .contains("ran past 60 seconds"));
        assert!(listing_failure(&Err(anyhow::anyhow!("no shell")))
            .unwrap()
            .contains("did not start"));
    }

    #[test]
    fn the_badge_follows_the_card() {
        let mut opened = Opened {
            key: "k".to_string(),
            title: "One table of light colors and the lights file it reads".to_string(),
            status: Status::Waiting,
        };
        let badge = status_badge(&opened, true);
        assert_eq!(badge.text, "Card waits: One table of light colors and…");
        assert_eq!(badge.color.as_deref(), Some(BUSY_COLOR));
        opened.title = "Colors".to_string();
        opened.status = Status::Sent;
        assert_eq!(status_badge(&opened, false).text, "Card: Colors");
        assert_eq!(status_badge(&opened, true).text, "Card waits: Colors");
        opened.status = Status::NotSent;
        let badge = status_badge(&opened, false);
        assert_eq!(badge.text, "Card not sent: Colors");
        assert_eq!(badge.color.as_deref(), Some(STUCK_COLOR));
    }

    /// The default listing, run for real over the vault when the vault and
    /// the board script are on this machine: every line it prints is a
    /// card, and every folder it gives is there. Reads the vault only.
    #[test]
    fn the_default_listing_reads_the_real_board_when_there_is_one() {
        let home = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default());
        if !home.join(".claude/scripts/board.py").exists()
            || !home.join("Projects/obsidian").exists()
        {
            return;
        }
        let config = Config::default_config();
        let out = run_command(
            &config.loupe_trial_morning_open_board_command,
            None,
            LISTING_LIMIT,
        );
        assert_eq!(listing_failure(&out), None);
        let listing = parse_listing(&out.unwrap().stdout);
        assert_eq!(listing.bad_lines, 0);
        for card in listing.cards.iter().chain(&listing.no_folder) {
            assert!(!card.project.is_empty());
            assert!(card.card.starts_with(&card.title));
        }
        for card in &listing.cards {
            assert!(std::path::Path::new(&card.cwd).is_dir(), "{}", card.cwd);
        }
    }
}
