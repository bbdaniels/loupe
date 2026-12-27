import Foundation
import CryptoKit

// The Projects tab's model: one `VaultProject` per vault folder with a
// `Tasks.md`, the one frontmatter reader, the cwd → project resolver, and the
// parent → children tree, and the panes' project colors. Foundation and CryptoKit only
// and free of app state so the unit-test bundle compiles this file directly
// (see project.yml → HelpersTests).

// MARK: - Project

/// A vault project: a top-level vault folder with a `Tasks.md`, described by
/// that file's frontmatter. `VaultProjectService.Project` is this type.
struct VaultProject: Identifiable, Hashable {
    var id: URL { folder }
    let folder: URL
    let name: String                  // folder basename
    let status: String                // raw frontmatter value (active, wrapping-up, …)
    let updated: Date?                // parsed from frontmatter `updated:`
    let cwds: [String]                // frontmatter `cwds:`; first absolute non-glob is the launch dir
    /// Frontmatter `parent:` exactly as declared (nil when absent or empty).
    /// Declared, not validated: only `ProjectTree.build` decides whether it
    /// makes this project a child. Nothing else may interpret it.
    let parent: String?
    /// Soonest-due open task in `## Active`, read during the scan.
    var nextDue: ActiveTasks.NextDue? = nil
    /// Each open task in `## Active`, in file order (`ActiveTasks.openItems`'
    /// raw titles), read during the scan so the daily note needs no second
    /// read of every `Tasks.md`.
    var openTasks: [String] = []
    /// What this project claims for session filing (`cwds:` and `repo:`),
    /// read by the same `ProjectResolver.claims` the resolver uses, so a
    /// scan can tell when the filing of any session may have changed.
    var claims = ProjectResolver.Claims()

    /// Where the project's sessions start (`launchCwd`).
    var primaryCwd: String? { Self.launchCwd(cwds) }

    /// The first absolute non-glob `cwds:` entry that exists on this Mac, an
    /// iMac path under `~/Projects` read as this Mac's (`SessionHost.macPath`),
    /// or with none existing the first such entry. Before this, an iMac path
    /// listed first (PPOL 6818's `/home/bbdaniels/Projects/kobo-site`) started
    /// a MacBook session in the home folder and kept an iMac launch on the
    /// Mac (Ben, 2026-12-03).
    static func launchCwd(_ cwds: [String],
                          exists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) },
                          home: String = NSHomeDirectory()) -> String? {
        let plain = cwds
            .filter { $0.hasPrefix("/") && !$0.contains("*") }
            .map { SessionHost.iMac.macPath($0, home: home) }
        return plain.first(where: exists) ?? plain.first
    }

    var isActive: Bool { status == "active" || status == "wrapping-up" }

    /// Its soonest open task is due before today.
    func isOverdue(now: Date = Date()) -> Bool {
        nextDue.map { ActiveTasks.isOverdue($0.date, now: now) } ?? false
    }
}

// MARK: - Scan + parse

extension VaultProject {

    /// The full filesystem scan: one `parse` per non-hidden folder, sorted.
    /// Pure — run it off the main actor.
    static func scan(vaultPath vault: URL) -> [VaultProject] {
        let folders = (try? FileManager.default.contentsOfDirectory(
            at: vault, includingPropertiesForKeys: [.isDirectoryKey]
        )) ?? []
        var out: [VaultProject] = []
        for folder in folders {
            guard let isDir = try? folder.resourceValues(forKeys: [.isDirectoryKey]).isDirectory, isDir,
                  !folder.lastPathComponent.hasPrefix(".") else { continue }
            if let p = parse(folder: folder) { out.append(p) }
        }
        return sorted(out)
    }

    /// Sort: active+wrapping-up first (by updated desc), then everything else (by updated desc).
    static func sorted(_ projects: [VaultProject]) -> [VaultProject] {
        projects.sorted { lhs, rhs in
            if lhs.isActive != rhs.isActive { return lhs.isActive }   // active first
            let l = lhs.updated ?? .distantPast
            let r = rhs.updated ?? .distantPast
            return l > r
        }
    }

    /// One project from its folder; nil when the folder has no readable `Tasks.md`.
    static func parse(folder: URL) -> VaultProject? {
        guard let content = readTasks(inFolder: folder.path) else { return nil }
        return parse(folder: folder, tasksContent: content)
    }

    static func parse(folder: URL, tasksContent content: String) -> VaultProject {
        let fm = Frontmatter(content)
        let updatedRaw = fm.scalar("updated") ?? ""
        let tasks = ActiveTasks.parse(from: content)
        return VaultProject(
            folder: folder,
            name: folder.lastPathComponent,
            status: fm.scalar("status") ?? "unknown",
            updated: ISO8601DateFormatter.dateOnly.date(from: updatedRaw)
                ?? DateFormatter.iso8601Date.date(from: updatedRaw),
            cwds: fm.list("cwds"),
            parent: fm.scalar("parent"),
            nextDue: ActiveTasks.nextDue(in: tasks),
            openTasks: ActiveTasks.openItems(in: tasks).map(\.rawTitle),
            claims: ProjectResolver.claims(tasksContent: content)
        )
    }

