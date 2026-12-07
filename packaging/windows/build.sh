#!/usr/bin/env bash
set -euo pipefail

source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
load_release_toolchain
if declare -F configure_windows >/dev/null; then configure_windows; fi
: "${WINDOWS_OLLAMA_ARCHIVE:?Set the Windows Ollama archive path}"

target=x86_64-pc-windows-gnu
cargo build --locked --release --target "$target"
RELECTURE_EXE="${CARGO_TARGET_DIR:-$package_source/target}/$target/release/relecture.exe" \
    OLLAMA_ARCHIVE="$WINDOWS_OLLAMA_ARCHIVE" \
    "$package_source/packaging/windows/package.sh" "$RELECTURE_WINDOWS_OUTPUT"
