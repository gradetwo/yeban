//! 单实例协调（T-FIX-2019571）：第二个进程把 `.yeban` 路径交给已有实例。
//!
//! Windows 用**命名互斥**判定唯一实例，用**命名管道**把第二次启动的工程路径转交
//! 给已有实例；已有实例在 Slint 事件循环里激活窗口并走既有的打开工程入口。
//! 非 Windows 目标暂时保持原有行为（多开），本模块只提供同签名的空实现，
//! 便于宿主代码三平台共用一份装配。

use crate::ui::MainWindow;
use slint::ComponentHandle as _;

/// 一次“把工程交给已有实例”的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedRequest {
    /// `Some(path)` ⇒ 请已有实例打开该工程；`None` ⇒ 只激活已有窗口。
    pub path: Option<std::path::PathBuf>,
}

/// 本进程启动时的单实例结局。
pub enum Startup {
    /// 本进程是唯一实例，持有互斥句柄与接收端。
    Primary(Primary),
    /// 已有实例，路径已交给它；本进程应正常退出。
    Forwarded,
    /// 已有实例，但路径没能交付（管道不可用/超时等）；调用方必须响亮报告。
    Failed(String),
}

/// 唯一实例持有的资源：接收端和互斥句柄。
pub struct Primary {
    /// 管道接收端；由 [`install_forwarded_open_handler`] 消费。
    pub server: Server,
    /// 互斥句柄；必须活到 GUI 事件循环结束，提前释放会让第二个实例误判。
    pub guard: Guard,
}

/// 命名管道接收端。
pub struct Server {
    #[cfg(windows)]
    rx: std::sync::mpsc::Receiver<ForwardedRequest>,
    #[cfg(not(windows))]
    _private: (),
}

/// 命名互斥的存活句柄。
pub struct Guard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    _private: (),
}

#[cfg(windows)]
impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: handle 来自 CreateMutexW，且只在本结构体 Drop 时关闭一次。
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
impl Guard {
    fn new() -> Self {
        Self { _private: () }
    }
}

/// 取得本进程的单实例身份。
///
/// `open` 是本次启动要打开的工程路径：已有实例时把它转交过去；`None` 时只激活已有窗口。
#[must_use]
pub fn acquire(open: Option<&std::path::Path>) -> Startup {
    #[cfg(windows)]
    {
        windows_impl::acquire(open)
    }
    #[cfg(not(windows))]
    {
        let _ = open;
        Startup::Primary(Primary {
            server: Server { _private: () },
            guard: Guard::new(),
        })
    }
}

/// 在 Slint 事件循环线程上安装转交处理器。
///
/// 后台线程只负责收管道；真正的窗口激活和打开工程都投递到 UI 线程执行。
pub fn install_forwarded_open_handler(ui: &MainWindow, server: Server) {
    #[cfg(windows)]
    {
        windows_impl::install_handler(ui, server);
    }
    #[cfg(not(windows))]
    {
        let _ = (ui, server);
    }
}

/// 单实例启动失败的响亮出口：Windows 上弹原生错误框，其它平台写 stderr。
pub fn report_failure(message: &str) {
    eprintln!("[single-instance] {message}");
    #[cfg(windows)]
    windows_impl::show_error(message);
}

/// 把已有窗口带到前台并请求重绘。
pub fn activate_window(ui: &MainWindow) {
    let _ = ui.show();
    ui.window().set_minimized(false);
    ui.window().request_redraw();
    #[cfg(windows)]
    windows_impl::raise_native_window(ui);
}

