#if DEBUG
import DispatchCore
import Dictation
import DispatchWire
import SwiftUI
import UIKit

/// Debug builds only: the mockup's thread states (M3a, M3b, M4a, M4b, M4c, M5a, M5b, M5c, M5d, M5e, M5f, M9a) through the
/// real `MobileChatSession`, on a host route no helper serves (`route`).
/// Launch with `DISPATCH_MOBILE_CHAT_DEMO=<screen id>` (`SIMCTL_CHILD_DISPATCH_MOBILE_CHAT_DEMO` through simctl).
enum ChatDemo {
    static var screen: String? { ProcessInfo.processInfo.environment["DISPATCH_MOBILE_CHAT_DEMO"] }
    /// `DISPATCH_MOBILE_CHAT_DEMO_WIDTH=<points>`: M3a in a sidebar column that wide.
    static var sidebarWidth: CGFloat? {
        ProcessInfo.processInfo.environment["DISPATCH_MOBILE_CHAT_DEMO_WIDTH"].flatMap(Double.init).map { CGFloat($0) }
    }

    static let conversation = "00000000-0000-4000-8000-000000000201"
    static let host = UUID(uuidString: "6A0F2D6E-6B4E-4C59-9D7E-2C1F2E1D0B01")!

    /// C3's side question.
    static let sideQuestion = "Which handler runs first for a retried invoice.paid event?"

    @MainActor final class DraftStore: ChatDraftPersistence {
        var buckets: [String: ChatDraftBucket] = [:]
        func load() throws -> [String: ChatDraftBucket] { buckets }
        func save(_ buckets: [String: ChatDraftBucket]) throws { self.buckets = buckets }
    }

    static func topology(agents: Int = 5) -> Mux.Tree {
        let tabs = ["app", "e2e", "docs", "curves", "billing"]
        let windows = tabs.prefix(agents).enumerated().map { index, name in
            let window = UInt16(10 + index * 2), pane = window + 1
            return Api.MuxWindow(id: window, name: name, panes: [
                Api.MuxPane(id: pane, title: "claude", directory: Array("/Users/paul/src/\(name)".utf8), agent: Api.MuxAgent(app: "claude"),
                            chat: UInt32(pane), target: "tmux:s:$0:%\(index)")
            ], target: "tmux:s:$0:@\(index)")
        }
        return Mux.Tree(Api.MuxTree(sessions: [Api.MuxSession(id: 1, name: "app", windows: windows, target: "tmux:s:$0")]), backend: 9)
    }

    /// The demo host's route: a demo route (AppHelper.demoRoutes), its threads DemoHelper's (`chat(screen:terminal:)`).
    static let route = AppHelper.demoRoutes.upperBound
    /// The screen whose threads `route` shows (`conversations(screen:)`).
    nonisolated(unsafe) static var shown = "M4a"

    /// The demo's model: one host "mba2" with five agent tabs in the space "app".
    @MainActor static func conversations(screen: String) -> ChatConversations {
        shown = screen
        if screen.hasPrefix("C5") {
            MobileVoiceConversation.shared = MobileVoiceConversation(
                listener: DemoListener(words: screen == "C5" ? "and add a test for the retry path" : nil), speaker: DemoSpeaker())
        }
        let memory = ChatOutbox(store: ChatOutboxMemoryStore(screen == "M4c" ? [
            ChatOutboxItem(key: ChatConversationKey(host: host, node: "tmux:s:$0:%0"), conversation: conversation,
                           text: "Also cover invoice.paid — it has a separate handler.")] : []))
        let markers = ChatMarkerMemoryStore()
        // docs, curves and billing (`topology`'s third to fifth panes): seen through nothing, billing through everything.
        for index in 2..<5 {
            let chat = ChatConversations.conversation(UInt32(11 + index * 2))
            markers.document.seen[ChatMarkers.seenKey(host: host, conversation: chat)] = index == 4 ? .max : 0
        }
        let conversations = ChatConversations(presence: ChatTerminalPresenceStub(), markers: ChatMarkers(store: markers),
                                              outbox: memory, drafts: ChatDraftRepository(store: DraftStore()))
        let link: HostLink = screen == "M4c" ? .reconnecting(attempt: 3, since: Date().addingTimeInterval(-14)) : .connected
        if screen == "M4c" {
            // Connected first so the thread loads, then the link drops.
            conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: route, topology: topology()))
            Task { @MainActor in
                _ = conversations.session(for: ChatConversationKey(host: host, node: "tmux:s:$0:%0"))
                try? await Task.sleep(for: .milliseconds(600))
                conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: link, route: nil, topology: topology()))
            }
        } else {
            conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: link, route: route, topology: topology()))
        }
        if ProcessInfo.processInfo.environment["DISPATCH_MOBILE_CHAT_DEMO_LINK"] == "cycle" {
            // Frame checks of M4c's banner: the link drops after 3 s and comes back 4 s later (the thread reattaches).
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(3))
                conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .reconnecting(attempt: 1, since: Date()),
                                                      route: nil, topology: topology()))
                try? await Task.sleep(for: .seconds(4))
                conversations.update(ChatHostSnapshot(id: host, name: "mba2", link: .connected, route: route, topology: topology()))
            }
        }
        return conversations
    }
}

