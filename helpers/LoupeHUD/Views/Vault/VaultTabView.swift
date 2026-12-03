import SwiftUI
import AppKit

/// Projects tab — one row per project (top-level vault folder with a
/// `Tasks.md`): name, live-session badges, age, and the launch controls. A
/// project whose `Tasks.md` declares `parent:` is not a top-level row; it
/// renders inset beneath its parent, always visible, and travels with the
/// parent into its recency section. Rows do not expand: the tree comes from
/// `ProjectTree.build`, the only reader of `parent:`.
struct VaultTabView: View {
    @EnvironmentObject var projectService: VaultProjectService
    @EnvironmentObject var vaultManager: VaultManager
    // Sessions drive recency, the agent roster drives the live-session
    // badges. Warmed in `.onAppear`. All read-only / idempotent.
    @EnvironmentObject var sessionHistory: SessionHistoryService
    @EnvironmentObject var agentsService: AgentsService
    @Environment(\.fontScale) private var scale

    @State private var collapsedSections: Set<String> = []
    @State private var searchText = ""
    @State private var showNewProject = false
    /// folder name → most-recent session timestamp for that project (resolved
    /// via the canonical cwds: resolver). Drives "real activity" recency so a
    /// project that's busy in sessions but whose `updated:` went stale still
    /// sorts as recent. Primed off-main in `.task`.
    @State private var folderLatestSession: [String: Date] = [:]
    /// Bumped after the agent roster's cwds are primed into the resolver cache.
    /// `primeResolution` fills a private cache with no `objectWillChange`, so
    /// this is what re-renders the rows with warm badges instead of waiting on
    /// the next 2s roster republish.
    @State private var agentResolutionTick = 0
    /// The day every row's due chip and age are read against. A row redraws
    /// only when its inputs change, so the day is an input, advanced at
    /// midnight, on a clock change and on wake (2026-11-02: a chip drawn on
    /// Oct 31 still read "tmrw" for a Nov 1 deadline two days later).
    @State private var today = Date()

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider().opacity(0.3)
            ScrollView {
                // NOTE: must be a plain VStack, NOT LazyVStack. Inside a
                // ScrollView, LazyVStack estimates content height from realized
                // rows, and when row heights varied (the rows used to expand)
                // the estimate oscillated:
                // ScrollView.sizeThatFits ↔ LazySubviewPlacements.placeSubviews
                // re-trigger each other every runloop pass and never converge,
                // pinning the main thread at 100% (the Projects-tab pinwheel,
                // confirmed via `sample`). A non-lazy VStack gives the ScrollView
                // a deterministic content height. The list is only tens of
                // one-line rows, so eager layout is fine.
                VStack(alignment: .leading, spacing: 0) {
                    // Built ONCE per body pass and handed to both the sort and
                    // the rows: `AgentsService` republishes every 2s, so a
                    // per-row filter over the roster would be O(rows × agents)
                    // on every tick of a non-lazy, fully-realized list.
                    let live = folderLiveSessions
                    let lines = folderSessionLines
                    let sections = recencySections(live: live)
                    let general = generalSessions
                    let lost = lostTreesByFolder
                    let generalLost = lost[""] ?? []
                    if (!general.isEmpty || !generalLost.isEmpty) && searchText.isEmpty {
                        GeneralRowView(lines: LiveSessionLine.lines(general, now: Date()),
                                       lostTrees: generalLost,
                                       sessions: { generalSessions })
                    }
                    if sections.isEmpty {
                        Text(searchText.isEmpty ? "No projects." : "No matches")
                            .font(.smallFont(scale))
                            .foregroundColor(.secondary)
                            .frame(maxWidth: .infinity)
                            .padding(.top, 40)
                    } else {
                        ForEach(sections, id: \.title) { section in
                            sectionHeader(
                                title: section.title,
                                // Rows, not families: children are counted.
                                count: section.nodes.reduce(0) { $0 + 1 + $1.children.count },
                                collapsed: collapsedSections.contains(section.title),
                                onToggle: { toggleSection(section.title) }
                            )
                            if !collapsedSections.contains(section.title) {
                                ForEach(section.nodes) { node in
                                    // Parent row: badge and click-to-focus span
                                    // the family.
                                    ProjectRowView(
                                        project: node.project,
                                        isChild: false,
                                        effectiveDate: node.recency(effectiveUpdated),
                                        today: today,
                                        liveSessions: node.liveCounts(in: live),
                                        sessionLines: lines[node.project.name] ?? [],
                                        lostTrees: lost[node.project.name] ?? [],
                                        badgeSessionsProvider: { liveSessions(forFolders: node.folderNames) }
                                    )
                                    ForEach(node.childrenByRecency(effectiveUpdated)) { child in
                                        ProjectRowView(
                                            project: child,
                                            isChild: true,
                                            effectiveDate: effectiveUpdated(child),
                                            today: today,
                                            liveSessions: live[child.name] ?? LiveSessionCounts(),
                                            sessionLines: lines[child.name] ?? [],
                                            lostTrees: lost[child.name] ?? [],
                                            badgeSessionsProvider: { liveSessions(forFolders: [child.name]) }
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 10)
            }
        }
        .onAppear {
            if projectService.vaultPath == nil, let path = vaultManager.currentVault?.path {
                projectService.start(vaultPath: URL(fileURLWithPath: path))
            } else {
                projectService.refresh()
            }
            // Warm the badge and recency sources. Idempotent: `start()` no-ops
            // if already polling, and sessions only reload when not already
            // present.
            agentsService.start()
            if sessionHistory.sessions.isEmpty {
                Task { await sessionHistory.refresh() }
            }
        }
        // Build folder → latest-session-timestamp so recency reflects real
        // activity, not just `updated:`. Primes the canonical resolver cache
        // off-main; re-runs when the session set changes. Read-only.
        //
        // Both this and the live badges file a session by `SessionFiling`'s
        // one rule (claim, then the transcript's record directories, then
        // the start directory), primed here for the history's sessions and
        // the roster's together. Keyed on the inputs, not on every 2s roster
        // republish: the distinct (session, cwd) set, the index's tallies
        // and the claims directory.
        .task(id: filingSignature) {
            let sessions = sessionHistory.sessions
            let history = sessions.map { (sessionId: $0.id, cwd: $0.projectPath, host: $0.host) }
            await projectService.primeLive(agentsService.agents,
                                           lostTreeCwds: agentsService.lostTrees.map(\.cwd),
                                           history: history,
                                           cwdCounts: sessionHistory.transcriptCwdCounts)
            var map: [String: Date] = [:]
            for s in sessions {
                guard let folder = projectService.folder(forSession: s.id, cwd: s.projectPath) else { continue }
                if let cur = map[folder], cur >= s.timestamp { continue }
                map[folder] = s.timestamp
            }
            folderLatestSession = map
            agentResolutionTick &+= 1
        }
        .onReceive(NotificationCenter.default.publisher(for: .NSCalendarDayChanged)) { _ in today = Date() }
        .onReceive(NotificationCenter.default.publisher(for: .NSSystemClockDidChange)) { _ in today = Date() }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didWakeNotification)) { _ in today = Date() }
        .sheet(isPresented: $showNewProject) {
            NewProjectSheet(
                vaultPath: vaultPath,
                existingNames: Set(projectService.projects.map { $0.name.lowercased() }),
                parentCandidates: ProjectTree.parentCandidates(projectService.projects)
            ) { folder in
                // Parse just the new folder and insert its row so it shows
                // immediately; a full vault scan reads every project and
                // must never gate this. The background refresh then
                // reconciles the rest of the list.
                projectService.insertProject(folder: folder)
                projectService.refresh()
            }
        }
    }

    private var vaultPath: URL? {
        projectService.vaultPath
            ?? vaultManager.currentVault.map { URL(fileURLWithPath: $0.path) }
    }

    /// The project tree after the search box is applied. A match on a child
    /// keeps it under its parent (see `ProjectTree.filter`).
    private var filteredNodes: [ProjectTree.Node] {
        ProjectTree.filter(ProjectTree.build(projectService.projects), query: searchText)
    }

    /// "When to pick up" recency, by REAL activity — `max(updated:, latest
    /// session in the project)`. `updated:` alone goes stale (it's only bumped
    /// when a session edits Tasks.md), so a project that's busy in sessions but
    /// whose `updated:` lagged (e.g. Cayda) would wrongly sink to "Older." The
    /// latest-session signal (resolved via the canonical cwds: resolver, primed
    /// in `.task`) floats it back up. Mirrors Session History's time sections.
    private func effectiveUpdated(_ p: VaultProjectService.Project) -> Date {
        max(p.updated ?? .distantPast, folderLatestSession[p.name] ?? .distantPast)
    }

    /// Distinct working directories across the agent roster. Used as the
    /// `.task(id:)` key for the resolver prime so it re-fires on a genuinely
    /// new cwd rather than on the poller's 2s republish.
    private var filingSignature: Int {
        var h = Hasher()
        h.combine(sessionHistory.sessions.count)
        h.combine(Set(agentsService.agents.map { "\($0.sessionId ?? "")\u{0}\($0.cwd)" }))
        h.combine(Set(agentsService.lostTrees.map(\.cwd)))
        h.combine(sessionHistory.transcriptCwdGeneration)
        h.combine(SessionFiling.claimsSignature())
        h.combine(projectService.filingGeneration)
        return h.finalize()
    }

    /// folder name → live INTERACTIVE session counts, in one pass over the
    /// roster.
    ///
    /// Counts what `liveSessionsByFolder` lists: every running session,
    /// attached to a terminal or not, so a badge and the lines under its row
    /// always agree.
    ///
    /// States come from `AgentSession.liveState`, never from `rawState`: it
    /// carries the roster liveness gate. The daemon never flushes a terminal
    /// state when a worker dies abnormally, so a `state.json` frozen on
    /// `blocked` would otherwise be counted as "needs me" forever. Absent from
    /// `roster.workers` ⇒ not alive ⇒ not counted.
    private var folderLiveSessions: [String: LiveSessionCounts] {
        let now = Date()
        return liveSessionsByFolder.mapValues { sessions in
            sessions.reduce(into: LiveSessionCounts()) { $0.add($1.light(now: now)) }
        }
    }

    /// folder name → one line per live session of that folder: what the row
    /// lists beneath itself (Ben, 2026-11-03: one place that shows every
    /// session, each told apart by name, machine and state). Equatable
    /// values with no age in them, so the 2s roster republish re-renders a
    /// row only when a session starts, ends, is renamed or changes state.
    private var folderSessionLines: [String: [LiveSessionLine]] {
        let now = Date()
        return liveSessionsByFolder.mapValues { LiveSessionLine.lines($0, now: now) }
    }

    /// folder name → the live INTERACTIVE sessions themselves. One source for
    /// both the badge counts and the badge's click target, so what a click
    /// raises is exactly what was counted.
    private var liveSessionsByFolder: [String: [AgentSession]] {
        projectService.liveSessionsByFolder(in: agentsService.agents)
    }

    /// folder name → the process trees left out by sessions that are gone
    /// (`AgentsService.lostTrees`), filed by `SessionFiling.treeFolder`: the
    /// project of the folder the tree runs in, else its session's. "" holds
    /// those under no project, which General lists.
    private var lostTreesByFolder: [String: [StrayTree]] {
        var map: [String: [StrayTree]] = [:]
        for t in agentsService.lostTrees {
            let folder = t.cwd.isEmpty ? "" : SessionFiling.treeFolder(
                own: projectService.folderName(forCwd: SessionFiling.repoCwd(t.cwd)),
                session: projectService.folder(forSession: t.sessionId, cwd: t.cwd))
            map[folder, default: []].append(t)
        }
        return map
    }

    /// Live sessions filed under no project (`VaultProjectService.generalSessions`).
    private var generalSessions: [AgentSession] {
        projectService.generalSessions(in: agentsService.agents)
    }

    /// The live sessions of these project folders, most recently active
    /// first. Called from a badge or launch click only.
    private func liveSessions(forFolders folders: [String]) -> [AgentSession] {
        projectService.liveSessions(forFolders: folders, in: agentsService.agents)
    }

    /// Top-level rows grouped by recency. A parent is bucketed by the most
    /// recent activity among itself and its children, and its children travel
    /// with it; within a bucket `ProjectTree.ordered` floats families with a
    /// session waiting on the user. Bucket membership is by recency alone, so
    /// nothing crosses a section boundary by waiting.
    private func recencySections(live: [String: LiveSessionCounts])
        -> [(title: String, nodes: [ProjectTree.Node])] {
        let cal = Calendar.current
        let startOfToday = cal.startOfDay(for: today)
        let startOfWeek = cal.date(byAdding: .day, value: -7, to: startOfToday)!
        let startOfMonth = cal.date(byAdding: .day, value: -30, to: startOfToday)!

        func rank(_ n: ProjectTree.Node) -> Int {
            let d = n.recency(effectiveUpdated)
            if d >= startOfToday { return 0 }
            if d >= startOfWeek { return 1 }
            if d >= startOfMonth { return 2 }
            return 3
        }
        let titles = ["Today", "This Week", "This Month", "Older"]
        let nodes = filteredNodes
        var out: [(title: String, nodes: [ProjectTree.Node])] = []
        for (idx, title) in titles.enumerated() {
            let group = ProjectTree.ordered(nodes.filter { rank($0) == idx },
                                            live: live, activity: effectiveUpdated)
            if !group.isEmpty { out.append((title: title, nodes: group)) }
        }
        return out
    }

    private var header: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 11 * scale))
                .foregroundColor(.secondary)
            TextField("Search projects...", text: $searchText)
                .font(.smallFont(scale))
                .textFieldStyle(.plain)
            if !searchText.isEmpty {
                Button(action: { searchText = "" }) {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 11 * scale))
                        .foregroundColor(.secondary)
                }
                .buttonStyle(.borderless)
                .hudTip("Clear search")
            }
            Button(action: { showNewProject = true }) {
                Image(systemName: "folder.badge.plus")
                    .font(.system(size: 12 * scale, weight: .semibold))
                    .foregroundColor(.secondary)
            }
            .buttonStyle(.borderless)
            .hudTip("New project")
            Button(action: { projectService.refresh() }) {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 11 * scale, weight: .semibold))
                    .foregroundColor(.secondary)
            }
            .buttonStyle(.borderless)
            .hudTip("Refresh vault project list")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .background(Color(.textBackgroundColor).opacity(0.3))
    }

    /// Collapsible recency-section header — mirrors Session History's
    /// `TimeSectionView` header (chevron · uppercase title · count badge).
    private func sectionHeader(title: String, count: Int, collapsed: Bool,
                               onToggle: @escaping () -> Void) -> some View {
        Button(action: onToggle) {
            HStack(spacing: 4) {
                Image(systemName: collapsed ? "chevron.right" : "chevron.down")
                    .font(.system(size: 9 * scale, weight: .semibold))
                    .foregroundColor(.secondary.opacity(0.5))
                Text(title)
                    .font(.captionFont(scale).weight(.semibold))
                    .foregroundColor(.secondary.opacity(0.7))
                    .textCase(.uppercase)
                Text("\(count)")
                    .font(.custom("Fira Code", size: 10 * scale))
                    .foregroundColor(.secondary.opacity(0.6))
                    .padding(.horizontal, 4)
                    .padding(.vertical, 1)
                    .background(RoundedRectangle(cornerRadius: 3).fill(Color.secondary.opacity(0.1)))
                Spacer()
            }
            .padding(.horizontal, 4)
            .padding(.top, 10)
            .padding(.bottom, 4)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .hudTip(collapsed ? "Expand section" : "Collapse section")
    }

    private func toggleSection(_ title: String) {
        withAnimation(.easeInOut(duration: 0.15)) {
            if collapsedSections.contains(title) { collapsedSections.remove(title) }
            else { collapsedSections.insert(title) }
        }
    }
}

