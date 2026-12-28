import SwiftUI

// A thread's own states, as the app draws them: the working row and its log (`ChatWorkingRow`), the agent's thoughts as a
// stack of cards (`ChatThoughtStack`), an approval and queued messages (`ChatBubbles`, `ChatQueueCard`), and what a
// message's details show (`ChatMessageDetails`).

/// The accent diamond with its dot (`ChatThinkingGlyph`), still.
struct WorkingGlyph: View {
    var size: CGFloat = 16
    var body: some View {
        ZStack {
            Text("◆").font(.system(size: size * 0.72)).foregroundStyle(Color.dispatchPink)
            Circle().fill(Color.dispatchPink).frame(width: 4, height: 4).shadow(color: .dispatchPink, radius: 3)
                .offset(x: -size * 0.32, y: size * 0.38)
        }
        .frame(width: size, height: size)
    }
}

/// The agent at work, over the composer: under a hairline the accent crosses, the activity and its clock over the step it is
/// on, then the badges, Stop and the chevron that opens the log; open, the second line counts the steps.
struct WorkingRow: View {
    var label = "thinking"
    var time = "48s"
    var step: StepLine? = StepLine.sample.last
    var count = "12 steps"
    var agents: Int? = nil
    var open = false
    var body: some View {
        VStack(spacing: 0) {
            Rectangle().fill(Color("ThinkingBorder")).frame(height: 1)
                .overlay(alignment: .leading) {
                    LinearGradient(colors: [.clear, .dispatchPink, .clear], startPoint: .leading, endPoint: .trailing)
                        .frame(width: 120, height: 1).opacity(0.7).offset(x: 40)
                }
            HStack(spacing: 8) {
                WorkingGlyph()
                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 8) {
                        Text(label).font(.subheadline.weight(.semibold)).foregroundStyle(Color("ShimmerBase"))
                        Text("·").foregroundStyle(.tertiary)
                        Text(time).font(.subheadline).monospacedDigit().foregroundStyle(.secondary)
                    }
                    if open {
                        Text(count).font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                    } else if let step {
                        HStack(spacing: 5) {
                            Image(systemName: step.symbol).font(.caption2.weight(.medium)).foregroundStyle(step.tint)
                            Text(step.name).lineLimit(1)
                        }
                        .font(.footnote).foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 0)
                if open { LimitShare(share: 0.64, label: "64%") }
                if let agents, !open {
                    HStack(spacing: 4) { Image(systemName: "person.2"); Text("\(agents)") }.font(.caption).foregroundStyle(.tertiary)
                }
                disc { RoundedRectangle(cornerRadius: 2).fill(Color.primary.opacity(0.85)).frame(width: 9, height: 9) }
                disc { Image(systemName: open ? "chevron.down" : "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.secondary) }
            }
            .frame(minHeight: 52).padding(.horizontal, 16)
        }
        .padding(.bottom, 4)
    }

    private func disc(@ViewBuilder _ content: () -> some View) -> some View {
        content().frame(width: 28, height: 28).background(Color.chipFill, in: Circle())
    }
}

/// A plan limit as a ring and its share (`ChatLimitRing`).
struct LimitShare: View {
    let share: Double
    let label: String
    var body: some View {
        HStack(spacing: 5) {
            ZStack {
                Circle().stroke(Color("Hairline"), lineWidth: 2.5)
                Circle().trim(from: 0, to: share).stroke(Color.secondary, style: StrokeStyle(lineWidth: 2.5, lineCap: .round)).rotationEffect(.degrees(-90))
            }
            .frame(width: 12, height: 12)
            Text(label)
        }
        .font(.caption).monospacedDigit().foregroundStyle(.tertiary).fixedSize()
    }
}

/// What the session used, the 5-hour limit and the next reset (`ChatUsageLine`).
struct UsageLine: View {
    var body: some View {
        HStack(spacing: 5) {
            Text("182.4K in · 12.3K out")
            Spacer(minLength: 8)
            LimitShare(share: 0.42, label: "42% 5h")
            Text("· resets in 2h 18m")
        }
        .font(.caption).monospacedDigit().foregroundStyle(.tertiary).lineLimit(1)
        .padding(.horizontal, 16).padding(.bottom, 8)
    }
}

/// The working row opened: the subagents, then the newest four steps, a line each.
struct WorkingLog: View {
    var agents = true
    var body: some View {
        VStack(spacing: 0) {
            if agents {
                HStack(alignment: .top, spacing: 12) {
                    HStack(spacing: 5) { Image(systemName: "person.2"); Text("2") }
                        .font(.system(.caption2, design: .monospaced).weight(.semibold)).foregroundStyle(.secondary)
                        .padding(.horizontal, 6).frame(width: 70, height: 24, alignment: .leading)
                        .background(Color.secondary.opacity(0.14), in: RoundedRectangle(cornerRadius: 7))
                    VStack(alignment: .leading, spacing: 6) { Text("Explore"); Text("general-purpose") }.font(.footnote)
                    Spacer()
                    VStack(alignment: .trailing, spacing: 6) { Text("31s"); Text("12s") }.font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                }
                .padding(.bottom, 12)
                Rectangle().fill(Color("Hairline")).frame(height: 0.5)
            }
            // The step before them peeks in, fading.
            HStack(spacing: 10) {
                Image(systemName: "magnifyingglass").font(.caption.weight(.medium)).foregroundStyle(Color("StepRead")).frame(width: 18)
                Text("Find where retries are counted").foregroundStyle(.secondary)
                Spacer(minLength: 0)
            }
            .font(.footnote).frame(height: 30).frame(height: 18, alignment: .bottom).clipped()
            .mask { LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom) }
            ForEach(StepLine.sample) { step in
                HStack(spacing: 10) {
                    Image(systemName: step.symbol).font(.caption.weight(.medium)).foregroundStyle(step.tint).frame(width: 18)
                    Text(step.name).lineLimit(1).foregroundStyle(step.running ? Color.primary : .secondary).fontWeight(step.running ? .medium : .regular)
                    if step.add + step.del > 0 { Counts(add: step.add, del: step.del, font: .caption) }
                    Spacer(minLength: 0)
                    if step.running { ProgressView().controlSize(.mini) }
                }
                .font(.footnote).frame(height: 30)
            }
        }
        .padding(.horizontal, 16)
    }
}

