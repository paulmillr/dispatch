#!/usr/bin/env python3
"""Extracts the AES-128 sample results of RFC 7253 Appendix A into rfc7253.txt.

Usage: rfc7253.py RFC7253.TXT > rfc7253.txt

Output lines (lowercase hex, `-` for an empty string):
  ocb KEY NONCE TAGBYTES AD PLAINTEXT CIPHERTEXT_AND_TAG
  aes KEY PLAINTEXT CIPHERTEXT       (L_* = ENCIPHER(K, zeros(128)), from the listed internal values)
  iter TAGBYTES OUTPUT               (the appendix's iterative test, AES-128 only)
"""
import re
import sys

field = re.compile(r"^\s+(K|N|A|P|C|L_\*)\s*:\s*([0-9A-F]*)\s*$")
more = re.compile(r"^\s+([0-9A-F]+)\s*$")
iterative = re.compile(r"^\s+AEAD_AES_128_OCB_TAGLEN(\d+) Output\s*:\s*([0-9A-F]+)\s*$")
hexes = lambda *vs: [v.lower() or "-" for v in vs]

text = open(sys.argv[1]).read()
values, last = {}, None
# A field ends at the first line that does not continue it (page breaks and blank lines included).
for line in text[text.index("\nAppendix A.  Sample Results") :].splitlines() + [""]:
    if last and (m := more.match(line)):
        values[last] += m[1]
        continue
    if last == "C":
        k, n, a, p, c = (values[x] for x in "KNAPC")
        print("ocb", *hexes(k, n), (len(c) - len(p)) // 2, *hexes(a, p, c))
    if last == "L_*":
        print("aes", *hexes(values["K"], "00" * 16, values["L_*"]))
    last = None
    if m := field.match(line):
        last, values[m[1]] = m[1], m[2]
    elif m := iterative.match(line):
        print("iter", int(m[1]) // 8, m[2].lower())
