#!/usr/bin/env bash
set -euo pipefail

source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
src=$package_source
if [[ -n ${RELECTURE_LINUX_OUTPUT:-} ]]; then load_release_toolchain; fi
workspace=${RELECTURE_BUILD_DIR:-"$src/.build"}
app_id=at.arnaud.Relecture

[[ $(uname -m) == x86_64 ]] || package_error "This package includes llama.cpp for x86_64."
package_stage "${1:-${RELECTURE_LINUX_OUTPUT:-"$src/out/relecture-x86_64.flatpak"}}"
artifact="$package_tmp/relecture-x86_64.flatpak"
mkdir -p -- "$workspace"
workspace=$(realpath -- "$workspace")

# The Cargo cache, downloaded archive and export repository share this directory.
exec 9>"$workspace/.release.lock"
flock 9
scratch=$(mktemp -d "$workspace/build.XXXXXXXX")
trap 'rm -rf -- "$package_tmp" "$scratch"' EXIT
build="$scratch/app"

if [[ -n ${RELECTURE_RUNTIME_DIR:-} ]]; then
    runtime=$(realpath -- "$RELECTURE_RUNTIME_DIR")
else
    archive=${OLLAMA_ARCHIVE:-"$workspace/ollama-$ollama_version.tar.zst"}
    if [[ -z ${OLLAMA_ARCHIVE:-} && ! -f "$archive" ]]; then
        curl -fL --retry 3 --output "$scratch/ollama.tar.zst" \
            "https://github.com/ollama/ollama/releases/download/v$ollama_version/ollama-linux-amd64.tar.zst"
        check_ollama_archive linux "$scratch/ollama.tar.zst"
        mv -- "$scratch/ollama.tar.zst" "$archive"
    else
        check_ollama_archive linux "$archive"
    fi
    runtime="$scratch/runtime"
    mkdir -- "$runtime"
    tar --zstd -xf "$archive" -C "$runtime" --exclude='*/cuda*' --exclude='*/rocm*' --exclude='*/mlx*'
fi
[[ -x "$runtime/lib/ollama/llama-server" && -f "$runtime/lib/ollama/vulkan/libggml-vulkan.so" ]] ||
    package_error "The Ollama runtime is missing the CPU or Vulkan engine."

flatpak build-init "$build" "$app_id" org.gnome.Sdk org.gnome.Platform 51
cargo_network=--share=network
if [[ ${CARGO_NET_OFFLINE:-false} == true ]]; then cargo_network=--unshare=network; fi
flatpak build "$cargo_network" --env=CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" --filesystem="$src:ro" --filesystem="$workspace:rw" \
    --env=CARGO_HOME="$workspace/cargo" --env=CARGO_TARGET_DIR="$workspace/target" \
    --env=PATH=/usr/lib/sdk/rust-stable/bin:/app/bin:/usr/bin "$build" \
    sh -c 'set -e; cd "$1"; cargo test --locked; cargo build --release --locked' x "$src"
install -Dm755 "$workspace/target/release/relecture" "$build/files/bin/relecture"
bundle_relecture_data "$build/files/share/relecture"
install -Dm644 "$src/assets/$app_id.desktop" "$build/files/share/applications/$app_id.desktop"
install -Dm644 "$src/assets/$app_id.metainfo.xml" "$build/files/share/metainfo/$app_id.metainfo.xml"
install -Dm644 "$src/assets/$app_id.svg" "$build/files/share/icons/hicolor/scalable/apps/$app_id.svg"
# Render the local icon inside the offline build sandbox without a nested image sandbox.
flatpak build --unshare=network "$build" sh -ec '
    GLYCIN_DISABLE_SANDBOX=i-know-the-risks appstreamcli compose --no-net --prefix=/ --origin="$1" \
        --result-root=/app --data-dir=/app/share/app-info/xmls \
        --icons-dir=/app/share/app-info/icons/flatpak --components="$1" /app
    test -s "/app/share/app-info/xmls/$1.xml.gz"
    test -s "/app/share/app-info/icons/flatpak/64x64/$1.png"
    test -s "/app/share/app-info/icons/flatpak/128x128/$1.png"
' x "$app_id"
install -Dm644 "$src/LICENSE" "$build/files/share/licenses/relecture/LICENSE"
mkdir -p -- "$build/files/lib/relecture/lib"
cp -a -- "$runtime/lib/ollama" "$build/files/lib/relecture/lib/"
flatpak build-finish --command=relecture --socket=wayland --socket=fallback-x11 \
    --share=ipc --share=network --device=dri \
    --filesystem=xdg-download \
    --talk-name=org.kde.StatusNotifierWatcher "$build"
flatpak build-export --update-appstream "$workspace/repo" "$build" stable
flatpak build-bundle --arch=x86_64 --runtime-repo=https://flathub.org/repo/flathub.flatpakrepo \
    "$workspace/repo" "$artifact" "$app_id" stable
package_publish "$artifact"