    /// Folder name → claims: everything `ProjectResolver` and
    /// `SessionFiling` read from the vault. When it differs between two
    /// scans (a project added, removed, renamed or merged, a `cwds:` or
    /// `repo:` edited), every cached filing may be wrong.
    static func filingClaims(_ projects: [VaultProject]) -> [String: ProjectResolver.Claims] {
        Dictionary(projects.map { ($0.name, $0.claims) }, uniquingKeysWith: { a, _ in a })
    }

    /// THE read of a project's `Tasks.md`, shared by the scan and the
    /// resolver. Invalid UTF-8 is replaced, not fatal, so one bad byte cannot
    /// hide a project.
    static func readTasks(inFolder folderPath: String) -> String? {
        guard let data = FileManager.default.contents(atPath: "\(folderPath)/Tasks.md") else { return nil }
        return String(decoding: data, as: UTF8.self)
    }
}

// MARK: - Vault watch

/// Which FSEvents batches change the project list. A project is a top-level
/// folder with a `Tasks.md`, so the list changes when a `Tasks.md` is written
/// or when a top-level folder is created, removed or renamed. A folder moved
/// into the vault is reported as the folder alone, never the `Tasks.md` in
/// it (probed on the Mac, 2026-11-08), so a path-ends-in-Tasks.md filter
/// alone missed it.
enum VaultWatch {
    /// MustScanSubDirs, UserDropped, KernelDropped, RootChanged: FSEvents
    /// lost track, so only a scan can say what changed.
    static let lostTrack: UInt32 = 0x01 | 0x02 | 0x04 | 0x20

    /// ItemIsDir (kFSEventStreamEventFlagItemIsDir): the path is a folder. The
    /// stream reports files too (kFSEventStreamCreateFlagFileEvents), so a
    /// write to a top-level note (log.md, index.md, HOME.md) is one path deep
    /// like a project folder, and only this flag tells them apart.
    static let itemIsDir: UInt32 = 0x20000

    /// `vault` is the watched root as FSEvents reports it (symlinks resolved).
    /// `flags[i]` is the event of `paths[i]`; a path with no flag counts as a
    /// folder, so a short list can only cost a scan, never miss one.
    static func needsRescan(paths: [String], flags: [UInt32], vault: String) -> Bool {
        if flags.contains(where: { $0 & lostTrack != 0 }) { return true }
        let root = vault.hasSuffix("/") ? String(vault.dropLast()) : vault
        return paths.indices.contains { i in
            let path = paths[i]
            guard path.hasPrefix(root + "/") else { return false }
            let parts = path.dropFirst(root.count + 1).split(separator: "/", omittingEmptySubsequences: true)
            guard let top = parts.first, !top.hasPrefix(".") else { return false }
            if parts.count == 1 { return (i < flags.count ? flags[i] : itemIsDir) & itemIsDir != 0 }
            return parts.count == 2 && parts[1] == "Tasks.md"
        }
    }
}

// MARK: - Daily note

/// The generated daily note: each project's open tasks, from the scan.
enum DailyNote {
    /// Folders that are not projects, never listed.
    static let skipFolders: Set<String> = ["Templates", "Daily Notes", "Attachments", "Assets", "Archive"]
    /// At most this many tasks per project.
    static let perProject = 8

    static func content(for date: Date, projects: [VaultProject], calendar: Calendar = .current) -> String {
        let fmt = DateFormatter()
        fmt.calendar = calendar
        fmt.timeZone = calendar.timeZone
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.dateFormat = "EEEE, MMMM d, yyyy"
        var out = "# \(fmt.string(from: date))\n\n"
        let listed = projects
            .filter { !skipFolders.contains($0.name) && !$0.openTasks.isEmpty }
            .sorted { $0.name < $1.name }
        if listed.isEmpty {
            out += "- [ ] \n"
        } else {
            out += "## Open Items\n\n"
            for p in listed {
                out += "### \(p.name)\n"
                for t in p.openTasks.prefix(perProject) { out += "- [ ] \(t)\n" }
                out += "\n"
            }
        }
        return out + "## Notes\n\n"
    }
}

// MARK: - Frontmatter

/// THE reader of a vault note's leading YAML frontmatter. Everything the app
/// takes from `Tasks.md` frontmatter (`status`, `updated`,
/// `parent`, `cwds`, `repo`) goes through it, so the Projects tab and
/// the cwd resolver cannot disagree about what a file says.
///
/// Deliberately not a YAML parser. It accepts exactly:
/// - a block opened by `---` on the first line and closed by a `---` line
///   (CRLF line endings are normalized first);
/// - top-level keys only: `key:` starting in column 0 (an indented `key:` is
///   nested YAML and is ignored), optional spaces before the colon; a repeated
///   key's later line wins;
/// - a scalar: `key: value`, surrounding quotes stripped; empty and `~` are
///   absent;
/// - a list, in any of three forms: a block list of `- item` lines (indented
///   or flush-left) under `key:`; an inline bracket list `key: [a, b]`; or a
///   single inline value `key: a`. Items have surrounding quotes stripped;
///   `[]` and `~` are empty. A block list ends at the next top-level line.
struct Frontmatter {
    private var inline: [String: String] = [:]
    private var items: [String: [String]] = [:]

