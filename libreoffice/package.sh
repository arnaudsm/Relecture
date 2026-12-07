#!/usr/bin/env bash
set -euo pipefail

src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$src/../packaging/common.sh"
package_office_extension "${1:-"$src/../out/Relecture.oxt"}" "$src/extension" \
    META-INF/manifest.xml description.xml proofreader.py Jobs.xcu
