import XCTest

/// The pure half of `WezTerm`: reading `wezterm cli list`, finding the tab a
/// session is in, and the command lines it runs.
final class WezTermServiceTests: XCTestCase {
    /// Trimmed from `wezterm cli list --format json` on the Mac, 2026-11-07.
    let listed = Data("""
        [{"window_id": 0, "tab_id": 1, "pane_id": 1, "workspace": "default",
          "size": {"rows": 48, "cols": 114}, "title": "ssh", "cwd": "file:///Users/u/",
          "tab_title": "rc-raspberry-pi-93280f24", "window_title": "", "is_active": true,
          "is_zoomed": false, "tty_name": "/dev/ttys006"},
         {"window_id": 0, "tab_id": 3, "pane_id": 4, "title": "claude", "tab_title": "ClaudeHUD (Mac)",
          "is_active": false, "tty_name": "/dev/ttys002"}]
        """.utf8)

    func testTheListIsRead() throws {
        let panes = try XCTUnwrap(WezTerm.parsePanes(listed))
        XCTAssertEqual(panes, [
            .init(windowId: 0, tabId: 1, paneId: 1, tabTitle: "rc-raspberry-pi-93280f24", ttyName: "/dev/ttys006"),
            .init(windowId: 0, tabId: 3, paneId: 4, tabTitle: "ClaudeHUD (Mac)", ttyName: "/dev/ttys002"),
        ])
        XCTAssertNil(WezTerm.parsePanes(Data("not json".utf8)))
    }

    /// The HUD numbers a session's line as the tab bar numbers its tab: by
    /// place in its window, from 1, a tab of two panes counted once.
    func testTabsAreNumberedInTheBarsOrder() {
        func pane(_ window: Int, _ tab: Int, _ pane: Int) -> WezTerm.Pane {
            .init(windowId: window, tabId: tab, paneId: pane, tabTitle: "", ttyName: "")
        }
        let numbers = WezTerm.tabNumbers([pane(0, 7, 1), pane(0, 7, 9), pane(0, 3, 2), pane(1, 5, 3), pane(0, 4, 4)])
        XCTAssertEqual(numbers, [7: 1, 3: 2, 4: 3, 5: 1])
        XCTAssertEqual(WezTerm.tabNumbers([]), [:])
    }

    /// The lights file names the project a tab's session is filed under, and
    /// leaves the key out while it is not filed yet.
    func testTheLightsFileNamesEachTabsProject() throws {
        let data = WezTerm.lightsJSON([
            .init(paneId: 1, tabTitle: "rc-a", light: .running, cwd: "/Users/u/Projects", project: "Loupe", color: "#2f6c63"),
            .init(paneId: 2, tabTitle: "b", light: .running, cwd: "/Users/u"),
        ], at: Date(timeIntervalSince1970: 10))
        let tabs = try XCTUnwrap((JSONSerialization.jsonObject(with: data) as? [String: Any])?["tabs"] as? [[String: Any]])
        XCTAssertEqual(tabs[0]["project"] as? String, "Loupe")
        XCTAssertNil(tabs[1]["project"])
        XCTAssertEqual(tabs[0]["color"] as? String, "#2f6c63")
        XCTAssertNil(tabs[1]["color"])
    }

    func testTheTTYIsAsPsPrintsIt() {
        XCTAssertEqual(WezTerm.psTTY("/dev/ttys003"), "ttys003")
        XCTAssertEqual(WezTerm.psTTY("ttys003"), "ttys003")
    }

    /// An iMac session is found by its tab's title, its tmux session name; a
    /// Mac session by the terminal its `claude attach` runs on.
    func testEachSessionIsFoundInItsTab() throws {
        let panes = try XCTUnwrap(WezTerm.parsePanes(listed))
        let found = WezTerm.attaches(panes: panes,
                                     attachClients: [("06b55469", "ttys002"), ("d2b6b617", "ttys009")],
                                     iMacKey: { "imac-tmux:" + $0 })
        XCTAssertEqual(found["imac-tmux:rc-raspberry-pi-93280f24"]?.tabId, 1)
        XCTAssertEqual(found["06b55469"]?.tabId, 3)
        XCTAssertNil(found["d2b6b617"], "an attach in no WezTerm tab is not attached here")
        XCTAssertEqual(found.count, 2)
    }

    func testAFoundTabIsFocusedElseOneIsSpawned() throws {
        let panes = try XCTUnwrap(WezTerm.parsePanes(listed))
        XCTAssertEqual(WezTerm.plan(existing: panes[1], panes: panes), .focus(tabId: 3))
        XCTAssertEqual(WezTerm.plan(existing: nil, panes: panes), .spawn(windowId: 0))
        XCTAssertEqual(WezTerm.plan(existing: nil, panes: []), .spawn(windowId: nil))
    }

