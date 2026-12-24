"""Captured IO failures remain separate from the actual native byte conversation."""
import io
import unittest
from unittest.mock import patch
import generate

# As `capture inspect` prints them: a connection, a request written to it, and the read that failed.
RECORDS = [
    ['connect', '{unix: b"/tmp/example.sock"} -> 4'],
    ['write', '{fd: 4, length: 14} -> b"list-sessions\\n"'],
    ['read', '{fd: 4, length: 65536} -> {kind: "error", errno: 104, code: "ConnectionReset", message: "Connection reset by peer (os error 104)"} error=104'],
]
ERROR = generate.value(RECORDS[2][1], generate.IO.match(RECORDS[2][1]).end())[0]
REQUEST = generate.literal(RECORDS[1][1], generate.IO.match(RECORDS[1][1]).end())


class Extraction(unittest.TestCase):
    def test_the_producer_preserves_the_whole_error_and_do_not_invent_reply_bytes(self):
        expected = dict(op='read', fd=4, channel='control', error=ERROR, received='', written='')
        for producer, args, expected_bytes in [
            (generate.tmux, (4,), []),
        ]:
            faults = []
            with patch.object(generate, 'records', side_effect=lambda *args: (tuple(row) for row in RECORDS)):
                self.assertEqual(list(producer('', '', 'mux/2', *args, fault=faults.append)), expected_bytes)
                self.assertEqual(faults, [expected])
                with self.assertRaises(generate.SourceFault) as caught:
                    list(producer('', '', 'mux/2', *args))
                self.assertEqual(caught.exception.observation, expected)

    def test_faults_consume_no_bytes_and_preserve_both_partial_line_buffers(self):
        for op in ['read', 'write']:
            for cut in [0, len(REQUEST) // 2, len(REQUEST) - 1]:
                received, written, faults = generate.Lines(), generate.Lines(), []
                received.feed(REQUEST[:cut])
                written.feed(REQUEST[:cut])
                self.assertIsNone(generate.transfer(op, RECORDS[2][1], 'control', received, written, faults.append))
                self.assertEqual(faults, [dict(op=op, fd=4, channel='control', error=ERROR, received=REQUEST[:cut].hex(), written=REQUEST[:cut].hex())])
                self.assertEqual((received.buffer, written.buffer), (REQUEST[:cut], REQUEST[:cut]))
                self.assertEqual(received.feed(REQUEST[cut:]), [REQUEST.rstrip(b'\n')])
                self.assertEqual(written.feed(REQUEST[cut:]), [REQUEST.rstrip(b'\n')])

    def test_native_bytes_are_unchanged_and_unknown_capture_values_are_refused(self):
        received, written, faults = generate.Lines(), generate.Lines(), []
        self.assertEqual(generate.transfer('write', RECORDS[1][1], 'control', received, written, faults.append), REQUEST)
        self.assertEqual((faults, received.buffer, written.buffer), ([], b'', b''))
        changed = RECORDS[2][1].replace('kind: "error"', 'kind: "unknown"')
        with self.assertRaises(AssertionError):
            generate.transfer('read', changed, 'control', received, written, faults.append)
        self.assertEqual(faults, [])

    def test_an_unsuccessful_inspector_is_never_an_empty_success(self):
        class Inspector:
            def __init__(self):
                self.stdout, self.calls = io.StringIO(), []
            def poll(self):
                return 2
            def wait(self, timeout=None):
                self.calls.append('wait')
                return 2
        child = Inspector()
        with patch.object(generate.subprocess, 'Popen', return_value=child):
            with self.assertRaisesRegex(RuntimeError, 'inspect.*2'):
                list(generate.records('', '', 'mux/2'))
        self.assertEqual((child.stdout.closed, child.calls), (True, ['wait']))


if __name__ == '__main__':
    unittest.main()
