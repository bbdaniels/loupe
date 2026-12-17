import ApplicationServices
import Cocoa
import SwiftUI
import os

private let logger = Logger(subsystem: "com.bbdaniels.loupe.hud", category: "AskBox")

/// Observes Loupe's session box notifications (AskBox), shows the box under
/// the menu bar gem, hands the words to `AskSession`, which sends them to
/// the dedicated session through the gate, and shows its reply. The box never takes the keyboard or raises an
/// app: it is a panel that does not activate.
@MainActor
final class AskBoxWatch: NSObject {
    private var box: AskBox
    /// Sends the words and keeps the record the Ask tab shows.
    private let session: AskSession
    private let anchor: () -> NSView?
    private let openSession: (URL) -> Void
    /// What was in front when the current hold began, being read.
    private var context: Task<AskBox.Context, Never>?
    private var panel: NSPanel?

    /// The box's width, and the height past which its text scrolls.
    private static let width: CGFloat = 380
    private static let maxHeight: CGFloat = 440

    init(loupePid: Int32?, session: AskSession, anchor: @escaping () -> NSView?,
         openSession: @escaping (URL) -> Void) {
        box = AskBox(loupePid: loupePid)
        self.session = session
        self.anchor = anchor
        self.openSession = openSession
        super.init()
        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(received(_:)), name: AskBox.name,
            object: nil, suspensionBehavior: .deliverImmediately)
    }

    @objc private func received(_ note: Notification) {
        let event = box.receive(note.userInfo)
        show()
        switch event {
        case .began:
            // Read now, while what he is looking at is still in front.
            let front = NSWorkspace.shared.frontmostApplication
            let name = front?.localizedName
            let pid = front?.processIdentifier
            context = Task.detached(priority: .userInitiated) {
                Self.readContext(app: name, pid: pid)
            }
        case .send(let words, let hold):
            logger.info("session box: sending \(words.count, privacy: .public) characters (hold \(hold, privacy: .public))")
            session.send(words, context: context) { [weak self] outcome in
                self?.settle(hold: hold, outcome)
            }
        case .none:
            break
        }
    }

    private func settle(hold: Int, _ outcome: AskBox.Outcome) {
        box.settle(hold: hold, outcome)
        if case .failed(let reason) = outcome {
            logger.error("session box: \(reason, privacy: .public)")
        }
        show()
    }

    // MARK: What is in front

    private nonisolated static func readContext(app: String?, pid: pid_t?) -> AskBox.Context {
        var context = AskBox.Context(app: app)
        guard app == "Helium", let pid else { return context }
        // Helium's own debugging list, so that no Automation permission is asked.
        guard let url = URL(string: "http://127.0.0.1:9222/json/list") else { return context }
        var request = URLRequest(url: url)
        request.timeoutInterval = 2
        let done = DispatchSemaphore(value: 0)
        var list: Data?
        URLSession.shared.dataTask(with: request) { data, _, _ in
            list = data
            done.signal()
        }.resume()
        done.wait()
        guard let list, let tab = AskBox.tab(inList: list, windowTitle: windowTitle(pid: pid)) else {
            return context
        }
        context.title = tab.title
        context.address = tab.address
        return context
    }

    /// The title of `pid`'s focused window; nil without Accessibility, which
    /// is never asked for here.
    private nonisolated static func windowTitle(pid: pid_t) -> String? {
        guard AXIsProcessTrusted() else { return nil }
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.5)
        var window: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXFocusedWindowAttribute as CFString, &window) == .success,
              let window, CFGetTypeID(window) == AXUIElementGetTypeID() else { return nil }
        var title: CFTypeRef?
        // swiftlint:disable:next force_cast
        guard AXUIElementCopyAttributeValue(window as! AXUIElement, kAXTitleAttribute as CFString,
                                            &title) == .success else { return nil }
        return title as? String
    }

    // MARK: The box

    private func show() {
        guard box.phase != .hidden, let button = anchor(), let buttonWindow = button.window else {
            panel?.orderOut(nil)
            return
        }
        let panel = self.panel ?? makePanel()
        self.panel = panel
        func content(scrolls: Bool) -> AskBoxView {
            AskBoxView(phase: box.phase, width: Self.width, scrollHeight: scrolls ? Self.maxHeight : nil,
                       close: { [weak self] in self?.close() },
                       open: { [weak self] in self?.open() },
                       decide: { [weak self] allow in self?.decide(allow) })
        }
        var view = content(scrolls: false)
        var height = NSHostingController(rootView: view)
            .sizeThatFits(in: CGSize(width: Self.width, height: .greatestFiniteMagnitude)).height
        if height > Self.maxHeight {
            height = Self.maxHeight
            view = content(scrolls: true)
        }
        let host = ClickThroughHostingView(rootView: view)
        panel.contentView = host
        let under = buttonWindow.frame
        let screen = buttonWindow.screen?.visibleFrame ?? NSScreen.main?.visibleFrame ?? under
        let x = min(max(under.midX - Self.width / 2, screen.minX + 8), screen.maxX - Self.width - 8)
        panel.setFrame(NSRect(x: x, y: under.minY - height - 6, width: Self.width, height: height),
                       display: true)
        panel.orderFrontRegardless()
    }

    private func makePanel() -> NSPanel {
        let panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel],
                            backing: .buffered, defer: true)
        panel.level = .statusBar
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        return panel
    }

    /// Allow or Deny on the permission the box shows.
    private func decide(_ allow: Bool) {
        guard case .approval(_, let request, let id?) = box.phase else { return }
        let hold = box.hold
        box.settle(hold: hold, .working)
        show()
        session.decide(id, allow: allow) { [weak self] said in
            self?.settle(hold: hold, .approval(request + "\n" + said, id: id))
        }
    }

    private func close() {
        box.close()
        show()
    }

    private func open() {
        if let url = URL(string: AskBox.link) { openSession(url) }
        close()
    }
}

