#!/usr/bin/env python3
"""Build a Tanzanite release using the official DCP payload pinned for its target."""

import argparse
import gzip
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOCK = ROOT / "crates" / "tanzanite-host" / "dcp-packages.lock.json"
# Both Windows toolchains run the same official, architecture-specific DCP.
WINDOWS_TARGETS = {
    "aarch64-pc-windows-gnullvm": "aarch64-pc-windows-msvc",
    "x86_64-pc-windows-gnullvm": "x86_64-pc-windows-msvc",
}
NOTICES = {"LICENSE": "tools/LICENSE", "NOTICE": "tools/NOTICE",
           "THIRD-PARTY-NOTICES.TXT": "THIRD-PARTY-NOTICES.TXT"}


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def default_cache():
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local")
    else:
        base = os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")
    return Path(base) / "tanzanite" / "nuget"


def verify(path, expected):
    actual = digest(path)
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {path}: expected {expected}, got {actual}")


def obtain_package(cache, rid, version, expected):
    package = f"aspire.hosting.orchestration.{rid}"
    filename = f"{package}.{version}.nupkg"
    cache.mkdir(parents=True, exist_ok=True)
    destination = cache / filename
    if destination.exists():
        verify(destination, expected)
        return destination
    url = f"https://api.nuget.org/v3-flatcontainer/{package}/{version}/{filename}"
    print(f"Fetching {url}", flush=True)
    # An interrupted download must never replace a verified shared cache entry.
    with tempfile.TemporaryDirectory(dir=cache) as staging:
        partial = Path(staging) / filename
        with urllib.request.urlopen(url, timeout=60) as source, partial.open("wb") as out:
            shutil.copyfileobj(source, out)
        verify(partial, expected)
        os.replace(partial, destination)
    return destination


@contextmanager
def normalized_tar(path):
    with path.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=6) as gz:
            with tarfile.open(fileobj=gz, mode="w|", format=tarfile.USTAR_FORMAT) as archive:
                yield archive


def add_file(archive, name, stream, size, executable=False):
    # TarInfo defaults to uid/gid/mtime 0 and empty owner names on every host.
    info = tarfile.TarInfo(name)
    info.size = size
    info.mode = 0o755 if executable else 0o644
    archive.addfile(info, stream)


def add_zip_file(archive, package, member, name, executable=False):
    with package.open(member) as source:
        add_file(archive, name, source, member.file_size, executable)


def bundle_dcp(package_path, output, rid, lock):
    dcp = "dcp.exe" if rid.startswith("win-") else "dcp"
    with zipfile.ZipFile(package_path) as package:
        members = {}
        for entry in package.infolist():
            if entry.filename.startswith("tools/"):
                name = entry.filename[len("tools/"):]
            elif entry.filename == "THIRD-PARTY-NOTICES.TXT":
                name = entry.filename
            else:
                continue
            if entry.is_dir():
                continue
            if (not name or any(p in ("", ".", "..") for p in name.split("/")) or
                    "\\" in name or ":" in name or name in members or
                    stat.S_ISLNK(entry.external_attr >> 16)):
                raise ValueError(f"unexpected package member {entry.filename!r}")
            members[name] = entry
        required = {dcp, "dcptun_c", *NOTICES, "_manifest/spdx_2.2/bsi.json"}
        missing = required - members.keys()
        if missing:
            raise ValueError(f"{rid} package is missing files: {sorted(missing)}")
        origin = json.loads(package.read(members["_manifest/spdx_2.2/bsi.json"])
                            .decode("utf-8-sig"))["Data"]
        if (origin["Build.BuildNumber"] != lock["dcp_version"] or
                origin["Build.SourceVersion"] != lock["dcp_commit"]):
            raise ValueError(f"{rid} package SBOM does not match the pinned DCP build")
        with normalized_tar(output) as archive:
            for name, member in sorted(members.items()):
                add_zip_file(archive, package, member, name, name in (dcp, "dcptun_c"))


def build_cli(target, payload):
    env = dict(os.environ, TANZANITE_DCP_BUNDLE=str(payload.resolve()))
    # Cargo reports the actual executable location, including custom target-dir.
    command = ["cargo", "build", "--locked", "--release", "--target", target, "-p",
               "tanzanite-cli", "--bin", "tanzanite", "--message-format=json-render-diagnostics"]
    result = subprocess.run(command, cwd=ROOT, env=env, check=True,
                            stdout=subprocess.PIPE, text=True, encoding="utf-8")
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if (message.get("reason") == "compiler-artifact" and
                message["target"]["name"] == "tanzanite" and message.get("executable")):
            return Path(message["executable"])
    raise RuntimeError("Cargo completed without reporting the tanzanite executable")


def write_release(executable, package_path, destination, windows):
    with zipfile.ZipFile(package_path) as package, normalized_tar(destination) as archive:
        with executable.open("rb") as source:
            name = "tanzanite.exe" if windows else "tanzanite"
            add_file(archive, name, source, executable.stat().st_size, executable=True)
        for name, member in sorted(NOTICES.items()):
            add_zip_file(archive, package, package.getinfo(member), f"licenses/dcp/{name}")


def dcp_targets(lock):
    targets = lock["targets"].copy()
    for alternative, native in WINDOWS_TARGETS.items():
        targets[alternative] = targets[native]
    return targets


def main():
    lock = json.loads(LOCK.read_text(encoding="utf-8"))
    targets = dcp_targets(lock)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=sorted(targets), required=True)
    parser.add_argument("--cache-dir", type=Path, default=default_cache(),
                        help="verified NuGet download cache")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "dist",
                        help="release archive and SHA-256 destination (default: dist/)")
    args = parser.parse_args()
    source = targets[args.target]
    package = obtain_package(args.cache_dir, source["rid"], lock["nuget_version"], source["sha256"])
    args.output_dir.mkdir(parents=True, exist_ok=True)
    filename = f"tanzanite-{args.target}.tar.gz"
    with tempfile.TemporaryDirectory(dir=args.output_dir) as staging:
        work = Path(staging)
        payload = work / "dcp.tar.gz"
        bundle_dcp(package, payload, source["rid"], lock)
        executable = build_cli(args.target, payload)
        archive = work / filename
        write_release(executable, package, archive, source["rid"].startswith("win-"))
        checksum = work / (filename + ".sha256")
        checksum.write_bytes(f"{digest(archive)}  {filename}\n".encode("ascii"))
        os.replace(archive, args.output_dir / archive.name)
        os.replace(checksum, args.output_dir / checksum.name)
    print(args.output_dir / filename, flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError, zipfile.BadZipFile) as exc:
        sys.exit(f"error: {exc}")
