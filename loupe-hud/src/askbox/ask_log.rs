//! `AskLog`: what Ben asked the box's session and what it answered, oldest
//! first; the record the HUD's Ask tab shows. The gate keeps its own records
//! only for as long as one launch of the session lasts, so the HUD keeps this
//! one ([`super::session`] reads and writes it). Ported from the end of
//! helpers/LoupeHUD/Services/AskBox.swift.
//!
//! The file is `JSONEncoder` with `.iso8601` dates and
//! `[.prettyPrinted, .sortedKeys]`:
//! `{"entries":[{"askedAt","id","inFront","question","requestId","state","text"}]}`,
//! with a nil optional left out. Written here as Foundation writes it: two
//! spaces of indent, `"key" : value`, "/" escaped as "\/".
//!
//! Kept from Swift: `.iso8601` writes whole seconds, so a fraction of a
//! second is dropped on the way to the file, and reads only whole seconds,
//! so a date written with a fraction is refused and with it the whole log.
//!
//! Not verified against Foundation: how its pretty printer writes an empty
//! array (written here as `[]`), and the letter case of a `\u` escape.
//! Both read back the same.

use super::ask_box::Outcome;
use crate::procs::json_int;
use crate::procs::snapshot::parse_iso8601;
use crate::sessions::filing::civil_from_days;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Sending,
    Working,
    Reply,
    Approval,
    Failed,
}

