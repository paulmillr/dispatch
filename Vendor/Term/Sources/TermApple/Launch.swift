// Machine identity and process locale setup for TermApple sessions.
import Foundation
#if canImport(Darwin)
import Darwin
#else
import Glibc
#endif

public enum Launch {
    /// What a surface reads of the machine (Ghostty: the passwd entry, whether login is quiet, its own executable, the
    /// machine's name OSC 7 accepts file URLs for): the embedder hands it in and decides where it comes from; `current`
    /// reads this machine.
    public struct Machine: Sendable {
        public let name: String?, home: String?, shell: String?, quiet: Bool, executable: String?, host: String
        public let login: Bool
        public init(name: String?, home: String?, shell: String?, quiet: Bool, executable: String?, host: String, login: Bool = true) {
            (self.name, self.home, self.shell, self.quiet, self.executable, self.host, self.login) = (name, home, shell, quiet, executable, host, login)
        }
        /// The passwd entry (os/passwd.zig), ~/.hushlogin, std.process.executablePath, gethostname.
        public static var current: Self {
            let pw = Launch.user()
            let quiet = pw.home.map { Launch.opens($0, directory: true) && access($0 + "/.hushlogin", F_OK) == 0 } ?? false
            var name = [CChar](repeating: 0, count: 256)
            gethostname(&name, 255)
            return .init(name: pw.name, home: pw.home, shell: pw.shell, quiet: quiet, executable: Launch.executable(),
                         host: String(cString: name))
        }
    }

    // MARK: os/locale.zig

    /// Ghostty's process start (ensureLocale), once per process before any Launch: on macOS a
    /// missing LANG comes from the system locale and LANGUAGE from the preferred languages
    /// (gettext's names); a locale the C library rejects falls back to the system's, then en_US.UTF-8.
    public static func ensureLocale() {
        #if os(macOS)
        if (getenv("LANG").map { $0.pointee == 0 } ?? true) {
            let locale = NSLocale.current as NSLocale
            if let lang = locale.languageCode as String?, let country = locale.countryCode {
                setenv("LANG", "\(lang)_\(country).UTF-8", 1)
                let preferred = NSLocale.preferredLanguages.map { gettextName($0) + ".UTF-8" }.joined(separator: ":")
                // Ghostty's 1024-byte buffer (with its NUL): longer lists leave LANGUAGE as it is.
                if !preferred.isEmpty, preferred.utf8.count < 1024 { setenv("LANGUAGE", preferred, 1) }
            }
        }
        #endif
        if setlocale(LC_ALL, "") != nil { return }
        if let lang = getenv("LANG"), lang.pointee != 0 {
            unsetenv("LANG")
            if let v = setlocale(LC_ALL, ""), strcmp(v, "C") != 0 { return }
        }
        if setlocale(LC_ALL, "en_US.UTF-8") != nil { setenv("LANG", "en_US.UTF-8", 1) }
    }

    /// A macOS language name as gettext's (os/i18n.zig canonicalizeLocale: fixZhLocale, then
    /// gnulib's gl_locale_name_canonicalize for macOS: legacy English names, 7-character tags with
    /// a script, dashes to underscores).
    static func gettextName(_ name: String) -> String {
        let parts = name.split(separator: "-", omittingEmptySubsequences: false).map(String.init)
        if parts.count >= 3, parts[0] == "zh" {
            if parts[1] == "Hans" { return parts[2] == "SG" ? "zh_SG" : "zh_CN" }
            if parts[1] == "Hant" { return parts[2] == "MO" ? "zh_MO" : parts[2] == "HK" ? "zh_HK" : "zh_TW" }
        }
        if let legacy = legacyNames[name] { return legacy }
        if name.utf8.count == 7, parts.count >= 2, parts[0].utf8.count == 2 {
            if let tag = languageTags[name] { return tag }
            if let script = scripts[String(name.dropFirst(3))] { return parts[0] + "@" + script }
        }
        return name.replacingOccurrences(of: "-", with: "_")
    }

