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


VERSION_PATTERN = r'(?m)^version = "(\d+)\.(\d+)\.(\d+)"$'


def versions(manifest_text):
    version = re.search(VERSION_PATTERN, manifest_text)
    if version is None:
        raise ValueError("Missing Relecture version in Cargo.toml")
    major, minor, patch = (int(value) for value in version.groups())
    return f"{major}.{minor}.{patch}", f"{major}.{minor}.{patch + 1}"


def bump():
    manifest = Path("Cargo.toml")
    lockfile = Path("Cargo.lock")
    metainfo = Path("assets/at.arnaud.Relecture.metainfo.xml")
    manifest_text = manifest.read_text()
    old, new = versions(manifest_text)
    manifest_text = replace_once(manifest_text, VERSION_PATTERN, f'version = "{new}"')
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


def landing(build_dir, linux, windows, prefix="build/"):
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
            lambda match: f"{match[1]}{prefix}{filename}{match[2]}{mb} MB",
        )
    html = replace_once(
        html,
        r'(<a id="download-primary" class="button" href=")[^"]+',
        lambda match: f"{match[1]}{prefix}{linux}",
    )
    pending = page.with_suffix(".html.tmp")
    pending.write_text(html)
    pending.replace(page)


if __name__ == "__main__":
    if sys.argv[1:] == ["bump"]:
        bump()
    elif sys.argv[1:] == ["next"]:
        print(versions(Path("Cargo.toml").read_text())[1])
    elif len(sys.argv) in (5, 6) and sys.argv[1] == "landing":
        landing(*sys.argv[2:])
    else:
        sys.exit("Usage: release-version.py bump | next | landing BUILD_DIR FLATPAK EXE [URL_PREFIX]")