    func testTheCommandLines() {
        XCTAssertEqual(WezTerm.listArgs(), ["cli", "--no-auto-start", "list", "--format", "json"])
        XCTAssertEqual(WezTerm.spawnArgs(argv: ["/usr/bin/ssh", "-t", "imac", "tmux -L pi-gate attach -t =rc-x"],
                                         cwd: nil, windowId: 0),
                       ["cli", "--no-auto-start", "spawn", "--window-id", "0", "--",
                        "/usr/bin/ssh", "-t", "imac", "tmux -L pi-gate attach -t =rc-x"])
        XCTAssertEqual(WezTerm.spawnArgs(argv: ["/bin/zsh"], cwd: "/Users/u/Projects/a", windowId: nil),
                       ["cli", "--no-auto-start", "spawn", "--new-window", "--cwd", "/Users/u/Projects/a", "--", "/bin/zsh"])
        XCTAssertEqual(WezTerm.setTabTitleArgs(paneId: 4, title: "rc-x"),
                       ["cli", "--no-auto-start", "set-tab-title", "--pane-id", "4", "rc-x"])
        XCTAssertEqual(WezTerm.activateTabArgs(tabId: 3), ["cli", "--no-auto-start", "activate-tab", "--tab-id", "3"])
        // The edit's text goes on stdin as a bracketed paste: no text
        // argument, no --no-paste, nothing that would press Return.
        XCTAssertEqual(WezTerm.sendTextArgs(paneId: 7), ["cli", "--no-auto-start", "send-text", "--pane-id", "7"])
        XCTAssertEqual(WezTerm.activatePaneArgs(paneId: 7), ["cli", "--no-auto-start", "activate-pane", "--pane-id", "7"])
        XCTAssertEqual(WezTerm.shellArgv("claude attach abc"),
                       ["/bin/zsh", "-l", "-c", "source ~/.zshrc 2>/dev/null; unset CLAUDECODE; "
                        + "/usr/bin/python3 ~/.config/wezterm/sessions.py --paint \"$PWD\" 2>/dev/null; claude attach abc"])
    }

    /// The WezTerm config opens a tab for every live iMac session that has no
    /// tab titled with its tmux name, so the tab ClaudeHUD opens carries that
    /// name exactly; a Mac session's title can never be taken for one.
    func testAnIMacTabIsTitledWithItsTmuxSession() {
        let answer = IMacLauncher.Answer(started: true, session: "rc-probe", dir: nil)
        XCTAssertEqual(IMacLauncher.tabTitle(answer), "rc-probe")
        // tmux names have no spaces (pi-gate's NAME is [a-z0-9-]), a Mac title always has one
        XCTAssertTrue(WezTerm.macTabTitle(project: "rc-probe").contains(" "))
        XCTAssertEqual(WezTerm.macTabTitle(project: "ClaudeHUD"), "ClaudeHUD (Mac)")
    }

    /// A running session's tab is named for its folder, or, run from the
    /// home folder, for the session.
    func testASessionRunFromHomeIsTitledWithItsName() {
        XCTAssertEqual(WezTerm.macTabTitle(cwd: "/Users/b", name: "ppol 6818 research setup", home: "/Users/b"),
                       "ppol 6818 research setup (Mac)")
        XCTAssertEqual(WezTerm.macTabTitle(cwd: "/Users/b/", name: "x", home: "/Users/b"), "x (Mac)")
        XCTAssertEqual(WezTerm.macTabTitle(cwd: "/Users/b/Projects/loupe", name: "x", home: "/Users/b"), "loupe (Mac)")
        XCTAssertEqual(WezTerm.macTabTitle(cwd: "/Users/b", name: "", home: "/Users/b"), "Claude (Mac)")
    }

    /// Loupe's config is the one opener of an iMac session's tab: ClaudeHUD
    /// asks it by this line (the gate's tmux session, a tab, the time in
    /// milliseconds), and only a gate session's name is ever asked, since the
    /// config passes it to ssh.
    func testAnIMacTabIsAskedOfTheConfig() {
        let at = Date(timeIntervalSince1970: 1000.25)
        XCTAssertEqual(WezTerm.openRequest(session: "rc-loupe-1", at: at), "rc-loupe-1\t1000250\n")
        XCTAssertEqual(WezTerm.openRequest(session: "rc-" + String(repeating: "a", count: 40), at: at)?.isEmpty, false)
        for bad in ["rc-", "rc--x", "rc-Loupe", "rc-a b", "rc-a;rm", "duet", "Loupe (Mac)",
                    "rc-" + String(repeating: "a", count: 41)] {
            XCTAssertNil(WezTerm.openRequest(session: bad, at: at), bad)
        }
    }

