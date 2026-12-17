"""Guest wire protocol tests. No guest, network, browser or privileges required."""

import io
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import Mock, call, patch

with patch.object(sys, 'path', [str(Path(__file__).resolve().parents[1] / 'scripts/live'), *sys.path]):
    import review_guest as guest


class GuestInput(unittest.TestCase):
    def test_invalid_packets_never_reach_chromium(self):
        browser = guest.Browser(None, None)
        browser.call = Mock()
        for args in [(1, 960, 0), (2, 0, 600), (3, 65535, 65535), (4, 31, 0),
                     (4, 127, 0), (4, 65, 1), (0, 1, 0), (5, 0, 1), (8, 1, 0), (9, 0, 0)]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                browser.action(struct.pack('>BHH', *args))
        browser.call.assert_not_called()

    def test_text_is_always_literal_and_click_is_bounded(self):
        browser = guest.Browser(None, None)
        browser.call = Mock()
        browser.action(struct.pack('>BHH', 4, ord("'"), 0))
        browser.action(struct.pack('>BHH', 1, 959, 599))
        self.assertEqual(browser.call.call_args_list, [
            call('Input.insertText', text="'"),
            call('Input.dispatchMouseEvent', type='mousePressed', x=959, y=599, button='left', clickCount=1),
            call('Input.dispatchMouseEvent', type='mouseReleased', x=959, y=599, button='left', clickCount=1),
        ])

    def test_one_frame_per_complete_command_with_partial_io(self):
        browser = Mock()
        browser.frame.side_effect = [b'ab', b'cd']
        port = Mock()
        port.read.side_effect = [b'\x04', b'\x00\x41\x00\x00', b'\x08', b'']
        port.write.return_value = 1
        with patch.object(guest.signal, 'alarm') as alarm:
            guest.interact(port, browser)
        browser.action.assert_called_once_with(b'\x04\x00\x41\x00\x00')
        self.assertEqual(port.read.call_args_list, [call(5), call(4), call(5), call(4)])
        self.assertEqual(b''.join(bytes(c.args[0][:1]) for c in port.write.call_args_list), b'abcd')
        self.assertEqual(alarm.call_args_list, [call(25), call(90), call(25), call(90), call(0)])

    def test_debug_messages_are_bounded(self):
        browser = guest.Browser(None, io.BytesIO(b'x' * (5 * 1024 * 1024) + b'\0'))
        with self.assertRaisesRegex(ValueError, 'oversized'):
            browser.receive()
