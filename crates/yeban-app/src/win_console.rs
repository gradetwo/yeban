//! Windows GUI 子系统的控制台桥。
//!
//! `yeban-app` 以 GUI 子系统启动（见 `main.rs` 顶部的
//! `windows_subsystem = "windows"`），从资源管理器启动时不会再分配同 pid 的
//! 控制台窗口，任务栏也不会出现「应用 + 控制台」双预览。命令行子命令仍要能
//! 把 stdout/stderr 交回调用它的终端：这里在解析参数前尝试附着父进程控制台，
//! 并且只在原句柄为空/无效时重定向，避免破坏调用方已有的管道与文件重定向；
//! 同时直接调用 `SetConsoleOutputCP(65001)` 与 `SetConsoleCP(65001)` 接管
//! UTF-8 控制台代码页，用户无需再手动执行 `chcp 65001`。
//!
//! 没有父控制台（双击 exe）时 `AttachConsole` 与 `CONOUT$` 都会失败，函数静默
//! 返回，GUI 路径不受影响。

/// Windows UTF-8 控制台代码页（`CP_UTF8 = 65001`）。
#[cfg(windows)]
pub const CP_UTF8: u32 = 65001;

/// 将当前进程关联的 Windows 控制台输入/输出代码页切换为 UTF-8（65001）。
///
/// 未附着控制台时 Win32 API 返回 0，静默忽略、不影响 GUI 路径。
#[cfg(windows)]
pub fn enable_utf8_console() {
    use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};

    // SAFETY: `SetConsoleOutputCP` / `SetConsoleCP` 仅设置当前进程关联控制台的
    // 输入/输出代码页为固定常量 `CP_UTF8`（65001），不涉及指针或内存所有权。
    unsafe {
        let _ = SetConsoleOutputCP(CP_UTF8);
        let _ = SetConsoleCP(CP_UTF8);
    }
}

#[cfg(windows)]
pub fn attach_parent_console() {
    use std::ptr;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };

    /// 打开控制台设备；没有控制台时返回无效句柄。
    unsafe fn open_console(name: &str, access: u32) -> HANDLE {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` 以 NUL 结尾且在本调用期间存活；其余参数是固定常量，
        // 模板句柄为空表示不套用模板文件。
        unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        }
    }

    unsafe fn usable(handle: HANDLE) -> bool {
        !handle.is_null() && handle != INVALID_HANDLE_VALUE
    }

    // SAFETY: 这些 Win32 调用只读写当前进程的控制台句柄；传入的句柄均先经
    // `usable` 过滤，`CONOUT$`/`CONIN$` 的路径串以 NUL 结尾并由调用期存活。
    unsafe {
        // 已附着（例如从控制台启动）时返回 0/ERROR_ACCESS_DENIED，属正常情况；
        // 没有父控制台（Explorer 启动）时同样返回 0，后面的 CONOUT$ 也会失败。
        AttachConsole(ATTACH_PARENT_PROCESS);

        if !usable(GetStdHandle(STD_OUTPUT_HANDLE)) {
            let out = open_console("CONOUT$", FILE_GENERIC_WRITE);
            if usable(out) {
                SetStdHandle(STD_OUTPUT_HANDLE, out);
            }
        }
        if !usable(GetStdHandle(STD_ERROR_HANDLE)) {
            let err = open_console("CONOUT$", FILE_GENERIC_WRITE);
            if usable(err) {
                SetStdHandle(STD_ERROR_HANDLE, err);
            }
        }
        if !usable(GetStdHandle(STD_INPUT_HANDLE)) {
            let input = open_console("CONIN$", FILE_GENERIC_READ | FILE_GENERIC_WRITE);
            if usable(input) {
                SetStdHandle(STD_INPUT_HANDLE, input);
            }
        }
    }
    enable_utf8_console();
}
