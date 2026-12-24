#!/usr/bin/env python3
"""A namespace-local IPv4 DNS fixture: small UDP replies from a replaceable answer file, never forwarded."""

import argparse
import json
from pathlib import Path
import socket
import struct
import time


def answer(packet, table):
    """Reply and query metadata, or None for a malformed/unsupported query. Known names' AAAA replies are empty."""
    if len(packet) < 12:
        return None
    ident, flags, questions, _, _, _ = struct.unpack_from('!6H', packet)
    if questions != 1 or flags & 0xf800:
        return None
    at, labels = 12, []
    for _ in range(len(packet)):
        if at >= len(packet):
            return None
        size, at = packet[at], at + 1
        if size == 0:
            break
        if size > 63 or at + size > len(packet):
            return None
        try:
            labels.append(packet[at:at + size].decode('ascii').lower())
        except UnicodeDecodeError:
            return None
        at += size
    if at + 4 > len(packet):
        return None
    kind, cls = struct.unpack_from('!HH', packet, at)
    name = '.'.join(labels)
    addresses = table.get(name, []) if kind == 1 and cls == 1 else []
    records = [b'\xc0\x0c' + struct.pack('!HHIH', 1, 1, 0, 4) + socket.inet_aton(address) for address in addresses]
    header = struct.pack('!6H', ident, 0x8480 | flags & 0x100 | (0 if name in table else 3), 1, len(records), 0, 0)
    return header + packet[12:at + 4] + b''.join(records), {'name': name, 'type': kind, 'answers': addresses}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('answers', type=Path)
    parser.add_argument('log', type=Path)
    args = parser.parse_args()
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(('127.0.0.1', 53))
    args.log.with_suffix('.ready').write_text('ready\n')
    for _ in iter(int, 1):
        packet, peer = sock.recvfrom(4096)
        result = answer(packet, json.loads(args.answers.read_text()))
        if result:
            reply, query = result
            with args.log.open('a') as file:
                file.write(json.dumps({'t': time.time_ns(), **query}) + '\n')
            sock.sendto(reply, peer)


if __name__ == '__main__':
    main()
