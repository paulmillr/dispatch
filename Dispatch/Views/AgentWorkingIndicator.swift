import DispatchCore
import SwiftUI

/// The agent's activity as the Mac shows it: the words every surface shares (`ChatActivity`: "thinking" while a turn
/// runs, "working" while only subagents or shells do, else what it waits for) and the clock beside them. Historical
/// reasoning never becomes live merely because a new request is waiting for the agent to acknowledge it.
@MainActor
struct AgentWorkingState: Equatable {
    let activity: ChatActivity
    var visible: Bool
    var waiting: Bool
    let loading: Bool
    let started: Date?
    private let usesLocalClock: Bool
    var label: String
    var finishedAt: Date?

    /// The shared rule, read from the session without its transcript.
    static func activity(_ session: ChatSession) -> ChatActivity {
        // Discovering the first rollout can start a history read after Submit.
        // Keep that submitted turn visible while its acknowledgement is loading.
        ChatActivity(connected: session.active, turnRunning: session.busy, subagents: session.subagents.count,
                     shells: session.shells.count, loading: session.loadingHistory && !session.awaitingPromptAck,
                     question: session.waitingForAnswer || session.approvals.contains { $0.pending && $0.questions != nil },
                     approval: session.approvals.contains(where: \.pending), stopping: session.interruptionID != nil)
    }

    /// `visible && !loading` without reading the transcript, for views that only place or frame the activity:
    /// a new record must not re-render them.
    static func isWorking(_ session: ChatSession) -> Bool {
        let activity = activity(session)
        return activity.visible && activity.state != .loading
    }

    /// `waiting`, likewise without the transcript.
    static func isWaiting(_ session: ChatSession) -> Bool {
        !(session.loadingHistory && !session.awaitingPromptAck) && (session.approvals.contains(where: \.pending)
            || session.waitingForAnswer)
    }

    init(_ session: ChatSession) {
        activity = Self.activity(session)
        loading = activity.state == .loading
        visible = activity.visible
        waiting = activity.waiting
        label = activity.label
        let turn: ChatTurn?
        if let id = session.activeTurnID { turn = session.turns.last { $0.id == id } }
        else { turn = session.turns.last }
        // With only shells left, a turn whose end was never written (interrupted) is not what runs.
        let current = session.agentWorks && turn != nil && turn?.ended == nil && !session.awaitingPromptAck
        let reported = turn.flatMap { current && $0.started.timeIntervalSince1970 > 0 ? $0.started : nil }
        started = loading ? nil : ChatActivity.started(submitted: session.submittedThinkingAt,
                                                       request: session.requestClock.started, turnStarted: reported,
                                                       workingSince: session.workingSince)
        usesLocalClock = loading || reported == nil || session.submittedThinkingAt != nil || session.requestClock.local
    }

    func finished(at date: Date, label: String, receivedAt: Date = .now) -> Self {
        var value = self
        value.visible = false; value.waiting = false
        value.label = label
        // A local start must also finish on the local clock, as must an end without a time.
        value.finishedAt = usesLocalClock || date.timeIntervalSince1970 <= 0 ? receivedAt : date
        return value
    }
}

struct AgentWorkingIndicator: View {
    @Environment(\.chatTheme) private var theme
    let session: ChatSession
    var canStop = false
    var stop: () -> Void = {}
    @State private var retained: AgentWorkingState?
    @State private var expanded = false
    @MotionReduced private var reduceMotion

    var body: some View {
        let current = AgentWorkingState(session)
        Group {
            if current.loading {
                AgentWorkingAnimation(session: session, reduceMotion: reduceMotion, presentation: current)
            } else if let state = current.visible ? current : retained {
                VStack(alignment: .leading, spacing: 6) {
                    Button { expanded.toggle() } label: {
                        AgentWorkingAnimation(session: session, reduceMotion: reduceMotion, presentation: state)
                            .contentShape(Rectangle())
                    }.buttonStyle(.plain).accessibilityLabel("\(state.label). Activity controls")
                        .accessibilityIdentifier("chat-activity-details").help("Show activity controls")
                        .accessibilityValue(expanded ? "Expanded" : "Collapsed")
                        .disabled(!state.visible)
                    if expanded && state.visible {
                        VStack(alignment: .leading, spacing: 10) {
                            if ChatSessionStats.shows(session) { ChatSessionStats(session: session) }
                            Button(action: stop) {
                                Label(session.interruptionID == nil ? "Stop thinking" : "Stopping…", systemImage: "stop.fill")
                            }
                            .disabled(!canStop || session.interruptionID != nil)
                            .accessibilityIdentifier("chat-activity-stop")
                        }.font(theme.typography.detail).padding(.bottom, 8)
                    }
                }
            }
        }
        .onAppear { update(current) }
        .onChange(of: current) { _, value in update(value) }
        .onChange(of: session.activeTurnID) { _, _ in expanded = false }
        .onChange(of: session.sessionID) { _, _ in retained = nil; expanded = false; update(current) }
    }

