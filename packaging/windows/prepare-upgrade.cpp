// SPDX-License-Identifier: AGPL-3.0-only
#include <windows.h>
#include <tlhelp32.h>

#include <filesystem>
#include <memory>
#include <string>

namespace {
namespace fs = std::filesystem;
constexpr DWORD share_all = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

struct Close {
    void operator()(HANDLE handle) const {
        if (handle != INVALID_HANDLE_VALUE) CloseHandle(handle);
    }
};
using Handle = std::unique_ptr<void, Close>;

bool same_name(const wchar_t *first, const wchar_t *second) {
    return CompareStringOrdinal(first, -1, second, -1, TRUE) == CSTR_EQUAL;
}

std::wstring final_path(const fs::path &path) {
    Handle file(CreateFileW(path.c_str(), 0, share_all, nullptr, OPEN_EXISTING, 0, nullptr));
    if (file.get() == INVALID_HANDLE_VALUE) return {};
    std::wstring name(32768, L'\0');
    DWORD length = GetFinalPathNameByHandleW(file.get(), name.data(), name.size(), FILE_NAME_NORMALIZED);
    if (!length || length >= name.size()) return {};
    name.resize(length);
    return name;
}

bool stop_installed_process(const fs::path &executable) {
    const auto target = final_path(executable);
    if (target.empty()) return true; // Fresh install or no engine at this path.

    Handle snapshot(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
    if (snapshot.get() == INVALID_HANDLE_VALUE) return false;
    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    if (!Process32FirstW(snapshot.get(), &entry)) return false;

    const auto name = executable.filename();
    do {
        if (!same_name(entry.szExeFile, name.c_str())) continue;
        Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, entry.th32ProcessID));
        if (!process) continue;

        std::wstring image(32768, L'\0');
        DWORD length = static_cast<DWORD>(image.size());
        if (!QueryFullProcessImageNameW(process.get(), 0, image.data(), &length)) continue;
        image.resize(length);
        const auto running_path = final_path(image);
        if (!same_name(target.c_str(), running_path.c_str())) continue;
        if (WaitForSingleObject(process.get(), 0) == WAIT_OBJECT_0) continue;

        // Hold the original handle while opening the same process for termination.
        Handle writable(OpenProcess(PROCESS_TERMINATE, FALSE, entry.th32ProcessID));
        if (!writable || !TerminateProcess(writable.get(), 0)) {
            if (WaitForSingleObject(process.get(), 0) != WAIT_OBJECT_0) return false;
        }
        if (WaitForSingleObject(process.get(), 10000) != WAIT_OBJECT_0) return false;
    } while (Process32NextW(snapshot.get(), &entry));
    return GetLastError() == ERROR_NO_MORE_FILES;
}

bool binaries_writable(const fs::path &directory) {
    std::error_code error;
    if (!fs::exists(directory, error)) return !error;
    const fs::recursive_directory_iterator end;
    for (fs::recursive_directory_iterator file(directory, error); !error && file != end; file.increment(error)) {
        const auto extension = file->path().extension();
        if (!same_name(extension.c_str(), L".dll") && !same_name(extension.c_str(), L".exe")) continue;
        const bool regular_file = file->is_regular_file(error);
        if (error) return false;
        if (!regular_file) continue;
        Handle probe(CreateFileW(file->path().c_str(), GENERIC_WRITE, share_all, nullptr, OPEN_EXISTING, 0, nullptr));
        if (probe.get() == INVALID_HANDLE_VALUE && GetLastError() != ERROR_FILE_NOT_FOUND) return false;
    }
    return !error;
}
}

int wmain(int argc, wchar_t **argv) {
    if (argc != 2 || !*argv[1]) return 1;
    const fs::path installation(argv[1]);
    const auto bin = installation / L"bin";
    const auto engine = installation / L"share/relecture/engine/lib/ollama";

    // Stop the UI first so it cannot start another worker while we wait for this one.
    if (!stop_installed_process(bin / L"relecture.exe") ||
        !stop_installed_process(engine / L"llama-server.exe")) return 1;

    // Check the whole engine tree before writing any package files.
    return binaries_writable(bin) && binaries_writable(engine) ? 0 : 1;
}