// MARK: - General

/// The row at the top that holds the live sessions filed under no project
/// (`VaultTabView.generalSessions`): a header like a project's, with its
/// dot, and one line per session.
private struct GeneralRowView: View {
    let lines: [LiveSessionLine]
    let lostTrees: [StrayTree]
    let sessions: () -> [AgentSession]
    @Environment(\.fontScale) private var scale

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                DancingText(text: "General", size: 14 * scale, weight: .semibold)
                if let light = lines.reduce(into: LiveSessionCounts(), { $0.add($1.light) }).light {
                    HeaderLight(light: light) {
                        let all = sessions()
                        if let s = all.first(where: { $0.light(now: Date()) == .attention }) ?? all.first {
                            open(s)
                        }
                    }
                }
                Spacer()
            }
            .padding(.leading, 4)
            .padding(.vertical, 8)
            ForEach(lines) { line in
                SessionLineView(line: line, inset: 16) {
                    if let s = sessions().first(where: { $0.id == line.id }) { open(s) } else { NSSound.beep() }
                }
            }
            ForEach(lostTrees) { LostTreeLineView(tree: $0, inset: 16) }
        }
    }

    private func open(_ s: AgentSession) {
        if !AgentsService.open(s) { NSSound.beep() }
    }
}

// MARK: - Header light

