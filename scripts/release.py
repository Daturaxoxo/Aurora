import os
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = ROOT / "target" / "release"
OUT_DIR = ROOT / "release"

PACKAGES = ("aurora", "helper")
EXES = ("aurora.exe", "AuroraEngine.exe")
BIN_FILES = (
    "*/aes.key",
    "*/keys.json",
    "*/mappings.usmap",
    "*/Addons/*/*.auadd",
)


def release_name():
    with open(ROOT / "crates" / "METADATA.toml", "rb") as f:
        app = tomllib.load(f)["app"]
    channel = os.environ.get("AURORA_CHANNEL") or app.get("build", "nightly")
    suffix = "" if channel.lower() == "stable" else f"-{channel.lower()}"
    return f"aurora-{app['version']}{suffix}-windows.zip"


def build():
    command = ["cargo", "build", "--release"]
    for package in PACKAGES:
        command += ["-p", package]
    subprocess.run(command, cwd=ROOT, check=True)


def collect_files():
    files = [(TARGET / exe, exe) for exe in EXES]
    for pattern in BIN_FILES:
        for path in sorted((ROOT / "Bin").glob(pattern)):
            files.append((path, path.relative_to(ROOT).as_posix()))
    return files


def package():
    OUT_DIR.mkdir(exist_ok=True)
    archive = OUT_DIR / release_name()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for path, name in collect_files():
            z.write(path, name)
            print(f"Added {name}")
    print(f"Wrote {archive} ({archive.stat().st_size / 1024 / 1024:.1f} MB)")


def main():
    if sys.platform != "win32":
        sys.exit("RELEASE: only Windows releases are supported")
    try:
        build()
    except subprocess.CalledProcessError as e:
        sys.exit(e.returncode)
    package()


if __name__ == "__main__":
    main()