    init(_ content: String) {
        let text = content.replacingOccurrences(of: "\r\n", with: "\n")
        guard text.hasPrefix("---\n") else { return }
        let open = text.index(text.startIndex, offsetBy: 4)
        guard let close = text.range(of: "\n---\n", range: open..<text.endIndex) else { return }

        var active: String?
        for line in text[open..<close.lowerBound].components(separatedBy: "\n") {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            // A list item belongs to the key above it, indented or not.
            if let key = active, trimmed.hasPrefix("- ") {
                let item = Self.unquote(String(trimmed.dropFirst(2)))
                if !item.isEmpty { items[key, default: []].append(item) }
                continue
            }
            // Indented and blank lines never start or end anything.
            guard let first = line.first, !first.isWhitespace else { continue }
            active = nil
            guard first != "-", first != "#", let colon = line.firstIndex(of: ":") else { continue }
            let key = String(line[..<colon]).trimmingCharacters(in: .whitespaces)
            guard !key.isEmpty else { continue }
            active = key
            inline[key] = String(line[line.index(after: colon)...]).trimmingCharacters(in: .whitespaces)
            items[key] = nil
        }
    }

    /// `key: value` with surrounding quotes stripped; nil when the key is
    /// absent, empty, `~`, or holds a list.
    func scalar(_ key: String) -> String? {
        guard let raw = inline[key], !raw.isEmpty, raw != "~", !raw.hasPrefix("[") else { return nil }
        let value = Self.unquote(raw)
        return value.isEmpty ? nil : value
    }

    /// The key's list in whichever form it was written (see the type's doc);
    /// empty when the key is absent.
    func list(_ key: String) -> [String] {
        var out: [String] = []
        if let raw = inline[key], !raw.isEmpty, raw != "~" {
            if raw.hasPrefix("["), raw.hasSuffix("]") {
                out = raw.dropFirst().dropLast().components(separatedBy: ",")
                    .map(Self.unquote).filter { !$0.isEmpty }
            } else {
                out = [Self.unquote(raw)]
            }
        }
        return out + (items[key] ?? [])
    }

    private static func unquote(_ s: String) -> String {
        let t = s.trimmingCharacters(in: .whitespaces)
        if t.count >= 2,
           (t.hasPrefix("'") && t.hasSuffix("'")) || (t.hasPrefix("\"") && t.hasSuffix("\"")) {
            return String(t.dropFirst().dropLast())
        }
        return t
    }
}

// MARK: - Resolver (cwd → project)

/// The canonical session → vault project resolver: the Swift side of the wiki
/// contract (`schema.md` §"The one resolver"). Never fuzzy-matched, never
/// guessed. The rule, with the cases BOTH implementations run (this one and
/// the daily review's `vault.daily_review.roster` in the personal repo), is in
/// `personal/lib/fixtures/resolver_cases.json`:
///
/// 1. A `cwds:` claim (absolute path or glob) matching the cwd wins, longest
///    claim first.
/// 2. Only when NO `cwds:` claim matches, `repo:` is consulted: the session's
///    key is its checkout's normalized `origin` remote plus its path inside
///    the checkout, and the longest `repo:` claim equal to the key or a
///    `/`-bounded prefix of it wins.
/// 3. A tie between two projects at the winning length is unclaimed, and a
///    `cwds:` tie never falls through to `repo:`. `migrated-from:`, `reads:`,
///    `aka:` and names never attribute.
enum ProjectResolver {

    /// One project's attribution claims, read from its `Tasks.md`.
    struct Claims: Hashable {
        var cwds: [String] = []     // absolute paths and globs
        var repos: [String] = []    // normalized `repo:` values
    }