/// A project header's one dot (Ben, 2026-11-03): red when a session under it
/// waits on Ben, else green when one is running, else orange when one is
/// held by a long shell command. A click opens the session
/// that most needs him.
struct HeaderLight: View {
    let light: SessionLight
    /// On a project band (`PaneStyle`): a thin white ring keeps the dot
    /// apart from the band's color.
    var onBand = false
    var onTap: () -> Void

    var body: some View {
        Button(action: onTap) {
            Circle().fill(light.color)
                .overlay(Circle().stroke(Color.white.opacity(onBand ? 0.85 : 0), lineWidth: 1))
                .frame(width: 7, height: 7).padding(3).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(light == .running ? "A session is running: click to open it" : light == .holding ? "A session is held by a long shell command, such as a dev server: click to open it" : "A session waits on you: click to open it")
    }
}

// MARK: - Due chip

/// The project's soonest-due open task (`📅 YYYY-MM-DD` in `## Active`, read
/// by `ActiveTasks`), in a chip (Fira Code 10, a low-opacity fill): "3d late" in red,
/// "today"/"tmrw" and anything within two days in orange, else a weekday
/// within the week or "Oct 20" on `.secondary`. Hover names the task and the
/// full date.
private struct DueChip: View {
    let due: ActiveTasks.NextDue
    /// Passed in, never read from the clock here: see `VaultTabView.today`.
    let today: Date
    /// On a project band (`PaneStyle`): light tints of red and orange, and
    /// white, on a white wash, since the band is dark.
    var onBand = false
    @Environment(\.fontScale) private var scale

