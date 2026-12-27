//! `AskBoxWatch`: Loupe's session box notifications in, the box shown under
//! the menu bar gem, the words handed to [`AskSession`], which sends them to
//! the dedicated session through the gate, and its reply shown. Ported from
//! helpers/LoupeHUD/Services/AskBoxWatch.swift.
//!
//! What is here: the dispatch of a notification, what is read of the app in
//! front when a hold begins (Helium's debugging list over HTTP, with a real
//! std::net implementation), the hand back of each outcome to the box at its
//! hold, Allow and Deny, closing the box and opening the session.
//!
//! Behind traits, and deferred to the interface slices, since each needs
//! macOS interface code: observing `AskBox.name` on the distributed
//! notification center (the caller passes each userInfo to
//! [`AskBoxWatch::received`]), the front app (`NSWorkspace`, [`FrontApp`]),
//! the focused window's title (Accessibility, [`WindowTitles`]) and the box's
//! panel and view ([`BoxDisplay`], checklist row V1 "Ask box panel under the
//! gem"). Opening the session's link is a callback, as in Swift.
//!
//! Swift runs all of this on the main actor. Here the box sits behind a
//! mutex, and an outcome comes back on the session's worker thread; the
//! mutex is never held while the session is called, nor the session's
//! while the box is.

use super::ask_box::{self, AskBox, Context, Event, Outcome, Phase};
use super::session::AskSession;
use super::{Pending, UserInfo};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Shows the box, or hides it for `Phase::Hidden` (`show()`): the panel
/// under the gem, of row V1.
pub trait BoxDisplay: Send {
    fn show(&mut self, phase: &Phase);
}

/// The app in front: its name and pid (`NSWorkspace.frontmostApplication`).
pub trait FrontApp: Send + Sync {
    fn front(&self) -> (Option<String>, Option<i32>);
}

/// Helium's debugging list, `GET http://127.0.0.1:9222/json/list`; nil when
/// nothing came back.
pub trait HeliumList: Send + Sync {
    fn list(&self) -> Option<Vec<u8>>;
}

/// The title of a pid's focused window; nil without Accessibility, which is
/// never asked for.
pub trait WindowTitles: Send + Sync {
    fn window_title(&self, pid: i32) -> Option<String>;
}

/// What is read in front when a hold begins (`readContext`).
pub struct FrontReaders {
    pub front: Box<dyn FrontApp>,
    pub helium: Arc<dyn HeliumList>,
    pub titles: Arc<dyn WindowTitles>,
}

struct Inner {
    ask_box: AskBox,
    /// What was in front when the current hold began, being read.
    context: Option<Pending<Context>>,
    display: Box<dyn BoxDisplay>,
}

impl Inner {
    fn show(&mut self) {
        self.display.show(self.ask_box.phase());
    }
}

pub struct AskBoxWatch {
    inner: Arc<Mutex<Inner>>,
    session: Arc<AskSession>,
    readers: FrontReaders,
    open_session: Box<dyn Fn(&str) + Send + Sync>,
}

impl AskBoxWatch {
    pub fn new(
        loupe_pid: Option<i32>,
        session: Arc<AskSession>,
        display: Box<dyn BoxDisplay>,
        readers: FrontReaders,
        open_session: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let inner = Inner { ask_box: AskBox::new(loupe_pid), context: None, display };
        AskBoxWatch { inner: Arc::new(Mutex::new(inner)), session, readers, open_session }
    }

    pub fn phase(&self) -> Phase {
        self.inner.lock().unwrap().ask_box.phase().clone()
    }

    /// One notification's userInfo (`received(_:)`).
    pub fn received(&self, info: Option<&UserInfo>) {
        let (event, context) = {
            let mut inner = self.inner.lock().unwrap();
            let event = inner.ask_box.receive(info);
            inner.show();
            if event == Some(Event::Began) {
                // Read now, while what he is looking at is still in front.
                let (name, pid) = self.readers.front.front();
                let (helium, titles) = (self.readers.helium.clone(), self.readers.titles.clone());
                inner.context =
                    Some(Pending::spawn(move || read_context(name, pid, helium.as_ref(), titles.as_ref())));
            }
            (event, inner.context.clone())
        };
        if let Some(Event::Send { words, hold }) = event {
            crate::log::info("AskBox", &format!("session box: sending {} characters (hold {hold})", crate::sessions::char_count(&words)));
            let weak = Arc::downgrade(&self.inner);
            let report: super::session::Report = Arc::new(move |outcome| settle(&weak, hold, outcome));
            self.session.send(&words, context, false, Some(report));
        }
    }

