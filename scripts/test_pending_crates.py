import hashlib
import io
import json
import tempfile
import unittest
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


if __name__ == "__main__":
    unittest.main()