    var body: some View {
        let days = ActiveTasks.daysUntil(due.date, today: today)
        let tint: Color = days < 0 ? .red : days <= 2 ? .orange : .secondary
        let ink: Color = !onBand ? (tint == .secondary ? .secondary.opacity(0.6) : tint.opacity(0.95))
            : days < 0 ? PaneStyle.lateOnBand : days <= 2 ? PaneStyle.soonOnBand : .white.opacity(0.85)
        Text(ActiveTasks.dueLabel(due.date, today: today))
            .font(.custom("Fira Code", size: 10 * scale))
            .foregroundColor(ink)
            .padding(.horizontal, 4)
            .padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: 3).fill(onBand ? Color.white.opacity(0.16) : tint.opacity(0.12)))
            .help("\(due.title) — due \(Self.full.string(from: due.date))")
    }

    private static let full: DateFormatter = {
        let f = DateFormatter(); f.dateStyle = .full; return f
    }()
}

// MARK: - Project row

private struct ProjectRowView: View {
    let project: VaultProjectService.Project
    /// A child renders inset beneath its parent row.
    let isChild: Bool
    /// max(updated:, latest session) — the recency shown as the row's age. On
    /// a parent it spans the children too, since that is what the row is
    /// bucketed by.
    let effectiveDate: Date
    /// The day the chip and the age are read against (`VaultTabView.today`).
    let today: Date
    /// Live interactive-session counts for this row: a project's own, or on a
    /// parent its own plus its children's. Passed by value (not read off
    /// `AgentsService` here) so the row does not subscribe to the 2s roster
    /// republish — this list is deliberately non-lazy and fully realized.
    let liveSessions: LiveSessionCounts
    /// This project's own live sessions, one line each, listed under the row.
    let sessionLines: [LiveSessionLine]
    /// The process trees its ended sessions left running, one line each
    /// under the sessions (`LostTreeLineView`).
    let lostTrees: [StrayTree]
    /// Resolves the sessions behind `liveSessions`, most recently active
    /// first: what a badge click cycles through. A closure, not an array, so
    /// the roster is walked on click only — holding the sessions here would
    /// re-diff every row on the 2s republish this list is built to avoid.
    let badgeSessionsProvider: () -> [AgentSession]
    @Environment(\.fontScale) private var scale
    @EnvironmentObject private var terminalService: TerminalService
    @State private var launchHovering = false
    @State private var launched = false

