"""Keep the package version and landing-page downloads in sync."""

import re
import sys
from datetime import date
from pathlib import Path


def replace_once(content, pattern, replacement):
    updated, count = re.subn(pattern, replacement, content)
    if count != 1:
        raise ValueError(f"Expected one match for {pattern}, found {count}")
    return updated


def bump():
    manifest = Path("Cargo.toml")
    lockfile = Path("Cargo.lock")
    metainfo = Path("assets/at.arnaud.Relecture.metainfo.xml")
    manifest_text = manifest.read_text()
    pattern = r'(?m)^version = "(\d+)\.(\d+)\.(\d+)"$'
    version = re.search(pattern, manifest_text)
    if version is None:
        raise ValueError("Missing Relecture version in Cargo.toml")
    major, minor, patch = (int(value) for value in version.groups())
    old = f"{major}.{minor}.{patch}"
    new = f"{major}.{minor}.{patch + 1}"
    manifest_text = replace_once(manifest_text, pattern, f'version = "{new}"')
    lock_text = replace_once(
        lockfile.read_text(),
        rf'(\[\[package\]\]\nname = "relecture"\nversion = "){re.escape(old)}(")',
        lambda match: f"{match[1]}{new}{match[2]}",
    )
    meta_text = replace_once(
        metainfo.read_text(),
        r"<releases>\n",
        f'<releases>\n    <release version="{new}" date="{date.today()}"/>\n',
    )
    manifest.write_text(manifest_text)
    lockfile.write_text(lock_text)
    metainfo.write_text(meta_text)
    print(new)


def landing(build_dir, linux, windows):
    build_dir = Path(build_dir)
    page = Path("web/index.html")
    html = page.read_text()
    for platform, filename in (("linux", linux), ("windows", windows)):
        size = (build_dir / filename).stat().st_size
        if not size:
            raise ValueError(f"Empty installer: {filename}")
        mb = f"{size / 1_000_000:.1f}".removesuffix(".0")
        html = replace_once(
            html,
            rf'(?s)(<a href=")[^"]+(" data-platform="{platform}"[^>]*>.*?<span class="file-size">)[^<]+',
            lambda match: f"{match[1]}build/{filename}{match[2]}{mb} MB",
        )
    html = replace_once(
        html,
        r'(<a id="download-primary" class="button" href=")[^"]+',
        lambda match: f"{match[1]}build/{linux}",
    )
    pending = page.with_suffix(".html.tmp")
    pending.write_text(html)
    pending.replace(page)


if __name__ == "__main__":
    if sys.argv[1:] == ["bump"]:
        bump()
    elif len(sys.argv) == 5 and sys.argv[1] == "landing":
        landing(*sys.argv[2:])
    else:
        sys.exit("Usage: release-version.py bump | landing BUILD_DIR FLATPAK EXE")
