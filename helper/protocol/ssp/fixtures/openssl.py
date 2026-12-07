#!/usr/bin/env python3
"""Random AES-128 and AES-128-OCB vectors computed by OpenSSL's libcrypto (EVP), an implementation independent of
this crate, into openssl.txt.

Usage: openssl.py > openssl.txt   (deterministic: fixed seed; needs libcrypto.so.3)

Output lines (lowercase hex, `-` for an empty string):
  # OpenSSL version
  aes KEY PLAINTEXT CIPHERTEXT                         (ECB, whole blocks)
  ocb KEY NONCE TAGBYTES AD PLAINTEXT CIPHERTEXT_AND_TAG
"""
import ctypes
import random

lib = ctypes.CDLL("libcrypto.so.3")
lib.OpenSSL_version.restype = ctypes.c_char_p
lib.EVP_CIPHER_CTX_new.restype = ctypes.c_void_p
lib.EVP_aes_128_ecb.restype = ctypes.c_void_p
lib.EVP_aes_128_ocb.restype = ctypes.c_void_p
for name in ("EVP_EncryptInit_ex", "EVP_EncryptUpdate", "EVP_EncryptFinal_ex", "EVP_CIPHER_CTX_ctrl",
             "EVP_CIPHER_CTX_set_padding", "EVP_CIPHER_CTX_free"):
    getattr(lib, name).argtypes = None
SET_IVLEN, GET_TAG, SET_TAG = 0x9, 0x10, 0x11


def check(ok):
    assert ok == 1, "libcrypto call failed"


def run(cipher, key, nonce, tag, ad, data):
    ctx = ctypes.c_void_p(lib.EVP_CIPHER_CTX_new())
    n = ctypes.c_int()
    out = ctypes.create_string_buffer(len(data) + 32)
    check(lib.EVP_EncryptInit_ex(ctx, ctypes.c_void_p(cipher), None, None, None))
    if nonce is None:
        check(lib.EVP_CIPHER_CTX_set_padding(ctx, 0))
    else:
        check(lib.EVP_CIPHER_CTX_ctrl(ctx, SET_IVLEN, len(nonce), None))
        check(lib.EVP_CIPHER_CTX_ctrl(ctx, SET_TAG, tag, None))
    check(lib.EVP_EncryptInit_ex(ctx, None, None, key, nonce))
    if ad:
        check(lib.EVP_EncryptUpdate(ctx, None, ctypes.byref(n), ad, len(ad)))
    check(lib.EVP_EncryptUpdate(ctx, out, ctypes.byref(n), data, len(data)))
    done = n.value
    check(lib.EVP_EncryptFinal_ex(ctx, ctypes.byref(out, done), ctypes.byref(n)))
    done += n.value
    result = out.raw[:done]
    if nonce is not None:
        t = ctypes.create_string_buffer(tag)
        check(lib.EVP_CIPHER_CTX_ctrl(ctx, GET_TAG, tag, t))
        result += t.raw
    lib.EVP_CIPHER_CTX_free(ctx)
    return result


rng = random.Random(7253)
data = lambda n: bytes(rng.getrandbits(8) for _ in range(n))
show = lambda *vs: " ".join(v.hex() or "-" for v in vs)
print("#", lib.OpenSSL_version(0).decode())
for _ in range(32):
    key, blocks = data(16), data(16 * rng.randint(1, 9))
    print("aes", show(key, blocks, run(lib.EVP_aes_128_ecb(), key, None, 0, b"", blocks)))
# Every length 0..64 (all partial-block cases, empty included), then datagram-sized ones; odd nonce and tag sizes.
lengths = list(range(65)) + [rng.randint(65, 300) for _ in range(40)] + [rng.randint(1000, 2100) for _ in range(6)]
for i, size in enumerate(lengths):
    key = data(16)
    nonce = data(12 if i % 3 else rng.randint(1, 15))
    tag = 16 if i % 4 else rng.randint(1, 16)
    ad = data(0 if i % 2 else rng.choice([1, 15, 16, 17, 31, 32, 33, rng.randint(1, 100)]))
    plain = data(size)
    print("ocb", show(key, nonce), tag, show(ad, plain, run(lib.EVP_aes_128_ocb(), key, nonce, tag, ad, plain)))
