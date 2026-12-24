"""UDP sockets for a served bed: one connected private socket per outside peer, returned by a namespace broker.
The caller owns the selector and broker process; close Forward before closing its selector or world."""

import argparse
from collections import OrderedDict
import errno
import ipaddress
import selectors
import socket
import struct
import time

SIZE = 1 << 16  # UDP's length field is 16 bits; receive every IPv4 payload without truncation.
LOSS = {errno.ECONNREFUSED, errno.ENETUNREACH, errno.EHOSTUNREACH, errno.ENOBUFS, errno.EMSGSIZE}


def ports(value):
    first, last = map(int, value.split(':'))
    if not 0 < first <= last < SIZE:
        raise ValueError('UDP ports must be START:END within 1..65535')
    return list(range(first, last + 1))


class Broker:
    """The private Unix control channel to an owned namespace process. Received sockets retain their network."""

    def __init__(self, channel):
        self.channel = channel
        channel.settimeout(5)  # bound a failed query within the owner's five-second shutdown grace

    def socket(self, port):
        self.channel.sendall(struct.pack('!H', port))
        message, fds, flags, _ = socket.recv_fds(self.channel, 2, 1)
        if message != b'ok' or len(fds) != 1 or flags & socket.MSG_CTRUNC:
            for fd in fds:
                socket.close(fd)
            raise RuntimeError('UDP namespace broker ended or returned an invalid descriptor')
        sock = socket.socket(fileno=fds[0])
        sock.set_inheritable(False)
        return sock


def broker(fd, address):
    """Run inside the world; transfer one connected UDP descriptor per requested port, then drop our copy."""
    with socket.socket(fileno=fd) as channel:
        for _ in iter(int, 1):
            request, _, flags, _ = channel.recvmsg(2)
            if not request:
                return
            assert len(request) == 2 and not flags & socket.MSG_TRUNC, 'invalid private broker request'
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                sock.connect((address, struct.unpack('!H', request)[0]))
                socket.send_fds(channel, [b'ok'], [sock.fileno()])


class Forward:
    """One owner event loop, distinct port/peer associations, bounded by explicit capacity and idle lifetime."""

    def __init__(self, events, address, ports, connect, limit, idle, clock=time.monotonic):
        ip = ipaddress.IPv4Address(address)
        if ip.is_unspecified or ip.is_multicast or not ports or limit < len(ports) or idle <= 0:
            raise ValueError('UDP requires a unicast IPv4 address, capacity for its ports and a positive idle lifetime')
        self.events, self.connect, self.limit, self.idle, self.clock = events, connect, limit, idle, clock
        self.fronts, self.sides, self.peers, self.drops = {}, {}, OrderedDict(), 0
        try:
            for port in ports:
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                self.fronts[sock] = port
                sock.bind((address, port))
                sock.setblocking(False)
                self.fronts[sock] = sock.getsockname()[1]
                events.register(sock, selectors.EVENT_READ, self)
        except BaseException:
            self.close()
            raise

    def remove(self, key):
        sock, _ = self.peers.pop(key)
        self.sides.pop(sock)
        try:
            self.events.unregister(sock)
        finally:
            sock.close()

    def ready(self, source):
        if source not in self.fronts and source not in self.sides:
            return  # another event in this selector batch may already have evicted this association
        data = None
        try:
            if source in self.fronts:
                data, peer = source.recvfrom(SIZE)
                key = source, peer
                if key not in self.peers:
                    sock = self.connect(self.fronts[source])
                    try:
                        if len(self.peers) == self.limit:
                            self.remove(next(iter(self.peers)))
                        sock.setblocking(False)
                        self.events.register(sock, selectors.EVENT_READ, self)
                    except BaseException:
                        sock.close()
                        raise
                    self.peers[key] = sock, self.clock()
                    self.sides[sock] = key
                destination, _ = self.peers[key]
                address = None
            else:
                data = source.recv(SIZE)
                key = self.sides[source]
                destination, address = key
            private, _ = self.peers[key]
            self.peers[key] = private, self.clock()
            self.peers.move_to_end(key)
            sent = destination.send(data) if address is None else destination.sendto(data, address)
            assert sent == len(data), 'a UDP send cannot consume only part of a datagram'
        except BlockingIOError:
            self.drops += int(data is not None)
        except OSError as error:
            if error.errno not in LOSS:
                raise
            self.drops += 1

    def expire(self):
        now = self.clock()
        for _ in range(len(self.peers)):
            key = next(iter(self.peers))
            if now - self.peers[key][1] < self.idle:
                break
            self.remove(key)

    def close(self):
        for key in list(self.peers):
            self.remove(key)
        for sock in self.fronts:
            try:
                self.events.unregister(sock)
            except KeyError:  # construction may have failed before this socket was registered
                pass
            sock.close()
        self.fronts.clear()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['broker'])
    parser.add_argument('--fd', type=int, required=True)
    parser.add_argument('--server', required=True)
    args = parser.parse_args()
    broker(args.fd, args.server)
