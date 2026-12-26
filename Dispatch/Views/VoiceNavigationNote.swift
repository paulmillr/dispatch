import Dictation
import SwiftUI

/// Over the top of the window: what "Dispatch, …" heard while it listens for commands alone, then where a command went
/// (or why it went nowhere) for a moment. Click to dismiss; a failure goes by itself after 10 s
/// (`dictationErrorTimeout`).
struct VoiceNavigationNote: View {
    private var navigation: VoiceNavigation { .shared }
    private var dictation: Dictation { .shared }

    var body: some View {
        if let content {
            WindowCapsuleNote(
                symbol: content.symbol,
                symbolColor: content.failed ? Chrome.accent : Chrome.palette.secondary,
                text: content.text,
                lineLimit: 1,
                truncationMode: .head,
                help: navigation.listening ? "Cancel" : "Dismiss",
                accessibilityID: "voice-navigation-note"
            ) {
                if navigation.listening { return dictation.cancel() }
                navigation.dismiss()
                if dictation.error(for: VoiceNavigation.owner) != nil { dictation.dismissError() }
            }
            .dictationErrorTimeout(dictation.error(for: VoiceNavigation.owner), owner: VoiceNavigation.owner)
        }
    }

    private var content: (text: String, symbol: String, failed: Bool)? {
        if let command = ChatDictation.shared.command { return (command, "mic.fill", false) }
        if navigation.listening {
            switch dictation.phase {
            case .transcribing: return ("…", "waveform", false)
            default: return (dictation.partial.isEmpty ? "Listening · “Dispatch, …”" : dictation.partial, "mic.fill", false)
            }
        }
        if let error = dictation.error(for: VoiceNavigation.owner) { return (error, "exclamationmark.triangle.fill", true) }
        return navigation.note.map { ($0.text, $0.failed ? "questionmark.circle" : "arrow.right", $0.failed) }
    }
}

/// A dictation failure shown in passing (the composer's, the voice note's: "Dispatch can't use the microphone…") goes
/// after 10 s, as long as it is still the same failure for the same owner; Settings keeps its own until the next try.
enum DictationErrorTimeout {
    static let duration: Duration = .seconds(10)
}

extension View {
    func dictationErrorTimeout(_ error: String?, owner: AnyHashable) -> some View {
        task(id: error) {
            guard let error else { return }
            try? await System.sleep(for: DictationErrorTimeout.duration, "dictation.error")
            guard !Task.isCancelled, Dictation.shared.error(for: owner) == error else { return }
            Dictation.shared.dismissError()
        }
    }
}
