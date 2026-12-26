import Foundation
import XCTest
@testable import DispatchCore

final class FileTextFormatTests: XCTestCase {
    private func assertKept(_ bytes: [UInt8], _ text: String, _ format: FileTextFormat, line: UInt = #line) throws {
        let read = try XCTUnwrap(FileTextFormat.read(Data(bytes)), line: line)
        XCTAssertEqual(read.text, text, line: line)
        XCTAssertEqual(read.format, format, line: line)
        XCTAssertEqual(format.bytes(read.text), Data(bytes), line: line)
    }

    func testBytesComeBackAsTheyWere() throws {
        try assertKept([], "", .init())
        try assertKept(Array("a\nb".utf8), "a\nb", .init())
        try assertKept(Array("a\r\nb\r\n".utf8), "a\nb\n", .init(crlf: true))
        try assertKept([0xEF, 0xBB, 0xBF, 0x61], "a", .init(encoding: .utf8BOM))
        try assertKept([0xFF, 0xFE, 0x61, 0, 0x0D, 0, 0x0A, 0], "a\n", .init(encoding: .utf16LE, crlf: true))
        try assertKept([0xFE, 0xFF, 0, 0x61], "a", .init(encoding: .utf16BE))
        try assertKept([0x63, 0x61, 0x66, 0xE9, 0x0A], "café\n", .init(encoding: .latin1))
        // Mixed endings stay in the text: nothing about them is guessed.
        for mixed in ["a\r\nb\n", "a\rb", "a\n\r\nb", "a\r\n\r"] { try assertKept(Array(mixed.utf8), mixed, .init()) }
    }

    func testWhatCannotBeWrittenBackIsNotEdited() {
        XCTAssertNil(FileTextFormat.read(Data([0x61, 0, 0x62])))
        XCTAssertNil(FileTextFormat.read(Data([0xFF, 0xFE, 0x61])))
        XCTAssertNil(FileTextFormat.read(Data([0xFF, 0xFE, 0x00, 0xD8])), "half a surrogate pair")
        XCTAssertNil(FileTextFormat(encoding: .latin1).bytes("5 €"))
        XCTAssertEqual(FileTextFormat(crlf: true).bytes("a\r\nb\n"), Data("a\r\nb\r\n".utf8), "a pasted CRLF is not doubled")
    }
}

final class FileIndentTests: XCTestCase {
    private func apply(_ change: FileTextChange, to text: String) -> String {
        (text as NSString).replacingCharacters(in: change.range, with: change.text)
    }

    func testTheUnitIsTheFilesOwn() {
        XCTAssertEqual(FileIndent.unit(of: ""), "    ")
        XCTAssertEqual(FileIndent.unit(of: "a:\n\tb\n\tc\n"), "\t")
        XCTAssertEqual(FileIndent.unit(of: "a {\n  b {\n    c\n  }\n}\n"), "  ")
        XCTAssertEqual(FileIndent.unit(of: "/*\n * a\n * b\n */\nif x {\n    y\n}\n"), "    ")
    }

    func testReturnKeepsTheIndentation() {
        let text = "  \tab"
        XCTAssertEqual(FileIndent.newline(in: text as NSString, selection: NSRange(location: 5, length: 0)),
                       .init(range: NSRange(location: 5, length: 0), text: "\n  \t", selection: NSRange(location: 9, length: 0)))
        // Within the indentation: only as deep as the caret stood.
        XCTAssertEqual(FileIndent.newline(in: text as NSString, selection: NSRange(location: 1, length: 0)).text, "\n ")
        XCTAssertEqual(FileIndent.newline(in: "", selection: NSRange()).text, "\n")
    }

