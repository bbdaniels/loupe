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
        box.settle(hold: 1, .approval("Bash: git push"))
        XCTAssertEqual(box.phase, .approval(question: "keep this page", request: "Bash: git push"))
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
            .approval("Bash: git push"))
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
        XCTAssertEqual(AskBox.tab(inList: list, windowTitle: nil)?.address, "https://example.org/loupe")
        XCTAssertNil(AskBox.tab(inList: Data("x".utf8), windowTitle: nil))
    }
}
