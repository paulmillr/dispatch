import DispatchCore
import SwiftUI

/// The working agent's checklist for the line over the composer (`ChatSession.workingChecklist`), read again after each
/// change to what it comes from but published only when it differs: a record that only adds output draws nothing here.
/// It stays a moment after the turn ends, as the turn's steps do.
@MainActor @Observable final class ChatChecklistState {
    /// The last one shown, kept while its line folds away.
    private(set) var value: ChatChecklist?
    private(set) var present = false
    @ObservationIgnored private weak var session: ChatSession?
    @ObservationIgnored private var leaving: Task<Void, Never>?

    func bind(_ session: ChatSession) {
        guard self.session !== session else { return }
        leaving?.cancel(); leaving = nil
        value = nil; present = false
        self.session = session
        refresh()
    }

    private func refresh() {
        guard let session else { return }
        let next = withObservationTracking {
            session.workingChecklist
        } onChange: { [weak self] in
            // As ChatComposerActivityState: read once the change is stored, on the loop it runs on.
            let owner = self
            CFRunLoopPerformBlock(CFRunLoopGetMain(), CFRunLoopMode.commonModes.rawValue) {
                MainActor.assumeIsolated { owner?.refresh() }
            }
        }
        if let next {
            leaving?.cancel(); leaving = nil
            if value != next { value = next }
            if !present { present = true }
        } else if present, leaving == nil {
            leaving = Task { [weak self] in
                try? await Task.sleep(for: .seconds(ChatStepsFold.delay))
                guard !Task.isCancelled else { return }
                self?.present = false; self?.leaving = nil
            }
        }
    }
}

/// "Write the summary ▰▰▱▱▱ 2 of 5" over the composer while the agent works through its own checklist, wherever the
/// transcript is scrolled. A click opens the whole list above the line.
struct ChatChecklistBar: View {
    @Environment(\.chatTheme) private var theme
    @MotionReduced private var reduceMotion
    let checklist: ChatChecklist
    /// The opened list's height; more steps scroll.
    let maximumHeight: CGFloat
    @State private var opened = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if opened {
                ScrollView { ChatChecklistView(checklist: checklist) }
                    .scrollBounceBehavior(.basedOnSize)
                    .frame(maxHeight: maximumHeight)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 6).padding(.top, 4)
                    .transition(.opacity)
            }
            Button {
                withAnimation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.2)) { opened.toggle() }
            } label: { line }
                .buttonStyle(.plain)
                .help(opened ? "Hide the checklist" : "Show the checklist")
                .accessibilityLabel("Checklist, \(checklist.progress) done, \(checklist.headline)")
                .accessibilityValue(opened ? "Expanded" : "Collapsed")
                .accessibilityIdentifier("chat-checklist-bar")
        }
        // Its own container, or its parts take the chat's identifier.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-working-checklist")
    }

    private var line: some View {
        let finished = checklist.settled == checklist.steps.count
        return HStack(spacing: 8) {
            Image(systemName: finished ? ChatChecklist.State.done.symbol : "checklist")
                .foregroundStyle(finished ? theme.green : theme.accent).frame(width: 16)
            Text(ChatMarkdownPolicy.inline(checklist.headline))
                .foregroundStyle(theme.ink).lineLimit(1).truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
            segments
            Text(checklist.progress).monospacedDigit().fixedSize()
            Image(systemName: "chevron.up").font(.system(size: theme.typography.detailSize - 3, weight: .bold))
                .rotationEffect(.degrees(opened ? 180 : 0))
        }
        .font(theme.typography.detail).foregroundStyle(theme.muted)
        .padding(.horizontal, 6).frame(minHeight: theme.typography.detailLineHeight + 8)
        .contentShape(Rectangle())
        .hoverFill(RoundedRectangle(cornerRadius: 5))
    }

    /// A segment per step in its state's color; one bar for a list too long to tell them apart.
    private var segments: some View {
        let count = checklist.steps.count, width: CGFloat = 72
        return Group {
            if count <= 16 {
                HStack(spacing: 2) {
                    ForEach(Array(checklist.steps.enumerated()), id: \.offset) { _, step in Capsule().fill(color(step.state)) }
                }
            } else {
                Capsule().fill(color(.open)).overlay(alignment: .leading) {
                    Capsule().fill(color(.done)).frame(width: width * CGFloat(checklist.settled) / CGFloat(count))
                }
            }
        }
        .frame(width: width, height: 4)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.3), value: checklist)
        .accessibilityHidden(true)
    }

    private func color(_ state: ChatChecklist.State) -> Color {
        switch state {
        case .done: theme.green
        case .current: theme.accent
        case .open: theme.muted.opacity(0.3)
        case .dropped: theme.muted.opacity(0.6)
        }
    }
}