/// The demo screens, with a temporary header standing in for Tabs' `TabScreen` (back pill with the needs-you count,
/// title, host and directory, the host disc, the Terminal / Chat control).
struct ChatDemoRoot: View {
    let screen: String
    @State private var model: ChatConversations?

    var body: some View {
        Group {
            if let conversations = model {
                content(conversations)
            } else { Color.canvas }
        }
        .task { if model == nil { model = ChatDemo.conversations(screen: screen) } }
    }

    @ViewBuilder private func content(_ conversations: ChatConversations) -> some View {
        let key = ChatConversationKey(host: ChatDemo.host, node: "tmux:s:$0:%0")
        switch screen {
        case "M3a":
            let agents = NavigationStack {
                AgentsScreen(conversations: conversations, look: ChatDemo.look, context: AgentsContext(close: { _ in }))
                    // The app's canvas, as the shell gives the Agents tab (#F2F2F7 in light, L1a).
                    .background(Color.canvas)
            }
            .task { await conversations.refresh(host: ChatDemo.host) }
            if let width = ChatDemo.sidebarWidth {
                // As a split's sidebar column (an iPad, the unfolded Duo) beside an empty detail column.
                HStack(spacing: 0) {
                    agents.frame(width: width).environment(\.tabsNarrowSidebar, MobileSplit.narrow(sidebar: width))
                    Rectangle().fill(Color.hairline).frame(width: 0.5).ignoresSafeArea()
                    Color.canvas.ignoresSafeArea()
                }
            } else { agents }
        case "M9a":
            Color.canvas.sheet(isPresented: .constant(true)) {
                NewChatSheet(conversations: conversations, memory: ChatDemo.memory, look: ChatDemo.look, started: { _ in })
                    .presentationDetents([.large])
            }
        case "M5d":
            // The diff viewer with the mockup's own patch (CodeDemo), as a Patch step in message details pushes it.
            NavigationStack { DiffView(model: CodeDemo.model()) }
                .toolbar(.hidden, for: .tabBar)
        case "M5b":
            let session = conversations.session(for: key)
            NavigationStack {
                Group {
                    if let row = session.transcript.rows.last {
                        ChatMessageDetails(session: session, row: row, space: "app", tab: "claude", directory: "/Users/alex/src/app")
                    } else { Color.canvas }
                }
            }
            .toolbar(.hidden, for: .tabBar)
        default:
            let session = conversations.session(for: key)
            let redesign = screen.hasPrefix("C") || screen.hasPrefix("S6")
            NavigationStack {
                VStack(spacing: 0) {
                    ChatDemoHeader(session: session, needsYou: redesign ? 2 : 1, title: redesign ? "Billing webhook retries" : "app")
                    ChatThreadView(session: session, space: "app", tab: redesign ? "Billing webhook retries" : "claude",
                                   directory: "/Users/alex/src/app",
                                   homes: HomePath(account: "/Users/alex"), focusOnAppear: ["M3b", "M5e"].contains(screen),
                                   memory: ChatDemo.memory, expandSteps: screen == "M5f",
                                   startsAtTop: screen == "C6")
                }
                .toolbar(.hidden, for: .navigationBar)
                // M5e: M4a's thread with the code draft in the composer; the C screens' state, once the conversation is
                // verified.
                .task {
                    for _ in 0..<100 where session.transcript.isEmpty { try? await Task.sleep(for: .milliseconds(50)) }
                    ChatDemo.prepare(screen, session: session)
                }
            }
            .toolbar(.hidden, for: .tabBar)
        }
    }
}

