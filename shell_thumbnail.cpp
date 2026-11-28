#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <thumbcache.h>
#include <propsys.h>
#include <algorithm>
#include <array>
#include <cwctype>
#include <new>
#include <string>
#include <vector>

// {42D180AB-8714-4DE7-97EF-B325348AE7D2}
static const CLSID ProviderClass = {0x42d180ab, 0x8714, 0x4de7, {0x97, 0xef, 0xb3, 0x25, 0x34, 0x8a, 0xe7, 0xd2}};
static HMODULE module;
static long objects = 0;
static long locks = 0;
static constexpr ULONGLONG model_limit = 256ULL * 1024 * 1024;

struct FileHandle {
    HANDLE value;
    ~FileHandle() { if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value); }
    bool valid() const { return value && value != INVALID_HANDLE_VALUE; }
};

struct WorkFolder {
    std::wstring path;
    ~WorkFolder() {
        if (path.empty()) return;
        WIN32_FIND_DATAW data{};
        HANDLE files = FindFirstFileW((path + L"\\*").c_str(), &data);
        if (files != INVALID_HANDLE_VALUE) {
            do {
                if (!(data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY))
                    DeleteFileW((path + L"\\" + data.cFileName).c_str());
            } while (FindNextFileW(files, &data));
            FindClose(files);
        }
        RemoveDirectoryW(path.c_str());
    }
    bool create() {
        PWSTR local = nullptr;
        GUID guid{};
        wchar_t id[40]{};
        if (FAILED(CoCreateGuid(&guid))) return false;
        if (!StringFromGUID2(guid, id, ARRAYSIZE(id))) return false;
        if (FAILED(SHGetKnownFolderPath(FOLDERID_LocalAppDataLow, KF_FLAG_CREATE, nullptr, &local)))
            return false;
        std::wstring candidate(local);
        CoTaskMemFree(local);
        candidate += L"\\Thod3D-thumb-";
        candidate += id;
        if (!CreateDirectoryW(candidate.c_str(), nullptr)) return false;
        path = std::move(candidate);
        return true;
    }
};

static std::wstring stream_extension(const STATSTG& stat) {
    if (!stat.pwcsName) return L".bin";
    std::wstring name(stat.pwcsName);
    size_t dot = name.find_last_of(L'.');
    if (dot == std::wstring::npos) return L".bin";
    auto suffix = name.substr(dot);
    std::transform(suffix.begin(), suffix.end(), suffix.begin(), std::towlower);
    for (const auto type : {L".usdz", L".usd", L".usda", L".usdc", L".glb", L".gltf", L".obj",
                            L".stl", L".fbx", L".3mf", L".ply", L".thod3d", L".esx", L".blend"}) {
        if (suffix == type) return suffix;
    }
    return L".bin";
}

static HRESULT save_model(IStream* stream, const std::wstring& path) {
    FileHandle file{CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, nullptr)};
    if (!file.valid()) return HRESULT_FROM_WIN32(GetLastError());
    std::vector<unsigned char> buffer(256 * 1024);
    ULONGLONG total = 0;
    const auto started = GetTickCount64();
    while (true) {
        ULONG read = 0;
        HRESULT hr = stream->Read(buffer.data(), static_cast<ULONG>(buffer.size()), &read);
        if (FAILED(hr)) return hr;
        if (read == 0) break;
        total += read;
        if (total > model_limit) return HRESULT_FROM_WIN32(ERROR_FILE_TOO_LARGE);
        if (GetTickCount64() - started > 8000) return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
        DWORD written = 0;
        if (!WriteFile(file.value, buffer.data(), read, &written, nullptr) || written != read) return E_FAIL;
        if (hr == S_FALSE) break;
    }
    return total ? S_OK : E_FAIL;
}

static HRESULT run_worker(const std::wstring& input, const std::wstring& output, UINT size, const std::wstring& folder) {
    std::wstring exe(32768, L'\0');
    const DWORD length = GetModuleFileNameW(module, exe.data(), static_cast<DWORD>(exe.size()));
    if (!length || length == exe.size()) return E_FAIL;
    exe.resize(length);
    exe.replace(exe.find_last_of(L"\\/") + 1, std::wstring::npos, L"thod3d.exe");
    auto args = L"\"" + exe + L"\" --thumbnail \"" + input + L"\" \"" + output + L"\" " + std::to_wstring(size);
    FileHandle job{CreateJobObjectW(nullptr, nullptr)};
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = 1536ULL * 1024 * 1024;
    if (!job.valid() || !SetInformationJobObject(job.value, JobObjectExtendedLimitInformation, &limits, sizeof(limits)))
        return HRESULT_FROM_WIN32(GetLastError());
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION process{};
    if (!CreateProcessW(exe.c_str(), args.data(), nullptr, nullptr, FALSE,
                        CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr, folder.c_str(), &startup, &process))
        return HRESULT_FROM_WIN32(GetLastError());
    FileHandle child{process.hProcess};
    FileHandle thread{process.hThread};
    if (!AssignProcessToJobObject(job.value, child.value) || ResumeThread(thread.value) == static_cast<DWORD>(-1)) {
        TerminateProcess(child.value, 1);
        WaitForSingleObject(child.value, 1000);
        return E_FAIL;
    }
    if (WaitForSingleObject(child.value, 18000) != WAIT_OBJECT_0) {
        TerminateJobObject(job.value, 1);
        WaitForSingleObject(child.value, 1000);
        return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    }
    DWORD status = 1;
    return GetExitCodeProcess(child.value, &status) && status == 0 ? S_OK : E_FAIL;
}

