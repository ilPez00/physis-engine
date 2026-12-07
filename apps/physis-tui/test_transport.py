"""WW-T0 transport tests — pure stdlib, no textual, no engine.

Covers the two helpers the TUI and the GUI share from catalog.py:
`resolve_base` (the 19876 defect must never come back as a default) and
`parse_ndjson` (the serve --http reply is NDJSON: reply + notifications).

Run:  python3 apps/physis-tui/test_transport.py
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import catalog  # noqa: E402


class ResolveBase(unittest.TestCase):
    def test_default_is_never_19876(self):
        base = catalog.resolve_base([], {})
        self.assertEqual(base, catalog.DEFAULT_BASE)
        self.assertFalse(base.rstrip("/").endswith(":19876"))

    def test_explicit_http_argument_wins(self):
        self.assertEqual(catalog.resolve_base(["tui.py", "--http", "http://127.0.0.1:19001"], {}),
                         "http://127.0.0.1:19001")

    def test_env_var_used_without_argument(self):
        self.assertEqual(catalog.resolve_base([], {"PHYSIS_TUI_HTTP": "http://127.0.0.1:19002"}),
                         "http://127.0.0.1:19002")

    def test_argument_beats_env(self):
        self.assertEqual(catalog.resolve_base(
            ["tui.py", "--http", "http://127.0.0.1:19001"],
            {"PHYSIS_TUI_HTTP": "http://127.0.0.1:19002"}),
            "http://127.0.0.1:19001")

    def test_19876_honoured_only_when_explicit(self):
        # An operator may still ask for it; the default never goes there.
        self.assertEqual(catalog.resolve_base([], {"PHYSIS_TUI_HTTP": "http://127.0.0.1:19876"}),
                         "http://127.0.0.1:19876")

    def test_dangling_http_argument_falls_back(self):
        self.assertEqual(catalog.resolve_base(["tui.py", "--http"], {}), catalog.DEFAULT_BASE)

    def test_http_equals_form(self):
        self.assertEqual(catalog.resolve_base(["tui.py", "--http=http://127.0.0.1:19003"], {}),
                         "http://127.0.0.1:19003")

    def test_empty_http_equals_falls_back(self):
        self.assertEqual(catalog.resolve_base(["tui.py", "--http="], {}), catalog.DEFAULT_BASE)

    def test_real_argv_defaults_right(self):
        self.assertEqual(catalog.resolve_base(["tui.py"], None), catalog.DEFAULT_BASE)


class ParseNdjson(unittest.TestCase):
    def test_single_object(self):
        obj = catalog.parse_ndjson('{"id":1,"result":{"tools":[]}}')
        self.assertEqual(obj["result"], {"tools": []})

    def test_reply_after_notification_lines(self):
        text = ('{"jsonrpc":"2.0","method":"notifications/message","params":{}}\n'
                '{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"physis.observe"}]}}\n')
        obj = catalog.parse_ndjson(text)
        self.assertEqual(obj["result"]["tools"][0]["name"], "physis.observe")

    def test_error_reply_found(self):
        obj = catalog.parse_ndjson('{"id":1,"error":{"code":-32601,"message":"no such tool"}}')
        self.assertIn("error", obj)

    def test_notifications_only_gives_none(self):
        text = '{"jsonrpc":"2.0","method":"notifications/initialized"}\n\n'
        self.assertIsNone(catalog.parse_ndjson(text))

    def test_garbage_after_reply_still_finds_reply(self):
        obj = catalog.parse_ndjson('{"id":1,"result":{}}\ngarbage-line\n')
        self.assertEqual(obj, {"id": 1, "result": {}})

    def test_torn_tail_does_not_hide_reply(self):
        text = ('{"id":1,"result":{"tools":[]}}\n'
                '{"jsonrpc":"2.0","method":"notifi')  # torn final write
        obj = catalog.parse_ndjson(text)
        self.assertEqual(obj["result"], {"tools": []})

    def test_non_dict_json_ignored(self):
        self.assertIsNone(catalog.parse_ndjson('[1,2,3]'))

    def test_pretty_printed_single_object(self):
        text = '{\n  "id": 1,\n  "result": {"tools": [{"name": "physis.observe"}]}\n}'
        obj = catalog.parse_ndjson(text)
        self.assertEqual(obj["result"]["tools"][0]["name"], "physis.observe")

    def test_whole_body_reply_wins_over_line_noise(self):
        # A pretty-printed reply followed by an appended fragment must not
        # fall through to a per-line misparse.
        text = '{"id": 1, "result": {"ok": true}}\n{"trailing":'
        obj = catalog.parse_ndjson(text)
        self.assertEqual(obj["result"], {"ok": True})


if __name__ == "__main__":
    unittest.main(verbosity=2)