    /// Leading inset that marks a row as a child of the row above it.
    private static let childInset: CGFloat = 18

    /// The color of this project's panes, keyed as `sessions.py` keys them:
    /// the last component of the launch directory, where its sessions start.
    /// nil for a project with no `cwds:`, which keeps the plain look, since
    /// its sessions run in folders no row can name.
    private var pane: PaneColor.RGB? {
        project.primaryCwd.map { PaneColor.color(folder: PaneColor.folder(of: $0)) }
    }

    var body: some View {
        let color = self.pane
        let panel = color.map { PaneColor.pastel($0).swiftUI }
        // On a band the row starts at its level; plain rows keep their insets.
        let level: CGFloat = isChild ? Self.childInset : (color == nil ? 4 : 0)
        VStack(alignment: .leading, spacing: 0) {
            header(band: color?.swiftUI, level: level)
            ForEach(sessionLines) { line in
                SessionLineView(line: line, inset: level + 12, panel: panel) {
                    if let s = badgeSessionsProvider().first(where: { $0.id == line.id }) { open(s) } else { NSSound.beep() }
                }
            }
            ForEach(lostTrees) { LostTreeLineView(tree: $0, inset: level + 12, panel: panel) }
        }
    }

    @ViewBuilder private func header(band: Color?, level: CGFloat) -> some View {
        let onBand = band != nil
        let row = HStack(spacing: 6) {
            DancingText(text: project.name, size: 14 * scale, weight: isChild ? .regular : .semibold,
                        ink: onBand ? .white : nil)
            if let light = liveSessions.light {
                HeaderLight(light: light, onBand: onBand, onTap: focusNextLiveSession)
            }
            if let due = project.nextDue {
                DueChip(due: due, today: today, onBand: onBand)
            }
            Spacer()
            manuscriptorButton(onBand: onBand)
            if effectiveDate > .distantPast {
                Text(relativeAge(effectiveDate))
                    .font(.custom("Fira Code", size: 10 * scale))
                    .foregroundColor(onBand ? .white.opacity(0.7) : .secondary.opacity(0.5))
            }
            magicLaunchButton(onBand: onBand)
        }
        if let band {
            // Design 2 (Ben, 2026-12-02): the project is its pane, a flat
            // band of the pane's color from the row's level to the edge.
            row
                .padding(.leading, 8).padding(.trailing, 6)
                .padding(.vertical, isChild ? 3 : 5)
                .background(RoundedRectangle(cornerRadius: PaneStyle.radius).fill(band))
                .padding(.leading, level).padding(.trailing, PaneStyle.trailing)
                .padding(.top, isChild ? 4 : 8).padding(.bottom, 4)
        } else {
            // Match Session History's project-row rhythm: 8pt vertical padding on
            // a top-level line, flush rows (VStack spacing 0). Children sit a
            // little tighter so a family reads as one group.
            row
                .padding(.leading, level)
                .padding(.vertical, isChild ? 5 : 8)
        }
    }

    /// The directory a launch targets: the project's first glob-free `cwds:`
    /// path, or the home directory (`~`) when the project has none yet. A
    /// new / notes-only project (empty `cwds:`) still launches — into `~` —
    /// until the human sets a real `cwds:` (user directive 2026-07-06). So the
    /// controls are ALWAYS shown, not gated on a resolvable cwd.
    private var launchCwd: String { project.primaryCwd ?? NSHomeDirectory() }
    private var hasCwd: Bool { project.primaryCwd != nil }

    /// The row's launcher controls. Row order: Manuscriptor (only when
    /// `manuscript:` is declared) · age · magic launch. Always shown; a
    /// project with no `cwds:` launches into `~` (see `launchCwd`).
    @ViewBuilder private func magicLaunchButton(onBand: Bool) -> some View {
        Button { launch(cwd: launchCwd) } label: {
            Image(systemName: launched ? "checkmark.circle.fill" : "pencil.and.outline")
                .font(.system(size: 11 * scale, weight: .semibold))
                .foregroundColor(launched ? (onBand ? .white : .green)
                                 : onBand ? .white.opacity(launchHovering ? 1 : 0.6)
                                 : .secondary.opacity(launchHovering ? 0.95 : 0.45))
        }
        .buttonStyle(.plain)
        .help(hasCwd ? "New session on the iMac, loading project context from the wiki; right-click to choose the machine"
                     : "New session in ~ (no cwds: set yet), loading project context from the wiki")
        .onHover { launchHovering = $0 }
        .contextMenu {
            Button("New session on the iMac") { launch(cwd: launchCwd) }
            Button("New session on the MacBook") { launch(cwd: launchCwd, onThisMac: true) }
        }
    }

    @ViewBuilder private func manuscriptorButton(onBand: Bool) -> some View {
        if let dir = project.manuscriptDir {
            Button {
                terminalService.openInManuscriptor(URL(fileURLWithPath: dir))
            } label: {
                // TODO: swap for the Manuscriptor quill mark
                Image(systemName: "signature")
                    .font(.system(size: 11 * scale))
                    .foregroundColor(onBand ? .white.opacity(0.6) : .secondary.opacity(0.45))
            }
            .buttonStyle(.plain)
            .help("Open in Manuscriptor")
        }
    }