    static let languageTags = ["az-Latn": "az", "bs-Latn": "bs", "ga-dots": "ga", "kk-Cyrl": "kk", "mn-Cyrl": "mn", "ms-Latn": "ms", "pa-Arab": "pa_PK",
                               "pa-Guru": "pa_IN", "sr-Cyrl": "sr", "tg-Cyrl": "tg", "tk-Cyrl": "tk", "tt-Cyrl": "tt", "uz-Latn": "uz", "yue-Hans": "yue",
                               "zh-Hans": "zh_CN", "zh-Hant": "zh_TW"]
    static let scripts = ["Arab": "arabic", "Cyrl": "cyrillic", "Latn": "latin", "Mong": "mongolian"]
    /// NeXTstep's English language names (gnulib's legacy_table).
    static let legacyNames = [
        "Afrikaans": "af", "Albanian": "sq", "Amharic": "am", "Arabic": "ar", "Armenian": "hy", "Assamese": "as", "Aymara": "ay", "Azerbaijani": "az",
        "Basque": "eu", "Belarusian": "be", "Belorussian": "be", "Bengali": "bn", "Brazilian Portugese": "pt_BR", "Brazilian Portuguese": "pt_BR",
        "Breton": "br", "Bulgarian": "bg", "Burmese": "my", "Byelorussian": "be", "Catalan": "ca", "Chewa": "ny", "Chichewa": "ny", "Chinese": "zh",
        "Chinese, Simplified": "zh_CN", "Chinese, Traditional": "zh_TW", "Chinese, Tradtional": "zh_TW", "Croatian": "hr", "Czech": "cs", "Danish": "da",
        "Dutch": "nl", "Dzongkha": "dz", "English": "en", "Esperanto": "eo", "Estonian": "et", "Faroese": "fo", "Farsi": "fa", "Finnish": "fi",
        "Flemish": "nl_BE", "French": "fr", "Galician": "gl", "Gallegan": "gl", "Georgian": "ka", "German": "de", "Greek": "el", "Greenlandic": "kl",
        "Guarani": "gn", "Gujarati": "gu", "Hawaiian": "haw", "Hebrew": "he", "Hindi": "hi", "Hungarian": "hu", "Icelandic": "is", "Indonesian": "id",
        "Inuktitut": "iu", "Irish": "ga", "Italian": "it", "Japanese": "ja", "Javanese": "jv", "Kalaallisut": "kl", "Kannada": "kn", "Kashmiri": "ks",
        "Kazakh": "kk", "Khmer": "km", "Kinyarwanda": "rw", "Kirghiz": "ky", "Korean": "ko", "Kurdish": "ku", "Latin": "la", "Latvian": "lv",
        "Lithuanian": "lt", "Macedonian": "mk", "Malagasy": "mg", "Malay": "ms", "Malayalam": "ml", "Maltese": "mt", "Manx": "gv", "Marathi": "mr",
        "Moldavian": "mo", "Mongolian": "mn", "Nepali": "ne", "Norwegian": "nb", "Nyanja": "ny", "Nynorsk": "nn", "Oriya": "or", "Oromo": "om",
        "Panjabi": "pa", "Pashto": "ps", "Persian": "fa", "Polish": "pl", "Portuguese": "pt", "Portuguese, Brazilian": "pt_BR", "Punjabi": "pa",
        "Pushto": "ps", "Quechua": "qu", "Romanian": "ro", "Ruanda": "rw", "Rundi": "rn", "Russian": "ru", "Sami": "se_NO", "Sanskrit": "sa",
        "Scottish": "gd", "Serbian": "sr", "Simplified Chinese": "zh_CN", "Sindhi": "sd", "Sinhalese": "si", "Slovak": "sk", "Slovenian": "sl",
        "Somali": "so", "Spanish": "es", "Sundanese": "su", "Swahili": "sw", "Swedish": "sv", "Tagalog": "tl", "Tajik": "tg", "Tajiki": "tg",
        "Tamil": "ta", "Tatar": "tt", "Telugu": "te", "Thai": "th", "Tibetan": "bo", "Tigrinya": "ti", "Tongan": "to", "Traditional Chinese": "zh_TW",
        "Turkish": "tr", "Turkmen": "tk", "Uighur": "ug", "Ukrainian": "uk", "Urdu": "ur", "Uzbek": "uz", "Vietnamese": "vi", "Welsh": "cy", "Yiddish": "yi",
    ]

    // MARK: the system

    /// The passwd entry (os/passwd.zig).
    static func user() -> (name: String?, home: String?, shell: String?) {
        var pw = passwd(), result: UnsafeMutablePointer<passwd>?
        return withUnsafeTemporaryAllocation(of: CChar.self, capacity: 1024) { buf in
            guard getpwuid_r(getuid(), &pw, buf.baseAddress!, buf.count, &result) == 0, result != nil else { return (nil, nil, nil) }
            let s = { (p: UnsafeMutablePointer<CChar>?) in p.map { String(cString: $0) } }
            return (s(pw.pw_name), s(pw.pw_dir), s(pw.pw_shell))
        }
    }

    /// std.process.executablePath: this process's executable, symlinks resolved.
    static func executable() -> String? {
        #if os(macOS)
        var size: UInt32 = 0
        _NSGetExecutablePath(nil, &size)
        var buf = [CChar](repeating: 0, count: Int(size))
        guard _NSGetExecutablePath(&buf, &size) == 0, let real = realpath(buf, nil) else { return nil }
        #else
        guard let real = realpath("/proc/self/exe", nil) else { return nil }
        #endif
        defer { free(real) }
        return String(cString: real)
    }

    /// Opens like Ghostty's openFileAbsolute / openDirAbsolute.
    static func opens(_ path: String, directory: Bool) -> Bool {
        let fd = open(path, O_RDONLY | O_CLOEXEC | (directory ? O_DIRECTORY : 0))
        if fd >= 0 { close(fd) }
        return fd >= 0
    }
}
