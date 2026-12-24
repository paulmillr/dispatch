# In-process SSH transport

`ssh.open`'s in-process transport, through the transport interface of `helper/bin`, for the helper linked into the
iPhone app (`helper/linked`, built by `scripts/build-mobile-ssh.py`). It has no SSH engine: with `--features swift` it
calls the app's (Mobile/Transport's Swift SSHEngine) through the C table in `src/client/engine.rs`
(`DispatchSshEngine`, registered by `dispatch_helper_ssh_engine`; the app answers through `dispatch_ssh_*`, header
`helper/protocol/swift/Sources/CDispatchHelper/dispatch_helper.h`). The crate depends on the helper, never the
reverse, and it is a workspace of its own: desktop builds and `cargo test --workspace` never build it.

- **The engine does SSH only**: connect, logins, exec and PTY shell channels as one end of a socketpair, key files,
  close and loss.
- **The helper keeps the connection layer**: `ssh.open`'s questions to the app (host keys as `ssh.trust`, signatures
  as `ssh.sign`, prompts), key login plans (direct first where the app's `direct_login` says a key logged in before,
  then `login_answered`), the peer's address for UDP, the link, the bootstrap and the panes.
- **Hardware keys** stay open between a client's logins only while the app holds that client
  (`SshOpenParams.client`, `dispatch_helper_ssh_client`; `src/client/keys.rs` `Held`).
- **Key inspection** (`src/client/keys.rs`) is this crate's own code, framing only: `public.rs` reads public keys,
  `private.rs` `openssh-key-v1` files. No package comes from a registry. A key's arithmetic is asked of the system:
  the engine checks a file's passphrase and that an ECDSA or RSA private number is its public key's. The public key of
  an Ed25519 seed is CryptoKit's on the phone (`src/cryptokit.swift`) and `ed25519.rs`'s where there is no engine
  (tests, replay); the phone's build leaves `ed25519.rs` out. `src/client/vectors.test.rs` holds the expected answers,
  case by case.
- **Each exec owns one channel.** Input EOF half-closes the write direction and keeps replies and status. Closing or
  dropping the lease cancels that exec without closing another. Dropping an opening cancels its pending host-key and
  authentication questions without answering them (`cancel_connect`), and closes a connection already made.
- **`open`** is this build's `ssh::Open`: in-process for the `swift` variant, OpenSSH otherwise. Without the app's
  `credentials` (tests, the command line) the variant names a private key file and a known-hosts file; hashed names
  are not read. With the feature the crate also builds `dispatch-helper`, `helper/bin`'s command line with this
  `open`.

The bootstrap, `DISPATCH_TRANSPORT` and the move to UDP are `helper/bin`'s: helper/bin/README.md, "Hosts over ssh".
`helper/linked` compiles the helper without its `local` feature, so nothing that starts a process is in the phone's
library.

## Tests

From `helper/ssh`:

```sh
cargo test --offline --features swift,openssh-engine --lib           # the C table's calls and answers, keys
cargo test --offline --features swift,openssh-engine --test open     # ssh.open over both transports, a private sshd
```

- `open` makes `ssh.open` through the app's surface, with this crate's `dispatch-helper` as the payload: the route on
  ssh's channel, on UDP, and back on the channel when UDP does not come up; cancelling an opening; closing a route
  with no host process left; `DISPATCH_TRANSPORT=udp` failing rather than falling back.
- The in-process transport runs there on `src/openssh-engine.rs`, a test instrument (an engine table over OpenSSH
  ControlMaster): Linux has no Swift, and nothing in the app uses it. The engine's own tests are Swift:
  Mobile/Transport/README.md.
- They need `ssh`, `ssh-keygen` and `sshd`. Each fixture has its own keys and configuration; no account SSH
  configuration or running SSH service is used.
- On Linux the live tests also need Python 3, `unshare`, `mount` and user, PID and mount namespaces. Each runs in its
  own PID namespace, so a panic kills every descendant, detached UDP helpers too. Fixture constructors require
  `fixture::isolated` before starting a server, so a new test cannot skip that guard.
