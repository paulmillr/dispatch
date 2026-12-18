# MobileTransport

The iPhone app's SSH engine and its bridge to the helper linked into the app (`helper/linked`). The app opens every
host through the helper's `ssh.open` (`Integration/`: `MobileHostSessionDriver`), a host with its Helper switch off as
an ordinary route whose shells are the helper's panes. The helper is the connection layer and has no SSH engine of its
own: its in-process transport (`helper/ssh`, feature `swift`) calls this package's Swift engine through a C table.
Design decisions and limits: `docs/ios.md`, Transport; what the engine offers and refuses: `docs/security.md`,
Dispatch for iPhone.

## Targets

- `MobileTransport`: the seam (`Sources/MobileTransport/Engine.swift`, upstream 0.1.10's, whose doc comments are the
  contract), the Swift engine's adapter (`SwiftEngine.swift`, `SwiftEngineChannels.swift`, `SwiftEngineSocket.swift`,
  `SwiftEngineErrors.swift`), the wrappers its tests drive (`SSHConnection`, `SSHExec`, `SSHShell`, `SSHKey`), and,
  where the helper is linked (iOS, or `DISPATCH_LINKED_HELPER=1`), `HelperSSHEngine.swift`: the table
  `DispatchSshEngine` (`helper/protocol/swift/Sources/CDispatchHelper/dispatch_helper.h`) the helper calls, answered
  through `dispatch_ssh_*`. Each call of the table runs one seam operation; key logins' memory is the app's
  (`HelperKeyLogins`, below).
- `SSHEngine`: the Swift engine, Apple's frameworks only, no package dependency (`Sources/SSHEngine/README.md`, its
  spec). Local changes include `SSHSession.peerAddress` for the helper's UDP route, the RFC 10042
  NIST hybrids, and ML-DSA host and user signatures.
- Test targets: `SSHEngineTests` (the engine by layer, its scripted hostile server, the parity suite through the
  public API) and `MobileTransportTests` (the API under private sshd daemons, the adapter).
- `Integration/` is not in the package: the app's sources that use it (`MobileHostSessionDriver`, `HostConnection`,
  `HostLinkMapping`, `MobileMux`, `KeyLogins`), built into the iPhone app.

Swift 6 language mode; macOS 26 (for `swift test`) and iOS 26, for CryptoKit's ML-KEM and ML-DSA.

## Key logins

The helper plans a host's key logins and asks the app whether a key goes direct first (`direct_login`: one round trip,
the signed request without the query) and tells it how each fared (`login_answered`). `KeyLogins`
(`Integration/KeyLogins.swift`, upstream 0.1.10's) answers from `key-logins.json` (address, port, user and the key's
fingerprint): a key that logged in there goes direct next time, a refused direct attempt forgets it; without a file
it remembers for the run only; endpoints no saved host names are forgotten (`keep`), and Remove all data removes the
file.

## Building the helper

```sh
python3 scripts/setup-ssh-rust.py                 # the pinned Rust 1.98.1 with the iOS targets
python3 scripts/build-mobile-ssh.py --fetch       # once: the locked crates into build/cargo (network)
python3 scripts/build-mobile-ssh.py               # offline: build/mobile-ssh/DispatchHelper.xcframework
```

The XCFramework holds static libraries for iOS devices, the Apple Silicon simulator and macOS; the app links it from
`build/mobile-ssh` (`project-mobile.yml`). Crates are pinned in `helper/linked/Cargo.lock`; licences:
`THIRD_PARTY_NOTICES.md` and `Mobile/ThirdPartyLicenses/MobileTransport/Dependencies.txt` (regenerate with
`python3 scripts/mobile-transport-licenses.py` after changing the lock file).

## Tests

```sh
cd Mobile/Transport && swift test --scratch-path ../../build/spm                           # on the Mac: the engine
DISPATCH_LINKED_HELPER=1 swift test --scratch-path ../../build/spm-linked                   # with HelperSSHEngine
cd helper/ssh && cargo test --offline --features swift,openssh-engine --lib                # the C table, any host
cd helper/ssh && cargo test --offline --features swift,openssh-engine --test open          # ssh.open, live sshd
```

`Client/DriverHostileTests.swift` runs the engine against a scripted server that misbehaves on purpose: a nested
certificate or an unsigned key as the host key, `EXT_INFO` floods and counts past their input, an oversized packet,
a zero maximum packet size, rekeys with the same key, another key, another algorithm and while a writer waits, and a
service accept held back around direct and queried key logins (a refusal, a connection ending first, no answer).
`ShellTests`, `ExecTests`, `DirectLoginTests`, `HostKeyTests`, `ConnectFailureTests` and `DescriptorTests` drive the
API under private sshd daemons as the current user on loopback. The helper's own tests run its transport over
`src/openssh-engine.rs`, a test instrument (an engine table over OpenSSH: Linux has no Swift): the `open` tests open a
private loopback sshd through the helper with the app's credentials and as plain SSH (its shells' TERM, size, exit
status, close and loss, a refused terminal, what a failed connection says). `LinkedHelperTests` (DispatchMobileTests)
drive the linked helper from the app.

### Post-quantum interoperability tests

The engine suite always exercises all three RFC 10042 exchanges against its scripted server. To also run
the independent checks, set `SSHENGINE_OPENSSL` to an absolute OpenSSL 3.5+ executable path and
`SSHENGINE_PORTABLE` to an absolute OpenSSH build directory with `ssh`, `sshd` and `ssh-keygen` supporting
`ssh-mldsa87-p384`. The daemon needs its matching `sshd-auth` and `sshd-session` at its configured paths.
Run `swift test --filter 'MLDSATests|KeyExchangeTests'` in this directory. OpenSSL encapsulates ML-KEM-1024,
derives the P-384 secret and checks pure signatures both ways. A private loopback sshd verifies composite
logins with and without a public key query and signs the server exchange with a composite host key.