    /// Resolve a session in `cwd` against the live vault. Returns the winning
    /// folder NAME, or nil for an unclaimed directory. Reads the disk and, when
    /// some project has a `repo:` claim and no `cwds:` claim matches, runs git
    /// in `cwd` (cached by `RepoLocator`): call it off the main thread.
    static func resolveFolder(cwd: String, vaultPath: String,
                              repoKey: (String) -> String? = { RepoLocator.shared.key(forCwd: $0) }) -> String? {
        let fm = FileManager.default
        guard let folders = try? fm.contentsOfDirectory(atPath: vaultPath) else { return nil }
        var claims: [String: Claims] = [:]
        for folder in folders where !folder.hasPrefix(".") {
            let folderPath = "\(vaultPath)/\(folder)"
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: folderPath, isDirectory: &isDir), isDir.boolValue,
                  let content = VaultProject.readTasks(inFolder: folderPath) else { continue }
            claims[folder] = Self.claims(tasksContent: content)
        }
        return resolve(cwd: cwd, claims: claims, repoKey: repoKey)
    }

    /// A project's claims: its absolute `cwds:` entries and its normalized
    /// `repo:` values. Nothing else in the frontmatter attributes.
    static func claims(tasksContent: String) -> Claims {
        let fm = Frontmatter(tasksContent)
        return Claims(cwds: fm.list("cwds").filter { $0.hasPrefix("/") },
                      repos: fm.list("repo").compactMap(normalizeRemote))
    }

    /// The whole rule over folder → claims. `repoKey` is asked for the
    /// session's key only when it is needed (no `cwds:` match and at least one
    /// `repo:` claim in the vault).
    static func resolve(cwd: String, claims: [String: Claims],
                        repoKey: (String) -> String?) -> String? {
        switch winner(claims.flatMap { folder, c in
            c.cwds.filter { matches(cwd: cwd, pattern: $0) }.map { (folder, $0) } }) {
        case .owner(let folder): return folder
        case .tie: return nil
        case .none: break
        }
        guard claims.values.contains(where: { !$0.repos.isEmpty }),
              let key = repoKey(cwd) else { return nil }
        return resolve(repoKey: key, claims: claims)
    }

    /// `cwds:` alone, over folder → claimed paths: the longest matching claim
    /// wins; no match or a tie → nil.
    static func resolve(cwd: String, claims: [String: [String]]) -> String? {
        resolve(cwd: cwd, claims: claims.mapValues { Claims(cwds: $0) }, repoKey: { _ in nil })
    }

    /// `repo:` alone: the longest claim equal to `key` or a `/`-bounded prefix
    /// of it; no match or a tie → nil.
    static func resolve(repoKey key: String, claims: [String: Claims]) -> String? {
        guard !key.isEmpty else { return nil }
        if case .owner(let folder) = winner(claims.flatMap { folder, c in
            c.repos.filter { key == $0 || key.hasPrefix($0 + "/") }.map { (folder, $0) } }) {
            return folder
        }
        return nil
    }

    private enum Outcome { case none, tie, owner(String) }

    /// The folder holding the longest matching claim; `.tie` when two folders
    /// hold claims of that length. Length in code points, as Python's `len`.
    private static func winner(_ matching: [(String, String)]) -> Outcome {
        guard let best = matching.map({ $0.1.unicodeScalars.count }).max() else { return .none }
        let owners = Set(matching.filter { $0.1.unicodeScalars.count == best }.map(\.0))
        return owners.count == 1 ? .owner(owners.first!) : .tie
    }

    /// The four-way match predicate, equivalent to the hook's:
    ///   cwd == pat
    ///   || fnmatch(cwd, pat)
    ///   || cwd == pat.rstrip("/*")
    ///   || cwd.startswith(pat.rstrip("*").rstrip("/") + "/")
    static func matches(cwd: String, pattern pat: String) -> Bool {
        if cwd.isEmpty { return false }
        if cwd == pat { return true }
        // POSIX fnmatch(3) with the semantics of Python's `fnmatch.fnmatch`:
        // `*`/`?`/`[…]`, `*` spans `/` (no FNM_PATHNAME), backslash literal.
        if fnmatch(pat, cwd, FNM_NOESCAPE) == 0 { return true }
        if cwd == rstrip(pat, of: "/*") { return true }
        if cwd.hasPrefix(rstrip(rstrip(pat, of: "*"), of: "/") + "/") { return true }
        return false
    }

    /// A git remote URL, or a `repo:` value, in its one normal form:
    /// `host/owner/name[/subpath]`, lower case, without scheme, user, port,
    /// `.git` or trailing slash; nil when it is not a remote. Specified by the
    /// "normalize" cases of the golden file; the Python twin is
    /// `roster.normalize_remote`.
    static func normalizeRemote(_ url: String) -> String? {
        var s = url.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !s.isEmpty, !s.hasPrefix("#"),
              s.rangeOfCharacter(from: .whitespacesAndNewlines) == nil else { return nil }
        var hadScheme = false
        if let r = s.range(of: "^[a-z][a-z0-9+.-]*://", options: .regularExpression) {
            s.removeSubrange(r)
            hadScheme = true
        }
        if let r = s.range(of: "^[^@/]*@", options: .regularExpression) { s.removeSubrange(r) }
        let slash = s.firstIndex(of: "/") ?? s.endIndex
        var host = String(s[..<slash])
        let rest = String(s[slash...])                  // "" or "/…"
        if let colon = host.firstIndex(of: ":") {
            let after = String(host[host.index(after: colon)...])
            host = String(host[..<colon])
            s = hadScheme ? host + rest : host + "/" + after + rest
        }
        s = rstrip(s, of: "/")
        if s.hasSuffix(".git") { s = rstrip(String(s.dropLast(4)), of: "/") }
        while s.contains("//") { s = s.replacingOccurrences(of: "//", with: "/") }
        return s.contains("/") && !s.hasPrefix("/") ? s : nil
    }

    /// A session's key for `repo:` matching: its checkout's normalized origin
    /// plus its path inside the checkout (`git rev-parse --show-prefix`).
    static func repoKey(remote: String?, subpath: String = "") -> String? {
        guard let remote, let base = normalizeRemote(remote) else { return nil }
        let sub = subpath.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmed = rstrip(String(sub.drop(while: { $0 == "/" })), of: "/").lowercased()
        return trimmed.isEmpty ? base : base + "/" + trimmed
    }

    /// Python `str.rstrip(chars)`: drop the trailing run of any char in `set`.
    fileprivate static func rstrip(_ s: String, of set: String) -> String {
        let drop = Set(set)
        var end = s.endIndex
        while end > s.startIndex {
            let prev = s.index(before: end)
            if drop.contains(s[prev]) { end = prev } else { break }
        }
        return String(s[s.startIndex..<end])
    }
}