    /// A badge click: the session that most needs Ben (waiting on him, then
    /// the most recently active) among the row's, a parent's children
    /// included. Every session is also its own line under its row.
    private func focusNextLiveSession() {
        let sessions = badgeSessionsProvider()
        guard let first = sessions.first(where: { $0.light(now: Date()) == .attention }) ?? sessions.first else {
            WezTerm.activateApp(); return
        }
        open(first)
    }

    /// Put Ben in the session's WezTerm tab (`AgentsService.open`, which the
    /// menu bar's Open Sessions also calls).
    private func open(_ session: AgentSession) {
        if !AgentsService.open(session) { NSSound.beep() }
    }

    /// `onThisMac`: the right-click menu's "New session on the MacBook"; a
    /// plain click starts the session on the iMac (`launchClaudeSession`).
    private func launch(cwd: String, onThisMac: Bool = false) {
        _ = performMagicLaunch(projectName: project.name, cwd: cwd,
                               resolvedVaultPath: project.folder.path,
                               onThisMac: onThisMac)
        launched = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { launched = false }
    }

    private func relativeAge(_ date: Date) -> String {
        let days = Int(today.timeIntervalSince(date) / 86400)
        if days <= 0 { return "today" }
        if days < 7 { return "\(days)d" }
        if days < 30 { return "\(days / 7)w" }
        return "\(days / 30)mo"
    }
}

// MARK: - New project sheet

/// Minimal "new project" sheet reached from the Projects-tab header "+".
/// Collects a folder name and an optional parent project, and scaffolds a
/// schema-correct project folder (`Tasks.md` + `Dashboard.md` +
/// `Technical Notes.md`) via `VaultManager.createProject`; a chosen parent is
/// written as `parent:` in the new `Tasks.md`. The working directory (`cwds:`) is left empty
/// for the human to fill in Obsidian — per the vault's canonical project model,
/// `cwds:` is human-owned and never machine-written.
private struct NewProjectSheet: View {
    let vaultPath: URL?
    /// Lowercased existing folder names — for a friendly pre-check before the
    /// filesystem-level collision guard in `createProject`.
    let existingNames: Set<String>
    /// Projects that may be chosen as the parent
    /// (`ProjectTree.parentCandidates`).
    let parentCandidates: [String]
    /// Called with the freshly-written project folder URL on success.
    let onCreate: (URL) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    /// Chosen parent folder name; empty = a top-level project.
    @State private var parent = ""
    @State private var errorText: String?

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("New Project")
                .font(.headline)

            VStack(alignment: .leading, spacing: 5) {
                TextField("Project name", text: $name)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(create)
                Picker("Parent", selection: $parent) {
                    Text("None").tag("")
                    ForEach(parentCandidates, id: \.self) { Text($0).tag($0) }
                }
                Text("Creates a vault folder with Tasks, Dashboard, and Technical Notes. Set the working directory (cwds:) later in Obsidian.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if let errorText {
                Text(errorText)
                    .font(.caption)
                    .foregroundColor(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Create", action: create)
                    .keyboardShortcut(.defaultAction)
                    .disabled(trimmed.isEmpty)
            }
        }
        .padding(20)
        .frame(width: 360)
    }

    private func create() {
        errorText = nil
        guard !trimmed.isEmpty else { return }
        guard let vaultPath else {
            errorText = VaultManager.CreateProjectError.noVault.errorDescription
            return
        }
        if existingNames.contains(trimmed.lowercased()) {
            errorText = VaultManager.CreateProjectError.alreadyExists(trimmed).errorDescription
            return
        }
        switch VaultManager.createProject(vaultPath: vaultPath, name: trimmed, parent: parent) {
        case .success(let folder):
            onCreate(folder)
            dismiss()
        case .failure(let err):
            errorText = err.errorDescription
        }
    }
}

extension LiveSessionLine {
    /// The name is the session's title, the one History shows, so a line
    /// says what the session is doing; a placeholder such as "personal-8c"
    /// (a tmux session name) shows only until a title is written.
    init(_ a: AgentSession, now: Date) {
        self.init(id: a.id,
                  sessionId: a.sessionId,
                  name: a.title ?? (a.name.isEmpty ? URL(fileURLWithPath: a.cwd).lastPathComponent : a.name),
                  machine: a.isIMac ? "iMac" : a.isRemoteControl ? "phone" : "MacBook",
                  isIMac: a.isIMac,
                  light: a.light(now: now),
                  hasWindow: a.hasWindow)
    }

    /// The lines of these sessions in their order, those with no tab last.
    static func lines(_ sessions: [AgentSession], now: Date) -> [LiveSessionLine] {
        SessionLight.tabbedFirst(sessions.map { LiveSessionLine($0, now: now) }, light: \.light)
    }
}

