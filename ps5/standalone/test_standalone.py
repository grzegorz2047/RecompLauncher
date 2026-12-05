# SPDX-License-Identifier: MIT

import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory
import unittest
import zipfile

from standalone.image import write_app_zip
from standalone.native.build_prefix_seed import (
    CONSOLE_CPU, CPU_KEY, PC_CPU, overlay_dxvk_modules, overlay_prospero_pe_modules,
    rewrite_system_reg, sanitize_symlinks,
)
from standalone.stage import (
    APP_SUBDIR, LIBRARY_EXE, LIBRARY_PROFILE, REPO_ROOT, RUNNER_EXECUTABLE, RUNTIME_DLLS, TITLE_ID,
    stage, vkd3d_cache_folder,
)


class StandaloneTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_full_stage_keeps_seed_and_profiles_isolated(self):
        runtime = self.root / "runtime"
        runner = self.root / "runner"
        seed = self.root / "seed"
        runtime.mkdir()
        runner.mkdir()
        seed.mkdir()
        (runtime / "licenses").mkdir()
        for name in RUNTIME_DLLS:
            (runtime / name).write_bytes(b"test runtime dll")
        for name in ("eboot.bin", "sce_sys/icon0.png", "sce_module/libc.prx", "SOURCES.txt",
                     "win/wine/lib/wine/x86_64-unix/ntdll.prx",
                     "win/wine/lib/wine/x86_64-unix/wineps5.prx"):
            entry = runner / name
            entry.parent.mkdir(parents=True, exist_ok=True)
            entry.write_bytes(b"test runner file")
        param = runner / "sce_sys/param.json"
        param.write_text('{"titleId":"PPSA99995"}', encoding="utf-8")
        for name in ("system.reg", "user.reg", "userdef.reg"):
            (seed / name).write_text("test registry", encoding="utf-8")
        (seed / "drive_c/windows").mkdir(parents=True)
        (seed / "dosdevices").mkdir()
        (seed / "dosdevices/.pw-symlinks").write_text("c:\t../drive_c\n", encoding="utf-8")

        library = self.root / "bin" / LIBRARY_EXE
        library.parent.mkdir(parents=True)
        library.write_bytes(b"MZ RecompLauncher-PS5: library window opened")
        launcher = self.root / "launcher.bin"
        launcher.write_bytes(b"\x7fELF native launcher fixture")

        output = self.root / "bad" / TITLE_ID
        with self.assertRaisesRegex(ValueError, f"already be built for {TITLE_ID}"):
            stage(runtime, output, runner, seed, library_exe=library, launcher=launcher)
        self.assertFalse(output.exists())

        param.write_text(f'{{"titleId":"{TITLE_ID}"}}', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "native ELF or SELF"):
            stage(runtime, output, runner, seed, library_exe=library, launcher=library)
        self.assertFalse(output.exists())

        stage(runtime, output, runner, seed, library_exe=library, launcher=launcher)
        self.assertEqual((output / "eboot.bin").read_bytes(), launcher.read_bytes())
        self.assertEqual((output / RUNNER_EXECUTABLE).read_bytes(), (runner / "eboot.bin").read_bytes())
        metadata = json.loads((output / "sce_sys/param.json").read_text(encoding="utf-8"))
        self.assertEqual(metadata["localizedParameters"]["en-US"]["titleName"], "RecompLauncher")
        self.assertEqual((output / "sce_sys/icon0.png").read_bytes(), (REPO_ROOT / "sce_sys/icon0.png").read_bytes())
        self.assertEqual((output / "profiles/profiles.lst").read_text(), f"{LIBRARY_PROFILE}\n")
        self.assertTrue((output / APP_SUBDIR / "cache/library").is_dir())
        self.assertTrue((output / APP_SUBDIR / "cache/game").is_dir())
        self.assertTrue((output / APP_SUBDIR / "games").is_dir())
        self.assertFalse((seed / "drive_c/RecompLauncher").exists())
        stamp1 = (output / APP_SUBDIR / "runtime-stamp.txt").read_text(encoding="ascii").strip()
        self.assertEqual(len(stamp1), 64)

        library.write_bytes(b"MZ RecompLauncher-PS5: library window opened v2")
        output_v2 = self.root / "v2" / TITLE_ID
        stage(runtime, output_v2, runner, seed, library_exe=library, launcher=launcher)
        stamp2 = (output_v2 / APP_SUBDIR / "runtime-stamp.txt").read_text(encoding="ascii").strip()
        self.assertEqual(len(stamp2), 64)
        self.assertNotEqual(stamp1, stamp2)

    def test_vkd3d_cache_folder_validation(self):
        self.assertEqual(
            vkd3d_cache_folder(b"[debug]\nenv = VKD3D_SHADER_CACHE_PATH=C:/RecompLauncher/cache/library\n"),
            "library",
        )
        self.assertEqual(
            vkd3d_cache_folder(b"env = VKD3D_SHADER_CACHE_PATH=C:\\RecompLauncher\\cache\\a\\b\n"),
            "a/b",
        )
        self.assertIsNone(vkd3d_cache_folder(b"env = VKD3D_DEBUG=warn\n"))
        for bad in (b"D:/cache/x", b"C:/RecompLauncher/cache/", b"C:/RecompLauncher/cache/../prefix"):
            with self.assertRaises(ValueError):
                vkd3d_cache_folder(b"env = VKD3D_SHADER_CACHE_PATH=" + bad + b"\n")

    def test_prefix_seed_registry_rewrite_preserves_other_sections(self):
        reg = (
            b"WINE REGISTRY Version 2\n\n"
            b"[Software\\\\Microsoft\\\\Other]\n" + PC_CPU + b"\n\n"
            + CPU_KEY + b"\n" + PC_CPU + b"\n\n"
            b"[Software\\\\Trailing]\n@=\"keep\"\n"
        )
        rewritten = rewrite_system_reg(reg)
        self.assertIn(CPU_KEY + b"\n" + CONSOLE_CPU, rewritten)
        self.assertIn(b"[Software\\\\Microsoft\\\\Other]\n" + PC_CPU, rewritten)
        self.assertIn(b"[Software\\\\Trailing]\n@=\"keep\"", rewritten)
        sanitize_symlinks(self.root)

    def test_overlay_prospero_pe_modules_adds_missing_wine11_dlls(self):
        prefix = self.root / "prefix"
        (prefix / "drive_c/windows/system32").mkdir(parents=True)
        (prefix / "drive_c/windows/syswow64").mkdir(parents=True)
        (prefix / "drive_c/windows/system32/advapi32.dll").write_bytes(b"old-wine9")
        rel_zip = self.root / "prospero-win.zip"
        with zipfile.ZipFile(rel_zip, "w") as zf:
            zf.writestr("PPSA99995/win/wine/lib/wine/x86_64-windows/wowprospero.dll", b"wow")
            zf.writestr("PPSA99995/win/wine/lib/wine/x86_64-windows/advapi32.dll", b"new-wine11")
            zf.writestr("PPSA99995/win/wine/lib/wine/x86_64-windows/cryptbase.dll", b"cryptbase11")
            zf.writestr("PPSA99995/win/wine/lib/wine/i386-windows/cryptbase.dll", b"cryptbase32")
        overlay_prospero_pe_modules(prefix, rel_zip)
        self.assertEqual((prefix / "drive_c/windows/system32/advapi32.dll").read_bytes(), b"new-wine11")
        self.assertEqual((prefix / "drive_c/windows/system32/cryptbase.dll").read_bytes(), b"cryptbase11")
        self.assertEqual((prefix / "drive_c/windows/syswow64/cryptbase.dll").read_bytes(), b"cryptbase32")

    def test_overlay_dxvk_modules_installs_x64_and_x32(self):
        prefix = self.root / "prefix-dxvk"
        (prefix / "drive_c/windows/system32").mkdir(parents=True)
        (prefix / "drive_c/windows/system32/dxgi.dll").write_bytes(b"wine-builtin-dxgi")
        dxvk_tgz = self.root / "dxvk.tar.gz"
        with tarfile.open(dxvk_tgz, "w:gz") as tf:
            for member_name, payload in (
                ("dxvk-2.6.2-prospero3/x64/dxgi.dll", b"dxvk-x64-dxgi"),
                ("dxvk-2.6.2-prospero3/x64/d3d11.dll", b"dxvk-x64-d3d11"),
                ("dxvk-2.6.2-prospero3/x32/dxgi.dll", b"dxvk-x32-dxgi"),
                ("dxvk-2.6.2-prospero3/x32/d3d9.dll", b"dxvk-x32-d3d9"),
            ):
                info = tarfile.TarInfo(name=member_name)
                info.size = len(payload)
                tf.addfile(info, io.BytesIO(payload))
        overlay_dxvk_modules(prefix, dxvk_tgz)
        self.assertEqual((prefix / "drive_c/windows/system32/dxgi.dll").read_bytes(), b"dxvk-x64-dxgi")
        self.assertEqual((prefix / "drive_c/windows/system32/d3d11.dll").read_bytes(), b"dxvk-x64-d3d11")
        self.assertEqual((prefix / "drive_c/windows/syswow64/dxgi.dll").read_bytes(), b"dxvk-x32-dxgi")
        self.assertEqual((prefix / "drive_c/windows/syswow64/d3d9.dll").read_bytes(), b"dxvk-x32-d3d9")

    def test_write_app_zip_preserves_top_level_title_id_and_exec_bits(self):
        app = self.root / "staged"
        (app / "sce_sys").mkdir(parents=True)
        (app / "runtime").mkdir()
        (app / "eboot.bin").write_bytes(b"\x7fELF")
        (app / RUNNER_EXECUTABLE).write_bytes(b"\x7fELF")
        (app / "sce_sys/param.json").write_text(f'{{"titleId":"{TITLE_ID}"}}', encoding="utf-8")
        (app / "sce_sys/icon0.png").write_bytes(b"\x89PNG")
        out_zip = self.root / f"out/{TITLE_ID}.zip"
        digest = write_app_zip(app, out_zip)
        self.assertEqual(len(digest), 64)
        with zipfile.ZipFile(out_zip, "r") as zf:
            names = set(zf.namelist())
            self.assertIn(f"{TITLE_ID}/eboot.bin", names)
            self.assertIn(f"{TITLE_ID}/sce_sys/param.json", names)
            self.assertIn(f"{TITLE_ID}/sce_sys/icon0.png", names)
            eboot_mode = (zf.getinfo(f"{TITLE_ID}/eboot.bin").external_attr >> 16) & 0o777
            param_mode = (zf.getinfo(f"{TITLE_ID}/sce_sys/param.json").external_attr >> 16) & 0o777
            self.assertEqual(eboot_mode, 0o755)
            self.assertEqual(param_mode, 0o644)

    def test_native_problem_report_explains_failures_in_plain_language(self):
        cc = shutil.which("clang") or shutil.which("gcc") or shutil.which("cc")
        if not cc:
            self.skipTest("No C compiler available on host")
        native_dir = Path(__file__).with_name("native")
        root = self.root / "storage"
        root.mkdir()
        harness = self.root / "test_problem.c"
        binary = self.root / ("test_problem.exe" if os.name == "nt" else "test_problem")
        harness.write_text(
            r"""
            #include <assert.h>
            #include <errno.h>
            #include <stdio.h>
            #include <string.h>
            #include "rl_problem.h"
            extern char rl_problem_last_notice[1024];

            static int has(const char *text, const char *part) { return strstr(text, part) != NULL; }

            int main(int argc, char **argv) {
                (void)argc;
                static char buf[4096];
                struct rl_problem p;
                const char *stages[] = { "storage-root-mkdir", "storage-prefix-copy", "library-incomplete",
                    "load-exec-returned", "elevation-failed", "library-unavailable", "wine-start-failed",
                    "wine-exit-early", "seed-repair-failed", "something-new" };
                for (size_t i = 0; i < sizeof(stages) / sizeof(stages[0]); i++) {
                    rl_problem_lookup(stages[i], 0, &p);
                    assert(p.notice && p.what && p.why && p.steps && p.steps[0] == '1');
                    assert(strlen(p.notice) < 120);
                    assert(rl_problem_format(stages[i], 7, "01.000.001", buf, sizeof(buf)) > 0);
                    assert(has(buf, "What to try:\n1. "));
                    assert(has(buf, "TROUBLESHOOTING.md"));
                    assert(has(buf, "stage="));
                    assert(has(buf, "version=01.000.001"));
                }
                rl_problem_lookup("storage-prefix-copy", ENOSPC, &p);
                assert(has(p.notice, "free space"));
                rl_problem_lookup("storage-prefix-copy", EPERM, &p);
                assert(has(p.notice, "777") && has(p.steps, "File permissions"));
                rl_problem_lookup("elevation-failed", 61, &p);
                assert(has(p.notice, "9021"));
                assert(rl_problem_format("x", 1, NULL, buf, 16) == -1);

                assert(rl_problem_report(argv[1], "elevation-failed", 54) == 1);
                assert(has(rl_problem_last_notice, "Lapy"));
                assert(has(rl_problem_last_notice, "RECOMPLAUNCHER-PROBLEM.txt"));
                char path[512];
                snprintf(path, sizeof(path), "%s/RECOMPLAUNCHER-PROBLEM.txt", argv[1]);
                FILE *f = fopen(path, "rb");
                assert(f);
                size_t n = fread(buf, 1, sizeof(buf) - 1, f);
                buf[n] = 0;
                fclose(f);
                assert(has(buf, "Lapy could not give RecompLauncher the access"));
                assert(has(buf, "stage=elevation-failed code=54"));
                strcpy(rl_problem_last_notice, "unchanged");
                assert(rl_problem_report(argv[1], "wine-exit-early", 0) == 0);
                assert(strcmp(rl_problem_last_notice, "unchanged") == 0);
                puts("problem ok");
                return 0;
            }
            """,
            encoding="utf-8",
        )
        subprocess.run(
            [cc, "-std=c11", "-Wall", "-Wextra", "-Werror", "-DRL_PROBLEM_HOST",
             "-I", str(native_dir), str(native_dir / "rl_problem.c"), str(harness), "-o", str(binary)],
            check=True,
        )
        out = subprocess.check_output([str(binary), str(root)], text=True)
        self.assertIn("problem ok", out)


if __name__ == "__main__":
    unittest.main()