/// A working directory's `repo:` key, derived from git
/// (`git remote get-url origin` and `git rev-parse --show-prefix`) and cached
/// per directory for the life of the process, misses included. Blocking: call
/// it off the main thread (the resolver's only caller,
/// `VaultProjectService.primeResolution`, runs in a detached task).
final class RepoLocator: @unchecked Sendable {
    static let shared = RepoLocator()

    private let lock = NSLock()
    private var cache: [String: String?] = [:]
    private let git: (_ cwd: String, _ args: [String]) -> String?

    init(git: @escaping (_ cwd: String, _ args: [String]) -> String? = RepoLocator.runGit) {
        self.git = git
    }

    func key(forCwd cwd: String) -> String? {
        lock.lock()
        if let hit = cache[cwd] { lock.unlock(); return hit }
        lock.unlock()
        let key = derive(cwd)
        lock.lock()
        cache[cwd] = .some(key)
        lock.unlock()
        return key
    }

    private func derive(_ cwd: String) -> String? {
        var isDir: ObjCBool = false
        guard cwd.hasPrefix("/"), FileManager.default.fileExists(atPath: cwd, isDirectory: &isDir),
              isDir.boolValue,
              let remote = git(cwd, ["remote", "get-url", "origin"]), !remote.isEmpty else { return nil }
        return ProjectResolver.repoKey(remote: remote, subpath: git(cwd, ["rev-parse", "--show-prefix"]) ?? "")
    }

    /// `git -C cwd args…`, trimmed stdout, or nil on failure.
    static func runGit(_ cwd: String, _ args: [String]) -> String? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        p.arguments = ["-C", cwd] + args
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        do { try p.run() } catch { return nil }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else { return nil }
        return String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

// MARK: - Live session counts

/// One project's live INTERACTIVE session counts, by state. See
/// `VaultTabView.folderLiveSessions` for how each field is derived.
/// What a session line and its project header show (Ben, 2026-11-03): one
/// dot, green when the session is running, red for anything else, since a
/// session not running is waiting on Ben. A session not running with no
/// WezTerm tab here is grey (`noTab`; Ben, 2026-11-08: "grey status dot for
/// alive, but not in wezterm"): closing a tab leaves its session running, so
/// grey is a session put away, sorted last and not lighting the header. It
/// replaced the leftover rule, which faded a red session after an hour with
/// no terminal. Nothing is stopped automatically.
enum SessionLight: Equatable {
    /// `holding`: orange, a session whose one shell command has run past
    /// `holdingAfter` with nothing else moving, a dev server or watcher it
    /// started in the foreground (Ben, 2026-11-04: "perm process then is our
    /// new category -- orange"), or one whose turn has ended with work still
    /// out (`workOut`: a background agent or shell task not yet reported
    /// back, or a process tree it left running; Ben, 2026-11-06, "we know
    /// when there's a process out"). Neither working nor waiting on Ben.
    case running, holding, attention, noTab

    /// The name the WezTerm lights file carries (`WezTerm.lightsJSON`).
    var name: String {
        switch self {
        case .running: return "running"
        case .holding: return "holding"
        case .attention: return "attention"
        case .noTab: return "no-tab"
        }
    }
    static let holdingAfter: TimeInterval = 300

    /// Running and holding keep their colors with or without a tab, since
    /// they say the session is busy. `lastMoved` is when the session last
    /// wrote its state or transcript;
    /// `inShell` is the CLI's "shell" status, whose state time is when the
    /// command started; `workOut` is `HostProcsSnapshot.hasWorkOut`;
    /// `AgentSession.light` passes all three.
    static func of(running: Bool, inShell: Bool = false, workOut: Bool = false,
                   hasWindow: Bool, lastMoved: Date, now: Date) -> SessionLight {
        if running, inShell, now.timeIntervalSince(lastMoved) > holdingAfter { return .holding }
        if running { return .running }
        if workOut { return .holding }
        return hasWindow ? .attention : .noTab
    }

    /// `items` in their order with the sessions with no tab moved last.
    static func tabbedFirst<T>(_ items: [T], light: (T) -> SessionLight) -> [T] {
        items.filter { light($0) != .noTab } + items.filter { light($0) == .noTab }
    }
}

/// A project's live sessions by `SessionLight`. A header is red when
/// `attention` is above zero, else green when `running` is.
struct LiveSessionCounts: Equatable {
    var running = 0
    var holding = 0
    var attention = 0
    var noTab = 0
    var isEmpty: Bool { running == 0 && holding == 0 && attention == 0 && noTab == 0 }
    /// The header's dot: red, green, orange, or none when only sessions with no tab remain.
    var light: SessionLight? {
        attention > 0 ? .attention : running > 0 ? .running : holding > 0 ? .holding : nil
    }

    mutating func add(_ light: SessionLight) {
        switch light {
        case .running: running += 1
        case .holding: holding += 1
        case .attention: attention += 1
        case .noTab: noTab += 1
        }
    }

