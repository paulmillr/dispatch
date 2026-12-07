"""scripts/lima-udp-relay.py as the daemon it is: its real process over real UDP sockets on loopback addresses, with a
short port range and the Lima VM's address given (no VM here). Linux only: it stands the gateway, the VM and the desktop
on three addresses of one loopback /24, which Linux answers on (all of 127/8) and macOS does not without lo0 aliases (sudo)."""
from contextlib import ExitStack
from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
GATEWAY, LIMA, DESKTOP = '127.77.1.1', '127.77.1.2', '127.77.1.3'
# The daemon with its environment's port range and VM lookup replaced, the rest its own.
START = '''import errno, os, runpy, socket, sys
sys.path.insert(0, sys.argv[1])
import environment
environment.UDP_PORTS = range(int(sys.argv[2]), int(sys.argv[2]) + 3)
lima, script, sys.argv = sys.argv[3], sys.argv[4], sys.argv[4:]
environment.lima_address = lambda name: lima
if ready := os.environ.get('RELAY_GATEWAY_READY'):
    class LateGateway(socket.socket):
        def bind(self, address):
            if not os.path.exists(ready):
                print('gateway absent at bind', flush=True)
                raise OSError(errno.EADDRNOTAVAIL, 'gateway absent at bind')
            return super().bind(address)
    socket.socket = LateGateway
runpy.run_path(script, run_name='__main__')
'''


def bound(address, port):
    it = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    it.bind((address, port))
    it.settimeout(5)
    return it


@unittest.skipUnless(sys.platform == 'linux', 'Linux only: needs three loopback addresses of one /24 '
                     '(macOS answers on 127.0.0.1 alone unless lo0 is given aliases, which takes sudo)')
class Relay(unittest.TestCase):
    def test_a_gateway_that_appears_later_relays_without_a_restart(self):
        with ExitStack() as stack:
            upstream = stack.enter_context(bound(LIMA, 0))
            desktop = stack.enter_context(bound(DESKTOP, 0))
            port = upstream.getsockname()[1]
            directory = stack.enter_context(tempfile.TemporaryDirectory())
            ready = Path(directory) / 'gateway-ready'
            log = stack.enter_context(tempfile.TemporaryFile())
            relay = subprocess.Popen([sys.executable, '-c', START, str(ROOT / 'test'), str(port), LIMA,
                                      str(ROOT / 'scripts/lima-udp-relay.py'), '--gateway', GATEWAY], stdout=log,
                                     stderr=subprocess.STDOUT, env={**os.environ, 'RELAY_GATEWAY_READY': str(ready)})
            stack.callback(relay.wait)
            stack.callback(relay.kill)

            def wait_for(text):
                until = time.monotonic() + 5
                while time.monotonic() < until:
                    log.seek(0)
                    said = log.read().decode()
                    if text in said or relay.poll() is not None:
                        break
                    time.sleep(0.01)
                self.assertIn(text, said)
                return said

            self.assertNotIn('relay up', wait_for('gateway absent at bind'))
            ready.touch()
            wait_for(f'lima dispatch-rust-ssh-validation at {LIMA}')
            desktop.sendto(b'request', (GATEWAY, port))
            data, sender = upstream.recvfrom(100)
            self.assertEqual(data, b'request')
            upstream.sendto(b'reply', sender)
            self.assertEqual(desktop.recvfrom(100), (b'reply', (GATEWAY, port)))

    def test_a_port_another_process_holds_is_left_out_and_said_and_the_rest_relayed(self):
        """Seen on a test Mac: a system daemon held one UDP port of the range, the relay's bind of it failed and
        launchd restarted the relay forever, so no port was relayed."""
        for first in range(47000, 60000, 3):
            try:
                held = bound(GATEWAY, first + 1)
                host = {port: bound(LIMA, port) for port in (first, first + 2)}
                for port in (first, first + 2):
                    bound(GATEWAY, port).close()
                break
            except OSError:
                continue
        with tempfile.TemporaryFile() as log:
            relay = subprocess.Popen([sys.executable, '-c', START, str(ROOT / 'test'), str(first), LIMA,
                                      str(ROOT / 'scripts/lima-udp-relay.py'), '--gateway', GATEWAY],
                                     stdout=log, stderr=subprocess.STDOUT)
            try:
                said = ''
                until = time.monotonic() + 10
                while 'relay up' not in said and relay.poll() is None and time.monotonic() < until:
                    time.sleep(0.05)
                    log.seek(0)
                    said = log.read().decode()
                log.seek(0)
                said = log.read().decode()
                self.assertIsNone(relay.poll(), f'the relay ended: {said}')
                self.assertIn(f'port {first + 1} not relayed: ', said)
                for port in (first, first + 2):
                    desktop = bound(DESKTOP, 0)
                    desktop.sendto(b'to the host %d' % port, (GATEWAY, port))
                    data, sender = host[port].recvfrom(100)
                    self.assertEqual(data, b'to the host %d' % port)
                    host[port].sendto(b'back %d' % port, sender)
                    self.assertEqual(desktop.recvfrom(100), (b'back %d' % port, (GATEWAY, port)))
                    desktop.close()
            finally:
                relay.kill()
                relay.wait()
                held.close()
                for it in host.values():
                    it.close()


if __name__ == '__main__':
    unittest.main()
