"""Owned worker groups: stop and join them before their caller removes disk scratch."""

from contextlib import contextmanager
import os
import signal
import subprocess
import sys


def start(command, **options):
    """Exec a child that the kernel kills if its creating parent dies, including during startup."""
    guard = '''import ctypes,os,signal,sys
libc=ctypes.CDLL(None,use_errno=True)
libc.prctl.argtypes=[ctypes.c_int,*([ctypes.c_ulong]*4)]
if libc.prctl(1,signal.SIGKILL,0,0,0)!=0:  # PR_SET_PDEATHSIG, linux/prctl.h
 raise OSError(ctypes.get_errno(),'cannot install owned child parent-death signal')
if os.getppid()!=int(sys.argv[1]):os.kill(os.getpid(),signal.SIGKILL)
os.execvp(sys.argv[2],sys.argv[2:])
'''
    return subprocess.Popen([sys.executable, '-B', '-c', guard, str(os.getpid()),
                             *map(str, command)], **options)


@contextmanager
def signals():
    previous = {kind: signal.signal(kind, lambda number, _: sys.exit(128 + number))
                for kind in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)}
    try:
        yield
    finally:
        for kind, handler in previous.items():
            signal.signal(kind, handler)


@contextmanager
def run(commands):
    workers = []
    with signals():
        try:
            for command in commands:
                workers.append(start(command, start_new_session=True))
            yield workers
        finally:
            # Finish cleanup even if another stop arrives; signals() restores the caller's handlers afterward.
            for kind in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
                signal.signal(kind, signal.SIG_IGN)
            pending = [worker for worker in workers if worker.poll() is None]
            for worker in pending:
                try:
                    os.killpg(worker.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            for worker in pending:
                try:
                    worker.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(worker.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    worker.wait()