    private func update(_ state: AgentWorkingState) {
        // History reads are transient and must not leave a finished activity row.
        guard !state.loading else { expanded = false; return }
        if state.visible { retained = state }
        else if let previous = retained, previous.finishedAt == nil {
            expanded = false
            let turn = session.turns.last { $0.id == session.activeTurnID }
            let label = !session.active ? "Disconnected" : (turn?.ended != nil ? "Finished" : "Stopped")
            retained = previous.finished(at: turn?.ended ?? .now, label: label)
        }
    }
}

/// The timeline invalidates only this small indicator, never transcript rows.
struct AgentWorkingAnimation: View {
    @Environment(\.chatTheme) private var theme
    let session: ChatSession
    let reduceMotion: Bool
    var presentation: AgentWorkingState? = nil
    @State private var visible = false
    @State private var appeared = Date()
    @State private var finishedClock = Date()

    static func elapsedText(_ interval: TimeInterval) -> String { ChatTranscript.elapsed(interval) }

    /// With Reduce Motion a running clock counts the first 10 seconds, then steps every 5 (10s, 15s, 20s…), so it
    /// changes less often; a finished turn keeps its exact duration.
    static func timeText(_ state: AgentWorkingState, now: Date, appeared: Date, timeZone: TimeZone = .current,
                         reduceMotion: Bool = false) -> String {
        if state.label == "Finished", let finished = state.finishedAt, now.timeIntervalSince(finished) >= 300 {
            let formatter = DateFormatter()
            formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.timeZone = timeZone
            formatter.dateFormat = "h:mma"
            return formatter.string(from: finished).lowercased()
        }
        let elapsed = (state.finishedAt ?? now).timeIntervalSince(state.started ?? appeared)
        guard reduceMotion, state.finishedAt == nil, elapsed >= 10 else { return elapsedText(elapsed) }
        return elapsedText((elapsed / 5).rounded(.down) * 5)
    }

    var body: some View {
        let state = presentation ?? AgentWorkingState(session)
        // A summary can arrive late or not at all. The activity indicator must
        // still animate throughout an acknowledged/submitted active turn.
        // The words move while the agent works on its own or the conversation loads; never once it has finished.
        let thinking = state.visible && (state.activity.running || state.loading)
        #if DISPATCH_BENCHMARK
        let benchmarkPaused = HostScalingAnimationProbe.paused
        #else
        let benchmarkPaused = false
        #endif
        // Motion runs in the compositor (ChatComposerMotion.swift), as the composer's does; SwiftUI updates only the
        // whole seconds.
        let moving = visible && session.showChat && !reduceMotion && thinking && !benchmarkPaused
        VStack(spacing: 6) {
            HStack(spacing: 8) {
                ChatComposerOrbit(moving: moving, glyph: theme.typography.detail, dot: 3, width: 18)
                    .accessibilityHidden(true)
                // While moving the shimmer draws the label too, breathing with the ◆; this copy keeps its place and
                // its words for accessibility.
                Text(state.label)
                    .fontWeight(.medium)
                    .foregroundStyle(theme.muted).fixedSize()
                    .opacity(moving ? 0 : 1)
                    .overlay {
                        if moving { ChatComposerShimmer(label: state.label, breathing: theme.muted).accessibilityHidden(true) }
                    }
                if !state.waiting && !state.loading && state.activity.state != .stopping {
                    if visible && session.showChat && state.visible {
                        // A tick a hair after each whole second of the clock, as its text changes (the seconds are
                        // truncated); the start lies in the past, so the first tick is now.
                        TimelineView(.periodic(from: (state.started ?? appeared).addingTimeInterval(-0.99), by: 1)) { timeline in
                            clock(state, now: timeline.date)
                        }
                    } else {
                        clock(state, now: state.visible ? .now : finishedClock)
                    }
                }
                Spacer(minLength: 0)
            }.frame(minHeight: 20)
            if thinking {
                Rectangle().fill(theme.border).frame(height: 1)
                    .overlay { if moving { AgentWorkingSweep() } }
                    .accessibilityHidden(true)
            } else {
                Color.clear.frame(height: 1).accessibilityHidden(true)
            }
        }.font(theme.typography.detail).padding(.vertical, 8)
            .accessibilityElement(children: .combine).accessibilityIdentifier("chat-working")
            .onAppear { visible = true }
            .onDisappear { visible = false }
            .task(id: state.label == "Finished" ? state.finishedAt : nil) {
                finishedClock = .now
                guard state.label == "Finished", let finished = state.finishedAt else { return }
                let delay = finished.addingTimeInterval(300).timeIntervalSinceNow
                guard delay > 0 else { return }
                do { try await Task.sleep(for: .seconds(delay)) } catch { return }
                finishedClock = .now
            }
            .onChange(of: state.visible) { _, running in if running { appeared = .now } }
            .onChange(of: session.activeTurnID) { _, _ in appeared = .now }
            .onChange(of: session.awaitingPromptAck) { _, waiting in if waiting { appeared = .now } }
    }

