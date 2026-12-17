import Foundation

/// The session box under the menu bar gem (Ben, 2026-12-17): he holds right
/// Option with right Command anywhere on the Mac and speaks; the words fill
/// a small box hanging from the gem; on release they go to one dedicated
/// Claude session, and its reply shows in the same box. Nothing is typed
/// into the app in front, and Loupe's window is never raised.
///
/// Loupe posts the distributed notification `name` with userInfo `pid` (its
/// own), `state` ("listening", "send" or "cancelled") and `text` (the words
/// so far; the final words on "send"), from
/// wezterm-gui/src/dictation/ask.rs. The words reach the session, and its
/// reply comes back, through the gate's own `ask` and `result`
/// (~/bin/pi-gate), the one route to a gate session; a session that is not
/// there is started through the gate's `launch`.
///
/// This is the state, the message and the reading of the gate's answers
/// alone, so that they can be tested; AskBoxWatch observes, runs the gate
/// and shows the box.
struct AskBox {
    static let name = Notification.Name("com.bbdaniels.loupe.ask")
    /// The dedicated session: `rc-ask` in this Mac's gate, started in the
    /// vault, where what he pulls in is filed.
    static let session = "ask"
    /// The session's tmux session on the gate, and the title of its tab in
    /// Loupe. The tab opens only from the box ("Open session"), never when
    /// Loupe starts (`WezTerm.reopensOnMac`).
    static let tmuxSession = "rc-" + session
    static let tabTitle = "Ask"
    static let folder = "obsidian"

    /// Whether a live session is the box's own. It is talked to in the box
    /// and in the HUD's Ask tab, so the Projects tab and the menu's Open
    /// Sessions leave it out, and Loupe opens it no tab at start.
    static func isBoxSession(gateHost: SessionHost?, gateTmux: String?) -> Bool {
        gateHost == .mac && gateTmux == tmuxSession
    }
    /// The gate refuses a longer message (pi-gate `MAX_MESSAGE`).
    static let maxMessage = 4000

    enum Phase: Equatable {
        case hidden
        /// The keys are held; the words so far.
        case listening(String)
        /// Released; the words are on their way to the session.
        case sending(String)
        /// The session has the words and is working.
        case working(String)
        case reply(question: String, text: String)
        /// The session waits on a permission; it is answered in its tab.
        case approval(question: String, request: String)
        case failed(question: String, reason: String)
    }

    /// What was in front of Ben when the hold began.
    struct Context: Equatable {
        var app: String? = nil
        /// In Helium, the tab's title and address.
        var title: String? = nil
        var address: String? = nil

        /// The app, the tab's title in quotes and its address, as one line;
        /// nil when nothing was read.
        var inFront: String? {
            var parts: [String] = []
            if let app, !app.isEmpty { parts.append(app) }
            if let title, !title.isEmpty { parts.append("\"\(title)\"") }
            if let address, !address.isEmpty { parts.append(address) }
            return parts.isEmpty ? nil : parts.joined(separator: ", ")
        }
    }

    enum Event: Equatable {
        /// A hold began: capture what is in front now.
        case began
        /// The keys came up with words: send them. `hold` names the hold, so
        /// that an answer to an earlier one is not shown over a later one.
        case send(String, hold: Int)
    }

    enum Outcome: Equatable {
        case working
        case reply(String)
        case approval(String)
        case failed(String)
    }

    /// The Loupe whose notifications count; nil counts any.
    let loupePid: Int32?
    private(set) var phase: Phase = .hidden
    private(set) var hold = 0

    init(loupePid: Int32?) {
        self.loupePid = loupePid
    }

    mutating func receive(_ info: [AnyHashable: Any]?) -> Event? {
        guard let state = info?["state"] as? String else { return nil }
        if let want = loupePid {
            let pid = (info?["pid"] as? String).flatMap { Int32($0) }
            guard pid == want else { return nil }
        }
        let text = (info?["text"] as? String) ?? ""
        switch state {
        case "listening":
            if case .listening = phase {
                phase = .listening(text)
                return nil
            }
            hold += 1
            phase = .listening(text)
            return .began
        case "send":
            guard case .listening = phase else { return nil }
            let words = text.trimmingCharacters(in: .whitespacesAndNewlines)
            if words.isEmpty {
                phase = .hidden
                return nil
            }
            phase = .sending(words)
            return .send(words, hold: hold)
        case "cancelled":
            if case .listening = phase { phase = .hidden }
            return nil
        default:
            return nil
        }
    }

