# dispatch-protocol-zstd

Dispatch's vendored zstd (`Vendor/Zstd`, PROVENANCE.md there) built into a static library (`build.rs`: its common,
compress and decompress sources, `-O2 -DXXH_NAMESPACE=ZSTD_`, compiled for the target as helper/core compiles it:
Apple targets with Xcode's clang and the target's SDK, Linux from a Mac with that clang for musl and Vendor/Zstd's
freestanding headers, otherwise the host's `cc`; `CC` overrides) and called: `Zstd` holds a compression and a decompression context (about 200 KB), at level 1, frames
without the magic number, checksum, content size or dictionary id.

- `Zstd::new()`, `compress(data, out)` (appends), `decompress(data, limit, out)` (appends at most `limit` bytes; None
  when the data does not decompress within that).
- Users: protocol/sync (datagram bodies: its README, "Codec choice") and helper/term (the scrollback's blocks: its
  README, "State and changes"). One binding for both, so the library is built and linked once.
- Built for another target, `CC` names a compiler for it (for aarch64 musl on Linux: `CC="clang
  --target=aarch64-linux-musl"`, helper/verify.md).