/// A step of the turn, by what the agent said it is for.
struct StepLine: Identifiable {
    let id: Int
    let symbol: String
    let tint: Color
    let name: String
    var add = 0
    var del = 0
    var running = false

    static let sample = [
        StepLine(id: 0, symbol: "doc.text", tint: Color("StepRead"), name: "src/routes/invoices.ts"),
        StepLine(id: 1, symbol: "brain", tint: Color("StepThink"), name: "invoice.paid never reaches the guard"),
        StepLine(id: 2, symbol: "pencil.line", tint: .added, name: "src/lib/idempotent.ts", add: 2, del: 1),
        StepLine(id: 3, symbol: "apple.terminal", tint: Color("StepRun"), name: "Run the billing tests", running: true),
    ]
}

/// The agent's thoughts since its last message (`ChatThoughtBubble`): the newest in front, two edges behind; opened, the
/// earlier ones recede above it and a scale under it says which is in front. `front` counts from the oldest.
struct ThoughtStack: View {
    var thoughts = Self.sample
    var open = false
    var front: Int? = nil
    var elapsed: String? = "34s"
    var width: CGFloat = 318

    static let sample = [
        "Two routes take Stripe's events. Checking which of them the guard covers.",
        "invoice.paid mounts its own router, so the guard never runs there.",
        "The guard keys on the attempt counter, which goes up on every retry.",
        "The event id stays the same across retries, so it is the key to use.",
        "One middleware can serve both routes if it reads the event id from the raw body.",
        "The raw body is gone once express.json has run. It has to sit before that.",
        "The fixture reuses one event id across cases. It needs an id of its own per case.",
    ]

