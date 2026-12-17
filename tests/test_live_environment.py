import os
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from live.common import Live


class LiveEnvironmentTest(unittest.TestCase):
    def test_cleanup_stops_a_detached_replacement_proxy(self):
        fixture = Live("replacement", "unused")
        fixture.proxy = Mock()
        fixture.proxy.poll.return_value = 0
        with patch("live.common.listening", side_effect=[True, False]), patch.object(fixture, "cli") as cli:
            with fixture:
                pass
        cli.assert_called_once_with(fixture.root, "proxy", "stop", check=False)

    def test_the_host_settings_are_isolated_even_during_cleanup(self):
        settings = {
            "PARCELA_CONFIG": "/outside/config.yaml", "PARCELA_STATE_DIR": "/outside",
            "PARCELA_DOMAIN": "outside.example", "PARCELA_DOMAIN_PORT": "1480",
            "PARCELA_TAILSCALE": "1", "PARCELA_LAN": "1", "PARCELA_HTTPS_PORT": "1443",
        }
        with patch.dict(os.environ, settings):
            fixture = Live("isolated", "unused")

            def check():
                self.assertEqual(os.environ["PARCELA_CONFIG"], str(fixture.root / "config.yaml"))
                self.assertEqual(os.environ["PARCELA_STATE_DIR"], str(fixture.state))
                self.assertEqual(os.environ["PARCELA_NO_TRUST"], "1")
                for name in settings.keys() - {"PARCELA_CONFIG", "PARCELA_STATE_DIR"}:
                    self.assertNotIn(name, os.environ)

            with patch.object(fixture, "close", side_effect=check) as close:
                with fixture:
                    check()
                close.assert_called_once()
            for name, value in settings.items():
                self.assertEqual(os.environ[name], value)
