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
//! second is dropped on the way to the file. It reads what Foundation 6.2
//! (macOS 26) reads, a fraction and several forms of zone among them
//! ([`decode_iso8601`]). The pretty printer writes an empty array as `[`,
//! two newlines, the indent and `]`, and a control character with no short
//! escape as `\u00` and two lowercase hexadecimal digits (swift-foundation's
//! `JSONWriter`). The file may be UTF-16 or UTF-32, as `JSONDecoder` finds
//! ([`crate::procs::json_decoder_input`]).

use super::ask_box::Outcome;
use crate::procs::snapshot::days_from_civil;
use crate::procs::{json_decoder_input, json_int};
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
        let data = json_decoder_input(data)?;
        let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(&data) else { return None };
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
                asked_at: decode_iso8601(e.get("askedAt")?.as_str()?)?,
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
            // JSONWriter opens every array with a newline and closes it
            // with a newline and the indent, with nothing between.
            out += "[\n\n  ]";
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

/// `JSONDecoder`'s `.iso8601` date: `Date.ISO8601FormatStyle().parse`, as
/// swift-foundation 6.2 (macOS 26) writes it, in seconds since 1970.
///
/// - Date: year, "-", month, "-", day, each of 1 to 10 digits, within
///   1..<144684, 1...12 and 1...31; then "T".
/// - Time: hour, minute and second of 1 or 2 digits, within 0...24, 0...59
///   and 0...60, joined by ":". A second of 60 is read as 59. An hour of 24
///   is allowed only as 24:00:00, and is the next day's midnight.
/// - An optional fraction: "." and 1 to 9 digits (10 or more fail).
/// - Zone, required: "Z" or "z"; "GMT" or "UTC" in any case, alone or
///   followed by an offset; or "+" or "-" and an offset. An offset is hours
///   of 1 or 2 digits (0...24), then optionally minutes (an optional ":" and
///   1 or 2 digits, 0...59), then optionally seconds (an optional ":" and 1
///   or 2 digits, 0...60, 60 read as 59). It must be within 18 hours.
/// - Anything after the zone is ignored.
///
/// The day is not checked against its month: `Calendar.date(from:)` is
/// lenient, so April 31 is May 1, as here. Not reproduced: the Gregorian
/// calendar's switch from the Julian before October 15, 1582; dates here
/// are proleptic Gregorian. No file this program writes holds such a date.
pub(crate) fn decode_iso8601(s: &str) -> Option<f64> {
    struct It<'a> {
        b: &'a [u8],
        i: usize,
    }
    impl It<'_> {
        fn peek(&self) -> Option<u8> {
            self.b.get(self.i).copied()
        }
        fn next(&mut self) -> Option<u8> {
            let c = self.peek()?;
            self.i += 1;
            Some(c)
        }
        fn expect(&mut self, c: u8) -> Option<()> {
            (self.next()? == c).then_some(())
        }
        /// `digits(maxDigits:)`: up to `max` digits (never more than 10),
        /// at least one; the value and how many digits it had.
        fn digits(&mut self, max: usize) -> Option<(i64, u32)> {
            let (mut v, mut n) = (0i64, 0u32);
            while let Some(c) = self.peek().filter(u8::is_ascii_digit) {
                v = v * 10 + i64::from(c - b'0');
                self.i += 1;
                n += 1;
                if n as usize >= max.min(10) {
                    break;
                }
            }
            (n > 0).then_some((v, n))
        }
        fn within(&mut self, max: usize, range: std::ops::Range<i64>) -> Option<i64> {
            let (v, _) = self.digits(max)?;
            range.contains(&v).then_some(v)
        }
        fn letter(&mut self, c: u8) -> bool {
            self.next().is_some_and(|n| n.eq_ignore_ascii_case(&c))
        }
    }
    let mut it = It { b: s.as_bytes(), i: 0 };
    if s.is_empty() {
        return None;
    }
    let year = it.within(10, 1..144_684)?;
    it.expect(b'-')?;
    let month = it.within(10, 1..13)?;
    it.expect(b'-')?;
    let day = it.within(10, 1..32)?;
    it.expect(b'T')?;
    let hour = it.within(2, 0..25)?;
    it.expect(b':')?;
    let minute = it.within(2, 0..60)?;
    it.expect(b':')?;
    let second = it.within(2, 0..61)?.min(59);
    let mut nanosecond = 0;
    if it.peek() == Some(b'.') {
        it.next();
        let (v, n) = it.digits(10)?;
        if n > 9 {
            return None;
        }
        nanosecond = v * 10i64.pow(9 - n);
    }
    if hour == 24 && (minute != 0 || second != 0 || nanosecond != 0) {
        return None;
    }
    let offset = match it.next()? {
        b'Z' | b'z' => 0,
        first => {
            let named = match first {
                b'G' | b'g' => it.letter(b'M') && it.letter(b'T'),
                b'U' | b'u' => it.letter(b'T') && it.letter(b'C'),
                _ => false,
            };
            let sign = match (named, first) {
                (true, _) => match it.peek() {
                    Some(b'+') => Some(1),
                    Some(b'-') => Some(-1),
                    _ => None,
                },
                (false, b'+') => Some(1),
                (false, b'-') => Some(-1),
                _ => return None,
            };
            match sign {
                None => 0,
                Some(sign) => {
                    if named {
                        it.next();
                    }
                    let hours = it.within(2, 0..25)?;
                    let mut total = hours * 3600;
                    let more = match it.peek() {
                        Some(b':') => {
                            it.next();
                            true
                        }
                        Some(c) => c.is_ascii_digit(),
                        None => false,
                    };
                    if more {
                        total += it.within(2, 0..60)? * 60;
                        if it.peek() == Some(b':') {
                            it.next();
                        }
                        if it.peek().is_some_and(|c| c.is_ascii_digit()) {
                            total += it.within(2, 0..61)?.min(59);
                        }
                    }
                    if total > 18 * 3600 {
                        return None;
                    }
                    sign * total
                }
            }
        }
    };
    let days = days_from_civil(year, month, 1) + day - 1;
    let whole = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(whole as f64 + nanosecond as f64 / 1e9)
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
        assert_eq!(AskLog::new().encoded(), "{\n  \"entries\" : [\n\n  ]\n}");
        assert_eq!(AskLog::decode(AskLog::new().encoded().as_bytes()), Some(AskLog::new()));
    }

    #[test]
    fn a_fraction_of_a_second_is_dropped_on_writing_and_read_back_whole() {
        let mut log = AskLog::new();
        log.add("q", 1_800_000_000.75);
        let back = AskLog::decode(log.encoded().as_bytes()).unwrap();
        assert_eq!(back.entries()[0].asked_at, 1_800_000_000.0);
        assert_eq!(format_whole_seconds(-0.5), "1969-12-31T23:59:59Z");
        // Foundation 6.2 reads a fraction, whatever the style says.
        let fraction = r#"{"entries":[{"askedAt":"2027-01-15T08:00:00.5Z","id":1,"question":"q","state":"sending","text":""}]}"#;
        assert_eq!(AskLog::decode(fraction.as_bytes()).unwrap().entries()[0].asked_at, 1_800_000_000.5);
    }

    /// The forms `Date.ISO8601FormatStyle().parse` takes, read as swift-foundation 6.2 reads them.
    #[test]
    fn dates_are_read_as_foundation_reads_iso8601() {
        let t = 1_800_000_000.0; // 2027-01-15T08:00:00Z
        for (text, want) in [
            ("2027-01-15T08:00:00Z", t),
            ("2027-01-15T08:00:00z", t),
            ("2027-01-15T08:00:00.25Z", t + 0.25),
            ("2027-01-15T08:00:00.123456789Z", t + 0.123456789),
            ("2027-01-15T09:00:00+01:00", t),
            ("2027-01-15T09:00:00+0100", t),
            ("2027-01-15T09:00:00+01", t),
            ("2027-01-15T09:00:00+1", t),
            ("2027-01-15T07:30:00-00:30", t),
            ("2027-01-15T09:00:30+01:00:30", t),
            ("2027-01-15T09:00:30+010030", t),
            ("2027-01-15T08:00:00GMT", t),
            ("2027-01-15T08:00:00utc", t),
            ("2027-01-15T09:00:00GMT+01:00", t),
            ("2027-01-15T07:00:00UTC-1", t),
            ("2027-01-15T08:00:00GMTjunk", t),
            ("2027-01-15T08:00:00Z and more", t),
            ("2027-1-15T8:0:0Z", t),
            ("02027-01-15T08:00:00Z", t),
            ("2027-01-15T08:00:60Z", t + 59.0),
            ("2027-01-14T24:00:00Z", t - 8.0 * 3600.0),
            ("2027-02-29T00:00:00Z", 1_803_859_200.0), // March 1
            ("2027-01-15T08:00:00+18:00", t - 18.0 * 3600.0),
        ] {
            assert_eq!(decode_iso8601(text), Some(want), "{text}");
        }
        for text in [
            "",
            "2027-01-15T08:00:00",
            "2027-01-15 08:00:00Z",
            "2027-01-15t08:00:00Z",
            "2027-13-15T08:00:00Z",
            "2027-01-32T08:00:00Z",
            "0000-01-15T08:00:00Z",
            "2027-01-15T25:00:00Z",
            "2027-01-15T24:00:01Z",
            "2027-01-15T08:60:00Z",
            "2027-01-15T08:00:61Z",
            "2027-01-15T08:00:00.Z",
            "2027-01-15T08:00:00.1234567890Z",
            "2027-01-15T08:00:00+",
            "2027-01-15T08:00:00+01:",
            "2027-01-15T08:00:00+18:01",
            "2027-01-15T08:00:00+25",
            "2027-01-15T08:00:00GMX",
            "2027-01-15T08:00:00EST",
        ] {
            assert_eq!(decode_iso8601(text), None, "{text}");
        }
    }

    #[test]
    fn a_control_character_is_escaped_in_lowercase_hexadecimal() {
        let mut log = AskLog::new();
        log.add("a\u{1f}b\u{1}c\u{7f}\n\t\u{8}\u{c}\r", 0.0);
        let text = log.encoded();
        assert!(text.contains(r#""question" : "a\u001fb\u0001c"#), "{text}");
        assert!(text.contains("c\u{7f}\\n\\t\\b\\f\\r\""), "{text}");
        assert_eq!(AskLog::decode(text.as_bytes()), Some(log));
    }

    #[test]
    fn a_log_in_utf16_is_read() {
        let mut log = AskLog::new();
        log.add("caf\u{e9}", 1_800_000_000.0);
        let utf16: Vec<u8> = log.encoded().encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(AskLog::decode(&utf16), Some(log));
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
