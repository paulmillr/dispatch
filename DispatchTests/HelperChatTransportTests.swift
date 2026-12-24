import DispatchCore
import XCTest
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

@MainActor
final class HelperChatTransportTests: XCTestCase {
    private func questionnaire(multiple: Bool = true) -> ClaudeQuestions {
        .init([.init(text: "Which choices?", header: "Choices",
                     options: [.init(label: "One, two", description: "", preview: nil),
                               .init(label: "Three", description: "", preview: nil)], multiple: multiple, key: "stable-question-id")])
    }

    private func formInteraction(multiple: Bool = true) -> HelperChat.Interaction {
        .init(id: "form-request", key: nil, approval: false, blocking: true,
              questions: [.init(id: "stable-question-id", header: "Choices", text: "Which choices?", secret: false,
                                options: [.init(id: "first", label: "One, two", detail: nil),
                                          .init(id: "second", label: "Three", detail: nil)],
                                multiple: multiple, custom: true, blocks: nil)], turn: nil, record: nil)
    }

    func testNativeDraftSnapshotPreservesMultipleOptionsWhoseLabelsContainCommas() throws {
        let interaction = formInteraction()
        var delivered: [String: HelperChat.Answer]?
        let approval = PendingApproval(key: "form-request", operation: "Question", questions: questionnaire()) { pending in
            delivered = interaction.answerInput(response: .ordered(pending.structuredAnswers ?? []))
        }
        let draft = try XCTUnwrap(approval.questionDraft)
        draft.select("One, two")
        draft.select("Three")
        approval.answerDraft()
        XCTAssertEqual(approval.answers, ["stable-question-id": "One, two, Three"])
        XCTAssertEqual(approval.structuredAnswers, [.options([0, 1])])
        XCTAssertEqual(delivered, ["stable-question-id": .options([0, 1])])
    }

    func testNativeCustomAnswerMatchingAnOptionRemainsTextAndFreezesBeforeEdits() throws {
        let approval = PendingApproval(key: "form-request", operation: "Question", questions: questionnaire(multiple: false)) { _ in }
        let draft = try XCTUnwrap(approval.questionDraft)
        draft.type("Three")
        approval.answerDraft()
        draft.select("One, two")
        draft.type("Later edit")
        approval.answerDraft()
        XCTAssertEqual(approval.answers, ["stable-question-id": "Three"])
        XCTAssertEqual(approval.structuredAnswers, [.text("Three")])
        let input = formInteraction(multiple: false).answerInput(response: .ordered(approval.structuredAnswers ?? []))
        XCTAssertEqual(input, ["stable-question-id": .text("Three")])
    }

    func testExplicitStringAnswersUseThePayloadAndDoNotInferTheMutableDraft() throws {
        let approval = PendingApproval(key: "form-request", operation: "Question", questions: questionnaire(multiple: false)) { _ in }
        let draft = try XCTUnwrap(approval.questionDraft)
        draft.type("One, two")
        approval.answer(["stable-question-id": "Three"])
        XCTAssertNil(approval.structuredAnswers)
        XCTAssertEqual(approval.answers, ["stable-question-id": "Three"])
        let input = formInteraction(multiple: false).answerInput(response: .labels(approval.answers ?? [:]))
        XCTAssertEqual(input, ["stable-question-id": .options([1])])
    }

    func testQuestionAnswersHaveAStableWireOrderAndKeepTheirReplies() {
        var answers: [String: HelperChat.Answer] = [:]
        for number in (0..<32).reversed() { answers[String(format: "question-%02d", number)] = .text("reply-\(number)") }
        answers["options"] = .options([1, 0])
        answers["skip"] = .skip
        let wire = ChatLink.answerInput(answers)
        XCTAssertEqual(wire.map(\.question), answers.keys.sorted())
        for answer in wire {
            switch answers[answer.question] {
            case .text(let text): XCTAssertEqual(answer.reply, .text(.init(text: text)))
            case .options: XCTAssertEqual(answer.reply, .options(.init(indices: [1, 0])))
            case .skip: XCTAssertEqual(answer.reply, .skip)
            case nil: XCTFail("An answer was not in the submitted form")
            }
        }
    }

