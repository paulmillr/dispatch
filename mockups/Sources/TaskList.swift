import SwiftUI

// The working row while the agent works through a checklist (`ChatWorkingRow.checklist`): its progress, a segment per step,
// the step the agent is on over how many are done, and opened the whole list before the log.

struct TaskStep: Identifiable {
    enum State { case done, current, open }
    let id: Int
    let text: String
    let state: State

    static let sample: [TaskStep] = [
        "Key the guard on Stripe's event id", "Move the guard into one middleware", "Cover the invoice.paid handler",
        "Add a test for the duplicate event", "Run the billing tests and write up the change",
    ].enumerated().map { .init(id: $0, text: $1, state: $0 < 2 ? .done : $0 == 2 ? .current : .open) }
}

extension TaskStep.State {
    var symbol: String { switch self { case .done: "checkmark.circle.fill"; case .current: "circle.dotted.circle"; case .open: "circle" } }
    var tint: Color { switch self { case .done: .added; case .current: .dispatchPink; case .open: .secondary } }
    var bar: Color { switch self { case .done: .added; case .current: .dispatchPink; case .open: .secondary.opacity(0.3) } }
}

/// The list itself, a mark per step, as message details draw it.
struct TaskRows: View {
    var spacing: CGFloat = 10
    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(TaskStep.sample) { step in
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Image(systemName: step.state.symbol).foregroundStyle(step.state.tint).frame(width: 18)
                    Text(step.text).fontWeight(step.state == .current ? .semibold : .regular)
                        .foregroundStyle(step.state == .done ? Color.secondary : .primary)
                    Spacer(minLength: 0)
                }
                .font(.footnote)
            }
        }
    }
}

struct TaskSegments: View {
    var height: CGFloat = 4
    var body: some View {
        HStack(spacing: 3) { ForEach(TaskStep.sample) { Capsule().fill($0.state.bar) } }.frame(height: height)
    }
}

/// The working row with a checklist: its hairline is the progress, its line the step the agent is on. Opened, the list says
/// that step itself, and the line the activity.
struct TaskWorkingRow: View {
    var open = false
    var body: some View {
        VStack(spacing: 0) {
            TaskSegments(height: 3).padding(.horizontal, 16)
            HStack(spacing: 8) {
                WorkingGlyph()
                VStack(alignment: .leading, spacing: 1) {
                    if open {
                        HStack(spacing: 8) {
                            Text("thinking").fontWeight(.semibold).foregroundStyle(Color("ShimmerBase"))
                            Text("·").foregroundStyle(.tertiary)
                            Text("48s").monospacedDigit().foregroundStyle(.secondary)
                        }
                        .font(.subheadline)
                        Text("2 of 5 done").font(.footnote).foregroundStyle(.secondary)
                    } else {
                        Text("Cover the invoice.paid handler").font(.subheadline.weight(.semibold)).foregroundStyle(Color("ShimmerBase")).lineLimit(1)
                        HStack(spacing: 5) { Text("2 of 5 done"); Text("·").foregroundStyle(.tertiary); Text("48s") }
                            .font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 4)
                if open { LimitShare(share: 0.64, label: "64%") }
                disc { RoundedRectangle(cornerRadius: 2).fill(Color.primary.opacity(0.85)).frame(width: 9, height: 9) }
                disc { Image(systemName: open ? "chevron.down" : "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.secondary) }
            }
            .frame(minHeight: 52).padding(.horizontal, 16)
            if open {
                UsageLine()
                TaskRows(spacing: 9).padding(.horizontal, 16).padding(.bottom, 8)
                Rectangle().fill(Color("Hairline")).frame(height: 0.5).padding(.horizontal, 16)
                WorkingLog(agents: false).padding(.bottom, 8)
            }
        }
        .padding(.bottom, 4)
    }

    private func disc(@ViewBuilder _ content: () -> some View) -> some View {
        content().frame(width: 28, height: 28).background(Color.chipFill, in: Circle())
    }
}

/// C6c: the working row with a checklist; C6d: opened.
struct TaskListScreen: View {
    var open = false
    var body: some View {
        ChatShell {
            ThreadScroll {
                Bubble(text: "Make billing webhook retries idempotent.", user: true)
                Bubble(text: ChatSample.key, user: false)
                Bubble(text: "Also cover invoice.paid — it has a separate handler.", user: true)
            }
        } bottom: {
            VStack(spacing: 0) {
                TaskWorkingRow(open: open)
                Composer()
            }
        } overlay: { EmptyView() }
    }
}
