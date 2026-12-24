"""List crates still needed for a release, including after a partial upload."""

import json
import subprocess
import sys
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


def pending(packages, directory):
    for name, version in packages.items():
        checksum = published_checksum(name, version)
        if checksum is None:
            yield name
        elif digest(directory / f"{name}-{version}.crate") != checksum:
            raise ValueError(f"{name} {version} is already published with different contents")
        else:
            print(f"Already published and verified {name} {version}", file=sys.stderr)


def main():
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--no-deps"], cwd=ROOT
    ))
    packages = {p["name"]: p["version"] for p in metadata["packages"] if p["publish"] != []}
    # Package the full set so local workspace dependencies resolve as in the first upload.
    subprocess.run(
        ["cargo", "package", "--locked", "--no-verify", "--registry", "crates-io",
         *(f"--package={name}" for name in packages)],
        cwd=ROOT, check=True, stdout=sys.stderr,
    )
    directory = Path(metadata["target_directory"]) / "package"
    print(" ".join(pending(packages, directory)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(f"error: {exc}")