    static func + (a: LiveSessionCounts, b: LiveSessionCounts) -> LiveSessionCounts {
        LiveSessionCounts(running: a.running + b.running,
                          holding: a.holding + b.holding,
                          attention: a.attention + b.attention,
                          noTab: a.noTab + b.noTab)
    }
}

/// One live session as a project row (or General) lists it. Equatable and
/// free of ages, so a row redraws only when what it shows changes. Built
/// from an `AgentSession` by the initializer in `VaultTabView.swift`.
struct LiveSessionLine: Identifiable, Equatable {
    let id: String
    let sessionId: String?
    let name: String
    let machine: String
    let isIMac: Bool
    let light: SessionLight
    let hasWindow: Bool
    /// The session's directory, which names its pane's color
    /// (`PaneColor.folder(of:)`); nil when it has none.
    var cwd: String? = nil
    /// Its tab's number in the tab bar, from 1; nil with no tab here.
    var tabNumber: Int? = nil

    /// `lines` with those in a tab first, in the tab bar's order, then the
    /// rest in the order given.
    static func byTab(_ lines: [LiveSessionLine]) -> [LiveSessionLine] {
        ProjectTree.tabOrdered(lines, tab: \.tabNumber)
    }
}

// MARK: - The menu bar's Open Sessions

/// One session in the menu-bar menu's Open Sessions section: a line of the
/// panel's Projects tab under the name of the row it sits beneath.
struct SessionMenuEntry: Equatable {
    /// The `AgentSession.id` a click opens.
    let id: String
    /// The project folder the panel files it under; nil for General.
    let folder: String?
    /// "General" or the project's name.
    let project: String
    /// The panel line's two texts: the session's name, then its machine.
    let name: String
    let machine: String
    /// No WezTerm tab here (`SessionLight.noTab`), shown faded.
    let noTab: Bool
}

/// The menu's Open Sessions are the panel's session lines, from the same
/// model (Ben, 2026-11-07): it listed open Ghostty windows by title before,
/// so it showed ended sessions' windows, plain shells and duplicates, and
/// missed every iMac or phone session with no window here.
enum SessionMenu {
    static let generalTitle = "General"

    /// General first, as at the top of the panel, then each project A to Z,
    /// each one's lines in the panel's order (those with no tab last).
    static func entries(general: [LiveSessionLine],
                        byFolder: [String: [LiveSessionLine]]) -> [SessionMenuEntry] {
        func entry(_ l: LiveSessionLine, folder: String?) -> SessionMenuEntry {
            SessionMenuEntry(id: l.id, folder: folder, project: folder ?? generalTitle,
                             name: l.name, machine: l.machine, noTab: l.light == .noTab)
        }
        let folders = byFolder.keys.sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
        return general.map { entry($0, folder: nil) }
            + folders.flatMap { f in (byFolder[f] ?? []).map { entry($0, folder: f) } }
    }
}

// MARK: - Tree

/// The Projects tab's parent → children tree, one level deep, read off the
/// children's `parent:` frontmatter (the parent declares nothing). Design:
/// Projects/obsidian/Loupe/plans/2026-10-07 - Nested Subprojects.md.
enum ProjectTree {

    /// A top-level row and the children shown beneath it (empty for an
    /// ordinary project). `children` keep the order they were given in.
    struct Node: Identifiable, Hashable {
        let project: VaultProject
        let children: [VaultProject]
        var id: URL { project.id }

        /// The parent's own folder name followed by its children's — every
        /// folder a parent row's badge sums over.
        var folderNames: [String] { [project.name] + children.map(\.name) }

        /// Own plus children's live sessions, summed: the parent row's badge.
        /// A child row reads `live[child.name]` directly.
        func liveCounts(in live: [String: LiveSessionCounts]) -> LiveSessionCounts {
            folderNames.reduce(LiveSessionCounts()) { $0 + (live[$1] ?? LiveSessionCounts()) }
        }

        /// Most recent activity among the parent and its children: what the
        /// parent row sorts and buckets by, so a busy child carries the whole
        /// family up with it.
        func recency(_ activity: (VaultProject) -> Date) -> Date {
            children.reduce(activity(project)) { max($0, activity($1)) }
        }

        /// The lowest tab number among the family's sessions, by folder
        /// name; nil when none of them is in a tab here.
        func firstTab(_ tabs: (String) -> Int?) -> Int? {
            folderNames.compactMap(tabs).min()
        }

        /// The parent or any child has an overdue task.
        func hasOverdue(now: Date) -> Bool {
            project.isOverdue(now: now) || children.contains { $0.isOverdue(now: now) }
        }

        /// Children ordered among themselves by their OWN recency, newest first.
        func childrenByRecency(_ activity: (VaultProject) -> Date) -> [VaultProject] {
            children.sorted { activity($0) > activity($1) }
        }
    }

