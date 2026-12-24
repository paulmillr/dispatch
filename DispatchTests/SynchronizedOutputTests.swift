import Metal
import XCTest
@_spi(Test) import Term
@_spi(Test) import TermApple
@testable import DispatchApp

@MainActor
final class SynchronizedOutputTests: RecordedCase {
    func testRendererKeepsTheLastCompleteFrameDuringSynchronizedOutput() throws {
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        session.setSize(width: 400, height: 120)
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 400, height: 120, mipmapped: false)
        (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
        let target = try XCTUnwrap(session.device.makeTexture(descriptor: descriptor))
        func feed(_ text: String) {
            session.locked { Array(text.utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        }
        func pixels() throws -> Data {
            let commands = try XCTUnwrap(session.render(into: target))
            commands.waitUntilCompleted()
            XCTAssertEqual(commands.status, .completed)
            var bytes = Data(count: 400 * 120 * 4)
            bytes.withUnsafeMutableBytes {
                target.getBytes($0.baseAddress!, bytesPerRow: 400 * 4, from: MTLRegionMake2D(0, 0, 400, 120), mipmapLevel: 0)
            }
            return bytes
        }
        let home = "\u{1b}[2J\u{1b}[H"
        let completeB = home + "COMPLETE FRAME B\r\nRow 1: updated\r\nRow 2: updated"
        feed("\u{1b}[?25l" + home + "COMPLETE FRAME A\r\nRow 1: ready\r\nRow 2: ready")
        let a = try pixels()
        feed("\u{1b}[?2026h" + home + "FRAME B: INCOMPLETE\r\nRow 1: updated")
        XCTAssertTrue(try pixels() == a, "A pending redraw must not replace the complete frame")
        feed(completeB + "\u{1b}[?2026l")
        let b = try pixels()
        XCTAssertNotEqual(b, a)
        feed(completeB)
        XCTAssertTrue(try pixels() == b, "Releasing the hold draws the complete frame")
    }
}
