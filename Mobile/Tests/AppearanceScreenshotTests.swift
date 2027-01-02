import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The screens the app's demo launches do not reach on their own, in light and dark: the diff viewer (M5d), the code
/// composer (M5e), an opened step's command block (M5f) and the terminal (M6a), drawn in an iPhone 17 sized window and attached to the result bundle
/// (`<screen>-<scheme>`). The terminal keeps its own dark theme in light; its capsule follows the terminal.
@MainActor
final class AppearanceScreenshotTests: RecordedCase {
    private var window: UIWindow?

    override func tearDownCase() async throws { try await AppReplay.retire {
        window?.isHidden = true
        window = nil
    } }

    private func shoot(_ name: String, _ view: some View, settle: Duration = .milliseconds(600)) async throws {
        for (scheme, style) in [("light", UIUserInterfaceStyle.light), ("dark", .dark)] {
            let found = await TestSupport.windowScene()
            let scene = try XCTUnwrap(found)
            let window = UIWindow(windowScene: scene)
            window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
            window.overrideUserInterfaceStyle = style
            window.rootViewController = UIHostingController(rootView: view.background(Color.canvas))
            window.makeKeyAndVisible()
            self.window = window
            try await Task.sleep(for: settle)
            let format = UIGraphicsImageRendererFormat.preferred()
            format.preferredRange = .standard
            let image = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
                _ = window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            let attachment = XCTAttachment(image: image)
            attachment.name = "\(name)-\(scheme)"
            attachment.lifetime = .keepAlways
            add(attachment)
            window.isHidden = true
        }
    }

    func testCodeScreens() async throws {
        try await shoot("M5d", NavigationStack { DiffView(model: CodeDemo.model()) })
        struct Composer: View {
            @State var text = CodeDemo.draft
            @FocusState var focused: Bool
            var body: some View {
                VStack { Spacer(); CodeComposer(text: $text, placeholder: "Message", working: false, focus: $focused, send: {}, stop: {}) }
            }
        }
        try await shoot("M5e", Composer())
    }

    func testStepBlocks() async throws {
        let command = #"sed -n 1,60p scripts/fixture.py; grep -n "subject" scripts/fixture.py"#
        let output = (1...40).map { "  \($0)  a fixture line long enough to go on past the right edge of a phone" }.joined(separator: "\n")
        try await shoot("M5f", ScrollView {
            VStack(spacing: 14) {
                ChatStepCommandBlock(command: command, output: ("def main():\n    return 0\n", "text"))
                ChatStepCommandBlock(command: "python3 scripts/fixture.py --check", output: (output + "\nValueError: broken fixture\n", "text"), failed: true)
                ChatStepCommandBlock(command: "make lint")
            }.padding(16)
        })
    }

    func testTerminal() async throws {
        let output = Data(String(repeating: "\r\n", count: 60).utf8) + TerminalFixtures.viteDev
        let terminal = try await TestSupport.fixtureTerminal()
        try await terminal.output(output)
        try await shoot("M6a", TerminalSegmentView(feed: terminal.feed), settle: .seconds(1))
    }
}
