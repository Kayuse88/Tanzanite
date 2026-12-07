import json
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

import package_cli as pack


class PackageCliTests(unittest.TestCase):
    def test_payload_and_release_preserve_layout_and_notices(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            package = work / "fixture.nupkg"
            binaries = {"tools/dcp.exe": b"DCP", "tools/dcptun_c": b"helper"}
            notices = {member: name.encode() for name, member in pack.NOTICES.items()}
            origin = {"Data": {"Build.BuildNumber": "0.27.3", "Build.SourceVersion": "commit"}}
            sbom = "_manifest/spdx_2.2/bsi.json"
            with zipfile.ZipFile(package, "w") as z:
                for name, data in {**binaries, **notices}.items():
                    z.writestr(name, data)
                z.writestr("tools/" + sbom, json.dumps(origin))
            lock = {"dcp_version": "0.27.3", "dcp_commit": "commit"}
            payload = work / "payload.tar.gz"
            pack.bundle_dcp(package, payload, "win-x64", lock)
            first = pack.digest(payload)
            pack.bundle_dcp(package, payload, "win-x64", lock)
            self.assertEqual(first, pack.digest(payload))
            with tarfile.open(payload) as t:
                self.assertEqual(set(t.getnames()), {*pack.NOTICES, "dcp.exe", "dcptun_c", sbom})
                for member in t:
                    self.assertTrue(member.isreg())
                    self.assertEqual(member.mode, 0o755 if member.name in {"dcp.exe", "dcptun_c"} else 0o644)
                    self.assertEqual(member.mtime, 0)
                    self.assertEqual((member.uid, member.gid), (0, 0))
            release = work / "release.tar.gz"
            binary = work / "tanzanite.exe"
            binary.write_bytes(b"CLI")
            pack.write_release(binary, package, release, windows=True)
            with tarfile.open(release) as t:
                self.assertEqual(t.extractfile("tanzanite.exe").read(), b"CLI")
                for name in pack.NOTICES:
                    self.assertEqual(t.extractfile(f"licenses/dcp/{name}").read(), name.encode())

    def test_windows_llvm_and_msvc_targets_share_one_verified_dcp(self):
        lock = json.loads(pack.LOCK.read_text(encoding="utf-8"))
        targets = pack.dcp_targets(lock)
        for arch, rid in [("aarch64", "win-arm64"), ("x86_64", "win-x64")]:
            native = targets[f"{arch}-pc-windows-msvc"]
            other = targets[f"{arch}-pc-windows-gnullvm"]
            self.assertEqual(native["rid"], rid)
            self.assertEqual(other, native)

    def test_rejects_corrupted_cache_before_build_or_download(self):
        with tempfile.TemporaryDirectory() as tmp:
            cache = Path(tmp)
            path = cache / "aspire.hosting.orchestration.test.1.nupkg"
            path.write_bytes(b"corrupt")
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                pack.obtain_package(cache, "test", "1", "0" * 64)


if __name__ == "__main__":
    unittest.main()
