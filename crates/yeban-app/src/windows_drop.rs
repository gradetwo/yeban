//! Windows 文件拖放落点（T-FIX-2019808）。
//!
//! 取舍：用 **WM_DROPFILES + DragAcceptFiles**，不引入 OLE `IDropTarget`。
//! - 本应用只接受“资源管理器拖来的文件路径”，不需要虚拟文件/自定义数据格式；
//! - WM_DROPFILES 不需要初始化 COM apartment、不需要实现 IDropTarget vtable；
//! - 代价：悬停阶段没有类型协商（光标始终显示可放下），拒绝发生在落点后，
//!   由 [`crate::native_drop::handlers`] 的 drop 回调给出响亮文案。
//!
//! 关键前提：winit 0.30.13 默认 `drag_and_drop = true`，会在同一个 HWND 上注册
//! OLE `IDropTarget`；而 i-slint-backend-winit 1.18.1 的 `winitwindowadapter.rs`
//! 对 `WindowEvent::DroppedFile` 走 `_ => {}`，并不把路径交给上层。因此这里先
//! `RevokeDragDrop` 撤销这层无人消费的 OLE 落点，再注册 WM_DROPFILES；消息只在
//! 这一个窗口上转发，不改全局状态。

#![cfg(target_os = "windows")]

use std::cell::RefCell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Ole::RevokeDragDrop;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, SetWindowLongPtrW, WM_DROPFILES,
};

use crate::native_drop::DropHandler;

struct Installed {
    old_proc: isize,
    accept: DropHandler,
    drop: DropHandler,
}

thread_local! {
    static INSTALLED: RefCell<Option<Installed>> = const { RefCell::new(None) };
}

/// 供自测/判据直接驱动 accept 回调（不经过资源管理器）。
pub fn simulate_accept(paths: &[PathBuf]) -> bool {
    INSTALLED.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|installed| (installed.accept)(paths))
            .unwrap_or(false)
    })
}

/// 供自测/判据直接驱动 drop 回调。
pub fn simulate_paths(paths: &[PathBuf]) -> bool {
    INSTALLED.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|installed| (installed.drop)(paths))
            .unwrap_or(false)
    })
}