    /// Build the tree. THE only place that interprets `parent:`.
    ///
    /// A project is a child when its `parent:` is the exact folder name of
    /// another scanned project that declares no `parent:` of its own. Any
    /// other value (a name no project has, itself, or a project that names a
    /// parent, valid or not) is invalid and the project is an ordinary
    /// top-level row, so a typo can never make a project disappear. One level
    /// only; a cycle leaves both projects top-level. Roots and children keep
    /// the input order.
    static func build(_ projects: [VaultProject]) -> [Node] {
        let byName = Dictionary(projects.map { ($0.name, $0) }, uniquingKeysWith: { a, _ in a })
        func validParent(of p: VaultProject) -> String? {
            guard let name = p.parent,
                  let target = byName[name], target.parent == nil else { return nil }
            return name
        }
        var childrenOf: [String: [VaultProject]] = [:]
        var roots: [VaultProject] = []
        for p in projects {
            if let parent = validParent(of: p) {
                childrenOf[parent, default: []].append(p)
            } else {
                roots.append(p)
            }
        }
        return roots.map { Node(project: $0, children: childrenOf[$0.name] ?? []) }
    }

    /// The last of `items` (already in tab order) whose tab number comes
    /// before `tab`: the row a tabbed row outside the list stands after. Nil
    /// when `tab` is nil or nothing comes before it.
    static func lastBefore<T>(_ tab: Int?, in items: [T], tab of: (T) -> Int?) -> T? {
        guard let tab else { return nil }
        return items.last { item in of(item).map { $0 < tab } ?? false }
    }

    /// `items` with those in a tab first, in the tab bar's order, then the
    /// rest in the order given: the one rule that puts sessions, children
    /// and families in the order of their tab numbers (Ben, 2026-12-26:
    /// "sessions listed similarly in numerical order").
    static func tabOrdered<T>(_ items: [T], tab: (T) -> Int?) -> [T] {
        let tabbed = items.enumerated().compactMap { i, item in tab(item).map { (number: $0, offset: i, item: item) } }
            .sorted { ($0.number, $0.offset) < ($1.number, $1.offset) }
            .map { $0.item }
        return tabbed + items.filter { tab($0) == nil }
    }

    /// Whether a family's sessions and children are listed: Ben's own
    /// choice when he has made one (`opened`, `folded`), else listed while
    /// the family has a live session and folded away when it has none.
    static func isOpen(_ family: String, opened: Set<String>, folded: Set<String>,
                       hasSessions: Bool) -> Bool {
        if opened.contains(family) { return true }
        if folded.contains(family) { return false }
        return hasSessions
    }

    /// Order top-level rows within one recency section: families with a
    /// session in a tab first, by their lowest tab number (`firstTab`), so
    /// the numbers read down the panel as they read across the tab bar.
    /// Among the rest, a family with a session waiting on the user (the
    /// parent's own or any child's) floats first, then a family with an
    /// overdue task, each compared as a boolean so two such families keep
    /// their recency order relative to each other; then most recent family
    /// activity first.
    static func ordered(_ nodes: [Node], live: [String: LiveSessionCounts],
                        activity: (VaultProject) -> Date, now: Date = Date(),
                        firstTab: (Node) -> Int? = { _ in nil }) -> [Node] {
        tabOrdered(byNeed(nodes, live: live, activity: activity, now: now), tab: firstTab)
    }

    private static func byNeed(_ nodes: [Node], live: [String: LiveSessionCounts],
                               activity: (VaultProject) -> Date, now: Date) -> [Node] {
        nodes.sorted { a, b in
            let wa = a.liveCounts(in: live).attention > 0
            let wb = b.liveCounts(in: live).attention > 0
            if wa != wb { return wa }
            let oa = a.hasOverdue(now: now)
            let ob = b.hasOverdue(now: now)
            if oa != ob { return oa }
            return a.recency(activity) > b.recency(activity)
        }
    }

    /// Search over a built tree (name or status text; an empty query returns
    /// everything). A parent that matches keeps all its children, since
    /// children are always shown. A parent that does not match is kept as
    /// context for the children that do, with only those children beneath it.
    static func filter(_ nodes: [Node], query: String) -> [Node] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return nodes }
        func matches(_ p: VaultProject) -> Bool {
            p.name.lowercased().contains(q) || p.status.lowercased().contains(q)
        }
        return nodes.compactMap { node in
            if matches(node.project) { return node }
            let hits = node.children.filter(matches)
            return hits.isEmpty ? nil : Node(project: node.project, children: hits)
        }
    }

    /// Projects the new-project sheet may offer as a parent: those declaring
    /// no `parent:` themselves (a child cannot also be a parent), by name.
    static func parentCandidates(_ projects: [VaultProject]) -> [String] {
        projects.filter { $0.parent == nil }.map(\.name)
            .sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
    }
}

// MARK: - Date helpers

private extension ISO8601DateFormatter {
    static let dateOnly: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withFullDate]
        return f
    }()
}

private extension DateFormatter {
    static let iso8601Date: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "yyyy-MM-dd"
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(secondsFromGMT: 0)
        return f
    }()
}

// MARK: - Pane colors

/// The color a session's terminal pane gets, and the pastel its Claude
/// panels are filled with, so the Projects list draws each session's line
/// as a panel in the colors of its tab (Ben, 2026-12-02).
///
/// `color(folder:)` is a port of `project_color` in bbdaniels/personal,
/// `deploy/mac/wezterm/sessions.py`, which paints a session's pane from the
/// last component of its directory (`folder_of`); that Python is the one
/// rule, and the tests pin this copy to its output. `pastel` is Loupe's own
/// rule for a Claude panel's fill (`wezterm-gui/src/panels/colors.rs`,
/// `pastel`), in the same `Float` arithmetic.
enum PaneColor {
    struct RGB: Equatable {
        let r: UInt8, g: UInt8, b: UInt8
        var hex: String { String(format: "#%02x%02x%02x", r, g, b) }
    }

