# In-process SSH transport

This crate supplies ssh.open's in-process transport through the transport interface in `helper/bin`, for the helper
linked into the iPhone app (`helper/linked`, built by `scripts/build-mobile-ssh.py`). It has no SSH engine: with
`--features swift` it calls the app's (Mobile/Transport's Swift SSHEngine) through the C table in
`src/client/engine.rs` (`DispatchSshEngine`, registered by `dispatch_helper_ssh_engine`; the app answers through
`dispatch_ssh_*`, header `helper/protocol/swift/Sources/CDispatchHelper/dispatch_helper.h`). Dependency direction is
`ssh -> helper`; the root helper workspace excludes this separate workspace, so desktop builds and
`cargo test --workspace` never build it. Its third-party crates are `ssh-key` and `signature`, for key inspection
(`src/client/keys.rs`).

The helper keeps the connection layer: ssh.open's questions to the app (host keys as `ssh.trust`, signatures as
`ssh.sign`, prompts), key login plans (direct first where the app's `direct_login` says a key logged in before, then
`login_answered`), the peer's address for UDP, the link, the bootstrap and the panes. The engine does SSH only:
connect, logins, exec and PTY shell channels as one end of a socketpair, key files, close and loss.

Each exec owns one channel. Its nonblocking streams and lease use helper's shared diagnostics, readiness and
completion mechanism. Input EOF half-closes the write direction while retaining replies and status. Closing or
dropping the lease cancels that exec without closing another. Dropping an opening future cancels pending host-key
and authentication futures without answering them (`cancel_connect`), and closes any connection already acquired.

`open` is ssh.open's transports for this build (helper's `ssh::Open`): the in-process one for the `swift` variant,
helper's OpenSSH otherwise. Without the app's `credentials` (tests, the command line) the variant names a private
key file and a known-hosts file (the host's key on a line naming the destination; hashed names are not read). With the feature the crate also builds `dispatch-helper`: helper/bin's command line
(`cli.rs`) with `open`, so its `local` surface opens hosts either way.

From `helper/ssh`, `cargo test --offline --features swift,openssh-engine --lib` runs the C table's calls and
answers; `--test open` runs both backends through helper's shared captured-byte contract on a private loopback SSH
server, the in-process one on `src/openssh-engine.rs`, a test instrument (an engine table over OpenSSH ControlMaster:
Linux has no Swift, and nothing in the app uses it). Tests compare complete bytes and status, bounded binary
diagnostics, input EOF, independent cancellation and explicit release/drop of pending questions. They require `ssh`,
`ssh-keygen` and `sshd`; each fixture supplies its own keys/configuration and owns its child processes. No account SSH
configuration or existing SSH service is used. The engine's own tests, its scripted hostile server among them
(`Tests/SSHEngineTests/Client/DriverHostileTests.swift`), are Swift: Mobile/Transport/README.md.

On Linux the live `open` tests also require Python 3, `unshare`, `mount` and enabled user/PID/mount namespaces. Each test runs in its own PID
namespace: ending or panicking kills every descendant, including UDP helpers that detach from SSH's process group.
Its private group file contains only the mapped group, so sshd's PTY ownership does not use an unmapped host group.
Its PID1 reaps detached helpers while the test runs. The namespace owner is killed if its test runner dies. A real detached UDP helper verifies socket release after both
successful and panicking owners. Normal close and no-process-left assertions still check graceful shutdown.
Fixture constructors require `fixture::isolated` before starting a server, so a new Linux live test cannot silently
skip its process ownership guard. The lib tests that start these fixtures use the same guard.

The `open` test (`src/open.test.rs`) makes ssh.open through the app's surface (the link's envelopes) over each transport
to that server, with this crate's own `dispatch-helper` as the payload: installed in the host's cache and run there as
`local`; the route on ssh's channel, on UDP (its udp.open's server, the same surface: every ssh connection ends), and on
the channel again when UDP does not come up (a server that never answers, a slow start: the fallback waits as long as
the start took); on each, a udp.open and udp.close relayed to the host and answered there, and calls far past what is
kept in flight answered; each route carrying what host its helper says it is (ssh.host, here this machine and account)
(on the channel paced by heartbeats both ways, which the app never sees); ssh.close closing the route, no host process
left after. A cancel during an opening (to a server that accepts and never speaks) ends its ssh at once, over either
transport.

`DISPATCH_TRANSPORT` picks the host link's transport: `auto` (also unset) tries UDP and stays on ssh's channel when it
does not come up; `ssh` never tries UDP; `udp` requires it: an unsuccessful UDP negotiation, a host where no helper
starts, or a host address this side cannot tell returns an error instead of a channel route, and an explicit pipe
request conflicts with this setting (multi-hop is ssh by design). The live strict test checks a real UDP
route after every SSH connection ends, then a non-answering UDP server that must fail with no usable route. Pane
launch and plain terminal drawing tests inherit the same setting. The route result and pane's opened notification
carry the actual transport and why it is ssh (`udp blocked`, `multi-hop` through a ProxyCommand jump); an attached
launcher's later decision updates the state. With `--features capture`, a recording helper's host records from its
first instruction (its link record opens before the relay's ssh.host and udp.open), and its UDP server read exactly
the datagrams the viewer sent and sent what the viewer read. A NAT'd host (an unreachable address of its own in SSH_CONNECTION,
listening on every address) still comes up on UDP, for ssh.open and the plain CLI alike.

The bootstrap itself is helper/bin's (`bootstrap.rs`), shared with `dispatch-helper ssh`. Local process providers
also need their compilation gate before an iOS link (and the C entry its in-process transport); this crate does not
claim that gate is complete.
