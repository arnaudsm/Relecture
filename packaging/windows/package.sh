#!/usr/bin/env bash
set -euo pipefail

src=$(cd -- "$(dirname -- "$0")/../.." && pwd)
source "$src/packaging/common.sh"
: "${GTK_PREFIX:=${MINGW_PREFIX:-}}"
: "${GTK_PREFIX:?Set GTK_PREFIX to the MSYS2 UCRT64 prefix with GTK 4 and libadwaita}"
: "${OLLAMA_ARCHIVE:?Set OLLAMA_ARCHIVE to ollama-windows-amd64.zip from Ollama v$ollama_version}"
exe=${RELECTURE_EXE:-"$src/target/x86_64-pc-windows-gnu/release/relecture.exe"}
[[ -f "$exe" ]] || package_error "Build the Windows executable first: $exe"
check_ollama_archive windows "$OLLAMA_ARCHIVE"
package_stage "${1:-"$src/out/Relecture-Setup-x64.exe"}"
artifact="$package_tmp/Relecture-Setup-x64.exe"
stage="$package_tmp/payload"
version=$(package_version)

mkdir -p "$stage/bin" "$stage/lib" "$stage/share/relecture/engine" "$stage/share/licenses/gtk-runtime"
cp -- "$exe" "$stage/bin/relecture.exe"
cp -- "$GTK_PREFIX"/bin/*.dll "$stage/bin/"
if [[ -n ${RELECTURE_UNWIND_DLL:-} ]]; then
    install -m 644 "$RELECTURE_UNWIND_DLL" "$stage/bin/libunwind.dll"
fi
for data in icons glib-2.0 mime; do
    if [[ -d "$GTK_PREFIX/share/$data" ]]; then cp -a -- "$GTK_PREFIX/share/$data" "$stage/share/"; fi
done
if [[ -d "$GTK_PREFIX/lib/gdk-pixbuf-2.0" ]]; then
    cp -a -- "$GTK_PREFIX/lib/gdk-pixbuf-2.0" "$stage/lib/"
fi
if [[ -d "$GTK_PREFIX/etc/fonts" ]]; then
    mkdir -p "$stage/share/relecture/fonts"
    cp -a -- "$GTK_PREFIX/etc/fonts/." "$stage/share/relecture/fonts/"
fi
if [[ -d "$GTK_PREFIX/share/licenses" ]]; then
    cp -a -- "$GTK_PREFIX/share/licenses/." "$stage/share/licenses/gtk-runtime/"
fi
if command -v glib-compile-schemas >/dev/null && [[ -d "$stage/share/glib-2.0/schemas" ]]; then
    glib-compile-schemas "$stage/share/glib-2.0/schemas"
fi
icon="$src/assets/at.arnaud.Relecture.svg"
if command -v magick >/dev/null; then image_tool=magick; else image_tool=convert; fi
"$image_tool" -background none "$icon" -define icon:auto-resize=256,128,64,48,32,16 "$stage/Relecture.ico"
mkdir -p "$stage/share/icons/hicolor/scalable/apps"
cp -- "$icon" "$stage/share/icons/hicolor/scalable/apps/"
cp -- "$src/LICENSE" "$stage/"
unzip -qo "$OLLAMA_ARCHIVE" 'lib/ollama/*' -x 'lib/ollama/cuda*' 'lib/ollama/rocm*' 'lib/ollama/mlx*' -d "$stage/share/relecture/engine"
bundle_relecture_data "$stage/share/relecture"
"${RELECTURE_WINDOWS_CXX:-x86_64-w64-mingw32-clang++}" -std=c++20 -O2 -Wall -Wextra -municode -static -s \
    "$src/packaging/windows/prepare-upgrade.cpp" -o "$stage/prepare-upgrade.exe"
if command -v cygpath >/dev/null; then
    artifact_arg=$(cygpath -w "$artifact")
    stage=$(cygpath -w "$stage")
    script=$(cygpath -w "$src/packaging/windows/relecture.nsi")
else
    artifact_arg=$artifact
    script="$src/packaging/windows/relecture.nsi"
fi
"${MAKENSIS:-makensis}" "-DSTAGE=$stage" "-DOUTPUT=$artifact_arg" "-DVERSION=$version" "$script"
package_publish "$artifact"