    /// What the gate or the session said about the words of `hold`. An
    /// answer to an earlier hold, or one that comes after the box was
    /// closed, changes nothing.
    mutating func settle(hold: Int, _ outcome: Outcome) {
        guard hold == self.hold else { return }
        let question: String
        switch phase {
        case .sending(let q), .working(let q): question = q
        case .approval(let q, _): question = q
        default: return
        }
        switch outcome {
        case .working: phase = .working(question)
        case .reply(let text): phase = .reply(question: question, text: text)
        case .approval(let request): phase = .approval(question: question, request: request)
        case .failed(let reason): phase = .failed(question: question, reason: reason)
        }
    }

    /// Ben clicked the box away.
    mutating func close() {
        phase = .hidden
    }

    // MARK: The message

    /// The words, then one bracketed line saying what was in front of him.
    /// The words are cut, never the line, when the two pass the gate's limit.
    /// Words typed in the HUD's Ask tab say so in place of that line.
    static func message(_ words: String, context: Context, typed: Bool = false) -> String {
        let front = context.inFront
        let line: String
        if typed {
            line = "[Typed in the Ask tab of LoupeHUD.]"
        } else if let front {
            line = "[Spoken through the session box. In front: \(front)]"
        } else {
            line = "[Spoken through the session box.]"
        }
        let room = max(0, maxMessage - line.count - 2)
        return String(words.prefix(room)) + "\n\n" + line
    }

    /// The session's first message, sent on the gate's stdin at `launch`.
    static let brief = """
        This is Ben's ask session. Anywhere on the Mac he holds right Option with right Command and speaks. Loupe transcribes his words, and they arrive here as Claude Duet messages, each followed by one bracketed line that says what was in front of him: the app and, in Helium, the tab's title and address.

        The words are dictated, so read through transcription slips; a message he typed in LoupeHUD's Ask tab says so in its bracketed line and names nothing in front. His spoken words are the instruction: answer the question, or do what he asks. Answer through the reply tool in a few plain sentences, because the answer shows in a small box under the menu bar, and when you took an action, reply with one line that says what was done. When he asks to pull in, keep or look at what is in front of him, read the page at the address given. Anything kept goes into the vault as the obsidian-vault skill says. The gates in CLAUDE.md hold here as everywhere.

        This message needs no answer.
        """

    // MARK: The gate

    static func askArguments() -> [String] { ["ask", session] }
    static func launchArguments() -> [String] { ["launch", session, "--dir", folder, "--prompt"] }
    static func resultArguments(askId: Int) -> [String] { ["result", session, String(askId), "45"] }
    static var link: String { "\(SessionLink.scheme)://\(SessionLink.kind)/mac/\(session)" }

    enum Asked: Equatable {
        case asked(Int)
        /// No such session in the gate: launch it, then ask again.
        case noSession
        /// The session is inside a turn, or its channel is starting: ask again.
        case busy(String)
        case failed(String)
    }

    /// The gate's answer to `ask`, read; nil stdout is a gate that did not run.
    static func asked(stdout: Data?) -> Asked {
        guard let stdout else { return .failed("the gate (~/bin/pi-gate) did not run") }
        guard let obj = try? JSONSerialization.jsonObject(with: stdout) as? [String: Any],
              let ok = obj["ok"] as? Bool else {
            return .failed("the gate did not answer as it does")
        }
        if ok {
            guard let id = obj["ask_id"] as? Int else { return .failed("the gate gave no ask number") }
            return .asked(id)
        }
        let error = obj["error"] as? String ?? "no reason given"
        if error.hasPrefix("no session") { return .noSession }
        if error.hasPrefix("the session is working") || error.hasSuffix("is still starting") {
            return .busy(error)
        }
        return .failed(error)
    }

