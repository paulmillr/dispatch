import DispatchCore
import Foundation
import Darwin
#if DEBUG || DISPATCH_BENCHMARK
import DispatchWire
#endif

struct SSHLaunchRequest: Codable, Sendable {
    var tabID: UUID
    let connectionID: SSHConnectionID
    let shell: SSHShell
    var integrationScope: HostIntegrationScope? = nil
    /// App-observed routing identity, used only for sidebar grouping.
    var presentationScope: HostIntegrationScope? = nil
    var origin: AgentProcess? = nil
    /// OpenSSH master control socket path reported by `dispatch-helper ssh`, if any.
    var controlPath: String? = nil
}

/// The shell wrapper's public spelling delegates to the helper, which owns SSH, consent and the session's lifetime.
enum SSHLauncherCommand {
    static func run(_ args: [String]) -> Int32 {
        let environment = System.inherited
        guard let executable = environment["DISPATCH_SSH_EXECUTABLE"] ?? ShellCommandWrapper.ssh.executable(in: environment),
              !executable.isEmpty else {
            try? FileHandle.standardError.write(contentsOf: Data("ssh is not installed or is missing from PATH.\n".utf8)); return 127
        }
        var directory: ObjCBool = false
        guard FileManager.default.fileExists(atPath: executable, isDirectory: &directory), !directory.boolValue,
              FileManager.default.isExecutableFile(atPath: executable) else { return 127 }
        guard setenv("DISPATCH_SSH_EXECUTABLE", URL(fileURLWithPath: executable).path, 1) == 0 else { return 127 }
        let helper = AppHelper.executable.path
        var pointers = ([helper, "ssh"] + args).map { strdup($0) }; pointers.append(nil)
        defer { pointers.forEach { free($0) } }
        pointers.withUnsafeMutableBufferPointer { _ = execv(helper, $0.baseAddress!) }
        return 127
    }
}