    var body: some View {
        let last = thoughts.count - 1, front = front ?? last
        let behind = open ? min(4, last) : min(2, last)
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                ZStack(alignment: .topLeading) {
                    ForEach(Array((max(0, front - behind)...front)), id: \.self) { index in
                        let depth = Double(front - index)
                        card(index, depth: depth).padding(.top, rise(Double(behind)) - rise(depth)).zIndex(-depth)
                    }
                }
                if open {
                    HStack(spacing: 8) {
                        HStack(alignment: .bottom, spacing: 5) {
                            ForEach(thoughts.indices, id: \.self) { index in
                                Capsule().fill(index == front ? AnyShapeStyle(Color.dispatchPink) : AnyShapeStyle(Color.secondary.opacity(0.45)))
                                    .frame(width: 2.5, height: index == front ? 10 : 6)
                            }
                        }
                        Spacer(minLength: 0)
                        Text((["\(front + 1) of \(thoughts.count)", elapsed] as [String?]).compactMap { $0 }.joined(separator: " · ")).monospacedDigit()
                        Image(systemName: "chevron.up").font(.caption2.weight(.semibold))
                    }
                    .font(.caption).foregroundStyle(.secondary).padding(.horizontal, 12).frame(width: width, height: 28)
                }
            }
            Spacer(minLength: 0)
        }
    }

    /// ChatThoughtLayout.rise: how far above the front card's top one `depth` behind it starts.
    private func rise(_ depth: Double) -> CGFloat { open ? 32 * depth - 2.2 * depth * depth : 6 * min(depth, 2) }

    private func card(_ index: Int, depth: Double) -> some View {
        let shape = UnevenRoundedRectangle(cornerRadii: .init(topLeading: 20, bottomLeading: 6, bottomTrailing: 20, topTrailing: 20), style: .continuous)
        return Text(thoughts[index]).font(.footnote).foregroundStyle(.secondary)
            .lineLimit(depth > 0 ? 1 : open ? 10 : 3)
            .opacity(open ? 1 - 0.18 * depth : max(0, 1 - 1.6 * depth))
            .padding(.horizontal, 14).padding(.vertical, 9)
            .frame(width: thoughts.count > 1 ? width : nil, alignment: .topLeading)
            .background { shape.fill(Color.canvas).overlay { shape.strokeBorder(Color.secondary.opacity(max(0.15, 0.5 - 0.07 * depth)), lineWidth: 1) } }
            .scaleEffect(x: open ? pow(0.93, depth) : 1 - 0.055 * depth, y: open ? pow(0.93, depth) : 1, anchor: .top)
    }
}

/// A thread scrolled to its end, its rows in the app's order.
struct ThreadScroll<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        ScrollView {
            VStack(spacing: 10) { Spacer(minLength: 60); content; Color.clear.frame(height: 8) }.padding(.horizontal, 16)
        }
        .defaultScrollAnchor(.bottom)
    }
}

/// C6: the agent works on a turn; C6b: its log opened.
struct ChatWorkingScreen: View {
    var log = false
    var body: some View {
        ChatShell {
            ThreadScroll {
                Bubble(text: "Make billing webhook retries idempotent.", user: true)
                Bubble(text: ChatSample.key, user: false)
                Bubble(text: "Also cover invoice.paid — it has a separate handler.", user: true)
            }
        } bottom: {
            VStack(spacing: 0) {
                WorkingRow(open: log)
                if log { UsageLine(); WorkingLog().padding(.bottom, 10) }
                Composer()
            }
        } overlay: { EmptyView() }
    }
}

enum ChatSample {
    static let key = "Stripe retries the same event with a new attempt counter, so a counter-based guard can double-process. I'll key on the event id instead and persist what we've seen."
}

/// C7: the thoughts between two messages; C7b: the stack opened; C7c: opened and dragged back to an earlier thought;
/// C7d: the agent still thinking, after the user's message.
struct ChatThoughtsScreen: View {
    enum Moment { case closed, open, earlier, live }
    var moment = Moment.closed
    var body: some View {
        ChatShell {
            ThreadScroll {
                Bubble(text: "Which handler runs first for a retried invoice.paid event?", user: true)
                Bubble(text: "The route handler in src/routes/invoices.ts runs first; the shared middleware sees the event after it.", user: false)
                Bubble(text: "Does the guard cover every route?", user: true)
                if moment == .live {
                    ThoughtStack(thoughts: Array(ThoughtStack.sample.prefix(3)), elapsed: nil)
                } else {
                    Bubble(text: "Not yet. Moving it into shared middleware.", user: false)
                    ThoughtStack(open: moment != .closed, front: moment == .earlier ? 4 : nil)
                    Bubble(text: "Now it does, and the billing tests pass.", user: false)
                }
            }
        } bottom: {
            VStack(spacing: 0) {
                if moment == .live { WorkingRow(time: "12s", step: StepLine.sample[1]) }
                Composer()
            }
        } overlay: { EmptyView() }
    }
}