    /// Allow or Deny on the permission the box shows.
    pub fn decide(&self, allow: bool) {
        let (hold, request, id) = {
            let mut inner = self.inner.lock().unwrap();
            let Phase::Approval { request, id: Some(id), .. } = inner.ask_box.phase().clone() else { return };
            let hold = inner.ask_box.hold();
            inner.ask_box.settle(hold, Outcome::Working);
            inner.show();
            (hold, request, id)
        };
        let weak = Arc::downgrade(&self.inner);
        let back = id.clone();
        self.session.decide(
            &id,
            allow,
            Some(Arc::new(move |said: String| {
                settle(&weak, hold, Outcome::Approval(format!("{request}\n{said}"), Some(back.clone())))
            })),
        );
    }

    /// Ben clicked the box away.
    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.ask_box.close();
        inner.show();
    }

    /// "Open session": the session's tab, then the box closes.
    pub fn open(&self) {
        (self.open_session)(&ask_box::link());
        self.close();
    }
}

/// An outcome for the words of `hold`, back in the box.
fn settle(inner: &Weak<Mutex<Inner>>, hold: u64, outcome: Outcome) {
    let Some(inner) = inner.upgrade() else { return };
    let mut inner = inner.lock().unwrap();
    if let Outcome::Failed(reason) = &outcome {
        crate::log::error("AskBox", &format!("session box: {reason}"));
    }
    inner.ask_box.settle(hold, outcome);
    inner.show();
}

/// `readContext(app:pid:)`: the app, and in Helium the tab its window names.
/// The list is fetched first, and the window's title read only when it came.
pub fn read_context(
    app: Option<String>,
    pid: Option<i32>,
    helium: &dyn HeliumList,
    titles: &dyn WindowTitles,
) -> Context {
    let mut context = Context { app, ..Default::default() };
    let Some(pid) = pid.filter(|_| context.app.as_deref() == Some("Helium")) else { return context };
    let Some(list) = helium.list() else { return context };
    let Some((title, address)) = ask_box::tab(&list, titles.window_title(pid).as_deref()) else { return context };
    context.title = Some(title);
    context.address = Some(address);
    context
}

/// Helium's own debugging list, so that no Automation permission is asked:
/// a plain HTTP/1.1 GET with `URLRequest.timeoutInterval` 2 as the connect
/// and the read timeouts. As with `URLSession`'s `data`, the body is
/// returned whatever the status; nil when the connection or the read
/// failed.
pub struct HttpHeliumList {
    pub addr: SocketAddr,
    pub path: String,
    pub timeout: Duration,
}

impl Default for HttpHeliumList {
    fn default() -> Self {
        HttpHeliumList {
            addr: SocketAddr::from(([127, 0, 0, 1], 9222)),
            path: "/json/list".into(),
            timeout: Duration::from_secs(2),
        }
    }
}

impl HeliumList for HttpHeliumList {
    fn list(&self) -> Option<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&self.addr, self.timeout).ok()?;
        stream.set_read_timeout(Some(self.timeout)).ok()?;
        stream.set_write_timeout(Some(self.timeout)).ok()?;
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            self.path, self.addr
        );
        stream.write_all(request.as_bytes()).ok()?;
        read_http_body(BufReader::new(stream))
    }
}