#if DEBUG || DISPATCH_BENCHMARK
/// Stock 0018/0021 change only progress text and staging metadata for these older recordings. The fork stores
/// argument vectors in system.call, not open.command. Index the migrated key in memory; ask the helper for the
/// original exact request so the recorded action frontier, operation order, and result still apply.
enum SSHBootstrapReplayMigration {
    private static let uploadProgress = #"""
    progress() {
      for staged in "$HOME"/.dispatch/bin/versions/*/upload-*/size "${XDG_RUNTIME_DIR:-/nonexistent}"/dispatch/bin/versions/*/upload-*/size; do
        test -f "$staged" || continue
        total=$(cat "$staged" 2>/dev/null)
        case "$total" in ""|*[!0-9]*) continue;; esac
        test "$total" -gt 0 || continue
        got=$(wc -c < "${staged%/size}/dispatch-helper" 2>/dev/null | tr -d " ")
        case "$got" in ""|*[!0-9]*) got=0;; esac
        uploading=$((uploading + 1))
        now=$(date +%s)
        case "$now" in ""|*[!0-9]*) now=0;; esac
        test "$got" = "$seen" || seen=$got grown=$now
        test "$now" -gt 0 && test $((now - grown)) -lt 30 && waited=$((waited - 1))
        if test -z "$since"; then mark=$got since=$now
        elif test $((now - since)) -ge 2; then speed=$(((got - mark) / (now - since))) mark=$got since=$now
        fi
        test "$uploading" -ge 50 || return 0
        test "$got" -le "$total" || got=$total
        filled=$((got * 16 / total)) full= empty= i=0
        while test "$i" -lt 16; do
          if test "$i" -lt "$filled"; then full="${full}━"; else empty="${empty}─"; fi
          i=$((i + 1))
        done
        case $((attempt % 10)) in
          0) spin=⠋;; 1) spin=⠙;; 2) spin=⠹;; 3) spin=⠸;; 4) spin=⠼;; 5) spin=⠴;; 6) spin=⠦;; 7) spin=⠧;; 8) spin=⠇;; *) spin=⠏;;
        esac
        rate= left=
        if test -n "$speed"; then
          if test "$speed" -ge 1048576; then rate=" · $((speed / 1048576)).$((speed % 1048576 * 10 / 1048576)) MB/s"
          else rate=" · $((speed / 1024)) KB/s"; fi
          if test "$speed" -gt 0; then
            left=$(((total - got) / speed))
            if test "$left" -ge 60; then left=" · $((left / 60)) min $((left % 60)) s"; else left=" · $left s"; fi
          fi
        fi
        printf "\033[?7l\r\033[K\033[36m%s\033[0m Installing Dispatch \033[36m%s\033[0m\033[2m%s\033[0m %3s%%  \033[2m%s.%s of %s.%s MB%s%s\033[0m\033[?7h" \
          "$spin" "$full" "$empty" \
          $((got * 100 / total)) $((got / 1048576)) $((got % 1048576 * 10 / 1048576)) \
          $((total / 1048576)) $((total % 1048576 * 10 / 1048576)) "$rate" "$left" >&3
        drawn=1
        return 0
      done
      uploading=0 mark= since= speed= seen=
      test -z "$drawn" || printf "\r\033[K" >&3
      drawn=
    }
    """#
    private static let uploadProgressPoll = #"""
      attempt=0 waited=0 uploading=0 drawn=
      while test ! -e ready && test ! -L ready && test "$waited" -lt 325; do
        sleep 0.2
        attempt=$((attempt + 1)) waited=$((waited + 1))
        progress
      done
      test -z "$drawn" || printf "\r\033[K" >&3
    """#
    private static let credit = #"""
    credit() {
      for staged in "$HOME"/.dispatch/bin/versions/*/upload-*/dispatch-helper "${XDG_RUNTIME_DIR:-/nonexistent}"/dispatch/bin/versions/*/upload-*/dispatch-helper; do
        test -f "$staged" || continue
        got=$(wc -c < "$staged" 2>/dev/null | tr -d " ")
        now=$(date +%s)
        case "$now" in ""|*[!0-9]*) now=0;; esac
        test "$got" = "$seen" || seen=$got grown=$now
        test "$now" -gt 0 && test $((now - grown)) -lt 30 && waited=$((waited - 1))
        return 0
      done
      seen=
    }
    """#
    private static let poll = #"""
      waited=0 seen=
      while test ! -e ready && test ! -L ready && test "$waited" -lt 325; do
        sleep 0.2
        waited=$((waited + 1))
        credit
      done
    """#
    private static let upload = try! NSRegularExpression(pattern: #"(?m)^trap 'rm -f (upload-[a-z0-9-]+)/dispatch-helper; rmdir \1 2>/dev/null' EXIT HUP INT TERM\n(?=\(set -C; cat > '\1/dispatch-helper'\) \|\| fail "upload interrupted"\ntest "\$\(wc -c < '\1/dispatch-helper' \| tr -d ' '\)" = '([0-9]+)' \|\| fail "upload incomplete"$)"#)

    static func input(kind: String, _ encoded: [UInt8]) -> [UInt8]? {
        guard kind == "command" || kind == "fixture.ssh.bootstrap.process" || kind == "value.process.ssh.configuration",
              let wire = Api.SystemValue.decode(encoded), case .map(var fields) = try? SystemValue(wire),
              case .list(var arguments) = fields["arguments"], case .string(let last) = arguments.last else { return nil }
        let shell = "exec /bin/sh -c "
        guard let quoted = last.range(of: shell + "'"), last.hasSuffix("'") else { return nil }
        let prefix = String(last[..<quoted.lowerBound])
        // The policy fixture launches the same generated command after exporting its private HOME or HOME/PATH.
        guard prefix.isEmpty || (kind == "command" && fields["executable"] == .string("/bin/sh")
              && arguments.first == .string("-c") && prefix.hasPrefix("HOME=")
              && (prefix.hasSuffix("; export HOME; ") || prefix.hasSuffix("; export HOME PATH; "))) else { return nil }
        let script = String(last[quoted.upperBound...].dropLast()).replacingOccurrences(of: "'\"'\"'", with: "'")
        guard prefix + shell + ShellQuoting.quote(script) == last else { return nil }
        let migrated: String
        if script.hasPrefix(credit + "\nprepare() {"),
           let wait = script.range(of: "\n" + poll + "\n  test -e ready ||"),
           let prepare = script.range(of: "\nhelper=$(prepare 2>/dev/null)\nif test", range: wait.upperBound..<script.endIndex) {
            // Rebuild solely the generator's fixed fragments. Do not rewrite the user's remote command.
            migrated = uploadProgress + script[script.index(script.startIndex, offsetBy: credit.count)..<wait.lowerBound]
                + "\n" + uploadProgressPoll + "\n  test -e ready ||" + script[wait.upperBound..<prepare.lowerBound]
                + "\nhelper=$(prepare 3>&2 2>/dev/null)\nif test" + script[prepare.upperBound...]
        } else if kind != "value.process.ssh.configuration", script.contains("\nmkdir 'upload-"),
                  let match = upload.firstMatch(in: script, range: NSRange(script.startIndex..., in: script)),
                  let trap = Range(match.range, in: script), let stage = Range(match.range(at: 1), in: script),
                  let size = Range(match.range(at: 2), in: script) {
            let staging = script[stage]
            let replacement = """
            trap 'rm -f \(staging)/dispatch-helper \(staging)/size; rmdir \(staging) 2>/dev/null' EXIT HUP INT TERM
            printf '%s\\n' '\(script[size])' > '\(staging)/size' 2>/dev/null || :
            """ + "\n"
            migrated = script.replacingCharacters(in: trap, with: replacement)
        } else { return nil }
        arguments[arguments.count - 1] = .string(prefix + shell + ShellQuoting.quote(migrated))
        fields["arguments"] = .list(arguments)
        return SystemValue.map(fields).wire.encoded()
    }
}
#endif
