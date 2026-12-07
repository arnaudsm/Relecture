# Shared by the release packagers. Source this file from a Bash script.
package_source=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
ollama_version=0.40.21

load_release_toolchain() {
    # Release environments use root to resolve paths relative to the checkout.
    root=$package_source
    local config=${RELECTURE_RELEASE_ENV:-"$package_source/.build/release-env.sh"}
    if [[ -f "$config" ]]; then source "$config"; fi
}

package_error() {
    printf '%s\n' "$*" >&2
    exit 1
}

package_version() {
    sed -n 's/^version = "\([^"]*\)"$/\1/p' "$package_source/Cargo.toml"
}

# Keep the temporary artifact next to the destination for an atomic rename.
package_stage() {
    local destination=$1 parent
    parent=$(dirname -- "$destination")
    mkdir -p -- "$parent" || package_error "Cannot create output directory: $parent"
    parent=$(cd -- "$parent" && pwd) || package_error "Cannot open output directory: $parent"
    package_output="$parent/$(basename -- "$destination")"
    [[ ! -d "$package_output" ]] || package_error "Output is a directory: $package_output"
    package_tmp=$(mktemp -d "$parent/.relecture.XXXXXXXX") ||
        package_error "Cannot create a staging directory in $parent"
    trap 'rm -rf -- "$package_tmp"' EXIT
}

package_publish() {
    [[ -s "$1" ]] || package_error "The packager produced no artifact: $1"
    chmod 644 "$1" || package_error "Cannot set permissions on $1"
    mv -f -- "$1" "$package_output" || package_error "Cannot publish $package_output"
    printf 'Built %s\n' "$package_output"
}

check_ollama_archive() {
    local platform=$1 archive=$2 expected actual
    case "$platform" in
        linux) expected=cd138f8e33433ad7d5c227859e7dc04f6333e69fb1ad1729da5d972602064d7b ;;
        windows) expected=fa72024c5efea1161a595d09838e045f2a100feb8ab0c01f4d5b3c9d92c64130 ;;
        *) package_error "Unknown Ollama platform: $platform" ;;
    esac
    [[ -f "$archive" ]] || package_error "Ollama archive not found: $archive"
    if command -v sha256sum >/dev/null; then
        actual=$(sha256sum < "$archive")
    else
        actual=$(shasum -a 256 < "$archive")
    fi
    [[ ${actual%% *} == "$expected" ]] || package_error "Wrong checksum for Ollama $ollama_version: $archive"
}

bundle_relecture_data() {
    local destination=$1
    install -d "$destination/models"
    install -m 644 "$package_source/assets/model/Relecture-V1-2B-LoRA.gguf" "$destination/models/"
    install -m 644 "$package_source/THIRD_PARTY_NOTICES.txt" "$destination/"
    "$package_source/onlyoffice/package.sh" "$destination/Relecture.plugin"
    "$package_source/libreoffice/package.sh" "$destination/Relecture.oxt"
}

package_office_extension() {
    local destination=$1 source=$2 filename entry
    shift 2
    package_stage "$destination"
    filename="$package_tmp/$(basename -- "$destination")"
    mkdir -- "$package_tmp/payload"
    for entry in "$@"; do
        install -d "$package_tmp/payload/$(dirname -- "$entry")"
        install -m 644 "$source/$entry" "$package_tmp/payload/$entry" ||
            package_error "Missing or unreadable package input: $source/$entry"
    done
    install -m 644 "$package_source/LICENSE" "$package_tmp/payload/"
    (
        cd -- "$package_tmp/payload"
        TZ=UTC touch -t 200001010000 "$@" LICENSE || exit 1
        unset ZIPOPT
        TZ=UTC zip -qX "$filename" "$@" LICENSE
    ) || package_error "Could not create extension archive: $destination"
    package_publish "$filename"
}
