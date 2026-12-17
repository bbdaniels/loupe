import XCTest

final class AskBoxTests: XCTestCase {
    func info(_ state: String, _ text: String = "", pid: String = "4242") -> [AnyHashable: Any] {
        ["state": state, "text": text, "pid": pid]
    }

    func json(_ object: Any) -> Data {
        try! JSONSerialization.data(withJSONObject: object)
    }

    func testAHoldFillsTheBoxAndTheReleaseSendsTheWords() {
        var box = AskBox(loupePid: 4242)
        XCTAssertEqual(box.receive(info("listening")), .began)
        XCTAssertEqual(box.phase, .listening(""))
        XCTAssertNil(box.receive(info("listening", "what is")))
        XCTAssertEqual(box.phase, .listening("what is"))
        XCTAssertEqual(box.receive(info("send", " what is this page \n")), .send("what is this page", hold: 1))
        XCTAssertEqual(box.phase, .sending("what is this page"))
    }

    func testACancelOrAReleaseWithNoWordsClosesTheBox() {
        var box = AskBox(loupePid: 4242)
        _ = box.receive(info("listening", "wh"))
        XCTAssertNil(box.receive(info("cancelled")))
        XCTAssertEqual(box.phase, .hidden)
        _ = box.receive(info("listening"))
        XCTAssertNil(box.receive(info("send", "  ")))
        XCTAssertEqual(box.phase, .hidden)
    }

    func testAnotherLoupeDoesNotFillTheBox() {
        var box = AskBox(loupePid: 4242)
        XCTAssertNil(box.receive(info("listening", "hello", pid: "7")))
        XCTAssertEqual(box.phase, .hidden)
        XCTAssertNil(box.receive(["state": "listening", "text": "hello"]))
        XCTAssertEqual(box.phase, .hidden)
    }

    func testASendWithNoHoldBeforeItSendsNothing() {
        var box = AskBox(loupePid: nil)
        XCTAssertNil(box.receive(info("send", "hello")))
        XCTAssertEqual(box.phase, .hidden)
    }

    func testTheReplyShowsUnderTheQuestion() {
        var box = AskBox(loupePid: nil)
        _ = box.receive(info("listening"))
        _ = box.receive(info("send", "keep this page"))
        box.settle(hold: 1, .working)
        XCTAssertEqual(box.phase, .working("keep this page"))
        box.settle(hold: 1, .approval("Bash: git push", id: "abcde"))
        XCTAssertEqual(box.phase, .approval(question: "keep this page", request: "Bash: git push", id: "abcde"))
        box.settle(hold: 1, .reply("Filed."))
        XCTAssertEqual(box.phase, .reply(question: "keep this page", text: "Filed."))
    }

    func testAnAnswerToAnEarlierHoldOrAfterACloseIsNotShown() {
        var box = AskBox(loupePid: nil)
        _ = box.receive(info("listening"))
        _ = box.receive(info("send", "first"))
        XCTAssertEqual(box.receive(info("listening", "sec")), .began)
        box.settle(hold: 1, .reply("to the first"))
        XCTAssertEqual(box.phase, .listening("sec"))
        _ = box.receive(info("send", "second"))
        box.close()
        box.settle(hold: 2, .reply("to the second"))
        XCTAssertEqual(box.phase, .hidden)
    }

    func testACancelDoesNotCloseAReplyBeingRead() {
        var box = AskBox(loupePid: nil)
        _ = box.receive(info("listening"))
        _ = box.receive(info("send", "first"))
        box.settle(hold: 1, .reply("answer"))
        _ = box.receive(info("cancelled"))
        XCTAssertEqual(box.phase, .reply(question: "first", text: "answer"))
    }

    func testTheMessageCarriesWhatWasInFront() {
        let context = AskBox.Context(app: "Helium", title: "A page", address: "https://example.org/a")
        XCTAssertEqual(AskBox.message("keep this", context: context),
                       "keep this\n\n[Spoken through the session box. In front: Helium, \"A page\", https://example.org/a]")
        XCTAssertEqual(AskBox.message("hello", context: AskBox.Context()),
                       "hello\n\n[Spoken through the session box.]")
        XCTAssertEqual(AskBox.message("hello", context: AskBox.Context(app: "Preview")),
                       "hello\n\n[Spoken through the session box. In front: Preview]")
    }

    func testALongMessageIsCutToTheGatesLimitAndKeepsTheLine() {
        let message = AskBox.message(String(repeating: "a", count: 5000), context: AskBox.Context(app: "Helium"))
        XCTAssertEqual(message.count, AskBox.maxMessage)
        XCTAssertTrue(message.hasSuffix("[Spoken through the session box. In front: Helium]"))
    }

