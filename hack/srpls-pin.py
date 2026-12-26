#!/usr/bin/env python3
"""Pin another srpls release: python3 hack/srpls-pin.py 0.1.9

Reads the release's checksum file and the digests GitHub keeps for each asset, refuses to go
on unless both agree, and writes the version and the digests of the program files into
crates/muxus-session/src/sr_language/release.rs. Muxus downloads the new release in place of
the old one for whoever has set up checking, and then deletes the old one.

The counterpart of hack/srpls-pin.mjs in the TypeScript Muxus; standard library only.
"""

import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

REPOSITORY = "srl-labs/srpls"
PROGRAMS = [
    "srpls-darwin-amd64",
    "srpls-darwin-arm64",
    "srpls-linux-amd64",
    "srpls-linux-arm64",
    "srpls-windows-amd64.exe",
    "srpls-windows-arm64.exe",
]
RELEASE_FILE = (
    Path(__file__).resolve().parent.parent / "crates/muxus-session/src/sr_language/release.rs"
)
VERSION = re.compile(r'pub const SRPLS_VERSION: &str = "[^"]*";')
TABLE = re.compile(r"const SRPLS_SHA256: &\[\(&str, &str\)\] = &\[.*?\n\];", re.DOTALL)


def get(url: str, accept: str) -> bytes:
    request = urllib.request.Request(
        url, headers={"Accept": accept, "User-Agent": "muxus-srpls-pin"}
    )
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.read()
    except urllib.error.HTTPError as error:
        raise SystemExit(f"{url}: HTTP {error.code}") from error


def main() -> int:
    version = sys.argv[1].removeprefix("v") if len(sys.argv) == 2 else ""
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        print("usage: python3 hack/srpls-pin.py <version>, such as 0.1.9", file=sys.stderr)
        return 2

    release = json.loads(
        get(
            f"https://api.github.com/repos/{REPOSITORY}/releases/tags/v{version}",
            "application/vnd.github+json",
        )
    )
    assets = {asset["name"]: asset for asset in release["assets"]}
    checksums = assets.get(f"srpls_{version}_checksums.txt")
    if checksums is None:
        raise SystemExit(f"v{version} has no checksum file")
    listed = {}
    for line in get(checksums["browser_download_url"], "text/plain").decode().splitlines():
        parts = line.split()
        if len(parts) == 2:
            listed[parts[1]] = parts[0].lower()

    digests = {}
    for name in PROGRAMS:
        asset = assets.get(name)
        if asset is None:
            raise SystemExit(f"v{version} has no {name}")
        from_file = listed.get(name)
        from_github = (asset.get("digest") or "").removeprefix("sha256:").lower()
        if not from_file:
            raise SystemExit(f"{name} is missing from the checksum file")
        if not re.fullmatch(r"[0-9a-f]{64}", from_file):
            raise SystemExit(f"{name}: the checksum file has no SHA-256 digest for it")
        if from_github and from_github != from_file:
            raise SystemExit(
                f"{name}: checksum file says {from_file}, GitHub says {from_github}"
            )
        digests[name] = from_file

    source = RELEASE_FILE.read_text(encoding="utf-8")
    if not VERSION.search(source) or not TABLE.search(source):
        raise SystemExit(f"{RELEASE_FILE} no longer has the version and the table to replace")
    # As rustfmt lays the table out.
    rows = "".join(
        f'    (\n        "{name}",\n        "{digests[name]}",\n    ),\n' for name in PROGRAMS
    )
    table = f"const SRPLS_SHA256: &[(&str, &str)] = &[\n{rows}];"
    updated = VERSION.sub(lambda _: f'pub const SRPLS_VERSION: &str = "{version}";', source)
    updated = TABLE.sub(lambda _: table, updated)
    if updated == source:
        print(f"release.rs already pins srpls {version}")
        return 0
    RELEASE_FILE.write_text(updated, encoding="utf-8")
    print(f"release.rs now pins srpls {version}")
    print(
        "Whoever set up checking gets it the next time an SR config opens; "
        "the release before it is then deleted."
    )
    print(
        "Check it with: MUXUS_SRPLS_SMOKE=1 cargo test -p muxus-session --test it "
        "sr_language_os -- --ignored"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
