#!/usr/bin/env bash
set -euo pipefail

source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
src=$package_source
source "$src/packaging/linux/runtime.sh"
if [[ -n ${RELECTURE_DEB_OUTPUT:-} ]]; then load_release_toolchain; fi
[[ $(uname -m) == x86_64 ]] || package_error "The Debian package targets amd64."

workspace=${RELECTURE_BUILD_DIR:-"$src/.build"}
cargo_home=${CARGO_HOME:-"$workspace/cargo"}
target_dir="$workspace/deb-target"
mkdir -p -- "$workspace" "$cargo_home" "$target_dir"
workspace=$(realpath -- "$workspace")
rustc=$(rustup which rustc)
toolchain=$(dirname -- "$(dirname -- "$rustc")")
image=relecture-deb:ubuntu-24.04

package_stage "${1:-${RELECTURE_DEB_OUTPUT:-"$src/out/Relecture-amd64.deb"}}"
exec 9>"$workspace/.release.lock"
flock 9
scratch=$(mktemp -d "$workspace/build.XXXXXXXX")
trap 'rm -rf -- "$package_tmp" "$scratch"' EXIT
runtime=$(linux_runtime "$workspace" "$scratch")

docker build --tag "$image" "$src/packaging/linux/deb"
docker run --rm --user "$(id -u):$(id -g)" \
    --volume "$toolchain:/rust:ro" --volume "$src:/source:ro" \
    --volume "$(realpath -- "$cargo_home"):/cargo" --volume "$(realpath -- "$target_dir"):/target" \
    --env "CARGO_NET_OFFLINE=${CARGO_NET_OFFLINE:-false}" --env CARGO_HOME=/cargo \
    --env CARGO_TARGET_DIR=/target --env PATH=/rust/bin:/usr/bin:/bin \
    --workdir /source "$image" cargo build --locked --release

payload="$package_tmp/payload"
app_id=at.arnaud.Relecture
install -Dm755 "$target_dir/release/relecture" "$payload/usr/bin/relecture"
bundle_relecture_data "$payload/usr/share/relecture"
install -Dm644 "$src/assets/$app_id.desktop" "$payload/usr/share/applications/$app_id.desktop"
install -Dm644 "$src/assets/$app_id.metainfo.xml" "$payload/usr/share/metainfo/$app_id.metainfo.xml"
install -Dm644 "$src/assets/$app_id.svg" "$payload/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 "$src/LICENSE" "$payload/usr/share/doc/relecture/copyright"
mkdir -p -- "$payload/usr/lib/relecture/lib"
cp -a -- "$runtime/lib/ollama" "$payload/usr/lib/relecture/lib/"

# Resolve the application libraries against the same Ubuntu release used to link it.
docker run --rm -i --user "$(id -u):$(id -g)" --volume "$package_tmp:/package" \
    --env "RELECTURE_VERSION=$(package_version)" "$image" bash -se <<'CONTAINER'
work=$(mktemp -d)
cd "$work"
mkdir -p debian /package/payload/DEBIAN
cat > debian/control <<'EOF_CONTROL'
Source: relecture
Section: utils
Priority: optional
Maintainer: Relecture contributors <arnaudsm@users.noreply.github.com>

Package: relecture
Architecture: amd64
Description: Multilingual proofreading for Linux and Windows
EOF_CONTROL
dependencies=$(dpkg-shlibdeps -O -e /package/payload/usr/bin/relecture)
cat > /package/payload/DEBIAN/control <<EOF_PACKAGE
Package: relecture
Version: $RELECTURE_VERSION
Architecture: amd64
Section: utils
Priority: optional
Maintainer: Relecture contributors <arnaudsm@users.noreply.github.com>
Homepage: https://github.com/arnaudsm/Relecture
Depends: ${dependencies#shlibs:Depends=}, libstdc++6, libvulkan1, xdg-desktop-portal
Description: Multilingual proofreading for Linux and Windows
 Local spelling and grammar suggestions with LibreOffice and OnlyOffice support.
EOF_PACKAGE
dpkg-deb --root-owner-group --build /package/payload /package/Relecture-amd64.deb
CONTAINER

package_publish "$package_tmp/Relecture-amd64.deb"
