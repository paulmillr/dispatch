#!/usr/bin/env python3
"""Reuse the manual SSH VM, or create another from the preserved local image."""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'test'))
from environment import load as load_test_environment, linux_udp


LOCAL_ENVIRONMENT = load_test_environment()
IMAGE = Path(LOCAL_ENVIRONMENT.get("linux_image", str(Path.home() / "VM-Archives/dispatch/ubuntu-26.04-arm64.raw")))
DIGEST = "sha256:7efd5db211147e80053e3e998ab232845b3c10a5aa4e76b6f2c575a84608c863"
HERDR = Path(LOCAL_ENVIRONMENT.get("linux_herdr", str(IMAGE.parent / "herdr-0.9.5-linux-aarch64")))
HERDR_DIGEST = json.loads((Path(__file__).resolve().parent / "test-tools.lock.json").read_text())["herdr"]["archives"]["aarch64"]["sha256"]


def instances():
    output = subprocess.check_output(["limactl", "list", "--json"], text=True)
    return {item["name"]: item for line in output.splitlines()
            if line.strip() for item in [json.loads(line)]}


def ensure_herdr(vm):
    ssh = ["ssh", "-F", vm["sshConfigFile"], "-o", "BatchMode=yes", vm["hostname"]]
    result = subprocess.run(ssh + [
        "if command -v herdr >/dev/null 2>&1; then "
        "echo 'herdr already installed; leaving it unchanged'; herdr --version; "
        "else exit 44; fi"
    ])
    if result.returncode == 0:
        return
    if result.returncode != 44:
        result.check_returncode()
    if not HERDR.is_file():
        raise SystemExit(f"Local herdr binary missing: {HERDR}. No download will be attempted.")
    if hashlib.sha256(HERDR.read_bytes()).hexdigest() != HERDR_DIGEST:
        raise SystemExit(f"Checksum mismatch: {HERDR}. Refusing to install.")
    with HERDR.open("rb") as binary:
        subprocess.run(ssh + [
            "set -eu; tmp=$(mktemp); trap 'rm -f \"$tmp\"' EXIT; "
            "cat > \"$tmp\"; sudo install -m 755 \"$tmp\" /usr/local/bin/herdr; herdr --version"
        ], stdin=binary, check=True)


# The VM gets its own address on the host's VM network (vzNAT): the desktop VMs' SSH bridge dials its sshd there (test/vm.py:
# through Lima's forwarded port a banner came seconds late now and then). With linux_udp scripts/lima-udp-relay.py (a
# launchd daemon) also forwards the desktop VMs' UDP lane to it, and its helper binds every address, since its ssh
# arrives through Lima's forward on another one (mosh's --bind-server any).
UDP_NETWORK = {"vzNAT": True}


def has_own_address(config):
    """The instance is on the VM network already. `limactl list` shows each network as Lima completed it (its
    interface name and more beside vzNAT), so a whole-entry compare never matched: every call stopped the running
    instance, edited nothing ("Aborting, no changes made") and started it again, under a shard's live ssh."""
    return any(isinstance(network, dict) and network.get("vzNAT") is True for network in config.get("networks") or [])


def ensure_udp_bind(vm):
    ssh = ["ssh", "-F", vm["sshConfigFile"], "-o", "BatchMode=yes", vm["hostname"]]
    subprocess.run(ssh + ["grep -qx DISPATCH_PROTOCOL_UDP_BIND=any /etc/environment || "
                          "echo DISPATCH_PROTOCOL_UDP_BIND=any | sudo tee -a /etc/environment >/dev/null"], check=True)


def lock(name):
    """This script for one VM, one caller at a time on this host. A sharded run starts it from every shard at once: two
    `limactl start`s of a stopped instance raced and the second failed ("another hostagent may already be running"),
    skipping its whole shard. The holder reads the instance again, so the next one finds it running."""
    path = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "dispatch" / f"ssh-vm-{name}.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = path.open("a")
    fcntl.flock(handle, fcntl.LOCK_EX)
    return handle


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", nargs="?", default=LOCAL_ENVIRONMENT.get("manual_ssh_vm", "dispatch-manual-ssh"))
    parser.add_argument("--cpus", type=int, help="CPU count for a new independent test VM")
    parser.add_argument("--memory-gib", type=int, help="Memory in GiB for a new independent test VM")
    args = parser.parse_args()
    if args.cpus is not None and not 1 <= args.cpus <= 16:
        parser.error("Choose 1–16 CPUs")
    if args.memory_gib is not None and not 1 <= args.memory_gib <= 32:
        parser.error("Choose 1–32 GiB of memory")
    with lock(args.name):
        prepare(parser, args)


def prepare(parser, args):
    existing = instances().get(args.name)
    if existing:
        if (args.cpus is not None and existing["cpus"] != args.cpus) or (args.memory_gib is not None and existing["memory"] != args.memory_gib * 1024**3):
            parser.error("Resource options only provision a new VM; the existing VM is unchanged")
        if not has_own_address(existing["config"]):
            subprocess.run(["limactl", "stop", args.name], check=False)
            subprocess.run(["limactl", "edit", "--set", ".networks = " + json.dumps([UDP_NETWORK]), args.name], check=True)
            existing = instances()[args.name]
        if existing.get("status") != "Running":
            subprocess.run(["limactl", "start", "-y", args.name], check=True)
    else:
        if not IMAGE.is_file():
            parser.error(f"Local image missing: {IMAGE}. No download will be attempted.")
        config = {
            "minimumLimaVersion": "2.0.0",
            "param": {"internal_netplanOptional": "true"},
            "vmType": "vz", "arch": "aarch64", "cpus": args.cpus or 1,
            "memory": f"{args.memory_gib or 1}GiB", "disk": "8GiB", "mounts": [],
            "images": [{"location": str(IMAGE), "arch": "aarch64", "digest": DIGEST}],
            "containerd": {"system": False, "user": False},
            "ssh": {"loadDotSSHPubKeys": False, "forwardAgent": False},
            "upgradePackages": False,
            # Lima copies the host's time zone by default; the test server is a neutral machine (UTC).
            "timezone": "UTC",
        }
        config["networks"] = [UDP_NETWORK]
        with tempfile.TemporaryDirectory(prefix="dispatch-ssh-") as temporary:
            template = Path(temporary) / "vm.yaml"
            template.write_text(json.dumps(config))
            subprocess.run(["limactl", "start", "-y", "--name", args.name,
                            str(template)], check=True)
    vm = instances()[args.name]
    ensure_herdr(vm)
    if linux_udp(LOCAL_ENVIRONMENT):
        ensure_udp_bind(vm)
    print("Connect: " + shlex.join([
        "ssh", "-i", vm["IdentityFile"], "-p", str(vm["sshLocalPort"]),
        vm["config"]["user"]["name"] + "@" + vm["sshAddress"],
    ]))


if __name__ == "__main__":
    main()