static HRESULT read_bitmap(const std::wstring& path, UINT size, HBITMAP* result) {
    FileHandle file{CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr)};
    if (!file.valid()) return HRESULT_FROM_WIN32(GetLastError());
    const DWORD bytes = size * size * 4;
    LARGE_INTEGER length{};
    if (!GetFileSizeEx(file.value, &length) || length.QuadPart != bytes) return E_FAIL;
    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = static_cast<LONG>(size);
    info.bmiHeader.biHeight = -static_cast<LONG>(size);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    void* pixels = nullptr;
    HBITMAP bitmap = CreateDIBSection(nullptr, &info, DIB_RGB_COLORS, &pixels, nullptr, 0);
    if (!bitmap) return E_OUTOFMEMORY;
    DWORD read = 0;
    if (!ReadFile(file.value, pixels, bytes, &read, nullptr) || read != bytes) {
        DeleteObject(bitmap);
        return E_FAIL;
    }
    *result = bitmap;
    return S_OK;
}

class Thumbnail final : public IThumbnailProvider, public IInitializeWithStream {
    long refs = 1;
    IStream* stream = nullptr;
public:
    Thumbnail() { InterlockedIncrement(&objects); }
    ~Thumbnail() {
        if (stream) stream->Release();
        InterlockedDecrement(&objects);
    }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid == IID_IUnknown || iid == __uuidof(IThumbnailProvider))
            *out = static_cast<IThumbnailProvider*>(this);
        else if (iid == __uuidof(IInitializeWithStream))
            *out = static_cast<IInitializeWithStream*>(this);
        else return E_NOINTERFACE;
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refs); }
    ULONG STDMETHODCALLTYPE Release() override {
        auto count = InterlockedDecrement(&refs);
        if (!count) delete this;
        return count;
    }
    HRESULT STDMETHODCALLTYPE Initialize(IStream* input, DWORD) override {
        if (!input) return E_POINTER;
        if (stream) return HRESULT_FROM_WIN32(ERROR_ALREADY_INITIALIZED);
        stream = input;
        stream->AddRef();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetThumbnail(UINT cx, HBITMAP* bitmap, WTS_ALPHATYPE* alpha) override {
        if (!bitmap || !alpha) return E_POINTER;
        *bitmap = nullptr;
        *alpha = WTSAT_UNKNOWN;
        if (!stream || cx < 16) return E_INVALIDARG;
        try {
            STATSTG stat{};
            std::wstring suffix = L".bin";
            if (SUCCEEDED(stream->Stat(&stat, STATFLAG_DEFAULT))) {
                struct StatName { PWSTR name; ~StatName() { CoTaskMemFree(name); } } name{stat.pwcsName};
                if (stat.cbSize.QuadPart > model_limit) return HRESULT_FROM_WIN32(ERROR_FILE_TOO_LARGE);
                suffix = stream_extension(stat);
            }
            WorkFolder work;
            if (!work.create()) return E_FAIL;
            auto input = work.path + L"\\model" + suffix;
            auto output = work.path + L"\\preview.bgra";
            const UINT size = std::min(cx, 384U);
            HRESULT hr = save_model(stream, input);
            if (SUCCEEDED(hr)) hr = run_worker(input, output, size, work.path);
            if (SUCCEEDED(hr)) hr = read_bitmap(output, size, bitmap);
            if (SUCCEEDED(hr)) *alpha = WTSAT_ARGB;
            return hr;
        } catch (const std::bad_alloc&) {
            return E_OUTOFMEMORY;
        } catch (...) {
            return E_FAIL;
        }
    }
};

class Factory final : public IClassFactory {
    long refs = 1;
public:
    Factory() { InterlockedIncrement(&objects); }
    ~Factory() { InterlockedDecrement(&objects); }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid != IID_IUnknown && iid != IID_IClassFactory) return E_NOINTERFACE;
        *out = static_cast<IClassFactory*>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refs); }
    ULONG STDMETHODCALLTYPE Release() override {
        auto count = InterlockedDecrement(&refs);
        if (!count) delete this;
        return count;
    }
    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* parent, REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (parent) return CLASS_E_NOAGGREGATION;
        auto thumbnail = new (std::nothrow) Thumbnail();
        if (!thumbnail) return E_OUTOFMEMORY;
        HRESULT hr = thumbnail->QueryInterface(iid, out);
        thumbnail->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL lock) override {
        if (lock) InterlockedIncrement(&locks); else InterlockedDecrement(&locks);
        return S_OK;
    }
};

extern "C" __declspec(dllexport) HRESULT WINAPI DllGetClassObject(REFCLSID clsid, REFIID iid, void** out) {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (clsid != ProviderClass) return CLASS_E_CLASSNOTAVAILABLE;
    auto factory = new (std::nothrow) Factory();
    if (!factory) return E_OUTOFMEMORY;
    HRESULT hr = factory->QueryInterface(iid, out);
    factory->Release();
    return hr;
}

extern "C" __declspec(dllexport) HRESULT WINAPI DllCanUnloadNow() {
    return InterlockedCompareExchange(&objects, 0, 0) || InterlockedCompareExchange(&locks, 0, 0) ? S_FALSE : S_OK;
}

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) module = instance;
    return TRUE;
}