    func testTabFillsToTheStopAndShiftsLines() {
        XCTAssertEqual(FileIndent.indent(in: "abc", selection: NSRange(location: 1, length: 0), unit: "    ").text, "   ")
        XCTAssertEqual(FileIndent.indent(in: "abc", selection: NSRange(location: 1, length: 1), unit: "\t").text, "\t")
        let text = "a\n\nb\nc"
        // Up to c's start: c stays, and an empty line gets no spaces.
        let change = FileIndent.indent(in: text as NSString, selection: NSRange(location: 0, length: 5), unit: "  ")
        XCTAssertEqual(apply(change, to: text), "  a\n\n  b\nc")
        XCTAssertEqual(change.selection, NSRange(location: 0, length: 8))
    }

    func testShiftTab() throws {
        let text = "    a\n\tb\n c"
        let change = try XCTUnwrap(FileIndent.outdent(in: text as NSString, selection: NSRange(location: 2, length: 8), unit: "  "))
        XCTAssertEqual(apply(change, to: text), "  a\nb\nc")
        let caret = try XCTUnwrap(FileIndent.outdent(in: "    a", selection: NSRange(location: 5, length: 0), unit: "    "))
        XCTAssertEqual(caret.selection, NSRange(location: 1, length: 0))
        XCTAssertNil(FileIndent.outdent(in: "a", selection: NSRange(location: 1, length: 0), unit: "  "))
    }

    func testNames() {
        XCTAssertNil(FileNaming.problem(".env"))
        for name in ["", ".", "..", "a/b", "a\nb", String(repeating: "é", count: 128)] { XCTAssertNotNil(FileNaming.problem(name), name) }
    }
}

/// One file in memory, as the helper keeps it: a save checks the revision, and each write is a new one.
private final class OneFile: FileEditSource, @unchecked Sendable {
    let route: UInt64? = nil
    let hostLabel: String? = nil
    var data: Data?
    var version = 1
    var saves = 0
    /// Thrown by the next save: before it writes, or after (`written`), as a lost answer.
    var failure: FilesSourceError?
    var written = false
    var during: (@MainActor () -> Void)?

    init(_ text: String?) { data = text.map { Data($0.utf8) } }

    var revision: FileRevision {
        FileRevision(kind: .file, size: UInt64(data?.count ?? 0), device: 1, inode: 1, modifiedNs: "\(version)", changedNs: "\(version)")
    }
    func write(_ text: String?) { data = text.map { Data($0.utf8) }; version += 1 }

    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
        guard let data else { throw FilesSourceError.notFound(path) }
        return (data.dropFirst(Int(offset)).prefix(Int(length ?? .max)), self.revision)
    }

    func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
        saves += 1
        if let during { await during() }
        if let failure, !written { self.failure = nil; throw failure }
        if let expected {
            guard self.data != nil else { throw FilesSourceError.notFound(path) }
            guard expected == revision else { throw FilesSourceError.changed(path) }
        } else if self.data != nil { throw FilesSourceError.exists(path) }
        self.data = data
        version += 1
        if let failure { self.failure = nil; throw failure }
        return revision
    }
}

@MainActor final class FileEditTests: XCTestCase {
    private func open(_ file: OneFile) async throws -> FileEdit { try await FileEdit.open("/src/a.txt") { file } }
    private func type(_ text: String, in edit: FileEdit) {
        edit.current = { text }
        edit.edited(text as NSString)
    }
    private func text(_ file: OneFile) -> String? { file.data.map { String(decoding: $0, as: UTF8.self) } }

    func testSaving() async throws {
        let file = OneFile("one\r\n")
        let edit = try await open(file)
        XCTAssertEqual(edit.loaded, "one\n")
        type("two\n", in: edit)
        XCTAssertTrue(edit.savable)
        type("one\n", in: edit)
        XCTAssertFalse(edit.dirty, "undone")
        let unchanged = await edit.save()
        XCTAssertTrue(unchanged)
        XCTAssertEqual(file.saves, 0)
        type("two\n", in: edit)
        let saved = await edit.save()
        XCTAssertTrue(saved)
        XCTAssertEqual(text(file), "two\r\n")
        XCTAssertFalse(edit.dirty)
        // And again, from the version that save made.
        type("three\n", in: edit)
        let again = await edit.save()
        XCTAssertTrue(again)
        XCTAssertEqual(text(file), "three\r\n")
    }

