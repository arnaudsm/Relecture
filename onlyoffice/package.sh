#!/usr/bin/env bash
set -euo pipefail

src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$src/../packaging/common.sh"
package_office_extension "${1:-"$src/../out/Relecture.plugin"}" "$src/plugin" \
    config.json index.html plugin.js ranges.js style.css icon.svg translations/langs.json
