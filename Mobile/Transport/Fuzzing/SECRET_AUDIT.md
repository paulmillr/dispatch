# SSHEngine secret lifetime audit

Audited 2026-11-17. It covers the engine's own representations of secrets, not compiler-made stack and register copies,
or copies inside CryptoKit, CommonCrypto, Security, Foundation, the app's UI and the Keychain. What the app and the
linked helper keep is in `docs/security.md` (Secrets in memory). Paths are relative to
`Mobile/Transport/Sources/SSHEngine`.

`SecretBytes` (`Contract/SecretBytes.swift`) owns an allocation, never prints its contents and uses `memset_s` before
freeing it. `wipeBytes` for arrays and `Data` does the same, but works only on uniquely owned storage.

## What is wiped, and what cannot be

- **Shared secret and traffic keys.** Ephemeral randomness, the classical shared secret, the derived keys and their
  digest scratch are `SecretBytes` or wiped (`Crypto/KeyExchangeMethods.swift`, `Crypto/KeyDerivation.swift`). A key
  exchange drops its private keys once it processed the reply, also on failure. Not wipeable: CryptoKit's private keys,
  shared-secret objects, hash state and digests, its `SymmetricKey` traffic and MAC keys, and CommonCrypto's AES
  schedule until `CCCryptorRelease`. They live until a rekey replaces the packet protectors or the connection goes.
- **Private keys, key files and passphrases.** The bridge copies a key file and its passphrase from the helper's
  borrowed bytes into `SecretBytes` (`HelperSSHEngine.swift`, `parse_key`). Armor and DER scratch, the decrypted private
  section, bcrypt's output, seeds, scalars and RSA integers are wiped when parsing ends (`Keys/`). What remains is
  `FileKey`: a CryptoKit private key or a Security `SecKey`, until its last reference goes. Not wipeable: those keys,
  Security's internal copy, and the SHA state bcrypt uses.
- **Passwords and keyboard-interactive answers** arrive as `SecretBytes`. A password stays until the server answers,
  since the credential stands for the attempt in flight; answers stay until the response is sent. The request is built
  with `WireWriter.finishSecret` and its padded plaintext packet is wiped after sealing (`Transport/Framer.swift`); one
  that waits for a key exchange waits as `SecretBytes`. Not wipeable: any string the app or the system made of them
  before.
- **Packets and channel data.** The framer wipes each full plaintext packet, in and out, and the AES-GCM and AES-CTR
  openers their scratch, also on failure. **Not wiped**, as ordinary arrays: the payload the framer returns
  (`InboundMessage`), decoded and queued channel output, the application's input and its queues, normal `WireWriter`
  payloads and the rekey backlog; exec commands and terminal names are `String`s.

Wiping channel data is not a local change: with copy-on-write arrays a wipe can clear a new copy while another owner
keeps the original. It would need move-only byte buffers through the channel API, the decoder, the event queues and the
transport. Avoiding the framework copies would need other crypto implementations.

## Errors and logs

`SecretBytes.description` prints only its byte count. SSHEngine has no logger or print calls. Protocol errors contain
bounded server text or fixed reasons, never a formatted secret; the robustness suite checks secret texts against error
descriptions (`SessionReplayTests`). OS network errors may contain OS text, not SSH plaintext. Fuzz-only
`preconditionFailure` messages use fictional constant credentials.
