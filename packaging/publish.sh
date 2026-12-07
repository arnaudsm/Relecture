#!/usr/bin/env bash
set -euo pipefail

if (( $# > 0 )); then
    "$@"
fi

rsync --archive --mkpath --itemize-changes --rsh='ssh -o BatchMode=yes -o ConnectTimeout=15' \
    web/index.html web/Relecture-social-preview.png nas4:docker_v4/pages/relecture/
