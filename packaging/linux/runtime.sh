# Shared engine setup for the Linux packagers. Call with the workspace lock held.
linux_runtime() {
    local workspace=$1 scratch=$2 runtime archive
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
    printf '%s\n' "$runtime"
}