    /// The WezTerm config reads each tab's dot from this file, so it names
    /// the pane, the tab and the HUD's light for the session in it.
    func testTheLightsFileCarriesEachTabsLight() throws {
        let tabs = [
            WezTerm.TabLight(paneId: 7, tabTitle: "projects (Mac)", light: .holding, cwd: "/Users/u/Projects"),
            WezTerm.TabLight(paneId: 1, tabTitle: "rc-tech-setup-1107", light: .running, cwd: "/home/u/Projects/pi"),
        ]
        let data = WezTerm.lightsJSON(tabs, at: Date(timeIntervalSince1970: 1_000))
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(obj["at"] as? Int, 1_000)
        let rows = try XCTUnwrap(obj["tabs"] as? [[String: Any]])
        XCTAssertEqual(rows.map { $0["pane"] as? Int }, [1, 7])
        XCTAssertEqual(rows.map { $0["light"] as? String }, ["running", "holding"])
        XCTAssertEqual(rows[1]["tab"] as? String, "projects (Mac)")
        XCTAssertEqual(rows[1]["cwd"] as? String, "/Users/u/Projects")
        XCTAssertEqual([SessionLight.running, .holding, .attention, .noTab].map(\.name),
                       ["running", "holding", "attention", "no-tab"])
    }

    func testAnInheritedSocketNeverReachesTheCommandLine() {
        let env = WezTerm.cliEnvironment(["HOME": "/Users/u", "PATH": "/usr/bin",
                                          "WEZTERM_UNIX_SOCKET": "/Users/u/.local/share/wezterm/gui-sock-3381",
                                          "WEZTERM_PANE": "8"])
        XCTAssertEqual(env, ["HOME": "/Users/u", "PATH": "/usr/bin"])
    }

    /// A MacBook gate session's tab runs the gate's own attach in a login
    /// shell, its target quoted (zsh reads a bare `=word` as a command's path).
    func testAMacBookGateSessionsTabRunsTheGatesAttach() {
        XCTAssertEqual(WezTerm.macGateAttachArgv(session: "rc-land-1118"),
                       ["/bin/zsh", "-l", "-c",
                        "source ~/.zshrc 2>/dev/null; unset CLAUDECODE; " + WezTerm.paintCommand
                        + "exec tmux -L pi-gate attach -t '=rc-land-1118'"])
        for bad in ["land-1118", "rc-", "rc-Land", "rc-a b", "rc-a;rm", "rc-" + String(repeating: "a", count: 41)] {
            XCTAssertNil(WezTerm.macGateAttachArgv(session: bad), bad)
        }
    }

    /// That attach is found again by its command line, as ps prints it, and
    /// its tab by its terminal; an ssh to the iMac carrying the same words is
    /// not an attach on this Mac.
    func testAMacBookGateAttachIsFoundInItsTab() throws {
        XCTAssertEqual(IMacLauncher.localGateAttach(command: "tmux -L pi-gate attach -t =rc-land-1118"), "rc-land-1118")
        XCTAssertEqual(IMacLauncher.localGateAttach(command: "/opt/homebrew/bin/tmux -L pi-gate attach-session -t rc-land-1118:0"),
                       "rc-land-1118")
        for other in ["/usr/bin/ssh -t imac tmux -L pi-gate attach -t =rc-land-1118",
                      "/bin/sh -c n=0 while :; do /usr/bin/ssh -t imac 'tmux -L pi-gate attach -t =rc-x' done",
                      "tmux attach -t =rc-land-1118", "tmux -L other attach -t =rc-land-1118",
                      "tmux -L pi-gate attach -t =pi-gate-keep", "tmux -L pi-gate new-session -d -s rc-x -t rc-y",
                      "tmux -L pi-gate attach", "claude attach 06b55469", ""] {
            XCTAssertNil(IMacLauncher.localGateAttach(command: other), other)
        }
        let panes = try XCTUnwrap(WezTerm.parsePanes(listed))
        let found = WezTerm.attaches(panes: panes, attachClients: [("mac-tmux:rc-land-1118", "ttys002")],
                                     iMacKey: { "imac-tmux:" + $0 })
        XCTAssertEqual(found["mac-tmux:rc-land-1118"]?.tabId, 3)
    }