    func testOrderedRepliesValidateCountAndOptionBoundsBeforeMappingIDs() {
        let interaction = formInteraction(multiple: false)
        XCTAssertNil(interaction.answerInput(response: .ordered([])))
        XCTAssertNil(interaction.answerInput(response: .ordered([.options([2])])))
        XCTAssertNil(interaction.answerInput(response: .ordered([.options([])])))
        XCTAssertNil(interaction.answerInput(response: .ordered([.options([0, 1])])))
    }

    func testApprovalToolPreservesMatchedRecordSource() throws {
        let tool = HelperChat.Tool(
            kind: "shell", title: "Run tests", symbol: "terminal", summary: "swift test",
            input: "swift test --filter Chat", language: "shell", directory: "/repo",
            failed: false, read: nil, search: nil, shell: .init(command: "swift test", kind: "test", swift_tests: true),
            children: [], orchestration: false, patch: false, confirmed_result: nil, additions: 0, deletions: 0)
        let record = HelperChat.Record(
            id: "tool-1", turn: "turn-1", kind: "tool", text: "{\"command\":\"swift test\"}", title: "Bash",
            output: "", blocks: [], completed: false, exit_code: nil, patch: nil, time_ms: nil,
            documents: [], tool: tool, inline_reasoning: false)
        guard case .item(let item)? = record.display?.action else { return XCTFail("Expected tool item") }
        let turn = ChatTurn(id: "turn-1", items: [item])
        let interaction = HelperChat.Interaction(
            id: "approval-1", key: nil, approval: true, blocking: true,
            questions: [.init(id: "q1", header: "Bash", text: "Bash\nswift test", secret: false,
                              options: [.init(id: "allow", label: "Allow", detail: nil),
                                        .init(id: "deny", label: "Deny", detail: nil)],
                              multiple: false, custom: false, blocks: nil)],
            turn: "turn-1", record: "tool-1")
        let card = try XCTUnwrap(interaction.tool(in: [turn]))
        XCTAssertEqual(card.id, "approval-1")
        XCTAssertEqual(card.source, record)
        XCTAssertEqual(card.directory, "/repo")
        let presentation = ToolPresentation(card)
        XCTAssertEqual(presentation.title, "Run tests")
        XCTAssertEqual(presentation.input, "swift test --filter Chat")
        XCTAssertEqual(presentation.directory, "/repo")
    }

}

extension HelperChatTransportTests {
    private var route: HelperChat.Route { .init(terminal: 7, session: "conversation") }

    private func state(model: String? = "reported", effort: String? = "low") -> HelperChat.State {
        .init(busy: false, activity: nil, model: model, model_label: nil, effort: effort,
              usage: nil, goal: nil, draft: nil, attention: nil, title: nil, compacting: false, service_tier: nil)
    }

    func testModelMenusKeepIDsCurrentDefaultsAndPlatformCaptions() async throws {
        let menu = HelperChat.Menu(choices: [.init(id: "model-id", label: "Model label", detail: "Description")],
                                   current: "model-id", default: "model-id")
        var methods: [String] = []
        for model in [nil, "model-id"] {
            let loaded = try await HelperChat.ModelTransport.menu(route: route, model: model) { method, input in
                methods.append(method)
                XCTAssertEqual(input.terminal, self.route.terminal)
                XCTAssertEqual(input.session, self.route.session)
                XCTAssertEqual(input.model, model)
                return menu
            }
            let desktop = HelperChat.ModelTransport.choices(loaded, detail: .description)
            let mobile = HelperChat.ModelTransport.choices(loaded, detail: .label)
            XCTAssertEqual(desktop.first?.detail, "Description")
            XCTAssertEqual(mobile.first?.detail, "Model label")
            XCTAssertEqual(desktop.first?.name, "model-id")
            XCTAssertEqual(mobile.first?.name, "model-id")
            XCTAssertEqual(desktop.first?.current, true)
            XCTAssertEqual(mobile.first?.isDefault, true)
        }
        XCTAssertEqual(methods, ["chat.models", "chat.settings"])
    }

