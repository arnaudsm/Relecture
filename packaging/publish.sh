#!/usr/bin/env bash
set -euo pipefail

[[ $# -gt 0 && -n ${RELECTURE_RELEASE_VERSION:-} ]] || { echo "Run make all to publish." >&2; exit 1; }
"$@"

linux=$RELECTURE_LINUX_OUTPUT
windows=$RELECTURE_WINDOWS_OUTPUT
python3 packaging/release-version.py landing web/build "${linux##*/}" "${windows##*/}"

destination=nas4:docker_v4/pages/relecture
options=(--archive --mkpath --itemize-changes --rsh='ssh -o BatchMode=yes -o ConnectTimeout=15')
rsync "${options[@]}" "$linux" "$windows" "$destination/build/"
rsync "${options[@]}" web/index.html web/Relecture-social-preview.png "$destination/"
printf 'Deployed Relecture %s\n' "$RELECTURE_RELEASE_VERSION"
