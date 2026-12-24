import hashlib
import io
import json
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import patch

import pending_crates


class PendingCratesTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.packages = {"tanzanite": "0.2.1", "tanzanite-cli": "0.2.1"}
        (self.directory / "tanzanite-0.2.1.crate").write_bytes(b"published")

    def index(self, version, *, yanked=False):
        entry = {"vers": version, "cksum": hashlib.sha256(b"published").hexdigest(),
                 "yanked": yanked}
        return io.BytesIO(json.dumps(entry).encode())

    @patch("urllib.request.urlopen")
    def test_retry_skips_only_identical_versions(self, fetch):
        fetch.side_effect = [self.index("0.2.1"), self.index("0.2.0")]
        self.assertEqual(list(pending_crates.pending(self.packages, self.directory)),
                         ["tanzanite-cli"])
        self.assertEqual(fetch.call_args.args[0].full_url,
                         "https://index.crates.io/ta/nz/tanzanite-cli")

    @patch("urllib.request.urlopen")
    def test_different_contents_abort_release(self, fetch):
        fetch.return_value = self.index("0.2.1")
        (self.directory / "tanzanite-0.2.1.crate").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "different contents"):
            list(pending_crates.pending(self.packages, self.directory))

    @patch("urllib.request.urlopen")
    def test_yanked_version_aborts_release(self, fetch):
        fetch.return_value = self.index("0.2.1", yanked=True)
        with self.assertRaisesRegex(ValueError, "yanked"):
            list(pending_crates.pending(self.packages, self.directory))

    @staticmethod
    def http_error(code):
        return urllib.error.HTTPError("https://index.crates.io", code, "failure", {}, None)

    @patch("urllib.request.urlopen")
    def test_only_registered_names_go_to_trusted_publishing(self, fetch):
        fetch.side_effect = [self.index("0.2.0"), self.http_error(404)]
        output = self.directory / "output"
        pending_crates.prepare_outputs(self.packages, self.directory, output)
        self.assertEqual(output.read_text(), "packages=tanzanite\ninitial=tanzanite-cli\n")

    @patch("urllib.request.urlopen")
    def test_registry_failure_aborts_before_publishing(self, fetch):
        output = self.directory / "output"
        for code in [403, 429, 503]:
            fetch.side_effect = [self.index("0.2.0"), self.http_error(code)]
            with self.assertRaises(urllib.error.HTTPError):
                pending_crates.prepare_outputs(self.packages, self.directory, output)
            self.assertFalse(output.exists())

    @patch("pending_crates.time.sleep")
    @patch("urllib.request.urlopen")
    def test_verification_waits_for_missing_names_and_versions(self, fetch, sleep):
        (self.directory / "tanzanite-cli-0.2.1.crate").write_bytes(b"published")
        fetch.side_effect = [self.index("0.2.0"), self.http_error(404),
                             self.index("0.2.1"), self.index("0.2.1")]
        pending_crates.verify_published(self.packages, self.directory, 60)
        sleep.assert_called_once()
        self.assertEqual(fetch.call_count, 4)

    @patch("urllib.request.urlopen")
    def test_verification_never_skips_missing_or_mismatched_packages(self, fetch):
        fetch.side_effect = [self.index("0.2.1"), self.http_error(404)]
        with self.assertRaisesRegex(ValueError, "tanzanite-cli 0.2.1"):
            pending_crates.verify_published(self.packages, self.directory, 0)
        fetch.side_effect = [self.index("0.2.1"), self.index("0.2.1")]
        (self.directory / "tanzanite-cli-0.2.1.crate").write_bytes(b"different")
        with self.assertRaisesRegex(ValueError, "different contents"):
            pending_crates.verify_published(self.packages, self.directory, 60)


if __name__ == "__main__":
    unittest.main()
