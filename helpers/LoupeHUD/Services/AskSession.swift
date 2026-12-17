import Foundation
import os

private let logger = Logger(subsystem: "com.bbdaniels.loupe.hud", category: "AskSession")

/// The session box's session, as the HUD holds it: the record of what Ben
/// asked and what it answered (`AskLog`, kept in Application Support so it
/// outlasts a restart of the HUD or of the session), and the one sender.
/// The box under the gem (`AskBoxWatch`) and the Ask tab (`AskTabView`) both
/// send through `send` and both read `log`.
@MainActor
final class AskSession: ObservableObject {
    @Published private(set) var log = AskLog()
    private let file: URL?

    init() {
        let fm = FileManager.default
        if let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
            let dir = support.appendingPathComponent("Loupe", isDirectory: true)
            try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
            file = dir.appendingPathComponent("ask-log.json")
        } else {
            file = nil
        }
        if let file, let data = try? Data(contentsOf: file), let read = AskLog.decode(data) {
            log = read
            log.closeOpen()
            save()
        }
    }

    /// Send `words` to the session and record the exchange. `context` is
    /// what was in front of Ben, still being read; `typed` marks words from
    /// the Ask tab. `report` hears each change, for the box.
    func send(_ words: String, context: Task<AskBox.Context, Never>? = nil, typed: Bool = false,
              report: (@MainActor @Sendable (AskBox.Outcome) -> Void)? = nil) {
        let id = log.add(words, at: Date())
        save()
        Task.detached(priority: .userInitiated) { [weak self] in
            let context = await context?.value ?? AskBox.Context()
            await self?.note(id, inFront: typed ? nil : context.inFront)
            let message = AskBox.message(words, context: context, typed: typed)
            await Self.deliver(message) { outcome in
                await self?.settle(id, outcome, report)
            }
        }
    }

    private func note(_ id: Int, inFront: String?) {
        log.note(id, inFront: inFront)
        save()
    }

    private func settle(_ id: Int, _ outcome: AskBox.Outcome,
                        _ report: (@MainActor @Sendable (AskBox.Outcome) -> Void)?) {
        // The gate may name a request once more before it records the verdict.
        if case .approval(_, let requestId?) = outcome, decided.contains(requestId) { return }
        log.settle(id, outcome)
        save()
        if case .failed(let reason) = outcome {
            logger.error("ask \(id, privacy: .public): \(reason, privacy: .public)")
        }
        report?(outcome)
    }

    /// The requests Ben has given a verdict on in this run.
    private var decided: Set<String> = []

    /// Ben's verdict on a permission the session waits on, given to the
    /// gate. The entry works on at once; the gate's next answer says what
    /// came of it. `refused` hears why when the gate did not take it.
    func decide(_ requestId: String, allow: Bool,
                refused: (@MainActor @Sendable (String) -> Void)? = nil) {
        let waiting = log.entries.filter { $0.requestId == requestId }
        decided.insert(requestId)
        log.decided(requestId)
        save()
        Task.detached(priority: .userInitiated) { [weak self] in
            let out = HostProcs.runGate(.mac, AskBox.approveArguments(requestId: requestId, allow: allow),
                                        timeout: 30)?.stdout
            guard let reason = AskBox.verdictRefused(stdout: out) else { return }
            await self?.verdictRefused(waiting, requestId: requestId, reason: reason, refused)
        }
    }

    private func verdictRefused(_ waiting: [AskLog.Entry], requestId: String, reason: String,
                                _ refused: (@MainActor @Sendable (String) -> Void)?) {
        logger.error("verdict on \(requestId, privacy: .public) not taken: \(reason, privacy: .public)")
        let said = "The verdict was not taken: \(reason)"
        decided.remove(requestId)
        for entry in waiting {
            log.settle(entry.id, .approval(entry.text + "\n" + said, id: requestId))
        }
        save()
        refused?(said)
    }

    private func save() {
        guard let file, let data = log.encoded() else { return }
        do {
            try data.write(to: file, options: .atomic)
        } catch {
            logger.error("ask log not written: \(error.localizedDescription, privacy: .public)")
        }
    }

    // MARK: The gate

    /// Send `message` to the session, starting it when the gate has none,
    /// and report each change until the reply; off the main thread.
    private nonisolated static func deliver(_ message: String,
                                            report: @escaping (AskBox.Outcome) async -> Void) async {
        func ask() -> AskBox.Asked {
            AskBox.asked(stdout: HostProcs.runGate(.mac, AskBox.askArguments(),
                                                   stdin: Data(message.utf8), timeout: 60)?.stdout)
        }
        var asked = ask()
        if asked == .noSession {
            logger.info("no session, launching rc-\(AskBox.session, privacy: .public)")
            let launched = HostProcs.runGate(.mac, AskBox.launchArguments(),
                                             stdin: Data(AskBox.brief.utf8), timeout: 180)
            guard let launched else {
                await report(.failed("the gate (~/bin/pi-gate) did not run"))
                return
            }
            if case .failed(let reason) = IMacLauncher.outcome(status: launched.status, stdout: launched.stdout) {
                await report(.failed("the session did not start: \(reason)"))
                return
            }
            asked = ask()
        }
        // The gate itself waits 40 seconds for a turn to end; a channel
        // that is still starting answers at once, so pause before asking again.
        var tries = 0
        while case .busy = asked, tries < 5 {
            tries += 1
            try? await Task.sleep(nanoseconds: 3_000_000_000)
            asked = ask()
        }
        let askId: Int
        switch asked {
        case .asked(let id): askId = id
        case .busy(let reason), .failed(let reason):
            await report(.failed(reason))
            return
        case .noSession:
            await report(.failed("the session did not start"))
            return
        }
        await report(.working)
        // After 15 minutes the HUD says so and stops asking the gate; the
        // session goes on working.
        let deadline = Date().addingTimeInterval(15 * 60)
        var last = AskBox.Outcome.working
        while Date() < deadline {
            let outcome = AskBox.result(stdout: HostProcs.runGate(
                .mac, AskBox.resultArguments(askId: askId), timeout: 60)?.stdout)
            if outcome != last {
                last = outcome
                await report(outcome)
            }
            switch outcome {
            case .reply, .failed: return
            case .working: break
            // The gate answers at once while a permission waits.
            case .approval: try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
        await report(.failed("no reply after 15 minutes; the session is still working"))
    }
}
