"""Optional local VM/cache inventory; never committed or copied to guests."""
import json
from pathlib import Path


def load():
    path = Path(__file__).resolve().parent.parent / "build/test-environment.json"
    if not path.exists():
        return {}
    if path.stat().st_size > 16384:
        raise RuntimeError("Local test environment configuration is too large")
    data = json.loads(path.read_text())
    if not isinstance(data, dict) or any(not isinstance(value, str) for value in data.values()):
        raise RuntimeError("Local test environment configuration must map names to strings")
    return data


# The Linux helper's UDP lane binds in this range (helper/bin/src/udp/bind.rs PORTS).
UDP_PORTS = range(60001, 61000)


def linux_udp(values):
    """Whether the Linux test VM also carries the helper's UDP lane (DISPATCH_LINUX_UDP=1, else linux_udp=1 here).
    Off is upstream's setup: the desktop reaches that VM over SSH only."""
    import os
    return os.environ.get("DISPATCH_LINUX_UDP", values.get("linux_udp", "")) == "1"


def lima_address(name):
    """The Lima VM's own address on the host's VM network (its lima0, from vzNAT, with linux_udp); None while it has
    none."""
    import ipaddress, subprocess
    result = subprocess.run(['limactl', 'shell', name, 'sh', '-c', "ip -4 -o addr show lima0 | awk '{print $4}' | cut -d/ -f1"],
                            capture_output=True, text=True)
    try:
        return str(ipaddress.ip_address(result.stdout.strip()))
    except ValueError:
        return None