    /// The key `sessions.py` colors a pane by: the last component of the
    /// session's directory. A project's row uses its launch directory
    /// (`primaryCwd`), where its sessions start.
    static func folder(of path: String) -> String {
        let trimmed = path.hasSuffix("/") ? String(path.dropLast()) : path
        let last = trimmed.split(separator: "/", omittingEmptySubsequences: false).last.map(String.init) ?? ""
        return last.isEmpty ? "Projects" : last
    }

    /// `project_color(name)`: hue from the first four bytes of the name's
    /// SHA-256 times the golden ratio, saturation 0.55 to 0.90 and value
    /// 0.40 to 0.52 from the next two, each channel truncated as Python's
    /// `int()` does.
    static func color(folder name: String) -> RGB {
        let b = Array(SHA256.hash(data: Data(name.utf8)))
        let seed = UInt32(b[0]) << 24 | UInt32(b[1]) << 16 | UInt32(b[2]) << 8 | UInt32(b[3])
        let hue = (Double(seed) * 0.618033988749895).truncatingRemainder(dividingBy: 1.0)
        let sat = 0.55 + Double(b[4]) / 255 * 0.35
        let light = 0.20 + Double(b[5]) / 255 * 0.06
        let (r, g, bl) = hsvToRGB(hue, sat, light * 2)
        return RGB(r: UInt8(r * 255), g: UInt8(g * 255), b: UInt8(bl * 255))
    }

    /// The color of a session's own pane, which its Projects line is
    /// drawn in: its project's, as the lights file tells `sessions.py`
    /// (`VaultProjectService.tabColor`), or its own directory's when it is
    /// filed under no project or one with no launch directory (nil when
    /// neither is known).
    static func session(cwd: String?, project: RGB?) -> RGB? {
        if let project { return project }
        if let cwd, !cwd.isEmpty { return color(folder: folder(of: cwd)) }
        return nil
    }

    /// Python's `colorsys.hsv_to_rgb`.
    private static func hsvToRGB(_ h: Double, _ s: Double, _ v: Double) -> (Double, Double, Double) {
        if s == 0 { return (v, v, v) }
        let i = Int(h * 6.0)
        let f = h * 6.0 - Double(i)
        let p = v * (1 - s), q = v * (1 - s * f), t = v * (1 - s * (1 - f))
        switch i % 6 {
        case 0: return (v, t, p)
        case 1: return (q, v, p)
        case 2: return (p, v, t)
        case 3: return (p, q, v)
        case 4: return (t, p, v)
        default: return (v, p, q)
        }
    }

    /// Loupe's Claude panel fill on a pane of this color: its hue at
    /// saturation 0.55 and lightness 0.92, or white for a grey, which has
    /// no hue to give.
    static func pastel(_ c: RGB) -> RGB {
        let (h, s, _) = toHSL(c)
        if s < greySaturation / 2 { return RGB(r: 255, g: 255, b: 255) }
        return fromHSL(h, pastelSaturation, pastelLightness)
    }

    private static let greySaturation: Float = 0.15
    private static let pastelSaturation: Float = 0.55
    private static let pastelLightness: Float = 0.92

    private static func toHSL(_ c: RGB) -> (Float, Float, Float) {
        let r = Float(c.r) / 255, g = Float(c.g) / 255, b = Float(c.b) / 255
        let mx = max(r, g, b), mn = min(r, g, b)
        let l = (mx + mn) / 2, d = mx - mn
        if d == 0 { return (0, 0, l) }
        let s = d / (1 - abs(2 * l - 1))
        let h: Float
        if mx == r { h = euclidMod((g - b) / d, 6) }
        else if mx == g { h = (b - r) / d + 2 }
        else { h = (r - g) / d + 4 }
        return (h * 60, s, l)
    }

    private static func fromHSL(_ h: Float, _ s: Float, _ l: Float) -> RGB {
        let c = (1 - abs(2 * l - 1)) * s
        let x = c * (1 - abs(euclidMod(h / 60, 2) - 1))
        let m = l - c / 2
        let (r, g, b): (Float, Float, Float)
        switch Int((h / 60).rounded(.down)) {
        case 0: (r, g, b) = (c, x, 0)
        case 1: (r, g, b) = (x, c, 0)
        case 2: (r, g, b) = (0, c, x)
        case 3: (r, g, b) = (0, x, c)
        case 4: (r, g, b) = (x, 0, c)
        default: (r, g, b) = (c, 0, x)
        }
        func byte(_ v: Float) -> UInt8 { UInt8(min(max(((v + m) * 255).rounded(), 0), 255)) }
        return RGB(r: byte(r), g: byte(g), b: byte(b))
    }

    private static func euclidMod(_ a: Float, _ n: Float) -> Float {
        let r = a.truncatingRemainder(dividingBy: n)
        return r < 0 ? r + n : r
    }
}