/// A click on the box counts at once, though the box's panel is never key.
private final class ClickThroughHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

/// The box: a line that names its state, the words, and the reply under
/// them. A click anywhere closes it; "Open session" shows the session's tab.
/// Its look is the plainest that works, until Ben says how it should look.
private struct AskBoxView: View {
    let phase: AskBox.Phase
    let width: CGFloat
    /// The height the text scrolls in, when it is too long for the box.
    let scrollHeight: CGFloat?
    let close: () -> Void
    let open: () -> Void
    let decide: (Bool) -> Void

    private var label: String {
        switch phase {
        case .hidden: return ""
        case .listening: return "Listening"
        case .sending: return "Sending"
        case .working: return "Working"
        case .reply: return "Reply"
        case .approval: return "Waiting on a permission"
        case .failed: return "Not answered"
        }
    }

    private var question: String {
        switch phase {
        case .hidden: return ""
        case .listening(let text), .sending(let text), .working(let text): return text
        case .reply(let q, _), .failed(let q, _): return q
        case .approval(let q, _, _): return q
        }
    }

    private var answer: String? {
        switch phase {
        case .reply(_, let text): return text
        case .approval(_, let request, _): return request
        case .failed(_, let reason): return reason.prefix(1).uppercased() + reason.dropFirst()
        default: return nil
        }
    }

    /// A permission waits and the gate can take a verdict on it.
    private var canDecide: Bool {
        if case .approval(_, _, _?) = phase { return true }
        return false
    }

    private var isListening: Bool {
        if case .listening = phase { return true }
        return false
    }

    private var text: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !question.isEmpty {
                Text(question)
                    .font(.system(size: 13))
                    .foregroundStyle(answer == nil ? .primary : .secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let answer {
                Text(answer)
                    .font(.system(size: 13))
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(label)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(isListening ? Color.blue : Color.secondary)
                Spacer()
                if !isListening {
                    Button("Open session", action: open)
                        .buttonStyle(.link)
                        .font(.system(size: 11))
                }
            }
            if let scrollHeight {
                ScrollView { text }.frame(height: scrollHeight - (canDecide ? 84 : 52))
            } else {
                text
            }
            if canDecide {
                HStack(spacing: 8) {
                    Button("Allow") { decide(true) }
                    Button("Deny") { decide(false) }
                }
                .controlSize(.small)
            }
        }
        .padding(12)
        .frame(width: width, alignment: .leading)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        .contentShape(Rectangle())
        .onTapGesture(perform: close)
    }
}
