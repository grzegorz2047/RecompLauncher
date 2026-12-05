# SPDX-License-Identifier: MIT
"""Stage the RecompLauncher PS5 standalone data seed and app folder."""

import argparse
from hashlib import file_digest, sha256
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory


PS5_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = PS5_ROOT.parent
TITLE_ID = "PPSA83603"
APP_SUBDIR = "prefix/drive_c/RecompLauncher"
GAME_ROOT = f"{APP_SUBDIR}/games"
LIBRARY_PROFILE = "recomplauncher-library.profile"
LIBRARY_EXE = "recomp-launcher-ps5.exe"
RUNNER_EXECUTABLE = "runtime/pw_runner.bin"
RUNTIME_DLLS = ("d3d12.dll", "d3d12core.dll")
USER_DATA = Path("drive_c/users/prospero/AppData/Local/RecompLauncher")


def require_files(root: Path, names: tuple[str, ...]) -> None:
    for name in names:
        file = root / name
        if not file.is_file() or file.stat().st_size == 0:
            raise ValueError(f"Missing or empty input: {file}")


def safe_tree(source: Path) -> None:
    """Pack normal files only. Console prefix links belong in .pw-symlinks tables."""
    if not source.is_dir() or source.is_symlink() or source.is_junction():
        raise ValueError(f"Expected a real directory: {source}")
    for directory, subdirs, files in source.walk(follow_symlinks=False):
        for name in subdirs + files:
            item = directory / name
            if item.is_symlink() or item.is_junction() or not (item.is_dir() or item.is_file()):
                raise ValueError(f"Unsupported package entry: {item}")


def verify_runner(runner: Path) -> None:
    safe_tree(runner)
    require_files(runner, (
        "eboot.bin", "sce_sys/param.json", "sce_sys/icon0.png", "sce_module/libc.prx",
        "win/wine/lib/wine/x86_64-unix/ntdll.prx",
        "win/wine/lib/wine/x86_64-unix/wineps5.prx", "SOURCES.txt",
    ))
    metadata = json.loads((runner / "sce_sys/param.json").read_text(encoding="utf-8-sig"))
    if not isinstance(metadata, dict) or metadata.get("titleId") != TITLE_ID:
        raise ValueError(f"Runner must already be built for {TITLE_ID}")
    writable = {"profiles", "prefix", "prefixes", "games", "logs", "saves", "cache"}
    if any(entry.name.casefold() in writable for entry in runner.iterdir()):
        raise ValueError("Use a clean runner release folder without writable title data")


def verify_launcher(runner: Path, launcher: Path) -> None:
    require_files(launcher.parent, (launcher.name,))
    if launcher.is_symlink():
        raise ValueError("Use a regular file for the RecompLauncher launcher executable")
    code = launcher.read_bytes()
    if not code.startswith((b"\x7fELF", b"\x4f\x15\x3d\x1d")):
        raise ValueError("Use a native ELF or SELF launcher executable")
    if code == (runner / "eboot.bin").read_bytes():
        raise ValueError("Supply the independently built RecompLauncher launcher executable")
    if (runner / RUNNER_EXECUTABLE).exists():
        raise ValueError(f"The supplied runner already contains {RUNNER_EXECUTABLE}")