/// One session under its project or under General: its dot, its title, its
/// machine in grey. A click opens it (`onOpen`); with the pointer on the dot
/// the dot turns into a ×, and a click there stops the session at once
/// through the gate's `end` on its machine, with no confirmation (Ben,
/// 2026-11-03; the × moved from the far right onto the dot, 2026-11-08). Closing its terminal tab only detaches, and the dot
/// turns grey (`SessionLight.noTab`). Once the × is pressed the name is
/// struck through until the session is gone (Ben, 2026-11-08: "when
/// something is truly being closed out, strikethrough text"), or until
/// `IMacLauncher.stopDeadline` passes with it still running, when the
/// strikethrough clears and an alert says it did not stop.
struct SessionLineView: View {
    let line: LiveSessionLine
    let inset: CGFloat
    /// The pastel of its project's pane color: the line is drawn as one of
    /// Loupe's Claude panels (`PaneStyle`). nil keeps the plain line.
    var panel: Color? = nil
    let onOpen: () -> Void
    @Environment(\.fontScale) private var scale
    @EnvironmentObject private var agentsService: AgentsService
    @State private var hovering = false
    @State private var dotHovering = false
    @State private var stopping = false
    @ObservedObject private var openWait = IMacOpenWait.shared

    /// A click found the session working with no terminal: it opens when
    /// its turn ends, and a second click calls that off.
    private var waitingToOpen: Bool { line.sessionId.map(openWait.waiting.contains) ?? false }

    /// The dot shows its × only while the pointer is on it and the session
    /// can be stopped from here.
    private var showsClose: Bool { dotHovering && !stopping && line.sessionId != nil }

    var body: some View {
        HStack(spacing: 6) {
            Button(action: stop) {
                ZStack {
                    if showsClose {
                        Image(systemName: "xmark")
                            .font(.system(size: 9 * scale, weight: .semibold))
                            .foregroundColor(panel != nil ? PaneStyle.ink : .primary.opacity(0.8))
                    } else {
                        Circle().fill(panel != nil ? line.light.colorOnPastel : line.light.color)
                            .frame(width: 6, height: 6)
                    }
                }
                .frame(width: 12, height: 14)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(stopping || line.sessionId == nil)
            .onHover { dotHovering = $0 }
            .help("Stop this session")
            // VoiceOver never hovers, so the button is named for its action
            // whether it shows the dot or the ×.
            .accessibilityLabel("Stop this session")
            Button(action: onOpen) {
                HStack(spacing: 6) {
                    Text(line.name)
                        .font(.system(size: 11.5 * scale))
                        .strikethrough(stopping)
                        .foregroundColor(panel != nil
                                         ? (stopping || !line.hasWindow ? PaneStyle.muted : PaneStyle.ink)
                                         : .primary.opacity(stopping ? 0.45 : line.hasWindow ? 0.85 : 0.6))
                        .lineLimit(1).truncationMode(.tail)
                    Spacer(minLength: 8)
                    if waitingToOpen {
                        Image(systemName: "clock")
                            .font(.system(size: 9.5 * scale))
                            .foregroundColor(panel != nil ? PaneStyle.muted : .secondary)
                            .accessibilityLabel("Opens when its turn ends")
                    }
                    Text(line.machine)
                        .font(.custom("Fira Code", size: 9.5 * scale))
                        .foregroundColor(panel != nil ? PaneStyle.muted : .secondary.opacity(0.7))
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(waitingToOpen ? "Working: it opens in a tab when its turn ends. Click to call that off."
                  : line.hasWindow ? "Click to bring its tab forward."
                  : "Not open in a terminal here: click to open it in a new tab.")
        }
        .paneLine(inset: inset, panel: panel, hovering: hovering)
        .onHover { hovering = $0 }
    }

    /// The × never fails silently (Ben, 2026-11-08): the gate's refusal, or a
    /// session still running `IMacLauncher.stopDeadline` after the gate said
    /// it had stopped, clears the strikethrough and says why.
    private func stop() {
        guard let sid = line.sessionId else { return }
        stopping = true
        let onIMac = line.isIMac, name = line.name, agents = agentsService
        Task.detached(priority: .userInitiated) {
            let refused = AgentsService.end(sessionId: sid, onIMac: onIMac)
            if refused == nil {
                try? await Task.sleep(nanoseconds: UInt64(IMacLauncher.stopDeadline * 1_000_000_000))
            }
            await MainActor.run {
                let listed = IMacLauncher.stillRunning(sid, rows: agents.agents.map { ($0.sessionId, $0.isAlive) })
                guard let failure = IMacLauncher.stopFailure(refused: refused, stillListed: listed) else { return }
                stopping = false
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = "The session did not stop"
                alert.informativeText = "\(failure)\n\n\(name)"
                alert.runModal()
            }
        }
    }
}

/// One process tree left hanging, its session gone (Ben, 2026-11-06: "a
/// hanging process should get a red dot and a cancel button"): a red dot,
/// its command, its machine and age in grey, and a × that stops the whole
/// tree through the gate's `reap` on its machine, with no confirmation. The Mac's scan misses trees made only of Apple's
/// own binaries, so no line there does not mean nothing is left.
struct LostTreeLineView: View {
    let tree: StrayTree
    let inset: CGFloat
    /// As `SessionLineView.panel`.
    var panel: Color? = nil
    @Environment(\.fontScale) private var scale
    @State private var hovering = false
    @State private var stopping = false

    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(panel != nil ? SessionLight.attention.colorOnPastel : Color.red)
                .frame(width: 6, height: 6).frame(width: 10)
            Text(tree.command)
                .font(.custom("Fira Code", size: 10.5 * scale))
                .foregroundColor(panel != nil ? PaneStyle.muted : .primary.opacity(0.6))
                .lineLimit(1).truncationMode(.tail)
            Spacer(minLength: 8)
            Text("\(tree.host == .iMac ? "iMac" : "MacBook") · \(Self.age(tree.seconds))")
                .font(.custom("Fira Code", size: 9.5 * scale))
                .foregroundColor(panel != nil ? PaneStyle.muted : .secondary.opacity(0.7))
            Button(action: stop) {
                Image(systemName: "xmark")
                    .font(.system(size: 9 * scale, weight: .semibold))
                    .foregroundColor(panel != nil ? PaneStyle.ink.opacity(hovering ? 1 : 0.6)
                                     : .secondary.opacity(hovering ? 1 : 0.6))
                    .frame(width: 12)
            }
            .buttonStyle(.plain)
            .disabled(stopping)
            .help("Stop this process and everything it started")
        }
        .paneLine(inset: inset, panel: panel, hovering: hovering)
        .opacity(stopping ? 0.35 : 1)
        .onHover { hovering = $0 }
        .help("Left running by a session that has ended: \(tree.command)\n\(tree.processes) process\(tree.processes == 1 ? "" : "es") in \(tree.cwd.isEmpty ? "?" : tree.cwd)")
    }

    /// "12m", "5h", "3d".
    static func age(_ seconds: Int) -> String {
        if seconds < 3600 { return "\(max(seconds / 60, 1))m" }
        if seconds < 86400 { return "\(seconds / 3600)h" }
        return "\(seconds / 86400)d"
    }

    private func stop() {
        stopping = true
        let tree = tree
        Task.detached(priority: .userInitiated) {
            let failure = HostProcs.reap(tree)
            await MainActor.run {
                guard let failure else { return }
                stopping = false
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = "The process did not stop"
                alert.informativeText = "\(failure)\n\n\(tree.command)"
                alert.runModal()
            }
        }
    }
}

extension SessionLight {
    /// The dot: green running, orange holding a long shell command or work
    /// left out, red for anything that needs Ben, grey for a session with no
    /// tab here.
    var color: Color {
        switch self {
        case .running: return .green
        case .holding: return .orange
        case .attention: return .red
        case .noTab: return .gray
        }
    }

