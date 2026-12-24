# MobileTransport

The iPhone app's SSH engine and its bridge to the helper linked into the app (`helper/linked`). The app opens every
host through the helper's `ssh.open` (`Integration/`: `MobileHostSessionDriver`), a host with its Helper switch off as
an ordinary route whose shells are the helper's panes. The helper is the connection layer and has no SSH engine of its
own: its in-process transport (`helper/ssh`, feature `swift`) calls this package's Swift engine through a C table.
Design decisions and limits: `docs/ios.md`, Transport; what the engine offers and refuses: `docs/security.md`, Dispatch
for iPhone.

## Targets

- `MobileTransport`: the seam (`Sources/MobileTransport/Engine.swift`, whose doc comments are the contract), the Swift
  engine's adapter (`SwiftEngine*.swift`: each operation runs on a task of its own, and two tasks pump each channel's
  socketpair) and, where the helper is linked (iOS, or `DISPATCH_LINKED_HELPER=1`), `HelperSSHEngine.swift`: the table
  `DispatchSshEngine` (`helper/protocol/swift/Sources/CDispatchHelper/dispatch_helper.h`) the helper calls, answered
  through `dispatch_ssh_*`. Each call of the table runs one seam operation; key logins' memory is the app's
  (`HelperKeyLogins`, below).
- `MobileTransportSupport`: the wrappers the tests drive (`SSHConnection`, `SSHExec`, `SSHShell`, `SSHKey`). The app does
  not link it.
- `SSHEngine`: the Swift engine, Apple's frameworks only, no package dependency (`Sources/SSHEngine/README.md`, its
  spec).
- Test targets: `SSHEngineTests` (the engine by layer, its scripted hostile server, the parity suite through the
  public API) and `MobileTransportTests` (the API under private sshd daemons, the adapter).
- `Integration/` is not in the package: the app's sources that use it (`MobileHostSessionDriver`, `HostConnection`,
  `HostLinkMapping`, `MobileMux`, `KeyLogins`), built into the iPhone app.

Swift 6 language mode; macOS 26 (for `swift test`) and iOS 26, for CryptoKit's ML-KEM and ML-DSA.

## Key logins

The helper plans a host's key logins and asks the app whether a key goes direct first (`direct_login`: one round trip,
the signed request without the query) and tells it how each fared (`login_answered`). `KeyLogins`
(`Integration/KeyLogins.swift`) answers from `key-logins.json` (address, port, user and the key's
fingerprint): a key that logged in there goes direct next time, a refused direct attempt forgets it; without a file
it remembers for the run only; endpoints no saved host names are forgotten (`keep`), and Remove all data removes the
file. The policy, with what bars a key for the run, is in `docs/ios.md`, Connection.

## Building the helper

```sh
python3 scripts/setup-ssh-rust.py                 # the pinned Rust 1.100.1 with the iOS targets
python3 scripts/build-mobile-ssh.py               # offline: build/mobile-ssh/DispatchHelper.xcframework
```

The XCFramework holds static libraries for iOS devices, the Apple Silicon simulator and macOS; the app links it from
`build/mobile-ssh` (`project-mobile.yml`). The helper takes no package from a registry (`helper/linked/Cargo.lock`
names only its own packages, checked by `scripts/helper_lock.py` before the build), so nothing is fetched and there
are no crate licences to bundle; the Rust standard library's attribution is in `THIRD_PARTY_NOTICES.md`.

## Tests

```sh
cd Mobile/Transport && swift test --scratch-path ../../build/spm                           # on the Mac: the engine
DISPATCH_LINKED_HELPER=1 swift test --scratch-path ../../build/spm-linked                   # with HelperSSHEngine
cd helper/ssh && cargo test --offline --features swift,openssh-engine --lib                # the C table, any host
cd helper/ssh && cargo test --offline --features swift,openssh-engine --test open          # ssh.open, live sshd
```

`Client/DriverHostileTests.swift` runs the engine against a scripted server that misbehaves on purpose;
`MobileTransportTests` drive the API under private sshd daemons as the current user on loopback. The helper's own tests
run its transport over `src/openssh-engine.rs`, a test instrument (an engine table over OpenSSH: Linux has no Swift),
against a private loopback sshd. `--lib` also holds key inspection's vectors (`src/client/vectors.test.rs`): about
13,000 key files, blobs, lines and damaged inputs with the answer recorded for each; a changed answer fails, and the
file's header lists what differs from the `ssh-key` crate's answers on purpose. `LinkedHelperTests`
(DispatchMobileTests) drive the linked helper from the app.

### Post-quantum interoperability tests

The engine suite always exercises all three RFC 10042 exchanges against its scripted server. To also run
the independent checks, set `SSHENGINE_OPENSSL` to an absolute OpenSSL 3.5+ executable path and
`SSHENGINE_PORTABLE` to an absolute OpenSSH build directory with `ssh`, `sshd` and `ssh-keygen` supporting
`ssh-mldsa87-p384`. The daemon needs its matching `sshd-auth` and `sshd-session` at its configured paths.
Run `swift test --filter 'MLDSATests|KeyExchangeTests'` in this directory. OpenSSL encapsulates ML-KEM-1024,
derives the P-384 secret and checks pure signatures both ways. A private loopback sshd verifies composite
logins with and without a public key query and signs the server exchange with a composite host key.