    private func clock(_ state: AgentWorkingState, now: Date) -> some View {
        Text("· \(Self.timeText(state, now: now, appeared: appeared, reduceMotion: reduceMotion))")
            .monospacedDigit().foregroundStyle(theme.muted).fixedSize()
    }
}

/// The Thinking row's rule: a soft accent band eases across it every 2.2 s, in the compositor. It crosses the rule
/// at up to about 650 pt/s, so it takes every frame MotionRate allows; in Low Power Mode the rule stays plain.
struct AgentWorkingSweep: NSViewRepresentable {
    func makeNSView(context: Context) -> SweepView { SweepView() }

    func updateNSView(_ view: SweepView, context: Context) {
        view.accent = context.environment.chatTheme.accent
        view.moving = true
    }

    static func dismantleNSView(_ view: SweepView, coordinator: ()) { view.stop() }

    final class SweepView: CompositorView {
        var accent = Color.clear { didSet { if accent != oldValue { redraw() } } }
        let band = CAGradientLayer()
        private var drawnWidth: CGFloat?
        static let period = 2.2

        override init() {
            super.init()
            band.startPoint = CGPoint(x: 0, y: 0.5); band.endPoint = CGPoint(x: 1, y: 0.5)
            layer?.masksToBounds = true
            layer?.addSublayer(band)
        }

        override func layout() {
            super.layout()
            guard drawnWidth != bounds.width else { return }
            redraw()
            updateAnimations()
        }

        override func redraw() {
            drawnWidth = bounds.width
            let color = NSColor(accent)
            CATransaction.begin(); CATransaction.setDisableActions(true)
            band.colors = [color.withAlphaComponent(0), color.withAlphaComponent(0.6 * color.alphaComponent),
                           color.withAlphaComponent(0)].map(\.cgColor)
            // A third of the rule wide; off the rule until its loop runs.
            band.bounds = CGRect(x: 0, y: 0, width: bounds.width * 0.3, height: bounds.height)
            band.position = CGPoint(x: -bounds.width, y: bounds.midY)
            CATransaction.commit()
        }

        override func start() {
            guard bounds.width > 0 else { return }
            // The band's leading edge eases from 30% before the rule to its end; (1 - cos) / 2 sampled at 33 points.
            let times = (0...32).map { Double($0) / 32 }
            let sweep = CAKeyframeAnimation(keyPath: "position.x")
            sweep.values = times.map { bounds.width * ((1 - cos($0 * .pi)) / 2 * 1.3 - 0.15) }
            sweep.keyTimes = times.map { NSNumber(value: $0) }
            sweep.duration = Self.period
            loop(sweep, on: band, decorative: true)
        }
    }
}

#if DISPATCH_BENCHMARK
/// Opt-in instrumentation, absent from ordinary app builds: the benchmark's animation-off variant stops chat's
/// working animation.
@MainActor
enum HostScalingAnimationProbe {
    static var paused = false
}
#endif
