import SwiftUI

/// A plain SSH host (docs/ios.md, Plain SSH: no helper, so no server's spaces) in Spaces' headers: "Plain SSH" in a small
/// grey chip. Every other host's spaces are tmux's, which its stats sheet says.
struct PlainSSHMark: View {
    var body: some View {
        Text(HostSummary.plainSSH)
            .font(.caption.monospaced().weight(.medium))
            .foregroundStyle(.secondary)
            .textCase(nil)
            .lineLimit(1)
            .fixedSize()
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(Color.chipFill, in: Capsule())
            .accessibilityLabel(HostSummary.plainSSH)
    }
}
