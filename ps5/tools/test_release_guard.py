# SPDX-License-Identifier: MIT
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
import zipfile

import release_guard as rg


class ReleaseGuardTests(unittest.TestCase):
    def test_version_from_ref(self):
        self.assertEqual(rg.version_from_ref("refs/heads/release/ps5-1.0.0"), "1.0.0")
        self.assertEqual(rg.version_from_ref("release/ps5-1.2.3"), "1.2.3")
        with self.assertRaises(rg.Refused):
            rg.version_from_ref("refs/tags/ps5-v1.0.0")
        with self.assertRaises(rg.Refused):
            rg.version_from_ref("refs/heads/main")

    def test_content_version_mapping(self):
        self.assertEqual(rg.content_version_for("1.0.0"), "01.000.000")
        self.assertEqual(rg.content_version_for("1.2.15"), "01.002.015")

    def test_sums_and_verify_roundtrip(self):
        with TemporaryDirectory() as td:
            folder = Path(td)
            (folder / "PPSA83603.zip").write_bytes(b"zip-payload")
            (folder / "PPSA83603-ps5-v1.0.0.ffpkg.zip").write_bytes(b"ffpkg-payload")
            rg.write_sums(folder)
            self.assertEqual(len(rg.verify_sums(folder)), 2)
            (folder / "PPSA83603.zip").write_bytes(b"tampered")
            with self.assertRaises(rg.Refused):
                rg.verify_sums(folder)

    def test_decide_draft_and_published_protection(self):
        sha = "a" * 40
        self.assertEqual(rg.decide("ps5-v1.0.0", sha, 1, "", "release not found"), "create")
        draft = json.dumps({"tagName": "ps5-v1.0.0", "isDraft": True, "isImmutable": False})
        self.assertEqual(rg.decide("ps5-v1.0.0", sha, 0, draft, ""), "update")
        published = json.dumps({"tagName": "ps5-v1.0.0", "isDraft": False, "isImmutable": False})
        with self.assertRaises(rg.Refused):
            rg.decide("ps5-v1.0.0", sha, 0, published, "")

    def test_check_zip_sce_sys(self):
        repo_root = Path(__file__).resolve().parents[2]
        with TemporaryDirectory() as td:
            z = Path(td) / "PPSA83603.zip"
            with zipfile.ZipFile(z, "w") as zf:
                zf.writestr("PPSA83603/sce_sys/param.json", (repo_root / "sce_sys/param.json").read_bytes())
                zf.writestr("PPSA83603/sce_sys/icon0.png", (repo_root / "sce_sys/icon0.png").read_bytes())
            rg.check_zip_sce_sys(z, repo_root / "sce_sys")


if __name__ == "__main__":
    unittest.main()
