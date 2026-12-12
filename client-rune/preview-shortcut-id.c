/* Windows GUI helper for installer shortcuts and a bounded update handoff. */
#define COBJMACROS
#include <windows.h>
#include <tlhelp32.h>
#include <shobjidl.h>
#include <propsys.h>
#include <shlwapi.h>
#include <initguid.h>
#include <propkey.h>
#include <errno.h>
#include <wchar.h>

static BOOL matches_image(HANDLE process, const wchar_t *expected_path) {
    wchar_t image[32768];
    DWORD length = ARRAYSIZE(image);
    return QueryFullProcessImageNameW(process, 0, image, &length) &&
        CompareStringOrdinal(image, -1, expected_path, -1, TRUE) == CSTR_EQUAL;
}

static int check_idle(const wchar_t *client_path, const wchar_t *backend_path) {
    const wchar_t *client_name = wcsrchr(client_path, L'\\');
    const wchar_t *backend_name = wcsrchr(backend_path, L'\\');
    if (!client_name || !backend_name) return 2;
    HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snapshot == INVALID_HANDLE_VALUE) return 3;
    PROCESSENTRY32W entry = {0};
    entry.dwSize = sizeof(entry);
    BOOL available = Process32FirstW(snapshot, &entry);
    int result = 0;
    while (available) {
        const wchar_t *expected = NULL;
        if (CompareStringOrdinal(entry.szExeFile, -1, client_name + 1, -1, TRUE) == CSTR_EQUAL) {
            expected = client_path;
        } else if (CompareStringOrdinal(entry.szExeFile, -1, backend_name + 1, -1, TRUE) == CSTR_EQUAL) {
            expected = backend_path;
        }
        if (expected) {
            HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, entry.th32ProcessID);
            if (process) {
                BOOL matches = matches_image(process, expected);
                CloseHandle(process);
                if (matches) { result = 1; break; }
            } else {
                /* Gone already, or another account's process: neither runs from this install. */
                DWORD error = GetLastError();
                if (error != ERROR_INVALID_PARAMETER && error != ERROR_ACCESS_DENIED) {
                    result = 3;
                    break;
                }
            }
        }
        available = Process32NextW(snapshot, &entry);
    }
    if (!available && GetLastError() != ERROR_NO_MORE_FILES) result = 3;
    CloseHandle(snapshot);
    return result;
}

static int wait_for_updater(const wchar_t *pid_text, const wchar_t *expected_path) {
    wchar_t *end;
    if (*pid_text < L'0' || *pid_text > L'9') {
        return 2;
    }
    errno = 0;
    unsigned long long pid = wcstoull(pid_text, &end, 10);
    if (errno || *end || !pid || pid > MAXDWORD) {
        return 2;
    }
    HANDLE process = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, (DWORD)pid);
    if (!process) {
        return GetLastError() == ERROR_INVALID_PARAMETER ? 0 : 3;
    }
    int result;
    if (WaitForSingleObject(process, 0) == WAIT_OBJECT_0) {
        result = 0;
    } else if (!matches_image(process, expected_path)) {
        result = WaitForSingleObject(process, 0) == WAIT_OBJECT_0 ? 0 : 3;
    } else {
        result = WaitForSingleObject(process, 45000) == WAIT_OBJECT_0 ? 0 : 4;
    }
    CloseHandle(process);
    return result;
}

int wmain(int argc, wchar_t **argv) {
    if (argc == 4 && !wcscmp(argv[1], L"--wait-updater")) {
        return wait_for_updater(argv[2], argv[3]);
    }
    if (argc == 4 && !wcscmp(argv[1], L"--check-idle")) {
        return check_idle(argv[2], argv[3]);
    }
    if (argc != 3 || !argv[1][0] || !argv[2][0]) {
        return 2;
    }

    HRESULT status = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    if (FAILED(status)) {
        return 3;
    }

    IShellLinkW *link = NULL;
    IPersistFile *file = NULL;
    IPropertyStore *properties = NULL;
    PROPVARIANT id;
    PropVariantInit(&id);

    status = CoCreateInstance(&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER,
                              &IID_IShellLinkW, (void **)&link);
    if (SUCCEEDED(status)) {
        status = IShellLinkW_QueryInterface(link, &IID_IPersistFile, (void **)&file);
    }
    if (SUCCEEDED(status)) {
        status = IPersistFile_Load(file, argv[1], STGM_READWRITE);
    }
    if (SUCCEEDED(status)) {
        status = IShellLinkW_QueryInterface(link, &IID_IPropertyStore, (void **)&properties);
    }
    if (SUCCEEDED(status)) {
        id.vt = VT_LPWSTR;
        status = SHStrDupW(argv[2], &id.pwszVal);
    }
    if (SUCCEEDED(status)) {
        status = IPropertyStore_SetValue(properties, &PKEY_AppUserModel_ID, &id);
    }
    if (SUCCEEDED(status)) {
        status = IPropertyStore_Commit(properties);
    }
    if (SUCCEEDED(status)) {
        status = IPersistFile_Save(file, argv[1], TRUE);
    }

    PropVariantClear(&id);
    if (properties) IPropertyStore_Release(properties);
    if (file) IPersistFile_Release(file);
    if (link) IShellLinkW_Release(link);
    CoUninitialize();
    return FAILED(status) ? 4 : 0;
}
