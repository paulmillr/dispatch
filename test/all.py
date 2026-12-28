#!/usr/bin/env python3
"""Run Mac (Tart VMs) and iOS (sharded simulators) suites concurrently, plus optional Watch and Rust suites.

Because the Mac tests run inside Tart VMs (using build/) and iOS/Watch tests run on host simulators
(using build/ios), running them in parallel hides iOS/Watch/Rust behind the Mac VM wall time.

Examples:
  python3 test/all.py --suite full --vm disp1
  python3 test/all.py --suite full --vm disp1 --with-watch --with-rust
  python3 test/all.py --suite fast --no-mac --ios-shards 4
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parent.parent


def build_commands(args):
    """Build [(label, argv, cwd)] for the requested concurrent test legs."""
    legs = []
    if not args.no_mac:
        cmd = [sys.executable, str(ROOT / 'test/vm.py')]
        if args.vm:
            cmd += ['--vm', args.vm]
        cmd += ['test', '--suite', args.suite]
        if args.shard_vm:
            cmd += ['--shard-vm', args.shard_vm]
        if args.mac_shards:
            cmd += ['--shards', args.mac_shards]
        if args.live:
            cmd.append('--live')
        if args.recheck:
            cmd.append('--recheck')
        legs.append(('mac', cmd, ROOT))
    if not args.no_ios:
        cmd = [sys.executable, str(ROOT / 'test/ios.py'), '--platform', 'ios',
               '--suite', args.suite, '--shards', str(args.ios_shards)]
        if args.simulator:
            cmd += ['--simulator', args.simulator]
        if args.simulators:
            cmd += ['--simulators', args.simulators]
        if args.live:
            cmd.append('--live')
        legs.append(('ios', cmd, ROOT))
    if args.with_watch:
        cmd = [sys.executable, str(ROOT / 'test/ios.py'), '--platform', 'watch',
               '--suite', args.suite, '--derived-data', 'build/watch']
        legs.append(('watch', cmd, ROOT))
    if args.with_rust:
        cargo = ROOT / 'build/rust/bin/cargo'
        cargo_bin = str(cargo) if cargo.is_file() else 'cargo'
        cmd = [cargo_bin, 'test', '--offline', '--workspace', '--features', 'dispatch-helper/capture', '--no-fail-fast']
        legs.append(('rust', cmd, ROOT / 'helper'))
    return legs


def run_leg(label, cmd, cwd, results, print_lock):
    started = time.perf_counter()
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    if label == 'rust':
        env.setdefault('CARGO_HOME', str(ROOT / 'build/cargo'))
        # cargo finds rustc on the PATH: the checkout's, not a rustup shim without a toolchain.
        env['PATH'] = str(ROOT / 'build/rust/bin') + os.pathsep + env.get('PATH', '')
    proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    try:
        for line in proc.stdout:
            with print_lock:
                print(f'[{label}] {line}', end='', flush=True)
        code = proc.wait()
    except BaseException:
        proc.terminate()
        proc.wait()
        raise
    elapsed = time.perf_counter() - started
    results[label] = (code, elapsed)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--suite', choices=('fast', 'full', 'exhaustive'), default='full')
    parser.add_argument('--vm', help='Primary macOS test VM (forwarded to test/vm.py --vm)')
    parser.add_argument('--shard-vm', help='Secondary macOS test VM (forwarded to test/vm.py --shard-vm)')
    parser.add_argument('--mac-shards', choices=('auto', '1', '2'), help='Mac VM shard setting')
    parser.add_argument('--ios-shards', default='auto', help='Parallel iOS simulators (auto or 1..8)')
    parser.add_argument('--simulator', help='Primary iOS simulator name or UDID')
    parser.add_argument('--simulators', help='Comma-separated iOS simulators for sharding')
    parser.add_argument('--no-mac', action='store_true', help='Skip Mac VM suite')
    parser.add_argument('--no-ios', action='store_true', help='Skip iOS simulator suite')
    parser.add_argument('--with-watch', action='store_true', help='Also run Watch suite in parallel')
    parser.add_argument('--with-rust', action='store_true', help='Also run Rust helper workspace tests in parallel')
    parser.add_argument('--live', action='store_true', help='Pass --live to Mac and iOS runners')
    parser.add_argument('--recheck', action='store_true', help='Pass --recheck to Mac VM runner')
    args = parser.parse_args()

    legs = build_commands(args)
    if not legs:
        parser.error('No test legs selected')

    print('Starting concurrent test legs: ' + ', '.join(label for label, _, _ in legs), flush=True)
    started = time.perf_counter()
    results = {}
    print_lock = threading.Lock()
    threads = [threading.Thread(target=run_leg, args=(label, cmd, cwd, results, print_lock))
               for label, cmd, cwd in legs]
    for thread in threads:
        thread.start()
    try:
        for thread in threads:
            thread.join()
    except KeyboardInterrupt:
        print('\nInterrupted.', file=sys.stderr, flush=True)
        return 130

    wall = time.perf_counter() - started
    print('\n=== Concurrent Test Summary ===', flush=True)
    exit_code = 0
    for label, _, _ in legs:
        code, elapsed = results.get(label, (1, 0.0))
        status = 'PASSED' if code == 0 else f'FAILED (exit {code})'
        print(f'  {label:6s}: {status:16s} {elapsed / 60:5.1f} min ({elapsed:.0f} s)', flush=True)
        exit_code = exit_code or code
    print(f'  wall  : {wall / 60:5.1f} min ({wall:.0f} s)', flush=True)
    return exit_code


if __name__ == '__main__':
    sys.exit(main())