    /// The dot on a session panel's pastel: the same hues darkened until
    /// they read on it (Tailwind's 700s and the 600 red, as in the design).
    var colorOnPastel: Color {
        switch self {
        case .running: return PaneStyle.rgb(0x15803d)
        case .holding: return PaneStyle.rgb(0xc2410c)
        case .attention: return PaneStyle.rgb(0xdc2626)
        case .noTab: return PaneStyle.rgb(0x6b7280)
        }
    }
}

// MARK: - Pane style

/// Design 2 of the Projects list (Ben, 2026-12-02: "project as pane,
/// sessions as panels"): a project row is a flat band of its pane's color
/// (`PaneColor`), and each session under it is drawn as Loupe draws a Claude
/// panel in that pane (`wezterm-gui/src/panels/mod.rs`): the pane color's
/// pastel, a black outline and the pink plate offset below and to the
/// right, with black ink. The same in light and dark appearance, as the
/// terminal's panels are.
enum PaneStyle {
    static let radius: CGFloat = 2
    static let outline: CGFloat = 2
    /// The plate's offset, right and down.
    static let plateOffset: CGFloat = 3
    static let plate = rgb(0xff3d8b)
    static let ink = Color.black
    static let muted = rgb(0x505050)
    /// Room on the right for the plate and the scroll edge.
    static let trailing: CGFloat = 4 + plateOffset
    static let lateOnBand = rgb(0xffb3b3)
    static let soonOnBand = rgb(0xffd29a)

    static func rgb(_ v: UInt32) -> Color {
        Color(.sRGB, red: Double(v >> 16 & 0xff) / 255, green: Double(v >> 8 & 0xff) / 255,
              blue: Double(v & 0xff) / 255, opacity: 1)
    }
}

extension PaneColor.RGB {
    var swiftUI: Color { PaneStyle.rgb(UInt32(r) << 16 | UInt32(g) << 8 | UInt32(b)) }
}

private extension View {
    /// A session or lost-tree line: a panel (`PaneStyle`) starting at its
    /// inset when its project has a pane color, else the plain line with
    /// a hover wash.
    @ViewBuilder func paneLine(inset: CGFloat, panel: Color?, hovering: Bool) -> some View {
        if let panel {
            let shape = RoundedRectangle(cornerRadius: PaneStyle.radius)
            self
                .padding(.horizontal, 6).padding(.vertical, 2)
                .background(shape.fill(panel).overlay(shape.fill(Color.black.opacity(hovering ? 0.06 : 0))))
                .overlay(shape.strokeBorder(PaneStyle.ink, lineWidth: PaneStyle.outline))
                .background(shape.fill(PaneStyle.plate)
                    .offset(x: PaneStyle.plateOffset, y: PaneStyle.plateOffset))
                .padding(.leading, inset).padding(.trailing, PaneStyle.trailing)
                .padding(.top, 2).padding(.bottom, 2 + PaneStyle.plateOffset)
        } else {
            self
                .padding(.leading, inset)
                .padding(.trailing, 4)
                .padding(.vertical, 2)
                .background(RoundedRectangle(cornerRadius: 4).fill(Color.primary.opacity(hovering ? 0.08 : 0)))
        }
    }
}
