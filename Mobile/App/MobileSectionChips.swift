import SwiftUI

/// The root's sections as chips under its title, pinned with the bar over each section's list: Spaces and Agents, the
/// shown one filled with the app tint, Agents with the count of conversations that need the user (as the app icon's
/// badge). Without their glyphs where a narrow sidebar or large text leaves too little room, then scrolling sideways.
struct MobileSectionChips: View {
    @Binding var section: MobileSection
    let needsYou: Int

    var body: some View {
        ViewThatFits(in: .horizontal) {
            chips(glyphs: true)
            chips(glyphs: false)
            ScrollView(.horizontal) { chips(glyphs: false) }.scrollIndicators(.hidden).scrollClipDisabled()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.bottom, 3)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Show")
        .accessibilityIdentifier("sections")
    }

    private func chips(glyphs: Bool) -> some View {
        HStack(spacing: 8) {
            ForEach(MobileSection.allCases) { chip($0, glyph: glyphs) }
        }
        .fixedSize()
    }

    private func chip(_ item: MobileSection, glyph: Bool) -> some View {
        let on = item == section
        let count = item == .agents ? needsYou : 0
        return Button { section = item } label: {
            HStack(spacing: 5) {
                if glyph { Image(systemName: item.chipSymbol).font(.caption.weight(.semibold)) }
                Text(item.title).font(.subheadline.weight(.semibold))
                if count > 0 {
                    Text("\(count)")
                        .font(.caption2.weight(.bold))
                        .monospacedDigit()
                        .foregroundStyle(.white)
                        .padding(.horizontal, 5)
                        .frame(minWidth: 16, minHeight: 16)
                        .background(Color.stateUnread, in: Capsule())
                }
            }
            .lineLimit(1)
            .foregroundStyle(on ? Color.onAccent : .primary)
            .padding(.horizontal, 12)
            .frame(minHeight: 34)
            // Filled under clear glass: the glass's tint followed a choice only once its own animation ended, so the
            // label was already dark on untinted glass for a moment.
            .background { if on { Capsule().fill(Color.dispatchPink) } }
            .glassEffect(.regular.interactive(), in: Capsule())
            .contentShape(.hoverEffect, Capsule())
            .hoverEffect(.highlight)
            // A 44 point target around the 34 point capsule.
            .padding(.vertical, 5)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(item.title)
        .accessibilityValue(count > 0 ? "\(count) need you" : "")
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}