    func testTypingDuringASaveLeavesMoreToSave() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("two", in: edit)
        file.during = { [weak self] in self?.type("two and more", in: edit) }
        let all = await edit.save()
        XCTAssertFalse(all)
        XCTAssertEqual(text(file), "two")
        XCTAssertTrue(edit.savable)
        file.during = nil
        type("two", in: edit)
        XCTAssertFalse(edit.dirty)
    }

    func testANewVersionReplacesAnUntouchedText() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        file.write("theirs")
        await edit.check()
        XCTAssertEqual(edit.loaded, "theirs")
        XCTAssertEqual(edit.generation, 1)
        XCTAssertNil(edit.notice)
        XCTAssertFalse(edit.dirty)
    }

    func testANewVersionUnderEditsIsNeverReplacedUnasked() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("mine", in: edit)
        file.write("theirs")
        // Without a look first: the save finds out by itself.
        let refused = await edit.save()
        XCTAssertFalse(refused)
        XCTAssertEqual(edit.notice, .changed)
        XCTAssertEqual(text(file), "theirs")
        XCTAssertFalse(edit.savable)
        let saves = file.saves
        let still = await edit.save()
        XCTAssertFalse(still)
        XCTAssertEqual(file.saves, saves)
        edit.keepMine()
        XCTAssertTrue(edit.savable)
        // Another version after the answer is another question.
        file.write("theirs again")
        let later = await edit.save()
        XCTAssertFalse(later)
        XCTAssertEqual(text(file), "theirs again")
        edit.keepMine()
        let kept = await edit.save()
        XCTAssertTrue(kept)
        XCTAssertEqual(text(file), "mine")
    }

    func testReloadTakesTheirs() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("mine", in: edit)
        file.write("theirs")
        await edit.check()
        XCTAssertEqual(edit.notice, .changed)
        XCTAssertEqual(edit.generation, 0)
        await edit.reload()
        XCTAssertEqual(edit.loaded, "theirs")
        XCTAssertFalse(edit.dirty)
        XCTAssertNil(edit.notice)
    }

    func testTouchedButNotChanged() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("mine", in: edit)
        file.write("one")
        await edit.check()
        XCTAssertNil(edit.notice)
        let saved = await edit.save()
        XCTAssertTrue(saved)
        XCTAssertEqual(text(file), "mine")
    }

    func testALostAnswer() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("two", in: edit)
        file.failure = .other(code: "uncertain", message: "No answer")
        file.written = true
        let landed = await edit.save()
        XCTAssertTrue(landed, "the file holds the text: it was written")
        XCTAssertNil(edit.notice)
        type("three", in: edit)
        file.failure = .permissionDenied("/src/a.txt")
        file.written = false
        let refused = await edit.save()
        XCTAssertFalse(refused)
        XCTAssertEqual(edit.notice, .failed("No permission to write a.txt."))
        XCTAssertTrue(edit.savable, "Try Again")
    }

    func testARemovedFileIsMadeAgainOnlyWhenKept() async throws {
        let file = OneFile("one")
        let edit = try await open(file)
        type("mine", in: edit)
        file.write(nil)
        await edit.check()
        XCTAssertEqual(edit.notice, .removed)
        let refused = await edit.save()
        XCTAssertFalse(refused)
        XCTAssertNil(file.data)
        edit.keepMine()
        await edit.check()
        XCTAssertNil(edit.notice, "asked once")
        let made = await edit.save()
        XCTAssertTrue(made)
        XCTAssertEqual(text(file), "mine")
    }

    func testRestoring() async throws {
        let file = OneFile("one")
        let first = file.revision
        let source: @MainActor () -> (any FileEditSource)? = { file }
        let same = try await FileEdit.restore("mine", format: .init(), edited: first, path: "/src/a.txt", source: source)
        XCTAssertTrue(same.savable)
        XCTAssertEqual(same.loaded, "mine")
        file.write("theirs")
        let other = try await FileEdit.restore("mine", format: .init(), edited: first, path: "/src/a.txt", source: source)
        XCTAssertEqual(other.notice, .changed)
        XCTAssertEqual(other.current(), "mine")
        file.write(nil)
        let gone = try await FileEdit.restore("mine", format: .init(crlf: true), edited: first, path: "/src/a.txt", source: source)
        XCTAssertEqual(gone.notice, .removed)
        gone.keepMine()
        let made = await gone.save()
        XCTAssertTrue(made)
        XCTAssertEqual(text(file), "mine")
    }

    func testOnlyTextUpToTheLimit() async throws {
        for data in [Data([0, 1, 2]), Data(repeating: 0x0A, count: Int(FileEdit.limit) + 1),
                     Data(repeating: 0x61, count: FileEdit.lineLimit + 1)] {
            let file = OneFile(nil)
            file.data = data
            do { _ = try await open(file); XCTFail("opened") } catch { XCTAssertTrue(error is FilesSourceError) }
        }
        let latin = OneFile(nil)
        latin.data = Data([0xE9])
        let edit = try await open(latin)
        type("€", in: edit)
        let saved = await edit.save()
        XCTAssertFalse(saved)
        XCTAssertEqual(latin.saves, 0)
        XCTAssertEqual(edit.notice, .failed("Latin-1 cannot hold a character in this text."))
    }
}

