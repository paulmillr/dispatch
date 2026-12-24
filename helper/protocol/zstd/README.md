# dispatch-protocol-zstd

Dispatch's vendored zstd (`Vendor/Zstd`, PROVENANCE.md there), built into a static library by `build.rs` and called. One
binding for the whole helper, so the library is built and linked once.

- `Zstd` holds a compression and a decompression context (about 200 KB), at level 1, frames without the magic number,
  checksum, content size or dictionary id: what carries them guards or knows those. `compress(data, out)` appends;
  `decompress(data, limit, out)` appends at most `limit` bytes, and is None when the data does not decompress within
  that. Used for UDP datagram bodies, chat history blocks and terminal scrollback.
- `stream` compresses captures, the replay corpus and `files.pack` archives (its comments give the levels).
  `Vendor/Zstd` holds only the search strategies those levels need.
- Built for Apple targets with Xcode's clang and the target's SDK, for Linux from a Mac with that clang (musl,
  `Vendor/Zstd`'s freestanding headers), otherwise with the host's `cc`. `CC` overrides it (for aarch64 musl on Linux:
  `CC="clang --target=aarch64-linux-musl"`, helper/verify.md).