#[cfg(windows)]
mod windows_impl {
    use super::{ForwardedRequest, Guard, Primary, Server, Startup};
    use crate::ui::MainWindow;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::ComponentHandle as _;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, GetLastError,
        INVALID_HANDLE_VALUE, SetLastError,
    };
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        CallNamedPipeW, ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
        PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, MB_ICONERROR, MB_OK, MessageBoxW,
        SW_RESTORE, SetForegroundWindow, ShowWindow,
    };

    const MUTEX_NAME: &str = r"Local\YebanSingleInstanceV1";
    const PIPE_NAME: &str = r"\\.\pipe\yeban-single-instance-v1";
    /// 单个路径上限（UTF-8 字节）；正常 Windows 路径远小于此值。
    const MAX_PATH_BYTES: usize = 32 * 1024;

    pub(super) fn acquire(open: Option<&Path>) -> Startup {
        let name = wide(MUTEX_NAME);
        // 先清零 last-error：CreateMutexW 成功但未新建时必须能区分“已存在”。
        // SAFETY: SetLastError 只写本线程的错误码。
        unsafe {
            SetLastError(0);
        }
        // SAFETY: name 以 NUL 结尾；不要求初始所有权，句柄只用于存在性判定。
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if mutex.is_null() {
            // SAFETY: GetLastError 只读取本线程的错误码。
            let error = unsafe { GetLastError() };
            return Startup::Failed(format!("无法创建单实例互斥（GetLastError={error}）"));
        }
        // CreateMutexW 在“已存在”时仍返回有效句柄，错误码为 ERROR_ALREADY_EXISTS。
        // SAFETY: GetLastError 只读取本线程的错误码。
        let error = unsafe { GetLastError() };
        let already_running = error == ERROR_ALREADY_EXISTS;
        if already_running {
            // SAFETY: mutex 是刚拿到的有效句柄；本进程不再需要它。
            unsafe {
                CloseHandle(mutex);
            }
            return match forward_to_primary(open) {
                Ok(()) => Startup::Forwarded,
                Err(error) => Startup::Failed(error),
            };
        }

        match start_server() {
            Ok(server) => Startup::Primary(Primary {
                server,
                guard: Guard { handle: mutex },
            }),
            Err(error) => {
                // SAFETY: 单实例接收器起不来 ⇒ 释放互斥，避免后续启动全部被挡在门外。
                unsafe {
                    CloseHandle(mutex);
                }
                Startup::Failed(format!("无法启动单实例管道接收器：{error}"))
            }
        }
    }

    fn start_server() -> Result<Server, String> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("yeban-single-instance".to_owned())
            .spawn(move || serve_loop(tx))
            .map_err(|error| error.to_string())?;
        Ok(Server { rx })
    }

    fn serve_loop(tx: mpsc::Sender<ForwardedRequest>) {
        let name = wide(PIPE_NAME);
        loop {
            // SAFETY: name 以 NUL 结尾；安全属性为 null 表示默认 ACL；缓冲区大小是固定上限。
            let pipe = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    MAX_PATH_BYTES as u32 + 4,
                    MAX_PATH_BYTES as u32 + 4,
                    0,
                    std::ptr::null(),
                )
            };
            if pipe == INVALID_HANDLE_VALUE {
                // SAFETY: GetLastError 只读取本线程的错误码。
                let error = unsafe { GetLastError() };
                eprintln!("[single-instance] 创建命名管道失败：GetLastError={error}");
                return;
            }

            // SAFETY: pipe 是本线程刚创建的服务器端句柄；同步模式下 OVERLAPPED 为 null。
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            if connected == 0 {
                // SAFETY: GetLastError 只读取本线程的错误码。
                let error = unsafe { GetLastError() };
                if error != ERROR_PIPE_CONNECTED {
                    eprintln!("[single-instance] 等待客户端失败：GetLastError={error}");
                    // SAFETY: pipe 仍由本线程持有。
                    unsafe {
                        CloseHandle(pipe);
                    }
                    return;
                }
            }

            if let Some(request) = read_request(pipe)
                && tx.send(request).is_err()
            {
                // UI 已退出；没有接收方，安静结束。
                // SAFETY: pipe 仍由本线程持有。
                unsafe {
                    DisconnectNamedPipe(pipe);
                    CloseHandle(pipe);
                }
                return;
            }
            // 回执字节只表示“已收到”，不表示工程已打开；打开结果由已有实例的 toast 报告。
            let ack = [1u8];
            let mut written = 0u32;
            // SAFETY: pipe 是有效服务器端句柄；ack 在本调用期间存活。
            unsafe {
                windows_sys::Win32::Storage::FileSystem::WriteFile(
                    pipe,
                    ack.as_ptr(),
                    ack.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                );
                DisconnectNamedPipe(pipe);
                CloseHandle(pipe);
            }
        }
    }

    fn read_request(pipe: windows_sys::Win32::Foundation::HANDLE) -> Option<ForwardedRequest> {
        let mut buffer = vec![0u8; MAX_PATH_BYTES + 4];
        let mut read = 0u32;
        // SAFETY: pipe 是有效服务器端句柄；buffer 在本调用期间独占且足够大。
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::ReadFile(
                pipe,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        decode_request(&buffer[..read as usize])
    }

    pub(super) fn encode_request(path: Option<&Path>) -> Result<Vec<u8>, String> {
        match path {
            Some(path) => {
                let bytes = path.to_string_lossy().as_bytes().to_vec();
                if bytes.len() > MAX_PATH_BYTES {
                    return Err(format!(
                        "工程路径过长（{} 字节，上限 {MAX_PATH_BYTES}）：{}",
                        bytes.len(),
                        path.display()
                    ));
                }
                let mut payload = Vec::with_capacity(bytes.len() + 4);
                payload.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                payload.extend_from_slice(&bytes);
                Ok(payload)
            }
            None => Ok(0u32.to_le_bytes().to_vec()),
        }
    }

    pub(super) fn decode_request(buffer: &[u8]) -> Option<ForwardedRequest> {
        if buffer.len() < 4 {
            return None;
        }
        let len = u32::from_le_bytes(buffer[..4].try_into().ok()?) as usize;
        if len > MAX_PATH_BYTES || buffer.len() != len + 4 {
            eprintln!(
                "[single-instance] 拒绝畸形请求：len={len} read={}",
                buffer.len()
            );
            return None;
        }
        if len == 0 {
            return Some(ForwardedRequest { path: None });
        }
        let text = std::str::from_utf8(&buffer[4..4 + len]).ok()?;
        Some(ForwardedRequest {
            path: Some(PathBuf::from(text)),
        })
    }

    fn forward_to_primary(open: Option<&Path>) -> Result<(), String> {
        let payload = encode_request(open)?;
        // 第二实例当前握有前台权限；显式授权已有实例把它带到前台。
        // SAFETY: ASFW_ANY 是文档定义的常量，调用无副作用。
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
        }
        let name = wide(PIPE_NAME);
        let mut ack = [0u8; 1];
        let mut read = 0u32;
        let mut last_error = 0u32;
        for _ in 0..50 {
            // SAFETY: name 以 NUL 结尾；payload/ack 在本调用期间存活。
            let ok = unsafe {
                CallNamedPipeW(
                    name.as_ptr(),
                    payload.as_ptr().cast::<c_void>(),
                    payload.len() as u32,
                    ack.as_mut_ptr().cast::<c_void>(),
                    ack.len() as u32,
                    &mut read,
                    200,
                )
            };
            if ok != 0 {
                eprintln!(
                    "[single-instance] forwarded to existing instance: {}",
                    open.map_or_else(
                        || "<activate-only>".to_owned(),
                        |path| path.display().to_string()
                    )
                );
                return if read == 1 && ack[0] == 1 {
                    Ok(())
                } else {
                    Err("已有实例没有给出有效回执".to_owned())
                };
            }
            // SAFETY: GetLastError 只读取本线程的错误码。
            last_error = unsafe { GetLastError() };
            // 另一个实例可能刚拿到互斥、管道还没创建完；短暂重试。
            // SAFETY: name 以 NUL 结尾。
            unsafe {
                WaitNamedPipeW(name.as_ptr(), 100);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let message = format!(
            "检测到夜半已在运行，但无法把工程交给它（GetLastError={last_error}）。\
             请稍后重试；若持续失败，请关闭已有夜半窗口后再打开。"
        );
        Err(message)
    }

    pub(super) fn install_handler(ui: &MainWindow, server: Server) {
        let rx = server.rx;
        let weak = ui.as_weak();
        let spawned = std::thread::Builder::new()
            .name("yeban-single-instance-dispatch".to_owned())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    eprintln!("[single-instance] received forwarded request: {:?}", request.path);
                    let weak = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        super::activate_window(&ui);
                        match request.path {
                            Some(path) => {
                                crate::host::open_forwarded_project(&ui, &path);
                            }
                            None => crate::host::report_notice(
                                &ui,
                                crate::l9!(crate::host::current_language();
                                    "夜半已在运行，已切到现有窗口";
                                    "Yeban is already running; switched to the existing window";
                                    "Yeban est déjà en cours d'exécution ; bascule vers la fenêtre existante";
                                    "Yeban ya se está ejecutando; se cambió a la ventana existente";
                                    "O Yeban já está em execução; alternado para a janela existente";
                                    "夜半はすでに起動しています。既存のウィンドウに切り替えました";
                                    "夜半이 이미 실행 중입니다. 기존 창으로 전환했습니다";
                                    "Yeban уже запущен; переключено на существующее окно";
                                    "Yeban läuft bereits; zum vorhandenen Fenster gewechselt"
                                ),
                                false,
                            ),
                        }
                    });
                }
            });
        if let Err(error) = spawned {
            eprintln!("[single-instance] 无法启动转交调度线程：{error}");
        }
    }

    pub(super) fn raise_native_window(ui: &MainWindow) {
        let handle = ui.window().window_handle();
        let Ok(raw) = handle.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win32) = raw.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get() as *mut c_void;
        // SAFETY: hwnd 来自 Slint 当前窗口的原生句柄，调用发生在 UI 线程。
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    }

    pub(super) fn show_error(message: &str) {
        let text = wide(message);
        let caption = wide("夜半 Yeban");
        // SAFETY: 两个 UTF-16 缓冲区都以 NUL 结尾，并在调用期间存活。
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::ForwardedRequest;

    #[test]
    fn forwarded_request_distinguishes_activate_from_open() {
        assert_eq!(
            ForwardedRequest { path: None },
            ForwardedRequest { path: None }
        );
        assert_ne!(
            ForwardedRequest { path: None },
            ForwardedRequest {
                path: Some(std::path::PathBuf::from(r"C:\测试 空格\tone.yeban")),
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn protocol_round_trips_windows_unicode_path() {
        let path = std::path::PathBuf::from(r"C:\测试 空格\tone 副本.yeban");
        let encoded = super::windows_impl::encode_request(Some(&path)).expect("encode");
        let decoded = super::windows_impl::decode_request(&encoded).expect("decode");
        assert_eq!(decoded.path.as_deref(), Some(path.as_path()));
    }

    #[cfg(windows)]
    #[test]
    fn protocol_activate_only_is_empty_payload() {
        let encoded = super::windows_impl::encode_request(None).expect("encode");
        assert_eq!(encoded, 0u32.to_le_bytes());
        assert_eq!(
            super::windows_impl::decode_request(&encoded),
            Some(ForwardedRequest { path: None })
        );
    }

    #[cfg(windows)]
    #[test]
    fn protocol_rejects_truncated_and_oversize_payloads() {
        assert_eq!(super::windows_impl::decode_request(&[1, 0, 0]), None);
        let mut oversize = (32usize * 1024 + 1).to_le_bytes().to_vec();
        oversize.extend_from_slice(&[0u8; 8]);
        assert_eq!(super::windows_impl::decode_request(&oversize), None);
    }
}