extension ChatDemo {
    /// Puts a screen's thread in its state: M5e's code draft, C1's search, C2's "/", C3's side question, C4b's sheet,
    /// C5's conversation mode (with the scripted voice `conversations(screen:)` installed).
    @MainActor static func prepare(_ screen: String, session: MobileChatSession) {
        switch screen {
        case "M5e": session.drafts.edit(text: CodeDemo.draft)
        case "C1":
            session.search.open()
            session.search.query = "guard"
            // As the mockup draws it: the results without the keyboard.
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(500))
                UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
            }
        case "C2": session.drafts.edit(text: "/")
        case "C3": session.openSide(.btw, question: sideQuestion)
        case "C4b": session.managingGoal = true
        case "C5": MobileVoiceConversation.shared.start(session)
        case "C5r":
            MobileVoiceConversation.shared.start(session)
            MobileVoiceConversation.shared.readLast()
        default: break
        }
    }

    /// Conversation mode without audio: it hears C5's words and reads until stopped.
    @MainActor final class DemoListener: VoiceListener {
        var level: Float = 0.6
        var error: String? { nil }
        let words: String?
        init(words: String?) { self.words = words }
        func start(update: @escaping @MainActor (DictationUpdate) -> Void) {
            guard let words else { return }
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(300))
                update(.heard(words))
            }
        }
        func mute(_ muted: Bool) { level = muted ? 0 : 0.6 }
        func stop() {}
    }

    @MainActor final class DemoSpeaker: VoiceSpeaker {
        private var finished: (@MainActor () -> Void)?
        func speak(_ text: String, finished: @escaping @MainActor () -> Void) { self.finished = finished }
        func stop() { let finished = finished; self.finished = nil; finished?() }
    }
}

extension ChatDemo {
    @MainActor static let look = ChatHostLook(tint: { _ in TabsSample.mba2.tint }, glyph: { _ in AnyView(Image(systemName: "apple.logo").resizable().scaledToFit()) })
    @MainActor static let memory: ChatModelMemory = {
        let memory = ChatModelMemory(url: nil)
        memory.remember(agent: "claude", models: [AgentModelMenu.Choice(number: 1, name: "fable-5.1", detail: "fable-5.1", current: true, isDefault: false)])
        memory.remember(agent: "claude", efforts: ["low", "medium", "high"].enumerated().map {
            AgentModelMenu.Choice(number: $0.offset + 1, name: $0.element, detail: $0.element, current: false, isDefault: false)
        }, for: "fable-5.1")
        memory.remember(agent: "claude")
        return memory
    }()
}

/// Stands in for Tabs' `TabScreen` header in previews and the demo only.
struct ChatDemoHeader: View {
    let session: MobileChatSession
    var needsYou = 0
    var title = "app"

    var body: some View {
        HStack(spacing: 8) {
            // Back in its circle, then the host's disc, title and host · folder in one capsule, as `TabScreenHeader`.
            Image(systemName: "chevron.left").font(.system(size: 20, weight: .semibold))
                .foregroundStyle(Color.dispatchPink)
                .frame(width: 44, height: 44)
                .glassEffect(.regular, in: Circle())
                .overlay(alignment: .topTrailing) {
                    if needsYou > 0 { TabsCountBadge(label: "\(needsYou)").offset(x: 6, y: -4) }
                }
            HStack(spacing: 8) {
                Image(systemName: "apple.logo")
                    .font(.system(size: 17))
                    .foregroundStyle(TabsSample.mba2.tint)
                    .frame(width: 36, height: 36)
                    .background(TabsSample.mba2.tint.opacity(0.18), in: Circle())
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).font(.subheadline.weight(.semibold)).lineLimit(1)
                    (Text(session.hostName) + Text(" · ") + Text("~/src/app"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .padding(.leading, 4)
            .padding(.trailing, 16)
            .frame(minHeight: 44)
            .glassEffect(.regular, in: Capsule())
            Spacer()
            // The mode button on Chat (`TabModeButton`), the waveform in its place in conversation mode.
            ChatHeaderControls(session: session) {
                Image(symbol: TabSegment.chat.symbol + ".fill")
                    .foregroundStyle(Color.dispatchPink)
                    .frame(width: 44, height: 44)
                    .glassEffect(.regular, in: Circle())
            }
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        // As Tabs' header in the navigation bar: it grows to xxxLarge.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .background(Color.canvas)
    }
}
#endif