    func testTheGatesAnswerToAnAsk() {
        XCTAssertEqual(AskBox.asked(stdout: json(["ok": true, "ask_id": 12])), .asked(12))
        XCTAssertEqual(AskBox.asked(stdout: json(["ok": false, "error": "no session rc-ask"])), .noSession)
        XCTAssertEqual(
            AskBox.asked(stdout: json(["ok": false, "error": "the session is working; ask again when its turn ends"])),
            .busy("the session is working; ask again when its turn ends"))
        XCTAssertEqual(
            AskBox.asked(stdout: json(["ok": false, "error": "the session's channel is still starting"])),
            .busy("the session's channel is still starting"))
        XCTAssertEqual(
            AskBox.asked(stdout: json(["ok": false, "error": "rc-ask has exited; stop it and launch it again"])),
            .failed("rc-ask has exited; stop it and launch it again"))
        XCTAssertEqual(AskBox.asked(stdout: nil), .failed("the gate (~/bin/pi-gate) did not run"))
        XCTAssertEqual(AskBox.asked(stdout: Data("nonsense".utf8)), .failed("the gate did not answer as it does"))
    }

    func testTheGatesAnswerToAResult() {
        XCTAssertEqual(AskBox.result(stdout: json(["ok": true, "ask_id": 3, "state": "working"])), .working)
        XCTAssertEqual(AskBox.result(stdout: json(["ok": true, "ask_id": 3, "state": "replied", "reply": "Done."])),
                       .reply("Done."))
        XCTAssertEqual(AskBox.result(stdout: json(["ok": true, "ask_id": 3, "state": "lost"])),
                       .failed("the session restarted and lost the message"))
        XCTAssertEqual(AskBox.result(stdout: json(["ok": true, "ask_id": 3, "state": "exited"])),
                       .failed("the session has exited"))
        XCTAssertEqual(
            AskBox.result(stdout: json(["ok": true, "ask_id": 3, "state": "approval",
                                        "request": ["request_id": "abcde", "tool_name": "Bash",
                                                    "description": "git push"]])),
            .approval("Bash: git push", id: "abcde"))
        XCTAssertEqual(AskBox.result(stdout: json(["ok": false, "error": "no such ask"])), .failed("no such ask"))
    }

    func testTheGateIsCalledForTheOneSession() {
        XCTAssertEqual(AskBox.askArguments(), ["ask", "ask"])
        XCTAssertEqual(AskBox.launchArguments(), ["launch", "ask", "--dir", "obsidian", "--prompt"])
        XCTAssertEqual(AskBox.resultArguments(askId: 7), ["result", "ask", "7", "45"])
        let link = SessionLink.parse(URL(string: AskBox.link)!)
        XCTAssertEqual(link?.tmuxSession, "rc-ask")
        XCTAssertEqual(link?.sessionHost, .mac)
    }

    func testHeliumsTabIsTheOneTheWindowNames() {
        let list = json([
            ["type": "page", "title": "Loupe", "url": "https://example.org/loupe"],
            ["type": "service_worker", "title": "Worker", "url": "https://example.org/sw.js"],
            ["type": "page", "title": "Loupe notes", "url": "https://example.org/notes"],
            ["type": "page", "title": "Extension", "url": "chrome-extension://abc/page.html"],
        ])
        let named = AskBox.tab(inList: list, windowTitle: "Loupe notes - Helium")
        XCTAssertEqual(named?.address, "https://example.org/notes")
        XCTAssertNil(AskBox.tab(inList: list, windowTitle: "Something else"))
        XCTAssertNil(AskBox.tab(inList: list, windowTitle: nil))
        XCTAssertNil(AskBox.tab(inList: Data("x".utf8), windowTitle: nil))
    }

    // MARK: The Ask tab

    func testTypedWordsSayTheyWereTypedAndNameNothingInFront() {
        let context = AskBox.Context(app: "Helium", title: "A page", address: "https://example.org/")
        XCTAssertEqual(AskBox.message("hello", context: context, typed: true),
                       "hello\n\n[Typed in the Ask tab of LoupeHUD.]")
        XCTAssertEqual(context.inFront, "Helium, \"A page\", https://example.org/")
        XCTAssertNil(AskBox.Context().inFront)
    }

    func testOnlyTheMacGateSessionNamedAskIsTheBoxSession() {
        XCTAssertTrue(AskBox.isBoxSession(gateHost: .mac, gateTmux: "rc-ask"))
        XCTAssertFalse(AskBox.isBoxSession(gateHost: .iMac, gateTmux: "rc-ask"))
        XCTAssertFalse(AskBox.isBoxSession(gateHost: .mac, gateTmux: "rc-asking"))
        XCTAssertFalse(AskBox.isBoxSession(gateHost: nil, gateTmux: nil))
    }