    /// A MacBook gate session and a daemon job LoupeHUD started for a tab
    /// come back with Loupe; a headless dispatch, an iMac session, a phone
    /// session and anything not alive do not.
    func testOnlySessionsLoupeHUDOpensOnTheMacAreReopened() {
        let tabbed = ["--remote-control", "loupe", "--permission-mode", "bypassPermissions"]
        XCTAssertTrue(WezTerm.reopensOnMac(isAlive: true, gateHost: .mac, gateTmux: "rc-land",
                                           isRemoteControl: false, daemonFlags: nil))
        XCTAssertTrue(WezTerm.reopensOnMac(isAlive: true, gateHost: nil, gateTmux: nil,
                                           isRemoteControl: false, daemonFlags: tabbed))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: nil, gateTmux: nil,
                                            isRemoteControl: false, daemonFlags: ["--model", "haiku"]))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: nil, gateTmux: nil,
                                            isRemoteControl: false, daemonFlags: nil))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: false, gateHost: nil, gateTmux: nil,
                                            isRemoteControl: false, daemonFlags: tabbed))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: .mac, gateTmux: nil,
                                            isRemoteControl: false, daemonFlags: nil))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: .iMac, gateTmux: "rc-land",
                                            isRemoteControl: false, daemonFlags: nil))
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: nil, gateTmux: nil,
                                            isRemoteControl: true, daemonFlags: nil))
    }

    /// The session box's session is answered in the box: no tab when Loupe
    /// starts, and a tab titled for the box when it is opened from there.
    func testTheSessionBoxSessionHasNoTabOfItsOwnAndIsTitledAsk() {
        XCTAssertFalse(WezTerm.reopensOnMac(isAlive: true, gateHost: .mac, gateTmux: "rc-ask",
                                            isRemoteControl: false, daemonFlags: nil))
        XCTAssertEqual(WezTerm.macGateTabTitle(tmux: "rc-ask", cwd: "/Users/b/Projects/obsidian", name: "ask"), "Ask")
        XCTAssertEqual(WezTerm.macGateTabTitle(tmux: "rc-land", cwd: "/Users/b/Projects/loupe", name: "land"), "loupe (Mac)")
    }

    /// Each session opens once a run: one without a tab that predates the
    /// run opens; one in a tab is recorded, so closing it does not reopen
    /// it; one started during the run is left to its own tab.
    func testEachMacSessionOpensOncePerRun() {
        let start = Date(timeIntervalSince1970: 1_000_000)
        let before = start.addingTimeInterval(-3600)
        let after = start.addingTimeInterval(60)
        let first = WezTerm.reopen([
            .init(key: "8ac0f7fd", startedAt: before, hasTab: false),
            .init(key: "mac-tmux:rc-land", startedAt: before, hasTab: false),
            .init(key: "mac-tmux:rc-open", startedAt: before, hasTab: true),
            .init(key: "1234abcd", startedAt: after, hasTab: false),
            .init(key: "unknown", startedAt: nil, hasTab: false),
        ], runStart: start, opened: [])
        XCTAssertEqual(first.open, ["8ac0f7fd", "mac-tmux:rc-land"])
        XCTAssertEqual(first.opened, ["8ac0f7fd", "mac-tmux:rc-land", "mac-tmux:rc-open"])

        // Ben closed every tab: none comes back in this run.
        let second = WezTerm.reopen([
            .init(key: "8ac0f7fd", startedAt: before, hasTab: false),
            .init(key: "mac-tmux:rc-land", startedAt: before, hasTab: false),
            .init(key: "mac-tmux:rc-open", startedAt: before, hasTab: false),
        ], runStart: start, opened: first.opened)
        XCTAssertEqual(second.open, [])
        XCTAssertEqual(second.opened, first.opened)

        // A session started during the run is recorded once seen in its tab.
        let third = WezTerm.reopen([.init(key: "1234abcd", startedAt: after, hasTab: true)],
                                   runStart: start, opened: second.opened)
        XCTAssertEqual(third.open, [])
        XCTAssertTrue(third.opened.contains("1234abcd"))
    }

    /// The record survives LoupeHUD restarting within a run and is dropped
    /// by a new run.
    func testTheReopenRecordIsKeptPerRun() {
        let run = WezTerm.runId(pid: 4242, launched: Date(timeIntervalSince1970: 1_796_000_000))
        XCTAssertEqual(run, "4242@1796000000")
        let data = WezTerm.reopenedData(run: run, opened: ["b", "a"])
        XCTAssertEqual(WezTerm.reopened(from: data, run: run), ["a", "b"])
        XCTAssertEqual(WezTerm.reopened(from: data, run: "4243@1796000100"), [])
        XCTAssertEqual(WezTerm.reopened(from: nil, run: run), [])
        XCTAssertEqual(WezTerm.reopened(from: Data("not json".utf8), run: run), [])
    }
}