/// C8: an approval in the thread (`ChatApprovalView`), its answers under it.
struct ChatApprovalScreen: View {
    var body: some View {
        ChatShell {
            ThreadScroll {
                Bubble(text: "Make billing webhook retries idempotent.", user: true)
                Bubble(text: ChatSample.key, user: false)
                MessageBubble(user: false) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Allow Bash?").font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                        Text("Can I run this? It opens a browser on mba2; the flake only reproduces headed.")
                        Text("playwright test --headed tests/checkout.spec.ts").font(.terminal(14))
                            .padding(.horizontal, 10).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color("ApprovalCode"), in: RoundedRectangle(cornerRadius: 10))
                    }
                }
                Text("Waiting · 24s").font(.caption).foregroundStyle(.tertiary).frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 6)
                HStack(spacing: 8) {
                    Spacer()
                    answer("Deny"); answer("This session"); answer("Allow", on: true)
                }
            }
        } bottom: { Composer() } overlay: { EmptyView() }
    }

    private func answer(_ title: String, on: Bool = false) -> some View {
        Text(title).font(.subheadline.weight(.semibold)).foregroundStyle(on ? Color.onAccent : .primary)
            .padding(.horizontal, 14).frame(height: 36).background(on ? Color.dispatchPink : Color.chipFill, in: Capsule())
            .overlay { if !on { Capsule().strokeBorder(Color.chipBorder, lineWidth: 0.5) } }
    }
}

/// C9: messages waiting their turn under the working row; C9b: sent while the host was away, kept until it is back.
struct ChatQueuedScreen: View {
    var offline = false
    var body: some View {
        ChatShell {
            VStack(spacing: 0) {
                if offline {
                    HStack(spacing: 8) {
                        Image(systemName: "ellipsis").font(.body.weight(.bold))
                        Text("Reconnecting to mba2").fontWeight(.semibold)
                        Spacer()
                        Text("14s").monospacedDigit().opacity(0.7)
                    }
                    .font(.footnote).foregroundStyle(Color.caution)
                    .padding(.horizontal, 12).frame(height: 28).background(Color.caution.opacity(0.14), in: Capsule())
                    .padding(.horizontal, 16).padding(.top, 2)
                }
                ThreadScroll {
                    Bubble(text: "Make billing webhook retries idempotent.", user: true)
                    if offline {
                        Bubble(text: ChatSample.key, user: false)
                        queued(["Also cover invoice.paid — it has a separate handler."], note: "Queued · sends when mba2 is back")
                    }
                }
            }
        } bottom: {
            VStack(spacing: 0) {
                if !offline {
                    WorkingRow(time: "6s", step: nil)
                    queued(["Also cover invoice.paid — it has a separate handler.", "Add a unit test for the duplicate-event case.",
                            "Then run the full suite and paste the summary"], note: "3 queued · sends after this turn")
                        .padding(.horizontal, 16).padding(.bottom, 12)
                }
                Composer()
            }
        } overlay: { EmptyView() }
    }

    private func queued(_ texts: [String], note: String) -> some View {
        VStack(alignment: .trailing, spacing: 6) {
            ForEach(texts, id: \.self) { Bubble(text: $0, user: true, waiting: true) }
            Text(note).font(.caption).foregroundStyle(.tertiary).padding(.trailing, 6)
        }
    }
}

