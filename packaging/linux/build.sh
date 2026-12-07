#!/usr/bin/env bash
set -euo pipefail

src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
docker info --format '{{.ServerVersion}}' >/dev/null
"$src/package.sh"
"$src/deb.sh"
