import DispatchCore
import UIKit
import XCTest
@testable import DispatchMobile

final class TerminalSchemePolicyTests: XCTestCase {
    func testAmbiguousSchemesHaveAGroupOnEachSideAndKeepShortColors() {
        let scheme = TerminalSchemes.parse("background=\"#aaa\"\nforeground=#fff\npalette=1=#f00", file: "Example")
        XCTAssertNil(scheme.side)
        XCTAssertEqual(scheme.background, .init(170, 170, 170))
        XCTAssertEqual(scheme.accents, [.init(255, 0, 0)])
        XCTAssertTrue(SchemeGroup.dark.contains(scheme.group(light: false)))
        XCTAssertTrue(SchemeGroup.light.contains(scheme.group(light: true)))
        XCTAssertEqual(scheme.group(light: false), .neon)
        XCTAssertEqual(scheme.group(light: true), .offWhite)
    }
}

/// The app in a terminal scheme's colours (`SchemeColors`), over every scheme the app has.
@MainActor
final class SchemeColorsTests: XCTestCase {
    private func resolve(_ color: UIColor, _ scheme: SchemeColors?, dark: Bool) -> UIColor {
        color.resolvedColor(with: UITraitCollection { traits in
            traits.userInterfaceStyle = dark ? .dark : .light
            traits[SchemeColorsTrait.self] = AppSchemes(dark: scheme, light: scheme)
        })
    }

    private func rgba(_ color: UIColor) -> [Double] {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        color.getRed(&r, green: &g, blue: &b, alpha: &a)
        return [r, g, b, a].map { (Double($0) * 1000).rounded() / 1000 }
    }

    /// Opaque colours only.
    private func contrast(_ a: UIColor, _ b: UIColor) -> Double {
        let (a, b) = (rgba(a), rgba(b))
        return SchemeAudit.ratio((a[0], a[1], a[2]), (b[0], b[1], b[2]))
    }

    private var schemes: [SchemeColors] { TerminalSchemes.all().compactMap { SchemeColors.current(file: $0.file) } }

    /// Dispatch, Dispatch Night and Dispatch Darkroom look as they always did: every name is the catalog's own colour.
    func testDispatchsOwnSchemesKeepTheCatalogsColours() {
        for file in TerminalSchemes.own + TerminalSchemes.retired { XCTAssertNil(SchemeColors.current(file: file), file) }
        XCTAssertNil(SchemeColors.current(file: nil))
        XCTAssertNil(SchemeColors.current(file: "no such scheme"))
        for role in SchemeColors.Role.allCases {
            for dark in [true, false] {
                XCTAssertEqual(rgba(resolve(.dispatch(role.rawValue), nil, dark: dark)),
                               rgba(resolve(.catalog(role.catalogName), nil, dark: dark)), "\(role), dark \(dark)")
            }
        }
    }

    func testAnotherSchemeRedrawsTheAppOnItsOwnSideOnly() throws {
        let nord = try XCTUnwrap(SchemeColors.current(file: "Nord"))
        XCTAssertTrue(nord.dark)
        XCTAssertEqual(rgba(resolve(.dispatch("Canvas"), nord, dark: true)), rgba(UIColor(red: 0x2e / 255, green: 0x34 / 255, blue: 0x40 / 255, alpha: 1)))
        XCTAssertEqual(rgba(resolve(.dispatch("AccentColor"), nord, dark: true)), rgba(UIColor(red: 0x81 / 255, green: 0xa1 / 255, blue: 0xc1 / 255, alpha: 1)),
                       "the app's tint is the scheme's blue")
        XCTAssertEqual(rgba(resolve(.dispatch("ChatAccent"), nord, dark: true)), rgba(UIColor(red: 0xb4 / 255, green: 0x8e / 255, blue: 0xad / 255, alpha: 1)),
                       "chat's marks are its magenta")
        for role in SchemeColors.Role.allCases {
            XCTAssertEqual(rgba(resolve(.dispatch(role.rawValue), nord, dark: false)),
                           rgba(resolve(.catalog(role.catalogName), nil, dark: false)), "\(role): a dark scheme in light mode")
        }
    }

    /// Whatever the scheme: the accent shows, its text reads, states stay legible, a card differs from the canvas.
    func testEverySchemeIsLegible() throws {
        XCTAssertGreaterThan(schemes.count, 80)
        for scheme in schemes {
            let canvas = try XCTUnwrap(scheme[.canvas]), accent = try XCTUnwrap(scheme[.accent]), own = try XCTUnwrap(scheme[.codeInk])
            // A scheme whose own text is fainter than a floor cannot do better than its text.
            let most = contrast(own, canvas) - 0.05
            let chat = try XCTUnwrap(scheme[.chatAccent])
            XCTAssertGreaterThanOrEqual(contrast(accent, canvas), min(3, most), "\(scheme.file): accent")
            XCTAssertGreaterThanOrEqual(contrast(chat, canvas), min(3, most), "\(scheme.file): chat's accent")
            XCTAssertGreaterThanOrEqual(contrast(try XCTUnwrap(scheme[.onAccent]), accent), 4.5, "\(scheme.file): text on the accent")
            XCTAssertGreaterThanOrEqual(contrast(try XCTUnwrap(scheme[.onChatAccent]), chat), 4.5, "\(scheme.file): text on chat's accent")
            for (role, ratio) in SchemeColors.Role.kept {
                XCTAssertGreaterThanOrEqual(contrast(try XCTUnwrap(scheme[role]), canvas), min(ratio, most), "\(scheme.file): \(role)")
            }
            XCTAssertNotEqual(rgba(try XCTUnwrap(scheme[.groupedRow])), rgba(canvas), "\(scheme.file): cards")
            for role in SchemeColors.Role.allCases { XCTAssertNotNil(scheme[role], "\(scheme.file): \(role)") }
        }
    }
}
