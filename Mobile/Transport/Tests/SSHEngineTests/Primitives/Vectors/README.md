# Primitive test vectors

These test-only resources are loaded by `VectorFiles.swift`. The loader checks each file's SHA-256 before
decoding it. The symmetric cipher and MAC files are unmodified upstream copies. The SSH fixture contains
selected and adapted vectors as described below.

| File | SHA-256 |
| --- | --- |
| `stablelib_chacha20.json` | `8dc3b66cb5b20d3247b6020866f1938a23bfb01d1aefaf74a58f31b0eedc3113` |
| `stablelib_poly1305.json` | `d4d434d82ed36b4a4acc15485a14291cbecbf02aed67e5b3b013e648158041d6` |
| `stablelib_chacha20poly1305.json` | `5b9752192bb80df28929411be425cd01b38c7e392eeebc127f2eb26e6e26e228` |
| `chacha20_poly1305_test.json` | `fe61d25f90e1bde4461d00eafe61049e5f29bd999f36b766df9cda90906ad53d` |
| `ssh-pq-vectors.json` | `1a089b83c0dffa44475a9de03b12008ea152e953761eaf7e362ef71f5b97b4fb` |

## SSH post-quantum tests

`PostQuantumVectorTests` uses data from [noble-post-quantum](https://github.com/paulmillr/noble-post-quantum)
at `6daec8b07df8d830b9d18865fb22557123341a55` (MIT, see `LICENSE-noble-post-quantum.txt`) and its
`test/vectors/acvp-vectors` submodule at `2e9216ceafb854d7bc113088a2f8b043654226a8`. Binary fields use base64.
Dispatch adapted these data on 2026-12-18.

- The National Institute of Standards and Technology (NIST) ACVP-Server release `v1.1.0.43` supplies all 25
  key-generation cases per supported parameter set in `ML-KEM-keyGen-FIPS203` and `ML-DSA-keyGen-FIPS204`.
  Each case keeps its ID, input seed and SHA-256 of the expected raw public key from `internalProjection.json`.
  See `LICENSE-nist.txt` for the NIST notice.
- All ten rows of each Noble `hybrids/test-vectors-MLKEM{768X25519,768P256,1024P384}.json` supply the key
  material, public keys and ciphertexts. The generator verifies each original shared secret with Noble,
  expands the seed, then applies RFC 10042's SSH combiner to the two component secrets. It records a digest
  of message 30, the server value, encoded SSH secret and exchange hash for the transcript in `KeyExchangeTests`.
- Project Wycheproof at `dac1dd4729fd` (Apache 2.0, see `LICENSE-wycheproof.txt`) supplies two additional
  exchanges. Each uses the implicit rejection case `tcId 1` from `mlkem_{768,1024}_test` with the first
  corresponding Noble NIST curve exchange. The generator checks the published fallback secret before combining.
- Wycheproof's `mldsa_{65,87}_sign_seed_test` supplies the first PKCS#8 key for each level. The matching
  `verify_test` files supply cases 1 and 3 (baseline and nonempty context), 18/20 (nonzero hint padding)
  and 84/77 (norm violation), respectively. Case 3 is valid with its original context and must fail under
  SSH's empty context.
- The composite case is generated locally using Noble's deterministic ML-DSA-87 and ECDSA-P384 signers
  and the SSH framing and representative from draft-ietf-sshm-composite-sigs-01. It supplements the live
  OpenSSH check in `MLDSATests`.

To reproduce from the repository root, use the pinned checkout with the submodule and dependencies installed
(Node 22.23.5, @noble/curves 2.4.0, @noble/hashes 2.5.0). Only regeneration uses Node.

```sh
node scripts/import-ssh-pq-vectors.mjs ~/Developer/noble-post-quantum > tmp/ssh-pq-vectors.json
cmp tmp/ssh-pq-vectors.json Mobile/Transport/Tests/SSHEngineTests/Primitives/Vectors/ssh-pq-vectors.json
```

## StableLib vectors, from noble-ciphers

`stablelib_chacha20.json` (5 ChaCha20 streams, original layout: 8-byte nonce, from block 0),
`stablelib_poly1305.json` (32 Poly1305 vectors) and `stablelib_chacha20poly1305.json` (67 RFC 8439 AEAD vectors,
`result` = ciphertext ‖ tag) are `test/vectors/` of @noble/ciphers 2.4.0, commit
`fe4336756e8b352ea520d8bd6e8547552e352189` (https://github.com/paulmillr/noble-ciphers). noble-ciphers names
StableLib (https://github.com/StableLib/stablelib) as their upstream in the file names.

Licence: MIT. noble-ciphers: copyright 2022 Paul Miller, 2016 Thomas Pornin; its licence, as published at that
commit, is `LICENSE-noble-ciphers.txt`. StableLib: MIT, copyright 2016 Dmitry Chestnykh.

`ChaCha20Tests.testLibsodiumStreamCarriesIntoTheHighCounterWord` also takes one expected value, as a Swift literal,
from that commit's `test/arx.test.ts` ("counter oracles", "chacha20orig: libsodium raw stream carries into the high
32 bits"): libsodium's output, pinned there.

## Wycheproof

`chacha20_poly1305_test.json` (325 AEAD tests, `aead_test_schema_v1.json`) is
`testvectors_v1/chacha20_poly1305_test.json` of Project Wycheproof (https://github.com/C2SP/wycheproof) at commit
`65ca494727a52944c204441c860b039e6786b99b` (the file last changed in `e0df04e0c033f2d25c5051dd06230336c7822358`; git
blob `1ad9ff254d1f26f0812a27135fe95769f34adba5`).

Licence: Apache License 2.0; the repository's `LICENSE` at that commit is `LICENSE-wycheproof.txt`. The repository has
no `NOTICE` file.
