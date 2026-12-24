# DispatchProtocol (Swift)

The protocol's messages in Swift (DispatchWire) and the app's end of a local link (DispatchLink), from the same
definitions as the Rust side (`helper/protocol/messages/api/<N>.json`). Swift 6 language mode (strict concurrency),
Swift 6.0 and later, macOS 14 / iOS 17 and later, and Linux. DispatchWire does not import Foundation.

## DispatchWire

- `Api.swift` and `Api+<Part>.swift` are generated from the parts' definitions (helper/protocol/codegen README "The
  parts' definitions"): namespace `Api` (types, `Command`, `Notify`, `Commands` descriptors). helper/protocol/messages'
  build rewrites them when the definitions change, and warns: commit them together, never edit them. `ApiTests` read the
  made-up example part (`Tests/DispatchWireTests/Example.swift`) against the Rust side's bytes.
- The runtime (`Wire.swift`, `Ranges.swift`) is `wire.rs` and `ranges.rs` in Swift, by the same rules
  (helper/protocol/messages/README.md "Wire"). Every generated type has one reader (`WireElement`), straight into its
  own form: `decode(bytes)` reads one; nothing is read in place.
- `WireSHA256` uses CryptoKit on Apple platforms and portable rounds elsewhere, so there is no external package.

## DispatchLink

`Helper` (an actor) is the app's whole surface to a helper (spec "How protocol works?"), in envelopes only
(`Api.Envelope`, each after its varint size, back to back; the same bytes both ways):

- `call(Api.Commands.SshOpen.self, params, route:)`: the command's result, typed by its `Api.Commands` descriptor. A
  call that does not end ok throws `LinkError.outcome` with its `Api.Outcome` (an error, unsupported, or one this
  version does not know). Cancelling the calling task tells the helper and throws `CancellationError` at once; the late
  result is ignored.
- `onNotify { notify, route in }`: each `Api.Notify` with its route; one this version does not know is skipped.
- Route 0 is the helper itself; a host it opened is the route `ssh.open` gave back. Calls are numbered from 1, one
  sequence over all routes.
- `serve { command, route in }` answers the helper's own calls (an ssh password, host-key trust), each in a task of its
  own that the helper's cancel cancels. Without a handler, or for a command this version does not know, the answer is
  unsupported.
- Bytes that do not read end the link: calls in flight throw `LinkError.malformed`. When the link ends they throw
  `LinkError.lost`, and so does every later call.
- `Helper(input:output:)` runs over a `dispatch-helper local` process's standard output/input; built with
  `DISPATCH_LINKED_HELPER` (Package.swift), `Helper.linked()` runs the helper in this process through its C entry.

Nothing is held here: state machines live in the helper, and a notification carries the newest state.

## Tests

- `swift test`: the runtime's edges, the example part against the Rust side's bytes, and `Helper` against a scripted
  helper. With `DISPATCH_HELPER` (the binary) also against a real `dispatch-helper local`.
- `conformance/` (Rust): `conformance link LINK_TESTEE WORK` checks the link's envelopes both ways against the Rust
  side.
