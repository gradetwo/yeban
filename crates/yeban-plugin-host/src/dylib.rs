//! 最小动态库加载器（std＋平台 `dlopen`／`LoadLibraryW`，零第三方依赖）。
//!
//! ⚠ 本模块的 `extern` 声明只覆盖一期用到的 4 个 Unix 符号与少量 Windows 符号；
//! 不做通用 FFI 封装。Windows 上使用 `LoadLibraryW` 传入 UTF-16 路径，
//! 完整支持含非 ASCII 字符的插件路径。

use std::ffi::{CString, c_void};

use crate::error::HostError;

/// 已打开的动态库句柄（单主；`Drop` 时关闭）。
pub struct Library {
    handle: *mut c_void,
}

// SAFETY: 句柄单主持有；`dlclose`／`FreeLibrary` 本身线程安全；
// 符号解析只在构造期（单线程）做，句柄不跨线程共享可变状态。
unsafe impl Send for Library {}

impl Library {
    /// 打开动态库（`dlopen`／`LoadLibraryW`）。
    ///
    /// # Errors
    ///
    /// 路径含 NUL ⇒ [`HostError::InvalidPluginPath`]；
    /// 打开失败 ⇒ [`HostError::LibraryLoad`]（含系统错误文本）。
    pub fn open(path: &str) -> Result<Self, HostError> {
        let handle = platform_open(path)?;
        Ok(Self { handle })
    }

    /// 取导出符号的裸指针（未找到 ⇒ `SymbolMissing`）。
    ///
    /// # Errors
    ///
    /// 符号不存在 ⇒ [`HostError::SymbolMissing`]。
    pub fn symbol(&self, name: &'static str) -> Result<*mut c_void, HostError> {
        let c_name = CString::new(name).map_err(|_| HostError::SymbolMissing(name))?;
        // SAFETY: 句柄来自 dlopen；符号名来自 CString。
        let ptr = unsafe { platform_symbol(self.handle, c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(HostError::SymbolMissing(name));
        }
        Ok(ptr)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: 句柄来自 dlopen 且只关一次（Drop 后置空）。
            unsafe { platform_close(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::{HostError, c_void};
    use std::ffi::{CString, c_char};

    // RTLD_NOW = 0x2（立即解析，加载时就暴露缺失符号，不拖到调用时）；
    // RTLD_LOCAL = 0x0（符号不进全局表，两个插件同名符号不互相干扰）。
    const RTLD_NOW: i32 = 0x2;

    // SAFETY: 以下符号是 libc／libSystem 的公开接口（glibc ≥ 2.34 后 `dlopen`
    // 在 libc 内；macOS 在 libSystem 内）。Rust 的 std 本身已链接 libc，
    // 故无需显式 `#[link]`。
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
        fn dlerror() -> *const c_char;
    }

    pub(super) fn platform_open(path: &str) -> Result<*mut c_void, HostError> {
        let c_path = CString::new(path)
            .map_err(|_| HostError::InvalidPluginPath(format!("路径含 NUL 字节: {path}")))?;
        // SAFETY: `c_path` 来自 `CString`（NUL 结尾），`dlopen` 只读。
        let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            return Err(HostError::LibraryLoad(platform_last_error()));
        }
        Ok(handle)
    }

    pub(super) unsafe fn platform_symbol(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        // SAFETY: `handle` 是 `dlopen` 返回的有效句柄，`name` 是 NUL 结尾串。
        unsafe { dlsym(handle, name) }
    }

    pub(super) unsafe fn platform_close(handle: *mut c_void) {
        // SAFETY: `handle` 是 `dlopen` 返回的有效句柄，且只关一次（`Drop` 置空）。
        unsafe { dlclose(handle) };
    }

    fn platform_last_error() -> String {
        // SAFETY: `dlerror` 返回线程局部的 NUL 结尾串（失败时非空；为空则给兜底文案）。
        let ptr = unsafe { dlerror() };
        if ptr.is_null() {
            return "dlopen 失败（无系统错误文本）".to_owned();
        }
        // SAFETY: `dlerror` 的返回值在下一次 dl* 调用前有效；此处立即复制。
        let bytes = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_bytes();
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(windows)]
mod platform {
    use super::{HostError, c_void};
    use std::ffi::{OsStr, c_char};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    // Windows loader 的系统错误框位（WinBase.h）。
    // SEM_FAILCRITICALERRORS：加载器不再弹“坏映像 / 找不到 DLL”的硬错误框；
    // SEM_NOOPENFILEERRORBOX：打开文件失败也不弹“找不到文件”框。
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    const LOADER_ERROR_MODE_FLAGS: u32 = SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX;

    // SAFETY: `kernel32` 的公开接口；`LoadLibraryW` 接受 NUL 结尾 UTF-16 路径。
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn SetThreadErrorMode(new_mode: u32, old_mode: *mut u32) -> i32;
        fn SetErrorMode(mode: u32) -> u32;
        #[cfg(test)]
        fn GetThreadErrorMode() -> u32;
    }

    /// 只在 `LoadLibraryW` 调用期间压住系统 loader 弹窗；离开作用域恢复原 mode。
    ///
    /// 优先线程级 `SetThreadErrorMode`（Win7+）：只影响当前探测线程，不干扰同进程
    /// 其它线程。线程级调用失败时才回退进程级 `SetErrorMode`，并在 `Drop` 中恢复
    /// 原进程 mode，避免把宿主进程永久改成静默错误。
    struct LoaderErrorModeGuard {
        restore_thread: Option<u32>,
        restore_process: Option<u32>,
    }

    impl LoaderErrorModeGuard {
        fn suppress_loader_popups() -> Self {
            let mut previous_thread = 0u32;
            // SAFETY: `previous_thread` 是可写指针；成功时系统写入旧线程 mode。
            let thread_ok =
                unsafe { SetThreadErrorMode(LOADER_ERROR_MODE_FLAGS, &mut previous_thread) } != 0;
            if thread_ok {
                return Self {
                    restore_thread: Some(previous_thread),
                    restore_process: None,
                };
            }
            // SAFETY: `SetErrorMode` 无指针参数；返回值是旧进程 mode。
            let previous_process = unsafe { SetErrorMode(LOADER_ERROR_MODE_FLAGS) };
            Self {
                restore_thread: None,
                restore_process: Some(previous_process),
            }
        }
    }

    impl Drop for LoaderErrorModeGuard {
        fn drop(&mut self) {
            if let Some(previous) = self.restore_thread {
                // SAFETY: `previous` 来自 `SetThreadErrorMode` 的旧 mode；忽略返回值。
                let _ = unsafe { SetThreadErrorMode(previous, ptr::null_mut()) };
            } else if let Some(previous) = self.restore_process {
                // SAFETY: `previous` 来自 `SetErrorMode` 的旧进程 mode。
                let _ = unsafe { SetErrorMode(previous) };
            }
        }
    }

    pub(super) fn platform_open(path: &str) -> Result<*mut c_void, HostError> {
        if path.contains('\0') {
            return Err(HostError::InvalidPluginPath(format!(
                "路径含 NUL 字节: {path}"
            )));
        }
        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
        // T-FIX-2004126：损坏 PE 在 LoadLibraryW 内会触发 0xc000012f Bad Image
        // 模态框并卡住扫描线程。抑制只包住这一次加载，Drop 后恢复原 error mode。
        let _error_mode = LoaderErrorModeGuard::suppress_loader_popups();
        // SAFETY: `wide` 是 NUL 结尾的 UTF-16 缓冲且在调用期间存活，`LoadLibraryW` 只读。
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            return Err(HostError::LibraryLoad(format!("LoadLibraryW 失败: {err}")));
        }
        Ok(handle)
    }

    pub(super) unsafe fn platform_symbol(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        // SAFETY: `handle` 是 `LoadLibraryW` 返回的有效句柄，`name` 是 NUL 结尾 ANSI 串。
        unsafe { GetProcAddress(handle, name) }
    }

    pub(super) unsafe fn platform_close(handle: *mut c_void) {
        // SAFETY: `handle` 有效且只关一次（`Drop` 置空）。
        unsafe { FreeLibrary(handle) };
    }

    #[cfg(test)]
    pub(super) fn current_thread_error_mode() -> u32 {
        // SAFETY: `GetThreadErrorMode` 无参数、无副作用，返回当前线程 mode。
        unsafe { GetThreadErrorMode() }
    }
}

use platform::{platform_close, platform_open, platform_symbol};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_library_reports_load_error_not_panic() {
        let result = Library::open("/definitely/not/a/plugin.so");
        assert!(matches!(result, Err(HostError::LibraryLoad(_))));
    }