/// The body of one HTTP/1.x response: by `Content-Length`, by chunks, or to
/// the end of the stream.
fn read_http_body(mut r: impl BufRead) -> Option<Vec<u8>> {
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    if !line.starts_with("HTTP/") {
        return None;
    }
    let (mut length, mut chunked) = (None, false);
    loop {
        line.clear();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        let Some((name, value)) = header.split_once(':') else { continue };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
        if name == "content-length" {
            length = Some(value.parse::<usize>().ok()?);
        } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }
    let mut body = vec![];
    if chunked {
        loop {
            line.clear();
            r.read_line(&mut line).ok()?;
            let size = usize::from_str_radix(line.trim().split(';').next()?.trim(), 16).ok()?;
            if size == 0 {
                return Some(body);
            }
            let start = body.len();
            body.resize(start + size, 0);
            r.read_exact(&mut body[start..]).ok()?;
            line.clear();
            r.read_line(&mut line).ok()?;
        }
    }
    match length {
        Some(n) => {
            body.resize(n, 0);
            r.read_exact(&mut body).ok()?;
        }
        None => {
            r.read_to_end(&mut body).ok()?;
        }
    }
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{FakeClock, ScriptedGate};
    use super::*;
    use crate::sessions::test_support::TempDir;
    use serde_json::json;
    use std::io::Read;
    use std::net::TcpListener;

    struct List(Option<&'static str>);
    impl HeliumList for List {
        fn list(&self) -> Option<Vec<u8>> {
            self.0.map(|s| s.as_bytes().to_vec())
        }
    }

    struct Titles(Option<&'static str>, Mutex<Vec<i32>>);
    impl WindowTitles for Titles {
        fn window_title(&self, pid: i32) -> Option<String> {
            self.1.lock().unwrap().push(pid);
            self.0.map(String::from)
        }
    }

    const LIST: &str = r#"[{"type":"page","title":"Loupe","url":"https://example.org/loupe"},
        {"type":"page","title":"Loupe notes","url":"https://example.org/notes"}]"#;

    #[test]
    fn in_helium_the_tab_its_window_names_is_read() {
        let titles = Titles(Some("Loupe notes - Helium"), Mutex::new(vec![]));
        let c = read_context(Some("Helium".into()), Some(31), &List(Some(LIST)), &titles);
        assert_eq!(
            c,
            Context {
                app: Some("Helium".into()),
                title: Some("Loupe notes".into()),
                address: Some("https://example.org/notes".into())
            }
        );
        assert_eq!(*titles.1.lock().unwrap(), [31]);
    }

    #[test]
    fn another_app_or_no_list_gives_the_app_alone() {
        let titles = Titles(Some("Loupe notes - Helium"), Mutex::new(vec![]));
        assert_eq!(read_context(Some("Preview".into()), Some(31), &List(Some(LIST)), &titles), Context::app("Preview"));
        assert_eq!(read_context(Some("Helium".into()), None, &List(Some(LIST)), &titles), Context::app("Helium"));
        assert_eq!(read_context(None, Some(31), &List(Some(LIST)), &titles), Context::default());
        assert_eq!(read_context(Some("Helium".into()), Some(31), &List(None), &titles), Context::app("Helium"));
        assert!(titles.1.lock().unwrap().is_empty(), "no window title is read without a list");
        let none = Titles(None, Mutex::new(vec![]));
        assert_eq!(read_context(Some("Helium".into()), Some(31), &List(Some(LIST)), &none), Context::app("Helium"));
    }

    fn serve(response: &'static [u8]) -> (SocketAddr, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = vec![];
            let mut buf = [0u8; 1024];
            while !req.ends_with(b"\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            s.write_all(response).unwrap();
            String::from_utf8(req).unwrap()
        });
        (addr, t)
    }

    fn fetch(addr: SocketAddr) -> Option<Vec<u8>> {
        HttpHeliumList { addr, path: "/json/list".into(), timeout: Duration::from_secs(2) }.list()
    }

    #[test]
    fn the_list_is_fetched_over_http_by_length_by_chunks_or_to_the_end() {
        let (addr, t) = serve(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n[1,2,3]");
        assert_eq!(fetch(addr).as_deref(), Some(&b"[1,2,3]"[..]));
        let req = t.join().unwrap();
        assert!(req.starts_with("GET /json/list HTTP/1.1\r\n"), "{req}");
        let (addr, t) = serve(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n[1,\r\n2\r\n2]\r\n0\r\n\r\n");
        assert_eq!(fetch(addr).as_deref(), Some(&b"[1,2]"[..]));
        t.join().unwrap();
        let (addr, t) = serve(b"HTTP/1.0 404 Not Found\r\n\r\nnot here");
        assert_eq!(fetch(addr).as_deref(), Some(&b"not here"[..]), "the body whatever the status");
        t.join().unwrap();
    }

    #[test]
    fn no_listener_gives_no_list() {
        let addr = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        assert_eq!(fetch(addr), None);
    }

    struct Shown(Arc<Mutex<Vec<Phase>>>);
    impl BoxDisplay for Shown {
        fn show(&mut self, phase: &Phase) {
            self.0.lock().unwrap().push(phase.clone());
        }
    }

    struct Front;
    impl FrontApp for Front {
        fn front(&self) -> (Option<String>, Option<i32>) {
            (Some("Preview".into()), Some(31))
        }
    }

    fn info(state: &str, text: &str) -> UserInfo {
        json!({"state": state, "text": text, "pid": "4242"}).as_object().unwrap().clone()
    }

    fn watch(gate: Arc<ScriptedGate>, dir: &TempDir) -> (AskBoxWatch, Arc<Mutex<Vec<Phase>>>, Arc<Mutex<Vec<String>>>) {
        let session = AskSession::with_file(Some(dir.path().join("ask-log.json")), gate, Arc::new(FakeClock::new(0.0, 0.0)));
        let shown = Arc::new(Mutex::new(vec![]));
        let opened = Arc::new(Mutex::new(vec![]));
        let o = opened.clone();
        let w = AskBoxWatch::new(
            Some(4242),
            session,
            Box::new(Shown(shown.clone())),
            FrontReaders {
                front: Box::new(Front),
                helium: Arc::new(List(None)),
                titles: Arc::new(Titles(None, Mutex::new(vec![]))),
            },
            Box::new(move |url| o.lock().unwrap().push(url.to_string())),
        );
        (w, shown, opened)
    }

    fn wait_for(w: &AskBoxWatch, want: impl Fn(&Phase) -> bool) -> Phase {
        for _ in 0..2000 {
            let p = w.phase();
            if want(&p) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the box stayed at {:?}", w.phase());
    }

    #[test]
    fn a_hold_sends_the_words_and_the_reply_shows_in_the_box() {
        let dir = TempDir::new("watch-reply");
        let gate = Arc::new(ScriptedGate::new(&[
            ("ask", vec![Some((0, r#"{"ok":true,"ask_id":4}"#))]),
            ("result", vec![Some((0, r#"{"ok":true,"state":"replied","reply":"A picture."}"#))]),
        ]));
        let (w, shown, _) = watch(gate.clone(), &dir);
        w.received(Some(&info("listening", "")));
        w.received(Some(&info("send", "what is this")));
        let p = wait_for(&w, |p| matches!(p, Phase::Reply { .. }));
        assert_eq!(p, Phase::Reply { question: "what is this".into(), text: "A picture.".into() });
        assert_eq!(gate.calls()[0].stdin.as_deref(), Some("what is this\n\n[Spoken through the session box. In front: Preview]"));
        let shown = shown.lock().unwrap().clone();
        assert_eq!(shown[0], Phase::Listening("".into()));
        assert_eq!(shown[1], Phase::Sending("what is this".into()));
        assert!(shown.contains(&Phase::Working("what is this".into())));
    }

    #[test]
    fn allow_works_on_and_a_refused_verdict_shows_why() {
        let dir = TempDir::new("watch-allow");
        let gate = Arc::new(ScriptedGate::new(&[
            ("ask", vec![Some((0, r#"{"ok":true,"ask_id":4}"#))]),
            ("result", vec![Some((0, r#"{"ok":true,"state":"approval","request":{"request_id":"abcde","tool_name":"Bash"}}"#)),
                            Some((0, r#"{"ok":false,"error":"stopped"}"#))]),
            ("approve", vec![Some((0, r#"{"ok":false,"error":"no such request"}"#))]),
        ]));
        let (w, _, _) = watch(gate.clone(), &dir);
        w.received(Some(&info("listening", "")));
        w.received(Some(&info("send", "push it")));
        // The delivery ends on the gate's failure after the permission.
        wait_for(&w, |p| matches!(p, Phase::Failed { .. }));
        // A box showing no permission takes no verdict.
        w.decide(true);
        assert!(!gate.verbs().contains(&"approve".to_string()));
        {
            let mut inner = w.inner.lock().unwrap();
            let hold = inner.ask_box.hold();
            // Back to the permission, as a delivery still running shows it.
            inner.ask_box = AskBox::new(Some(4242));
            let _ = inner.ask_box.receive(Some(&info("listening", "")));
            let _ = inner.ask_box.receive(Some(&info("send", "push it")));
            let held = inner.ask_box.hold();
            inner.ask_box.settle(held, Outcome::Approval("Bash".into(), Some("abcde".into())));
            assert_eq!(hold, 1);
        }
        w.decide(true);
        let p = wait_for(&w, |p| matches!(p, Phase::Approval { .. }));
        assert_eq!(
            p,
            Phase::Approval {
                question: "push it".into(),
                request: "Bash\nThe verdict was not taken: no such request".into(),
                id: Some("abcde".into())
            }
        );
        assert_eq!(gate.calls().last().unwrap().args, ask_box::approve_arguments("abcde", true));
    }

    #[test]
    fn open_shows_the_session_and_closes_the_box() {
        let dir = TempDir::new("watch-open");
        let (w, shown, opened) = watch(Arc::new(ScriptedGate::new(&[])), &dir);
        w.received(Some(&info("listening", "hi")));
        w.open();
        assert_eq!(*opened.lock().unwrap(), ["loupe://session/mac/ask"]);
        assert_eq!(w.phase(), Phase::Hidden);
        assert_eq!(shown.lock().unwrap().last(), Some(&Phase::Hidden));
    }
}
