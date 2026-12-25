import DispatchCore
import DispatchLink
import Foundation

extension ChatLog {
    /// This device's chat log. Tests write none, and read their own.
    static let shared = ChatLog(directory: folder, enabled: !ChatRecovery.testing)

    private static var folder: URL {
        #if canImport(AppKit)
        System.home.appendingPathComponent("Library/Logs/Dispatch/Chat")
        #else
        Home.support.appendingPathComponent("chat-log")
        #endif
    }

    /// Why a chat's request failed, as a code: an error's words never enter the log.
    static func reason(_ error: any Error) -> String {
        switch error {
        case let unsent as ChatInputNotSent: "unsent." + reason(unsent.cause)
        case let delivery as HelperChat.Delivery: delivery.code ?? "other"
        case LinkError.lost: "lost"
        case is LinkError: "link"
        default: code(error)
        }
    }
}

/// Chats that try again by themselves (`ChatWatchdog`, `ChatRetry`). Off in tests: a case that needs it turns it on, so
/// a slow machine's extra request never enters a recording.
@MainActor enum ChatRecovery {
    /// The app hosts a test bundle (the iPhone's has no `System.testing`).
    nonisolated static let testing = System.testing
        || System.environment("XCTestConfigurationFilePath") != nil
    static var enabled = !testing
    static var limits = ChatWatchdog.Limits()
}

extension ChatInputNotSent {
    /// What a failed send means for its message, and the code that said so.
    static func refusal(_ error: any Error) -> (meaning: ChatRefusal, code: String?) {
        // The request never left: nothing is wrong with the message. One made for another destination is the user's to
        // send again (docs/architecture.md, Delivery).
        if let unsent = error as? ChatInputNotSent {
            switch (unsent.cause as? HelperFailure)?.code {
            case "destination_changed": return (.needsUser, "destination_changed")
            // Waited for about a minute: the terminal may have no agent any more.
            case "unavailable": return (.passes, "unbound")
            default: return (.passes, "not_ready")
            }
        }
        let code = (error as? HelperFailure)?.code ?? (error as? HelperChat.Delivery)?.code
        return (ChatDeliveryPolicy.refusal(code: code, uncertain: deliveryUncertain(error, started: true)), code)
    }
}

/// A message that may have been delivered, until the transcript shows it (or the user decides).
struct ChatUnsettled {
    let text: String
    let attachments: [ChatAttachment]
    let evidence: ChatDeliveryEvidence

    /// Nil when the transcript could not tell: the same words were sent recently (`recent`), so another row with them
    /// may be that message's, come late.
    init?(text: String, attachments: [ChatAttachment], items: [ChatItem], recent: [String]) {
        let said = items.filter { $0.kind == .user }
        guard !recent.contains(text), !said.suffix(20).contains(where: { AgentInput.records($0, prompt: text, attachments: attachments) })
        else { return nil }
        (self.text, self.attachments) = (text, attachments)
        evidence = ChatDeliveryEvidence(rows: said.map { (id: $0.source?.id ?? $0.id, time: $0.source?.time_ms) })
    }

    func settled(by item: ChatItem) -> Bool {
        item.kind == .user && evidence.isNew(id: item.source?.id ?? item.id, time: item.source?.time_ms)
            && AgentInput.records(item, prompt: text, attachments: attachments)
    }
}