def copy_title(
    runner: Path, destination: Path, launcher: Path | None, *, content_version: str | None = None,
) -> None:
    shutil.copytree(runner, destination)
    if launcher is None:
        return

    eboot = destination / "eboot.bin"
    secondary = destination / RUNNER_EXECUTABLE
    secondary.parent.mkdir(exist_ok=True)
    eboot.rename(secondary)
    shutil.copy2(launcher, eboot)

    param = destination / "sce_sys/param.json"
    metadata = json.loads(param.read_text(encoding="utf-8-sig"))
    if content_version is not None:
        metadata["contentVersion"] = content_version
    locales = metadata.setdefault("localizedParameters", {})
    if not isinstance(locales, dict):
        raise ValueError("Invalid localizedParameters in runner metadata")
    default_language = locales.setdefault("defaultLanguage", "en-US")
    if not isinstance(default_language, str) or default_language in {"", "defaultLanguage"}:
        raise ValueError("Invalid defaultLanguage in runner metadata")
    locales.setdefault(default_language, {})
    for language, fields in locales.items():
        if language != "defaultLanguage":
            if not isinstance(fields, dict):
                raise ValueError(f"Invalid {language} locale in runner metadata")
            fields["titleName"] = "RecompLauncher"
    param.write_text(json.dumps(metadata, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    shutil.copy2(REPO_ROOT / "sce_sys/icon0.png", destination / "sce_sys/icon0.png")

    license_path = destination / "licenses/RecompLauncher-PS5-native-launcher.txt"
    license_path.parent.mkdir(exist_ok=True)
    with license_path.open("xb") as license_file:
        license_file.write((PS5_ROOT / "standalone/LICENSE").read_bytes())


def verify_prefix_seed(seed: Path) -> None:
    safe_tree(seed)
    require_files(seed, ("system.reg", "user.reg", "userdef.reg", "dosdevices/.pw-symlinks"))
    links = (seed / "dosdevices/.pw-symlinks").read_text(encoding="utf-8").splitlines()
    if "c:\t../drive_c" not in links or not (seed / "drive_c/windows").is_dir():
        raise ValueError("Prefix seed is missing the console C: drive mapping or Windows folder")
    if (seed / "drive_c/RecompLauncher").exists() or (seed / USER_DATA).exists():
        raise ValueError("Use a clean prefix seed without installed RecompLauncher files or saves")


def vkd3d_cache_folder(profile: bytes) -> str | None:
    """The folder under C:/RecompLauncher/cache named by VKD3D_SHADER_CACHE_PATH, if any.

    vkd3d-proton never creates its cache folder; without it nothing is cached and every launch
    compiles all pipelines again, so the staged prefix must already contain it.
    """
    prefix = "env = VKD3D_SHADER_CACHE_PATH="
    for line in profile.decode("utf-8-sig").splitlines():
        line = line.strip()
        if not line.startswith(prefix):
            continue
        value = line[len(prefix):].strip().replace("\\", "/")
        head, sep, name = value.partition("C:/RecompLauncher/cache/")
        if head == "" and sep and name and all(part not in ("", ".", "..") for part in name.split("/")):
            return name
        raise ValueError(f"VKD3D_SHADER_CACHE_PATH must be a folder under C:/RecompLauncher/cache: {value!r}")
    return None


def read_library_executable(binary: Path) -> bytes:
    code = binary.read_bytes()
    if not code.startswith(b"MZ") or b"RecompLauncher-PS5: library window opened" not in code:
        raise ValueError("Expected a RecompLauncher PS5 release executable containing the TV UI marker")
    return code


def stage(
    runtime: Path,
    output: Path,
    runner: Path | None,
    seed: Path | None,
    *,
    library_exe: Path,
    launcher: Path | None = None,
) -> None:
    library_code = read_library_executable(library_exe)
    profile_name = LIBRARY_PROFILE
    profile = (PS5_ROOT / "configs" / profile_name).read_bytes()
    require_files(runtime, RUNTIME_DLLS)
    safe_tree(runtime / "licenses")

    if runner is not None and seed is None:
        raise ValueError("Supply --prefix-seed to stage a complete app")
    if seed is not None:
        verify_prefix_seed(seed)
    if launcher is not None and runner is None:
        raise ValueError("--launcher requires --runner and --prefix-seed")
    if runner is not None and seed is not None:
        verify_runner(runner)
        if launcher is not None:
            verify_launcher(runner, launcher)
        if output.name != TITLE_ID:
            raise ValueError(f"The complete app directory must be named {TITLE_ID}")
    for source in (runtime, runner, seed, library_exe.parent):
        if source is not None and output.resolve().is_relative_to(source.resolve()):
            raise ValueError(f"Output must be outside the input folder: {source}")
    if output.exists() or output.is_symlink():
        raise FileExistsError(f"Output already exists: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent, prefix="rl-stage-") as scratch:
        tree = Path(scratch) / TITLE_ID
        if runner is not None and seed is not None:
            copy_title(runner, tree, launcher)
        if seed is not None:
            shutil.copytree(seed, tree / "prefix")
        app_dir = tree / APP_SUBDIR
        app_dir.mkdir(parents=True)
        for name in RUNTIME_DLLS:
            shutil.copy2(runtime / name, app_dir / name)
        (app_dir / LIBRARY_EXE).write_bytes(library_code)
        hashes = {}
        for binary in sorted(app_dir.iterdir()):
            with binary.open("rb") as stream:
                hashes[binary.name] = file_digest(stream, "sha256").hexdigest()
        stamp = sha256()
        for name in sorted(hashes):
            stamp.update(f"{name}:{hashes[name]}\n".encode("ascii"))
        (app_dir / "runtime-stamp.txt").write_text(f"{stamp.hexdigest()}\n", encoding="ascii", newline="\n")
        shutil.copytree(runtime / "licenses", app_dir / "licenses")
        # Create cache folders after runtime-stamp hashing (which iterates files in app_dir).
        cache = vkd3d_cache_folder(profile)
        if cache is not None:
            (app_dir / "cache" / cache).mkdir(parents=True, exist_ok=True)
        (app_dir / "cache" / "game").mkdir(parents=True, exist_ok=True)
        (tree / GAME_ROOT).mkdir(parents=True, exist_ok=True)
        profiles = tree / "profiles"
        profiles.mkdir()
        (profiles / profile_name).write_bytes(profile)
        (profiles / "profiles.lst").write_text(f"{profile_name}\n", encoding="ascii", newline="\n")
        record = {
            "title_id": TITLE_ID,
            "contains_native_runner_and_prefix_seed": runner is not None,
            "game_install_path": GAME_ROOT,
            "runtime_sha256": hashes,
        }
        (tree / "RECOMPLAUNCHER-BUILD.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
        if output.exists() or output.is_symlink():
            raise FileExistsError(f"Output already exists: {output}")
        tree.rename(output)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="New directory for the staged data seed or app")
    parser.add_argument("--library-exe", type=Path, required=True, help="recomp-launcher-ps5.exe binary")
    parser.add_argument("--vkd3d-runtime", type=Path, required=True, help="Directory with d3d12.dll, d3d12core.dll, licenses/")
    parser.add_argument("--runner", type=Path, help="Already packaged prospero-win app for PPSA83603")
    parser.add_argument("--prefix-seed", type=Path, help="Clean console prefix for the supplied Wine build")
    parser.add_argument("--launcher", type=Path, help="Native RecompLauncher eboot built from ps5/standalone/native/launcher.c")
    args = parser.parse_args()
    try:
        stage(
            args.vkd3d_runtime, args.output, args.runner, args.prefix_seed,
            library_exe=args.library_exe, launcher=args.launcher,
        )
    except (OSError, ValueError, KeyError) as error:
        parser.exit(1, f"stage: {error}\n")
    print(f"Staged: {args.output.resolve()}")
    print(f"Recomp install path: {GAME_ROOT}")


if __name__ == "__main__":
    main()
