#!/usr/bin/env python3
"""Check an exported Dispatch decision history against a previously saved SHA-256 head."""
import argparse
import hashlib
from pathlib import Path
import re
import sys

HEX = re.compile(rb"[0-9a-f]{64}")


def verify(data, checkpoint=None):
    if not data or len(data) > 2_097_152 or not data.endswith(b"\n"):
        raise ValueError("empty, oversized or incomplete history")
    rows = data[:-1].split(b"\n")
    if len(rows) > 1024:
        raise ValueError("too many records")
    previous, sequence, anchored = b"0" * 64, 0, checkpoint is None
    for i, row in enumerate(rows, 1):
        fields = row.split(b"\t")
        if (len(fields) != 10 or fields[0] != b"v1" or not fields[1].isdigit()
                or not fields[2].isdigit() or not all(HEX.fullmatch(fields[k]) for k in (5, 6, 8, 9))
                or not all(re.fullmatch(rb"[A-Za-z]+", fields[k]) for k in (3, 4))
                or not re.fullmatch(rb"[a-zA-Z0-9,_.-]*", fields[7])):
            raise ValueError(f"invalid fields in row {i}")
        number = int(fields[1])
        if i == 1 and len(rows) == 1024 and number > 1:
            sequence, previous = number - 1, fields[8]
            anchored |= previous == checkpoint
        if number != sequence + 1 or fields[8] != previous:
            raise ValueError(f"broken link in row {i}")
        digest = hashlib.sha256(row.rsplit(b"\t", 1)[0]).hexdigest().encode()
        if fields[9] != digest:
            raise ValueError(f"bad digest in row {i}")
        sequence, previous = number, digest
        anchored |= digest == checkpoint
    if not anchored:
        raise ValueError("saved checkpoint absent or outside this export's retained window")
    return len(rows), sequence, previous.decode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("export", type=Path)
    parser.add_argument("--checkpoint", help="a head saved separately from an earlier export")
    args = parser.parse_args()
    try:
        with args.export.open("rb") as source:
            data = source.read(2_097_153)
        count, number, head = verify(data, args.checkpoint.encode() if args.checkpoint else None)
    except (ValueError, OSError) as exc:
        sys.exit(f"Verification failed. {exc}")
    print(f"Verified {count} linked records through {number}. Head {head}")
    if not args.checkpoint:
        print("Internal consistency only. Save the head separately for a future check.")


if __name__ == "__main__":
    main()