    func testTheLogRecordsAnExchangeAndKeepsItsReply() {
        var log = AskLog()
        let at = Date(timeIntervalSince1970: 1_800_000_000)
        let id = log.add("what is this", at: at)
        log.note(id, inFront: "Preview")
        XCTAssertEqual(log.entries.last?.state, .sending)
        XCTAssertTrue(log.entries[0].isOpen)
        log.settle(id, .working)
        log.settle(id, .approval("Bash: list a folder", id: "abcde"))
        XCTAssertEqual(log.entries[0].state, .approval)
        XCTAssertEqual(log.entries[0].text, "Bash: list a folder")
        log.settle(id, .working)
        XCTAssertEqual(log.entries[0].text, "")
        log.settle(id, .reply("A picture."))
        // A later word from the gate does not replace a reply.
        log.settle(id, .failed("no reply after 15 minutes"))
        XCTAssertEqual(log.entries, [AskLog.Entry(id: id, askedAt: at, question: "what is this",
                                                  inFront: "Preview", state: .reply, text: "A picture.")])
    }

    func testTheLogNumbersEntriesOnwardAndDropsTheOldestPastItsLimit() {
        var log = AskLog()
        for n in 1...(AskLog.keep + 3) {
            XCTAssertEqual(log.add("q\(n)", at: Date()), n)
        }
        XCTAssertEqual(log.entries.count, AskLog.keep)
        XCTAssertEqual(log.entries.first?.id, 4)
        XCTAssertEqual(log.add("next", at: Date()), AskLog.keep + 4)
    }

    func testAnEntryLeftOpenByAnEarlierRunSaysItsReplyWasNotSeen() {
        var log = AskLog()
        let done = log.add("first", at: Date())
        log.settle(done, .reply("yes"))
        let open = log.add("second", at: Date())
        log.settle(open, .working)
        log.closeOpen()
        XCTAssertEqual(log.entries[0].state, .reply)
        XCTAssertEqual(log.entries[1].state, .failed)
        XCTAssertTrue(log.entries[1].text.hasPrefix("LoupeHUD restarted"))
    }

    func testTheLogReadsBackWhatItWrote() throws {
        var log = AskLog()
        let id = log.add("keep this", at: Date(timeIntervalSince1970: 1_800_000_000))
        log.note(id, inFront: "Helium, \"A page\", https://example.org/")
        log.settle(id, .reply("Kept."))
        let data = try XCTUnwrap(log.encoded())
        XCTAssertEqual(AskLog.decode(data), log)
        XCTAssertNil(AskLog.decode(Data("not a log".utf8)))
    }

    func testAPermissionCarriesItsRequestIdAndWhatWouldRun() {
        let out = json(["ok": true, "ask_id": 3, "state": "approval",
                        "request": ["request_id": "abcde", "tool_name": "Bash",
                                    "description": "push", "input_preview": " git push origin dance\n"]])
        XCTAssertEqual(AskBox.result(stdout: out),
                       .approval("Bash: push\ngit push origin dance", id: "abcde"))
        XCTAssertEqual(AskBox.requestId("abcde"), "abcde")
        for bad: Any? in ["abcle", "abcd", "abcdef", "ABCDE", "abc-e", 5, nil] {
            XCTAssertNil(AskBox.requestId(bad))
        }
        XCTAssertEqual(AskBox.approveArguments(requestId: "abcde", allow: true), ["approve", "ask", "abcde", "allow"])
        XCTAssertEqual(AskBox.approveArguments(requestId: "abcde", allow: false), ["approve", "ask", "abcde", "deny"])
    }

    func testAVerdictTheGateDidNotTakeSaysWhy() {
        XCTAssertNil(AskBox.verdictRefused(stdout: json(["ok": true, "request_id": "abcde"])))
        XCTAssertEqual(AskBox.verdictRefused(stdout: json(["ok": false, "error": "no such request"])), "no such request")
        XCTAssertNotNil(AskBox.verdictRefused(stdout: nil))
        XCTAssertNotNil(AskBox.verdictRefused(stdout: Data("x".utf8)))
    }

    func testTheLogHoldsAPermissionsIdUntilItIsDecided() {
        var log = AskLog()
        let id = log.add("push it", at: Date(timeIntervalSince1970: 0))
        log.settle(id, .approval("Bash: git push", id: "abcde"))
        XCTAssertEqual(log.entries[0].requestId, "abcde")
        XCTAssertEqual(AskLog.decode(log.encoded()!)?.entries[0].requestId, "abcde")
        log.decided("abcde")
        XCTAssertEqual(log.entries[0].state, .working)
        XCTAssertNil(log.entries[0].requestId)
        XCTAssertTrue(log.entries[0].isOpen)
        log.settle(id, .reply("pushed"))
        XCTAssertEqual(log.entries[0].state, .reply)
    }
}