    /// The gate's answer to `result`, read.
    static func result(stdout: Data?) -> Outcome {
        guard let stdout else { return .failed("the gate (~/bin/pi-gate) did not run") }
        guard let obj = try? JSONSerialization.jsonObject(with: stdout) as? [String: Any],
              let ok = obj["ok"] as? Bool else {
            return .failed("the gate did not answer as it does")
        }
        guard ok else { return .failed(obj["error"] as? String ?? "no reason given") }
        switch obj["state"] as? String {
        case "working": return .working
        case "replied": return .reply(obj["reply"] as? String ?? "")
        case "lost": return .failed("the session restarted and lost the message")
        case "exited": return .failed("the session has exited")
        case "approval":
            let request = obj["request"] as? [String: Any]
            let tool = request?["tool_name"] as? String ?? "an action"
            let what = request?["description"] as? String ?? ""
            return .approval(what.isEmpty ? tool : "\(tool): \(what)")
        default: return .failed("the gate named no state")
        }
    }

    // MARK: Helium's tab

    /// The tab of Helium's debugging list (`/json/list`) that Ben has in
    /// front: the page whose title the window's title carries, and with no
    /// window title to go by (no Accessibility), the first page, which is
    /// the one activated last.
    static func tab(inList json: Data, windowTitle: String?) -> (title: String, address: String)? {
        guard let list = try? JSONSerialization.jsonObject(with: json) as? [[String: Any]] else { return nil }
        let pages: [(title: String, address: String)] = list.compactMap { entry in
            guard entry["type"] as? String == "page",
                  let address = entry["url"] as? String,
                  address.hasPrefix("http://") || address.hasPrefix("https://") || address.hasPrefix("file://")
            else { return nil }
            return (entry["title"] as? String ?? "", address)
        }
        if let windowTitle, !windowTitle.isEmpty {
            let named = pages.filter { !$0.title.isEmpty && windowTitle.hasPrefix($0.title) }
            // The longest title wins, so that "Loupe" does not take "Loupe notes".
            return named.max { $0.title.count < $1.title.count }
        }
        return pages.first
    }
}

/// What Ben asked the box's session and what it answered, oldest first: the
/// record the HUD's Ask tab shows. The gate keeps its own records only for
/// as long as one launch of the session lasts, so the HUD keeps this one
/// (`AskSession` reads and writes it).
struct AskLog: Codable, Equatable {
    struct Entry: Codable, Equatable, Identifiable {
        enum State: String, Codable {
            case sending, working, reply, approval, failed
        }
        let id: Int
        let askedAt: Date
        let question: String
        /// What was in front of him (`AskBox.Context.inFront`); nil for
        /// typed words and when nothing was read.
        var inFront: String? = nil
        var state: State = .sending
        /// The reply, the permission asked for, or why there was no answer.
        var text: String = ""

        /// Still waiting on the session.
        var isOpen: Bool { state == .sending || state == .working || state == .approval }
    }

    /// The most exchanges kept; the oldest go first.
    static let keep = 200

    private(set) var entries: [Entry] = []

    /// Record words on their way to the session; the entry's id.
    mutating func add(_ question: String, at: Date) -> Int {
        let id = (entries.last?.id ?? 0) + 1
        entries.append(Entry(id: id, askedAt: at, question: question))
        if entries.count > Self.keep { entries.removeFirst(entries.count - Self.keep) }
        return id
    }

    mutating func note(_ id: Int, inFront: String?) {
        guard let i = entries.firstIndex(where: { $0.id == id }) else { return }
        entries[i].inFront = inFront
    }

    /// What the gate or the session said about entry `id`. An entry that
    /// already has its reply or its failure keeps it.
    mutating func settle(_ id: Int, _ outcome: AskBox.Outcome) {
        guard let i = entries.firstIndex(where: { $0.id == id }), entries[i].isOpen else { return }
        switch outcome {
        case .working:
            entries[i].state = .working
            entries[i].text = ""
        case .reply(let text):
            entries[i].state = .reply
            entries[i].text = text
        case .approval(let request):
            entries[i].state = .approval
            entries[i].text = request
        case .failed(let reason):
            entries[i].state = .failed
            entries[i].text = reason
        }
    }

    /// At the HUD's start: nothing is waiting on an entry an earlier run
    /// left open, so each says that its reply was not seen.
    mutating func closeOpen() {
        for i in entries.indices where entries[i].isOpen {
            entries[i].state = .failed
            entries[i].text = "LoupeHUD restarted before the reply came; it may be in the session"
        }
    }

    static func decode(_ data: Data) -> AskLog? {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return try? decoder.decode(AskLog.self, from: data)
    }

    func encoded() -> Data? {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return try? encoder.encode(self)
    }
}
