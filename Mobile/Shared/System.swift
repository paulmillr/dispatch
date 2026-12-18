import CryptoKit
import DispatchCore
import Foundation

/// The iPhone app's `System` (the Mac's is Dispatch/Helper/System.swift, AppKit only): the shared sources ask it for
/// ids, the time and the app's folders. Its ids and times are AppReplay's, as the Mac's are (spec "Replays": a replayed
/// case makes the same ones, per site); outside a case they are live.
enum System {
    /// The iPhone app has no test home or test tools of its own: unit tests run in the simulator's app container.
    static let testing = false

    static let home = URL(fileURLWithPath: NSHomeDirectory())
    static let temporary = FileManager.default.temporaryDirectory
    /// The app bundle, its executable and resources. While a runner tests (Debug, DISPATCH_TEST_ROOT: test/ios.py as
    /// test/xcode.py) the simulator's installed copy, in a container named anew by every install, is seen through one
    /// link in that root: what the app sends names the same path in every run, so recordings replay (the Mac's bundle
    /// is in the checkout, seen through the runner's checkout link).
    static let bundle = installed(Bundle.main.bundleURL)
    static let executable = installed(Bundle.main.executableURL ?? Bundle.main.bundleURL)
    static let resources = installed(Bundle.main.resourceURL ?? Bundle.main.bundleURL)
    private static func installed(_ url: URL) -> URL {
        #if DEBUG
        guard let root = ProcessInfo.processInfo.environment["DISPATCH_TEST_ROOT"] else { return url }
        let bundle = Bundle.main.bundleURL.path, alias = URL(fileURLWithPath: root).appendingPathComponent("installed")
        guard url.path == bundle || url.path.hasPrefix(bundle + "/") else { return url }
        try? FileManager.default.removeItem(at: alias)
        do { try FileManager.default.createSymbolicLink(atPath: alias.path, withDestinationPath: bundle) }
        catch { preconditionFailure("Cannot link the installed bundle (code \((error as NSError).code))") }
        return alias.appendingPathComponent(String(url.path.dropFirst(bundle.count)))
        #else
        return url
        #endif
    }

    static var inherited: [String: String] { ProcessInfo.processInfo.environment }
    static func environment(_ name: String) -> String? {
        if let env = AppEnvironment.current { return env.environment(name) }
        return inherited[name]
    }

    /// Every id the app makes: replay makes the same ones, per site (its file, function and what it is for) in order.
    static func uuid(for key: String = "", _ file: String = #fileID, _ function: String = #function) -> UUID {
        let site = file + ":" + function + "\u{0}" + key
        if let env = AppEnvironment.current { return env.uuid(site: site) }
        return AppReplay.made(site) ?? UUID()
    }

    /// A new key's 32 random bytes: in a case derived from that case's id for this site, as `uuid` is, so a replay
    /// makes the same key it recorded; outside a case the OS's random.
    static func seed(_ file: String = #fileID, _ function: String = #function) -> Data {
        guard let made = AppReplay.made(file + ":" + function + "\u{0}seed") else { return SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) } }
        return withUnsafeBytes(of: made.uuid) { Data(SHA256.hash(data: Data($0))) }
    }

    /// The time (the OS's clock, which replay does not wait for): replay answers the times the recording read at that
    /// site, in order.
    static func date(_ file: String = #fileID, _ function: String = #function) -> Date {
        if let env = AppEnvironment.current { return env.now() }
        return AppReplay.made(kind: "date." + file + ":" + function) { Date() }
    }

    /// iOS's Low Power Mode, which slows host stats sampling (`HostStatistics.cadence`). Debug's `-DispatchLowPower YES`
    /// pins it on for screenshots.
    static var lowPowerMode: Bool {
        if let env = AppEnvironment.current { return env.isLowPowerMode() }
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "DispatchLowPower") { return true }
        #endif
        return ProcessInfo.processInfo.isLowPowerModeEnabled
    }

    /// Builds a platform-live `AppEnvironment` bound to this app container's paths, environment, and power state.
    static func makeAppEnvironment() -> AppEnvironment {
        AppEnvironment(
            clock: SystemClock(),
            ids: RandomIDGenerator(),
            readEnvironment: { ProcessInfo.processInfo.environment[$0] },
            isLowPowerMode: { ProcessInfo.processInfo.isLowPowerModeEnabled },
            supportDirectory: Home.support,
            tempDirectory: temporary,
            resourcesDirectory: resources
        )
    }

    /// Nested test checks share the outer condition's replay checkpoint, as on the Mac.
    @TaskLocal static var polling = false
}

/// Where the iPhone app's own files live, as `Home` (Dispatch/Settings.swift) says for the Mac app.
enum Home {
    static var support: URL { System.home.appendingPathComponent("Library/Application Support/Dispatch") }
}