    #[test]
    fn non_ascii_missing_library_reports_load_error_not_panic() {
        let result = Library::open("/definitely/not/a/中文_插件.so");
        assert!(matches!(result, Err(HostError::LibraryLoad(_))));
    }

    #[test]
    fn nul_in_path_is_rejected() {
        let result = Library::open("bad\0path.so");
        assert!(matches!(result, Err(HostError::InvalidPluginPath(_))));
    }

    /// T-FIX-2004126 红→绿：损坏 PE（有效 PE 头、Machine 改成 i386）在 64 位
    /// 进程里会让 `LoadLibraryW` 触发 0xc000012f Bad Image 框。修复后必须：
    /// 1) 不弹框、不走模态；2) 仍返回 `LibraryLoad`，保留 os error 原文；
    /// 3) 线程 error mode 在调用后恢复原值。
    #[cfg(windows)]
    #[test]
    fn corrupt_pe_is_a_load_error_and_restores_thread_error_mode() {
        use std::path::PathBuf;

        let system_root = std::env::var_os("SystemRoot").expect("Windows 必须有 SystemRoot");
        let source = PathBuf::from(system_root)
            .join("System32")
            .join("version.dll");
        let mut bytes = std::fs::read(&source).expect("读 System32\\version.dll");
        assert!(bytes.len() > 0x40, "version.dll 太短: {}", bytes.len());
        let pe_offset =
            u32::from_le_bytes(bytes[0x3c..0x40].try_into().expect("e_lfanew")) as usize;
        assert_eq!(&bytes[pe_offset..pe_offset + 4], b"PE\0\0");
        // COFF Machine = IMAGE_FILE_MACHINE_I386；64 位进程加载 ⇒ 0xc000012f / 193。
        bytes[pe_offset + 4..pe_offset + 6].copy_from_slice(&0x014c_u16.to_le_bytes());

        let dir = std::env::temp_dir().join(format!(
            "yeban-t2004126-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("BrokenBadImage.vst3");
        std::fs::write(&path, &bytes).expect("写损坏 PE");

        let before = platform::current_thread_error_mode();
        let result = Library::open(path.to_str().expect("临时路径必须是 UTF-8"));
        let after = platform::current_thread_error_mode();

        let error = match result {
            Ok(_) => panic!("损坏 PE 必须返回加载错误，不能成功"),
            Err(error) => error,
        };
        let text = error.to_string();
        assert!(matches!(error, HostError::LibraryLoad(_)), "{text}");
        assert!(text.contains("LoadLibraryW 失败"), "{text}");
        assert!(text.contains("os error"), "必须保留系统错误原文: {text}");
        assert_eq!(
            before, after,
            "LoadLibraryW 之后必须恢复线程 error mode（before={before:#x}, after={after:#x}）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