unsafe fn paths_from_hdrop(hdrop: HDROP) -> Vec<PathBuf> {
    if hdrop.is_null() {
        return Vec::new();
    }
    // 0xFFFF_FFFF 表示“取文件数”，此时 lpszfile 必须为 NULL。
    // SAFETY: hdrop 是本窗口 WM_DROPFILES 的 wParam，调用发生在 DragFinish 之前。
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) };
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: index 来自 DragQueryFileW 返回的文件数，hdrop 仍有效。
        let len = unsafe { DragQueryFileW(hdrop, index, std::ptr::null_mut(), 0) };
        if len == 0 {
            continue;
        }
        // len 不含结尾 NUL；多留一位并让 API 写入 NUL，再按返回长度截断。
        let mut buffer = vec![0u16; len as usize + 1];
        // SAFETY: buffer 按 API 返回的 len+1 分配，长度足够写入 NUL 结尾路径。
        let written =
            unsafe { DragQueryFileW(hdrop, index, buffer.as_mut_ptr(), buffer.len() as u32) };
        if written == 0 {
            continue;
        }
        buffer.truncate(written as usize);
        paths.push(PathBuf::from(OsString::from_wide(&buffer)));
    }
    paths
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DROPFILES {
        let hdrop = wparam as HDROP;
        // SAFETY: hdrop 由系统在 WM_DROPFILES 中投递，本过程内有效。
        let paths = unsafe { paths_from_hdrop(hdrop) };
        // SAFETY: 路径已取完，按 WM_DROPFILES 约定释放 hdrop。
        unsafe { DragFinish(hdrop) };
        eprintln!(
            "[windows-drop] WM_DROPFILES {} path(s): {:?}",
            paths.len(),
            paths
        );
        if !paths.is_empty() {
            // 先把 handler 克隆出 RefCell，再调用；drop 回调可能弹提示/触发布局。
            let handler = INSTALLED.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .map(|installed| Rc::clone(&installed.drop))
            });
            if let Some(handler) = handler {
                let _ = handler(&paths);
            }
        }
        return 0;
    }

    let old_proc = INSTALLED.with(|cell| {
        cell.borrow()
            .as_ref()
            .map_or(0, |installed| installed.old_proc)
    });
    if old_proc != 0 {
        // SAFETY: old_proc 来自 SetWindowLongPtrW 的返回值，仍是该窗口原来的 WndProc。
        unsafe {
            CallWindowProcW(
                std::mem::transmute::<isize, windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC>(
                    old_proc,
                ),
                hwnd,
                msg,
                wparam,
                lparam,
            )
        }
    } else {
        // SAFETY: 没有旧过程时交回系统默认处理，参数原样透传。
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

/// 在 Slint 窗口的真实 HWND 上安装 WM_DROPFILES 落点。只能装一次。
pub fn install(
    window: &slint::Window,
    accept: DropHandler,
    drop: DropHandler,
) -> Result<(), String> {
    let handle = window.window_handle();
    let raw = handle.window_handle().map_err(|error| error.to_string())?;
    let RawWindowHandle::Win32(win32) = raw.as_raw() else {
        return Err(crate::tr!(
            "Slint 窗口不是 Win32 原生窗口，无法安装文件拖放"
        ));
    };
    let hwnd = win32.hwnd.get() as HWND;
    if hwnd.is_null() {
        return Err(crate::tr!("Slint 窗口的 HWND 为空"));
    }

    if is_installed() {
        return Err(crate::tr!("Windows 拖放桥接已安装，拒绝重复安装"));
    }
    // SAFETY: hwnd 来自 Slint 的原生窗口句柄，存活到事件循环结束；只替换本窗口的
    // WndProc，旧过程保存在 Installed 里，其他消息原样转发。
    let old_proc =
        unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as usize as isize) };
    INSTALLED.with(|cell| {
        *cell.borrow_mut() = Some(Installed {
            old_proc,
            accept,
            drop,
        });
    });

    // winit 0.30 默认 `drag_and_drop = true`，在同一个 HWND 上注册了 OLE IDropTarget；
    // 但 Slint 1.18.1 的 winitwindowadapter 用 `_ => {}` 吞掉 `DroppedFile`，这层落点
    // 对本应用是死的。OLE 与 WM_DROPFILES 互斥，必须先撤销它，WM_DROPFILES 才会到达。
    // 撤销后 winit 在窗口销毁时再调一次 RevokeDragDrop 只会拿到错误码，不影响生命周期。
    // SAFETY: hwnd 有效，撤销的只是本窗口的 OLE 落点。
    let revoke = unsafe { RevokeDragDrop(hwnd) };
    if revoke < 0 {
        crate::etr!(
            "[windows-drop] RevokeDragDrop 返回 0x{}（继续尝试 DragAcceptFiles）",
            format!("{revoke:08X}")
        );
    }

    // SAFETY: hwnd 有效；注册后资源管理器才会向该窗口发 WM_DROPFILES。
    unsafe { DragAcceptFiles(hwnd, 1) };
    crate::etr!(
        "[windows-drop] DragAcceptFiles 已注册，HWND=0x{}，RevokeDragDrop=0x{}",
        format!("{:X}", hwnd as usize),
        format!("{revoke:08X}")
    );
    Ok(())
}

/// 安装状态（供自测/诊断；不暴露 HWND 数值）。
#[must_use]
pub fn is_installed() -> bool {
    INSTALLED.with(|cell| cell.borrow().is_some())
}

#[cfg(test)]
mod tests {
    use super::WM_DROPFILES;

    /// 判据：WM_DROPFILES 是 Win32 公开常量 0x0233，防止有人把消息号抄错。
    #[test]
    fn wm_dropfiles_is_the_documented_message() {
        assert_eq!(WM_DROPFILES, 0x0233);
    }
}
