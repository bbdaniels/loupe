import SwiftUI
import Combine
import os

private let logger = Logger(subsystem: "com.bbdaniels.loupe.hud", category: "AppState")

@MainActor
class AppState: ObservableObject {
    let serverManager = MCPServerManager()
    let hotkeyService = HotkeyService()
    let terminalService = TerminalService()
    let sessionHistoryService = SessionHistoryService()
    let vaultManager = VaultManager()
    let usageService = UsageService()
    let agentsService = AgentsService()
    let processMonitor = ClaudeProcessMonitor()
    let vaultIngestService = VaultIngestService()
    let vaultProjectService = VaultProjectService()
    let remoteControlServer = RemoteControlServerService()
    let screenCoverService: ScreenCoverService
    /// The session box's session: what was asked and answered, and the
    /// sending (the box and the Ask tab share it).
    let askSession = AskSession()
    private var tabNames: AnyCancellable?

    init() {
        self.screenCoverService = ScreenCoverService(agents: agentsService)
    }

    func setup() async {
        // Reap stale background sessions. The daemon never flushes a terminal
        // state when a worker dies abnormally, so `~/.claude/jobs` fills with
        // sessions frozen at "blocked" that `claude agents` renders as
        // awaiting input forever. Scan and delete run off-main; doing it here
        // rather than only on Agents-tab open is what makes it automatic.
        AgentsService.reapStaleAtLaunch()

        // Live sessions from launch, not from the first look at the panel:
        // each reload also writes the WezTerm tab lights
        // (`WezTerm.publishLights`), which must be current whether or not the
        // panel has been opened.
        agentsService.start()

        // Vault session state: poll every 30s for per-project Sessions.md
        // provenance. Read-only; the daily review (personal repo,
        // vault/daily_review) owns the ledger writes.
        let vaultURL = vaultManager.currentVault.map { URL(fileURLWithPath: $0.path) }
        vaultIngestService.start(vaultPath: vaultURL)
        vaultProjectService.start(vaultPath: vaultURL)
        Task { await vaultManager.ensureDailyNote(for: Date(), projects: vaultProjectService) }
        sessionHistoryService.vaultProjects = vaultProjectService

        // Each tab is named for the project the panel files its session
        // under (`WezTerm.TabLight.project`). The filing is primed here, not
        // only while the Projects tab is shown, so a tab has its name with
        // the panel hidden: again whenever the roster's sessions, the claims,
        // the transcript tallies or the vault's claims change.
        agentsService.tabProject = { [weak vaultProjectService] a in
            vaultProjectService?.tabProject(forSession: a.sessionId, cwd: a.cwd)
        }
        agentsService.tabColor = { [weak vaultProjectService] a in
            vaultProjectService?.tabColor(forSession: a.sessionId, cwd: a.cwd)
        }
        tabNames = agentsService.$agents
            .map { agents -> Int in
                var h = Hasher()
                h.combine(Set(agents.map { "\($0.sessionId ?? "")\u{0}\($0.cwd)" }))
                h.combine(SessionFiling.claimsSignature())
                return h.finalize()
            }
            .removeDuplicates()
            .combineLatest(vaultProjectService.$filingGeneration, sessionHistoryService.$transcriptCwdGeneration)
            .sink { [weak self] _ in
                guard let self else { return }
                Task { @MainActor in
                    await self.vaultProjectService.primeLive(
                        self.agentsService.agents, cwdCounts: self.sessionHistoryService.transcriptCwdCounts)
                }
            }
        sessionHistoryService.liveSessionIds = { [weak agentsService] in
            Set(agentsService?.agents.filter(\.isAlive).compactMap(\.sessionId) ?? [])
        }

        // Remote Control server: observe the launchd agent, and keep its
        // permission mode in step with the global one (info popover). Never
        // starts a server that is turned off.
        remoteControlServer.start()

        // Session scan at launch, which also brings the transcript search
        // index up to date off-main, so the first History search is warm.
        Task { await sessionHistoryService.refresh() }
        sessionHistoryService.startPeriodicRefresh()

        // Unlock secrets vault — single Touch ID prompt for the whole session.
        // Services were initialized before secrets were available, so notify
        // them to re-read now.
        await SecretsVault.shared.unlock()
        usageService.cookieDidChange()

        logger.info("AppState setup complete")
    }
}
