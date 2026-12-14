"""Independent verifier regression checks. Run with python3 test/safety-history.py."""
import hashlib
from pathlib import Path
import runpy
import unittest

verify = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/verify-safety-history.py"))["verify"]


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def record(n, prev):
    payload = "\t".join(["v1", str(n), "1000", "approval", "allow", digest("test-scope"),
                         digest("fictional command"), "", prev])
    head = digest(payload)
    return (payload + "\t" + head + "\n").encode(), head


class HistoryTests(unittest.TestCase):
    def test_swift_vector_and_checkpoint(self):
        first, one = record(1, "0" * 64)
        self.assertEqual(one, "caf47082f4d61ab76bbe6bc538d8788e89d7d3c7b69245ac4fc10d4ef46e7f29")
        second, two = record(2, one)
        self.assertEqual(verify(first + second, one.encode()), (2, 2, two))
        with self.assertRaises(ValueError):
            verify(first, two.encode())

    def test_incomplete_or_altered(self):
        first, one = record(1, "0" * 64)
        second, _ = record(2, one)
        for data in (b"", second, first[:-1], first + first, first.replace(b"allow", b"deny"), second + first):
            with self.assertRaises(ValueError):
                verify(data)

    def test_retained_window(self):
        _, anchor = record(1, "0" * 64)
        rows, head = [], anchor
        for n in range(2, 1026):
            row, head = record(n, head)
            rows.append(row)
        self.assertEqual(verify(b"".join(rows), anchor.encode()), (1024, 1025, head))


if __name__ == "__main__":
    unittest.main()