final class FileTextTrackingTests: XCTestCase {
    /// Whatever is typed, the starts and the painted colours are those of the same text read anew.
    func testFollowsAnyEdit() {
        var state: UInt64 = 7
        func random(_ below: Int) -> Int {
            state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return Int((state >> 33) % UInt64(max(1, below)))
        }
        let pieces = ["\n", "/*", "*/", "\"", "let ", "x", "9", "\n\n// c\n", "é", " ", "", "", "func f()"]
        let text = NSMutableString(string: "/* a */ let b = \"c\"\nfunc d() { return 1 }\n")
        var tracking = FileTextTracking(text)
        var colours = [SyntaxScanner.Role?](repeating: nil, count: text.length)
        var painted = 0
        for step in 0..<4_000 {
            let start = random(text.length + 1), length = random(3) == 0 ? min(random(7), text.length - start) : 0
            let piece = pieces[random(pieces.count)] as NSString
            text.replaceCharacters(in: NSRange(location: start, length: length), with: piece as String)
            // New characters come in the colour of the one before them.
            colours.replaceSubrange(start..<(start + length), with: [SyntaxScanner.Role?](repeating: start > 0 ? colours[start - 1] : nil,
                                                                                          count: piece.length))
            tracking.edited(NSRange(location: start, length: piece.length), delta: piece.length - length, in: text)
            XCTAssertEqual(tracking.lineStarts, FileTextTracking(text).lineStarts, "step \(step)")
            // Longer text is painted once typing pauses: several edits at once.
            guard random(3) > 0 else { continue }
            let tokens = SyntaxScanner.tokens(text as String, language: "swift", profile: .desktop)
            let change = tracking.paint(tokens)
            for index in change.range.location..<NSMaxRange(change.range) { colours[index] = nil }
            painted += change.tokens.count
            for token in change.tokens { for index in token.range.location..<NSMaxRange(token.range) { colours[index] = token.role } }
            var fresh = [SyntaxScanner.Role?](repeating: nil, count: text.length)
            for token in tokens { for index in token.range.location..<NSMaxRange(token.range) { fresh[index] = token.role } }
            XCTAssertEqual(colours, fresh, "step \(step): \(text)")
            if colours != fresh { return }
            if text.length > 400 { text.setString(""); tracking = FileTextTracking(""); colours = [] }
        }
        XCTAssertGreaterThan(painted, 1_000, "the edits changed colours")
    }

    func testLines() {
        let tracking = FileTextTracking("a\nb\n")
        XCTAssertEqual([0, 1, 2, 3, 4].map(tracking.line(of:)), [1, 1, 2, 2, 3])
        XCTAssertEqual(FileTextTracking("").line(of: 0), 1)
    }
}
