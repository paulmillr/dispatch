#!/usr/bin/env python3
"""Relay the Linux test VM's UDP lane to the macOS test VMs.

Virtualization's NAT keeps one VM from reaching another, so the host forwards: datagrams the desktop VMs send to
their gateway's ports 60001-60999 go to the same port at the Lima VM's own vzNAT address (scripts/ssh-vm.py gives it
one with linux_udp), and replies go back from the port they were sent to. It has to run as a launchd job: macOS's
local network privacy keeps a process a shell left behind from reaching a VM's address ('No route to host').
Bound to the gateway address only. usage: lima-udp-relay.py [--plist] [--lima NAME] [--gateway ADDRESS]"""
import argparse
import errno
import ipaddress
import os
import resource
import selectors
import socket
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'test'))
from environment import UDP_PORTS, lima_address

LABEL = 'dispatch.lima-udp-relay'


def plist(arguments, log):
    """The relay's launchd job: as this account, not root; restarted when it ends."""
    items = ''.join(f'<string>{a}</string>' for a in [sys.executable, str(Path(__file__).resolve())] + arguments)
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>UserName</key><string>{os.environ["USER"]}</string>
<key>ProgramArguments</key><array>{items}</array>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{Path.home()}</string><key>PATH</key><string>/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
<key>KeepAlive</key><true/>
<key>StandardOutPath</key><string>{log}</string>
<key>StandardErrorPath</key><string>{log}</string>
</dict></plist>
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lima', default='dispatch-rust-ssh-validation')
    parser.add_argument('--gateway', default='192.168.64.1')
    parser.add_argument('--plist', metavar='LOG', help='print the launchd job (its output goes to LOG) and exit')
    args = parser.parse_args()
    if args.plist:
        print(plist(['--lima', args.lima, '--gateway', args.gateway], args.plist), end='')
        return
    network = ipaddress.ip_network(args.gateway + '/24', strict=False)
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    needed = 2 * len(UDP_PORTS) + 256
    if soft < needed:
        resource.setrlimit(resource.RLIMIT_NOFILE, (needed if hard == resource.RLIM_INFINITY else min(needed, hard), hard))
    poll, listeners, flows = selectors.DefaultSelector(), {}, {}
    waiting_for_gateway = False
    for number in UDP_PORTS:
        while True:
            listener = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                listener.bind((args.gateway, number))
            except OSError as error:
                listener.close()
                if error.errno == errno.EADDRNOTAVAIL:
                    if not waiting_for_gateway:
                        print(f'{time.strftime("%FT%TZ", time.gmtime())} waiting for gateway {args.gateway}', flush=True)
                        waiting_for_gateway = True
                    time.sleep(1)
                    continue
                # A port another process holds (seen: replicatord) is left out, the rest relayed.
                print(f'{time.strftime("%FT%TZ", time.gmtime())} port {number} not relayed: {error}', flush=True)
            else:
                waiting_for_gateway = False
                listeners[listener] = number
                poll.register(listener, selectors.EVENT_READ)
            break
    if not listeners:
        raise SystemExit(f'no UDP ports bound on {args.gateway}')
    lima, checked, counts = None, 0.0, {'in': 0, 'out': 0, 'dropped': 0}
    print(f'{time.strftime("%FT%TZ", time.gmtime())} relay up on {args.gateway}:{UDP_PORTS[0]}-{UDP_PORTS[-1]} '
          f'({len(listeners)} UDP ports bound)', flush=True)
    while True:
        now = time.monotonic()
        if now - checked > 30:
            found = lima_address(args.lima)
            if found != lima:
                print(f'{time.strftime("%FT%TZ", time.gmtime())} lima {args.lima} at {found}; counts {counts}', flush=True)
                for flow in flows:
                    poll.unregister(flow); flow.close()
                flows.clear()
                lima = found
            checked = now
        for key, _ in poll.select(5):
            source = key.fileobj
            try:
                data, sender = source.recvfrom(65536)
            except OSError:
                # A connected upstream reports the helper's closed port (ICMP); its next datagram may land.
                continue
            if source in listeners:
                address = ipaddress.ip_address(sender[0])
                if lima is None or address not in network or str(address) in (args.gateway, lima):
                    counts['dropped'] += 1
                    continue
                upstream = next((flow for flow, (back, peer) in flows.items() if back is source and peer == sender), None)
                if upstream is None:
                    upstream = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                    upstream.connect((lima, listeners[source]))
                    flows[upstream] = (source, sender)
                    poll.register(upstream, selectors.EVENT_READ)
                    print(f'{time.strftime("%FT%TZ", time.gmtime())} flow {sender[0]}:{sender[1]} -> {lima}:{listeners[source]}', flush=True)
                try:
                    upstream.send(data)
                    counts['in'] += 1
                except OSError as error:
                    # The helper's port is closed (ICMP: EPIPE/ECONNREFUSED): a datagram lost, as any on UDP.
                    counts['dropped'] += 1
                    if counts['dropped'] & (counts['dropped'] - 1) == 0:
                        print(f'{time.strftime("%FT%TZ", time.gmtime())} to {lima}:{listeners[source]}: {error} (dropped {counts["dropped"]})', flush=True)
            else:
                back, peer = flows[source]
                try:
                    back.sendto(data, peer)
                    counts['out'] += 1
                except OSError:
                    counts['dropped'] += 1


if __name__ == '__main__':
    main()
