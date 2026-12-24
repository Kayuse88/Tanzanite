"""List crates still needed for a release, including after a partial upload."""

import argparse
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

from package_cli import ROOT, digest


def published_checksum(name, version):
    # All Tanzanite crates use the four-or-more-character sparse index layout.
    url = f"https://index.crates.io/{name[:2]}/{name[2:4]}/{name}"
    request = urllib.request.Request(url, headers={
        "User-Agent": "Tanzanite release (https://github.com/Kayuse88/tanzanite)"
    })
    with urllib.request.urlopen(request, timeout=30) as response:
        for line in response:
            entry = json.loads(line)
            if entry["vers"] == version:
                if entry["yanked"]:
                    raise ValueError(f"{name} {version} was yanked")
                return entry["cksum"]
    return None


def pending(packages, directory, *, initial=None):
    for name, version in packages.items():
        try:
            checksum = published_checksum(name, version)
        except urllib.error.HTTPError as exc:
            # Trusted Publishing can update a registered crate only. Do not
            # treat other registry errors as an unregistered name.
            exc.close()
            if exc.code != 404 or initial is None:
                raise
            initial.append(name)
            continue
        if checksum is None:
            yield name
        elif digest(directory / f"{name}-{version}.crate") != checksum:
            raise ValueError(f"{name} {version} is already published with different contents")
        else:
            print(f"Already published and verified {name} {version}", file=sys.stderr)


def prepare_outputs(packages, directory, output):
    initial = []
    registered = list(pending(packages, directory, initial=initial))
    with output.open("a", encoding="utf-8") as stream:
        print("packages=" + " ".join(registered), file=stream)
        print("initial=" + " ".join(initial), file=stream)
    if initial:
        print("::notice::First publication required for " + ", ".join(initial))


def verify_published(packages, directory, timeout):
    """Require every version and checksum before creating a GitHub Release."""
    deadline = time.monotonic() + timeout
    remaining = packages
    while remaining:
        initial = []
        missing = list(pending(remaining, directory, initial=initial)) + initial
        if not missing:
            return
        remaining = {name: packages[name] for name in missing}
        names = ", ".join(f"{name} {v}" for name, v in remaining.items())
        left = deadline - time.monotonic()
        if left <= 0:
            raise ValueError(f"unpublished crates: {names}. Complete first publications "
                             "from this tag, then re-run failed jobs.")
        print(f"Waiting for crates.io: {names}", flush=True)
        time.sleep(min(left, 20))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--github-output", type=Path)
    mode.add_argument("--verify-timeout", type=int, metavar="SECONDS")
    args = parser.parse_args()
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--no-deps"], cwd=ROOT
    ))
    packages = {p["name"]: p["version"] for p in metadata["packages"] if p["publish"] != []}
    directory = Path(metadata["target_directory"]) / "package"
    if args.verify_timeout is not None:
        verify_published(packages, directory, args.verify_timeout)
        return
    # Package the full set so local workspace dependencies resolve as in the first upload.
    subprocess.run(
        ["cargo", "package", "--locked", "--no-verify", "--registry", "crates-io",
         *(f"--package={name}" for name in packages)],
        cwd=ROOT, check=True, stdout=sys.stderr,
    )
    if args.github_output:
        prepare_outputs(packages, directory, args.github_output)
    else:
        print(" ".join(pending(packages, directory)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(f"error: {exc}")