impl State {
    pub fn raw_value(self) -> &'static str {
        match self {
            State::Sending => "sending",
            State::Working => "working",
            State::Reply => "reply",
            State::Approval => "approval",
            State::Failed => "failed",
        }
    }

    pub fn from_raw(s: &str) -> Option<State> {
        Some(match s {
            "sending" => State::Sending,
            "working" => State::Working,
            "reply" => State::Reply,
            "approval" => State::Approval,
            "failed" => State::Failed,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    /// Seconds since 1970.
    pub asked_at: f64,
    pub question: String,
    /// What was in front of him (`Context::in_front`); nil for typed words
    /// and when nothing was read.
    pub in_front: Option<String>,
    pub state: State,
    /// The reply, the permission asked for, or why there was no answer.
    pub text: String,
    /// While a permission waits: its request's id, for Allow and Deny.
    pub request_id: Option<String>,
}

impl Entry {
    /// `Entry(id:askedAt:question:)` with the defaults.
    pub fn new(id: i64, asked_at: f64, question: &str) -> Self {
        Entry {
            id,
            asked_at,
            question: question.to_string(),
            in_front: None,
            state: State::Sending,
            text: String::new(),
            request_id: None,
        }
    }

    /// Still waiting on the session.
    pub fn is_open(&self) -> bool {
        matches!(self.state, State::Sending | State::Working | State::Approval)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AskLog {
    entries: Vec<Entry>,
}

/// The most exchanges kept; the oldest go first.
pub const KEEP: usize = 200;

impl AskLog {
    pub fn new() -> Self {
        AskLog::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Record words on their way to the session; the entry's id.
    pub fn add(&mut self, question: &str, at: f64) -> i64 {
        let id = self.entries.last().map_or(0, |e| e.id) + 1;
        self.entries.push(Entry::new(id, at, question));
        if self.entries.len() > KEEP {
            let extra = self.entries.len() - KEEP;
            self.entries.drain(..extra);
        }
        id
    }

    pub fn note(&mut self, id: i64, in_front: Option<String>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.in_front = in_front;
        }
    }

    /// What the gate or the session said about entry `id`. An entry that
    /// already has its reply or its failure keeps it.
    pub fn settle(&mut self, id: i64, outcome: Outcome) {
        let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else { return };
        if !e.is_open() {
            return;
        }
        e.request_id = None;
        match outcome {
            Outcome::Working => {
                e.state = State::Working;
                e.text = String::new();
            }
            Outcome::Reply(text) => {
                e.state = State::Reply;
                e.text = text;
            }
            Outcome::Approval(request, request_id) => {
                e.state = State::Approval;
                e.text = request;
                e.request_id = request_id;
            }
            Outcome::Failed(reason) => {
                e.state = State::Failed;
                e.text = reason;
            }
        }
    }

    /// Ben gave his verdict on request `request_id`: its entry works on,
    /// until the gate says otherwise.
    pub fn decided(&mut self, request_id: &str) {
        for e in self.entries.iter_mut().filter(|e| e.request_id.as_deref() == Some(request_id)) {
            e.state = State::Working;
            e.text = String::new();
            e.request_id = None;
        }
    }

    /// At the HUD's start: nothing is waiting on an entry an earlier run
    /// left open, so each says that its reply was not seen.
    pub fn close_open(&mut self) {
        for e in self.entries.iter_mut().filter(|e| e.is_open()) {
            e.state = State::Failed;
            e.request_id = None;
            e.text = "LoupeHUD restarted before the reply came; it may be in the session".into();
        }
    }

    /// `JSONDecoder` with `.iso8601`: every key of an entry is required but
    /// `inFront` and `requestId`, which may be missing or null (the
    /// synthesized decoder ignores the defaults of `state` and `text`).
    /// Keys it does not know are ignored. As in the earlier slices, an id
    /// written as a float with an integer value is read as that integer.
    pub fn decode(data: &[u8]) -> Option<AskLog> {
        let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(data) else { return None };
        let Value::Array(list) = top.get("entries")? else { return None };
        let mut entries = Vec::with_capacity(list.len());
        for v in list {
            let e = v.as_object()?;
            let string = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
            let optional = |k: &str| -> Option<Option<String>> {
                match e.get(k) {
                    None | Some(Value::Null) => Some(None),
                    Some(Value::String(s)) => Some(Some(s.clone())),
                    Some(_) => None,
                }
            };
            entries.push(Entry {
                id: json_int(e.get("id")?)?,
                asked_at: parse_whole_seconds(e.get("askedAt")?.as_str()?)?,
                question: string("question")?,
                in_front: optional("inFront")?,
                state: State::from_raw(e.get("state")?.as_str()?)?,
                text: string("text")?,
                request_id: optional("requestId")?,
            });
        }
        Some(AskLog { entries })
    }

    /// The file's text.
    pub fn encoded(&self) -> String {
        let mut out = String::from("{\n  \"entries\" : ");
        if self.entries.is_empty() {
            out += "[]";
        } else {
            out += "[\n";
            for (n, e) in self.entries.iter().enumerate() {
                let mut fields: Vec<(&str, String)> = vec![
                    ("askedAt", json_string(&format_whole_seconds(e.asked_at))),
                    ("id", e.id.to_string()),
                ];
                if let Some(f) = &e.in_front {
                    fields.push(("inFront", json_string(f)));
                }
                fields.push(("question", json_string(&e.question)));
                if let Some(r) = &e.request_id {
                    fields.push(("requestId", json_string(r)));
                }
                fields.push(("state", json_string(e.state.raw_value())));
                fields.push(("text", json_string(&e.text)));
                out += "    {\n";
                let body: Vec<String> = fields.iter().map(|(k, v)| format!("      \"{k}\" : {v}")).collect();
                out += &body.join(",\n");
                out += "\n    }";
                out += if n + 1 < self.entries.len() { ",\n" } else { "\n" };
            }
            out += "  ]";
        }
        out += "\n}";
        out
    }
}

/// A JSON string as Foundation writes it: "/" escaped.
fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default().replace('/', "\\/")
}

/// `ISO8601DateFormatter` with `.withInternetDateTime` in UTC: whole
/// seconds, the fraction dropped (toward the past), then "Z".
pub fn format_whole_seconds(t: f64) -> String {
    let secs = t.floor() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// `.iso8601` decoding: `.withInternetDateTime` without fractional seconds.
fn parse_whole_seconds(s: &str) -> Option<f64> {
    if s.contains('.') {
        return None;
    }
    parse_iso8601(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_records_an_exchange_and_keeps_its_reply() {
        let mut log = AskLog::new();
        let at = 1_800_000_000.0;
        let id = log.add("what is this", at);
        log.note(id, Some("Preview".into()));
        assert_eq!(log.entries().last().unwrap().state, State::Sending);
        assert!(log.entries()[0].is_open());
        log.settle(id, Outcome::Working);
        log.settle(id, Outcome::Approval("Bash: list a folder".into(), Some("abcde".into())));
        assert_eq!(log.entries()[0].state, State::Approval);
        assert_eq!(log.entries()[0].text, "Bash: list a folder");
        log.settle(id, Outcome::Working);
        assert_eq!(log.entries()[0].text, "");
        log.settle(id, Outcome::Reply("A picture.".into()));
        // A later word from the gate does not replace a reply.
        log.settle(id, Outcome::Failed("no reply after 15 minutes".into()));
        let mut want = Entry::new(id, at, "what is this");
        want.in_front = Some("Preview".into());
        want.state = State::Reply;
        want.text = "A picture.".into();
        assert_eq!(log.entries(), [want]);
    }

    #[test]
    fn the_log_numbers_entries_onward_and_drops_the_oldest_past_its_limit() {
        let mut log = AskLog::new();
        for n in 1..=(KEEP + 3) {
            assert_eq!(log.add(&format!("q{n}"), crate::procs::now()), n as i64);
        }
        assert_eq!(log.entries().len(), KEEP);
        assert_eq!(log.entries().first().map(|e| e.id), Some(4));
        assert_eq!(log.add("next", crate::procs::now()), KEEP as i64 + 4);
    }

    #[test]
    fn an_entry_left_open_by_an_earlier_run_says_its_reply_was_not_seen() {
        let mut log = AskLog::new();
        let done = log.add("first", crate::procs::now());
        log.settle(done, Outcome::Reply("yes".into()));
        let open = log.add("second", crate::procs::now());
        log.settle(open, Outcome::Working);
        log.close_open();
        assert_eq!(log.entries()[0].state, State::Reply);
        assert_eq!(log.entries()[1].state, State::Failed);
        assert!(log.entries()[1].text.starts_with("LoupeHUD restarted"));
    }

    #[test]
    fn the_log_reads_back_what_it_wrote() {
        let mut log = AskLog::new();
        let id = log.add("keep this", 1_800_000_000.0);
        log.note(id, Some("Helium, \"A page\", https://example.org/".into()));
        log.settle(id, Outcome::Reply("Kept.".into()));
        let data = log.encoded();
        assert_eq!(AskLog::decode(data.as_bytes()), Some(log));
        assert_eq!(AskLog::decode(b"not a log"), None);
    }

    #[test]
    fn the_log_holds_a_permissions_id_until_it_is_decided() {
        let mut log = AskLog::new();
        let id = log.add("push it", 0.0);
        log.settle(id, Outcome::Approval("Bash: git push".into(), Some("abcde".into())));
        assert_eq!(log.entries()[0].request_id.as_deref(), Some("abcde"));
        assert_eq!(
            AskLog::decode(log.encoded().as_bytes()).unwrap().entries()[0].request_id.as_deref(),
            Some("abcde")
        );
        log.decided("abcde");
        assert_eq!(log.entries()[0].state, State::Working);
        assert_eq!(log.entries()[0].request_id, None);
        assert!(log.entries()[0].is_open());
        log.settle(id, Outcome::Reply("pushed".into()));
        assert_eq!(log.entries()[0].state, State::Reply);
    }

    #[test]
    fn the_file_is_written_as_foundation_writes_it() {
        let mut log = AskLog::new();
        let id = log.add("keep this", 1_800_000_000.75);
        log.note(id, Some("Helium, https://example.org/".into()));
        log.settle(id, Outcome::Approval("Bash: ls".into(), Some("abcde".into())));
        log.add("next", 0.0);
        assert_eq!(
            log.encoded(),
            "{\n  \"entries\" : [\n    {\n      \"askedAt\" : \"2027-01-15T08:00:00Z\",\n      \"id\" : 1,\n      \
             \"inFront\" : \"Helium, https:\\/\\/example.org\\/\",\n      \"question\" : \"keep this\",\n      \
             \"requestId\" : \"abcde\",\n      \"state\" : \"approval\",\n      \"text\" : \"Bash: ls\"\n    },\n    \
             {\n      \"askedAt\" : \"1970-01-01T00:00:00Z\",\n      \"id\" : 2,\n      \"question\" : \"next\",\n      \
             \"state\" : \"sending\",\n      \"text\" : \"\"\n    }\n  ]\n}"
        );
        assert_eq!(AskLog::new().encoded(), "{\n  \"entries\" : []\n}");
        assert_eq!(AskLog::decode(AskLog::new().encoded().as_bytes()), Some(AskLog::new()));
    }

    #[test]
    fn a_fraction_of_a_second_is_dropped_on_writing_and_refused_on_reading() {
        let mut log = AskLog::new();
        log.add("q", 1_800_000_000.75);
        let back = AskLog::decode(log.encoded().as_bytes()).unwrap();
        assert_eq!(back.entries()[0].asked_at, 1_800_000_000.0);
        assert_eq!(format_whole_seconds(-0.5), "1969-12-31T23:59:59Z");
        let fraction = r#"{"entries":[{"askedAt":"2027-01-15T08:00:00.5Z","id":1,"question":"q","state":"sending","text":""}]}"#;
        assert_eq!(AskLog::decode(fraction.as_bytes()), None);
    }

    #[test]
    fn every_key_but_the_two_optionals_is_required() {
        let base = r#""askedAt":"2027-01-15T08:00:00Z","id":1,"question":"q","state":"sending","text":"""#;
        let ok = format!(r#"{{"entries":[{{{base},"inFront":null,"extra":3}}]}}"#);
        let read = AskLog::decode(ok.as_bytes()).unwrap();
        assert_eq!(read.entries()[0].in_front, None);
        assert_eq!(read.entries()[0].asked_at, 1_800_000_000.0);
        assert_eq!(AskLog::decode(br#"{"entries":[{"askedAt":"2027-01-15T08:00:00+01:00","id":1.0,"question":"q","state":"reply","text":"t"}]}"#)
            .unwrap().entries()[0].asked_at, 1_800_000_000.0 - 3600.0);
        for key in ["askedAt", "id", "question", "state", "text"] {
            let without: Vec<&str> = base.split(',').filter(|kv| !kv.starts_with(&format!("\"{key}\""))).collect();
            let text = format!(r#"{{"entries":[{{{}}}]}}"#, without.join(","));
            assert_eq!(AskLog::decode(text.as_bytes()), None, "{key}");
        }
        for bad in [
            r#"{"entries":[{"askedAt":"2027-01-15T08:00:00Z","id":1,"question":"q","state":"asleep","text":""}]}"#,
            r#"{"entries":[{"askedAt":"2027-01-15T08:00:00Z","id":1,"question":"q","state":"sending","text":"","inFront":3}]}"#,
            r#"{"entries":[3]}"#,
            r#"{"entries":{}}"#,
            r#"{}"#,
        ] {
            assert_eq!(AskLog::decode(bad.as_bytes()), None, "{bad}");
        }
    }
}
