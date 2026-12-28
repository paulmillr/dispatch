import SwiftUI

// The states the Mac has that the first set left out: unavailable Files (no helper, no grant, offline).

/// Files when the host cannot serve it: a plain SSH login (no helper), a login whose grant lacks files/git, or offline.
struct FilesUnavailableScreen: View {
    enum Reason { case noHelper, noGrant, offline }
    let reason: Reason

    var body: some View {
        if reason == .offline {
            HybridShell(mode: .commits, hasAccessory: true) {
                HStack(spacing: 4) {
                    Text(MockGit.branch).font(.subheadline.weight(.semibold))
                    Text("· 148 commits").font(.subheadline).foregroundStyle(.secondary)
                }
                .lineLimit(1)
            } trailing: {
                BarButton(symbol: "magnifyingglass"); BarButton(symbol: "line.3.horizontal.decrease")
            } accessory: {
                HStack(spacing: 10) {
                    Image(systemName: "wifi.slash")
                    Text("mba2 is offline").font(.body.weight(.semibold)).lineLimit(1).fixedSize()
                    Text("2m ago").font(.subheadline).foregroundStyle(.secondary)
                    Spacer()
                    Text("Reconnect").font(.subheadline.weight(.semibold)).foregroundStyle(Color.dispatchPink)
                }
                .foregroundStyle(Color.caution)
                .padding(.horizontal, 16)
            } content: {
                ScrollView { CommitGraphList().padding(.top, 4).opacity(0.45) }
            }
        } else {
            // No bar: the tab has no git modes to offer, so the capsule's Files segment shows the explanation alone.
            NavigationStack {
                VStack(spacing: 14) {
                    Spacer()
                    Image(systemName: reason == .noHelper ? "shippingbox" : "lock.shield")
                        .font(.system(size: 44, weight: .light)).foregroundStyle(.secondary)
                    Text(reason == .noHelper ? "Files needs the helper on mba2" : "Files is not allowed on mba2")
                        .font(.title3.weight(.semibold)).multilineTextAlignment(.center)
                    Text(reason == .noHelper
                         ? "This login is plain SSH. Install the helper to browse files and read the log."
                         : "The helper runs here, but its integration does not grant reading files or git. Change it to allow Files.")
                        .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center).padding(.horizontal, 40)
                    HStack(spacing: 10) {
                        Text("Not now").font(.body.weight(.semibold)).padding(.horizontal, 18).frame(height: 44)
                            .glassEffect(.regular.interactive(), in: Capsule())
                        Text(reason == .noHelper ? "Install helper…" : "Change integration…")
                            .font(.body.weight(.semibold)).foregroundStyle(Color.onAccent)
                            .padding(.horizontal, 18).frame(height: 44)
                            .glassEffect(.regular.tint(.dispatchPink).interactive(), in: Capsule())
                    }
                    .padding(.top, 8)
                    Spacer()
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.canvas)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { CapsuleTabHeader(title: "Sidebar theme toggle", state: ModeButtonState(shown: .files, agent: true)) }
            }
        }
    }
}

/// A message as the app's `ChatBubble` draws it: callout in SF Rounded (Settings' chat font and size by default),
/// 20-point corners with a 6-point one at the speaker's bottom, the user's in the accent on the right (78% of the
/// column at most), the agent's grey on the left (86%). Nothing in the corner: times come in on a swipe.
struct Bubble: View {
    let text: String
    let user: Bool
    var waiting = false
    var body: some View { MessageBubble(user: user, waiting: waiting) { Text(text) } }
}

extension EnvironmentValues {
    /// The thread's column: the phone's 402 points less its margins.
    @Entry var bubbleColumn: CGFloat = 370
}

struct MessageBubble<Content: View>: View {
    let user: Bool
    /// Waiting to be sent: the bubble alone fades, its text stays readable.
    var waiting = false
    @Environment(\.bubbleColumn) private var column
    @ViewBuilder var content: Content
    var body: some View {
        HStack(spacing: 0) {
            if user { Spacer(minLength: 0) }
            content
                .font(.system(.callout, design: .rounded))
                .lineSpacing(2)
                .foregroundStyle(user ? Color("BubbleUserText") : .primary)
                .padding(.horizontal, 14).padding(.vertical, 9)
                .background(user ? Color("BubbleUser").opacity(waiting ? 0.55 : 1) : Color.bubbleAgent,
                            in: UnevenRoundedRectangle(cornerRadii: user
                                ? .init(topLeading: 20, bottomLeading: 20, bottomTrailing: 6, topTrailing: 20)
                                : .init(topLeading: 20, bottomLeading: 6, bottomTrailing: 20, topTrailing: 20),
                                style: .continuous))
                .frame(maxWidth: column * (user ? 0.78 : 0.86), alignment: user ? .trailing : .leading)
                .fixedSize(horizontal: false, vertical: true)
            if !user { Spacer(minLength: 0) }
        }
    }
}
