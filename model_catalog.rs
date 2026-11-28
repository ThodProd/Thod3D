use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Model {
    Small,
    Standard,
    Coder,
}

pub struct Spec {
    pub name: &'static str,
    pub file: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub url: &'static str,
    pub use_case: &'static str,
}

impl Model {
    pub const ALL: [Self; 3] = [Self::Small, Self::Standard, Self::Coder];

    pub fn spec(self) -> Spec {
        match self {
            Self::Small => Spec {
                name: "Qwen2.5 0.5B Instruct",
                file: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
                bytes: 491_400_032,
                sha256: "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db",
                url: "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/9217f5db79a29953eb74d5343926648285ec7e67/qwen2.5-0.5b-instruct-q4_k_m.gguf",
                use_case: "Короткие запросы, малый расход памяти",
            },
            Self::Standard => Spec {
                name: "Qwen2.5 1.5B Instruct",
                file: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
                bytes: 1_117_320_736,
                sha256: "6a1a2eb6d15622bf3c96857206351ba97e1af16c30d7a74ee38970e434e9407e",
                url: "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/dd26da440ef0330c47919d1ecae0966d24022222/qwen2.5-1.5b-instruct-q4_k_m.gguf",
                use_case: "Ассистент и команды редактирования",
            },
            Self::Coder => Spec {
                name: "Qwen2.5 Coder 1.5B Instruct",
                file: "qwen2.5-coder-1.5b-instruct-q4_k_m.gguf",
                bytes: 1_117_320_768,
                sha256: "cc324af070c2ecbfd324a30884d2f951a7ff756aba85cb811a6ec436933bb046",
                url: "https://huggingface.co/Qwen/Qwen2.5-Coder-1.5B-Instruct-GGUF/resolve/f86cb2c1fa58255f8052cc32aeede1b7482d4361/qwen2.5-coder-1.5b-instruct-q4_k_m.gguf",
                use_case: "Код и структурированный вывод",
            },
        }
    }

    pub fn path(self, data: &Path) -> PathBuf {
        data.join("models").join(self.spec().file)
    }

    pub fn installed(self, data: &Path) -> Option<PathBuf> {
        let path = self.path(data);
        (path.metadata().is_ok_and(|m| m.len() == self.spec().bytes)
            && crate::ai::validate_model(&path).is_ok())
        .then_some(path)
    }
}

#[cfg(windows)]
pub fn disk_available(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(free)
    }
}

#[cfg(not(windows))]
pub fn disk_available(_: &Path) -> std::io::Result<u64> {
    Ok(u64::MAX)
}

#[cfg(windows)]
pub fn available_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut stats = MEMORYSTATUSEX::default();
    stats.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut stats) } != 0).then_some(stats.ullAvailPhys)
}

#[cfg(not(windows))]
pub fn available_ram() -> Option<u64> {
    None
}