    func testDeclinedModelChangeReturnsOnlyReportedChoice() async throws {
        let reported = try await HelperChat.ModelTransport.select(route: route, model: "requested", effort: "high", set: { input in
            XCTAssertEqual(input.model, "requested")
            XCTAssertEqual(input.effort, "high")
            return .init(written: true, may_have_sent: true, reason: nil)
        }, read: { input in
            XCTAssertEqual(input.terminal, self.route.terminal)
            XCTAssertEqual(input.session, self.route.session)
            XCTAssertNil(input.model)
            return .init(state: self.state())
        })
        XCTAssertEqual(reported.model, "reported")
        XCTAssertEqual(reported.effort, "low")
    }

    func testUnconfirmedDeliveryDoesNotReadBackOrInventASelection() async {
        do {
            _ = try await HelperChat.ModelTransport.select(route: route, model: "requested", effort: nil,
                set: { _ in .init(written: false, may_have_sent: true, reason: "Unknown delivery") },
                read: { _ in XCTFail("Undelivered selections must not read state"); return .init(state: self.state()) })
            XCTFail("Expected failed delivery")
        } catch let error as HelperChat.Delivery { XCTAssertTrue(error.uncertain) }
        catch { XCTFail("Unexpected error: \(error)") }
    }

    func testStateReadFailureAndMissingModelDoNotInventASelection() async {
        let failure = HelperFailure(code: "unavailable", message: "No state")
        for missingModel in [false, true] {
            do {
                _ = try await HelperChat.ModelTransport.select(route: route, model: "requested", effort: nil,
                    set: { _ in .init(written: true, may_have_sent: true, reason: nil) },
                    read: { _ in
                        if !missingModel { throw failure }
                        return .init(state: self.state(model: nil))
                    })
                XCTFail("Expected unconfirmed selection")
            } catch let error as HelperFailure {
                XCTAssertEqual(error.code, missingModel ? "unconfirmed" : "unavailable")
            } catch { XCTFail("Unexpected error: \(error)") }
        }
    }

    func testCancellationAfterDeliveryPreventsReadbackAndAfterReadbackPreventsSuccess() async {
        for cancelDuringRead in [false, true] {
            let task = Task { @MainActor in
                try await HelperChat.ModelTransport.select(route: route, model: "requested", effort: nil,
                    set: { _ in
                        if !cancelDuringRead { withUnsafeCurrentTask { $0?.cancel() } }
                        return .init(written: true, may_have_sent: true, reason: nil)
                    }, read: { _ in
                        XCTAssertTrue(cancelDuringRead, "Cancellation after delivery must stop before the read")
                        withUnsafeCurrentTask { $0?.cancel() }
                        return .init(state: self.state())
                    })
            }
            do { _ = try await task.value; XCTFail("Cancelled selection must not confirm") }
            catch is CancellationError {}
            catch { XCTFail("Unexpected error: \(error)") }
        }
    }

    func testRepliesUseRequestAndQuestionIDsAndValidateOptionBounds() throws {
        let question = HelperChat.Question(id: "question-id", header: "Question", text: "Repeated display text",
            secret: false, options: [.init(id: "first", label: "One", detail: nil), .init(id: "second", label: "Two", detail: nil)],
            multiple: false, custom: true, blocks: nil)
        let interaction = HelperChat.Interaction(id: "request-id", key: nil, approval: false, blocking: true,
            questions: [question], turn: nil, record: nil)
        let chosen = try XCTUnwrap(interaction.answerInput(route: route, response: .labels([question.id: "Two"])))
        XCTAssertEqual(chosen.interaction, "request-id")
        XCTAssertEqual(chosen.answers, ["question-id": .options([1])])
        XCTAssertEqual(chosen.terminal, route.terminal)
        XCTAssertEqual(chosen.session, route.session)
        XCTAssertEqual(interaction.answerInput(route: route, response: .skip)?.answers, ["question-id": .skip])
        XCTAssertEqual(interaction.answerInput(route: route, response: .option(0))?.answers, ["question-id": .options([0])])
        XCTAssertNil(interaction.answerInput(route: route, response: .option(-1)))
        XCTAssertNil(interaction.answerInput(route: route, response: .option(2)))
        if case .toolQuestions = interaction.presentation {} else { XCTFail("Expected an inline tool form") }
    }

}