/// C10: a message's details: the whole message, how the turn went, its changes and its steps; C10b: a step of them, the
/// agent's checklist.
struct ChatDetailsScreen: View {
    var checklist = false
    var body: some View {
        NavigationStack {
            Group { if checklist { list } else { details } }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .background(Color.canvas)
                .navigationTitle(checklist ? "Tool" : "claude")
                .navigationSubtitle(checklist ? "" : "Today, 9:32 AM")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button {} label: {
                            HStack(spacing: 4) {
                                Image(systemName: "chevron.left").font(.body.weight(.semibold))
                                if !checklist { Text("app").font(.body) }
                            }
                            .foregroundStyle(Color.dispatchPink)
                        }
                    }
                    if !checklist {
                        ToolbarItem(placement: .topBarTrailing) { Button {} label: { Image(systemName: "ellipsis") } }
                    }
                }
        }
    }

    private var details: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .top, spacing: 12) {
                    Capsule().fill(Color.dispatchPink.opacity(0.55)).frame(width: 3)
                    Text("Now it does, and the billing tests pass. The guard is one middleware before `express.json`, so both routes go through it.")
                        .font(.subheadline).lineSpacing(3)
                }
                .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 16).padding(.top, 8)
                HStack(spacing: 6) {
                    HStack(spacing: 4) { Image(systemName: "checkmark.circle.fill"); Text("Finished") }.foregroundStyle(Color.added)
                    Text("·").foregroundStyle(.tertiary)
                    Text("9:31 AM – 9:32 AM · 52s").foregroundStyle(.secondary).monospacedDigit()
                }
                .font(.subheadline).padding(16)
                card {
                    fact("Changes") { HStack(spacing: 8) { Text("2 files"); Counts(add: 4, del: 4, font: .subheadline); chevron } }
                    line(16)
                    fact("Model") { Text("fable 5.1 · high") }
                }
                HStack(spacing: 6) { Text("STEPS"); Text("5 · 2 thoughts").foregroundStyle(.tertiary) }
                    .font(.footnote).foregroundStyle(.secondary).padding(.horizontal, 16).padding(.top, 22).padding(.bottom, 7)
                card {
                    step("brain", "The guard keys on the attempt counter"); line(50)
                    step("checklist", "Cover invoice.paid · 2 of 4 done"); line(50)
                    step("doc.text", "src/routes/invoices.ts"); line(50)
                    step("pencil.line", "src/lib/idempotent.ts", add: 2, del: 1); line(50)
                    step("pencil.line", "src/routes/invoices.ts", add: 2, del: 3); line(50)
                    step("brain", "The fixture needs an id per case"); line(50)
                    step("apple.terminal", "pnpm test billing")
                }
                Text("mba2 › app › Billing webhook retries").font(.footnote).foregroundStyle(.secondary).frame(maxWidth: .infinity).padding(.top, 18)
            }
        }
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    HStack(spacing: 5) { Image(systemName: "wrench.and.screwdriver"); Text("TOOL") }
                        .font(.system(.caption, design: .monospaced).weight(.semibold)).foregroundStyle(Color("StepTool"))
                        .padding(.horizontal, 7).frame(height: 26).background(Color("StepTool").opacity(0.14), in: RoundedRectangle(cornerRadius: 7))
                    Text("Steps").font(.subheadline.weight(.semibold))
                    Spacer()
                    Image(systemName: "checkmark.circle").font(.caption).foregroundStyle(Color.added)
                }
                Text("Cover invoice.paid · 2 of 4 done").font(.subheadline).foregroundStyle(.secondary)
            }
            VStack(alignment: .leading, spacing: 8) {
                check("checkmark.circle.fill", "Key the guard on the event id", Color.added, ink: .secondary)
                check("checkmark.circle.fill", "Move it into one middleware", Color.added, ink: .secondary)
                check("circle.dotted.circle", "Cover invoice.paid", .dispatchPink, ink: .primary, bold: true)
                check("circle", "Run the billing tests", .secondary, ink: .primary)
            }
        }
        .padding(16)
    }

    private func check(_ symbol: String, _ text: String, _ tint: Color, ink: Color, bold: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: symbol).foregroundStyle(tint).frame(width: 20)
            Text(text).fontWeight(bold ? .semibold : .regular).foregroundStyle(ink)
        }
        .font(.subheadline)
    }

    private var chevron: some View { Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary) }
    private func line(_ inset: CGFloat) -> some View { Rectangle().fill(Color("Hairline")).frame(height: 0.5).padding(.leading, inset) }

    private func card(@ViewBuilder _ content: () -> some View) -> some View {
        VStack(spacing: 0, content: content).background(Color.raisedRow, in: RoundedRectangle(cornerRadius: 12, style: .continuous)).padding(.horizontal, 16)
    }

    private func fact(_ name: String, @ViewBuilder _ value: () -> some View) -> some View {
        HStack { Text(name).foregroundStyle(.secondary); Spacer(); value() }.font(.subheadline).padding(.horizontal, 16).frame(minHeight: 44)
    }

    private func step(_ symbol: String, _ title: String, add: Int = 0, del: Int = 0) -> some View {
        HStack(spacing: 12) {
            Image(systemName: symbol).font(.subheadline).foregroundStyle(.secondary).frame(width: 22)
            Text(title).font(.terminal(14)).lineLimit(1)
            Spacer(minLength: 0)
            if add + del > 0 { Counts(add: add, del: del, font: .terminal(14)) }
            chevron
        }
        .padding(.horizontal, 16).frame(minHeight: 46)
    }
}
