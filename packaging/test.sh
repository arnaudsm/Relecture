#!/usr/bin/env bash
set -euo pipefail

src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/relecture-packaging.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
cd -- "$scratch"
mkdir -- 'path with spaces'

for component in libreoffice onlyoffice; do
    packager="$src/$component/package.sh"
    first="path with spaces/$component.zip"
    second="$component.zip"
    "$packager" "$first"
    TZ=Pacific/Auckland "$packager" "$second"
    cmp -- "$first" "$second"
    unzip -tq "$first"
    unzip -p "$first" LICENSE | cmp -- "$src/LICENSE" -
done

# A missing source file must leave the previous artifact in place.
mkdir -- "$scratch/empty"
if (
    source "$src/packaging/common.sh"
    package_office_extension "$scratch/onlyoffice.zip" "$scratch/empty" missing.js
); then
    echo "Packaging unexpectedly succeeded with a missing input." >&2
    exit 1
fi
cmp -- "path with spaces/onlyoffice.zip" onlyoffice.zip
test -z "$(find "$scratch" -name '.relecture.*' -print)"
