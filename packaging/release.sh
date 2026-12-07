#!/usr/bin/env bash
set -euo pipefail

source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
cd -- "$package_source"

# Keep the release lock through all child builds and publication.
# The Linux packager uses fd 9 for its own shared build-cache lock.
if [[ ! .build/deploy.lock -ef /dev/fd/8 ]]; then
    mkdir -p .build
    exec 8>.build/deploy.lock
    flock -n 8 || package_error "A Relecture release is already running."
    unset RELECTURE_RELEASE_VERSION
fi

if [[ -z ${RELECTURE_RELEASE_VERSION:-} ]]; then
    mkdir -p out
    version=$(python3 packaging/release-version.py bump)
    export RELECTURE_RELEASE_VERSION="$version"
    export RELECTURE_LINUX_OUTPUT="out/Relecture-$version-x86_64.flatpak"
    export RELECTURE_DEB_OUTPUT="out/Relecture-$version-amd64.deb"
    export RELECTURE_WINDOWS_OUTPUT="out/Relecture-$version-Setup-x64.exe"
    printf 'Building Relecture %s\n' "$version"
fi

"$@"
