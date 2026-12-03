//! macOS 文件拖放平台桥接（T-FIX-2002002 / ISS-MX22M1QP-613D6E）。
//!
//! Slint 1.18.1 的 winit 后端不把 macOS 的 `DroppedFile` 交给 `DropArea`，
//! 所以这里在 Slint 窗口的真实 `NSView` 上注册 `NSPasteboardTypeFileURL`，
//! 并用 `class_addMethod` 补齐 `NSDraggingDestination` 的六个入口；
//! 每个入口只做一件事——把pasteboard 里的文件路径交给宿主回调，由宿主
//! 决定接受/拒绝并给出可见反馈（⛔ 不静默）。

#![cfg(target_os = "macos")]
#![allow(deprecated)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;

use objc2::ffi;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2_app_kit::{NSFilenamesPboardType, NSPasteboard, NSPasteboardTypeFileURL, NSView};
use objc2_foundation::{NSArray, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// 宿主回调：给定拖入路径，返回是否接受（供 `performDragOperation` 报给 AppKit）。
pub type DropHandler = Rc<dyn Fn(&[PathBuf]) -> bool>;

struct InstalledHandlers {
    accept: DropHandler,
    drop: DropHandler,
}

thread_local! {
    // AppKit 的 dragging 回调恒在主线程，Rc 足够；无需 Send + Sync。
    static HANDLER: RefCell<Option<InstalledHandlers>> = const { RefCell::new(None) };
}

/// 供真机判据/自测直接驱动同一条宿主回调（不走 AppKit 事件）。
pub fn simulate_accept(paths: &[PathBuf]) -> bool {
    HANDLER.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|h| (h.accept)(paths))
            .unwrap_or(false)
    })
}

/// 供真机判据/自测直接驱动 drop 回调。
pub fn simulate_paths(paths: &[PathBuf]) -> bool {
    HANDLER.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|h| (h.drop)(paths))
            .unwrap_or(false)
    })
}

fn paths_from_dragging_info(sender: *mut c_void) -> Vec<PathBuf> {
    if sender.is_null() {
        return Vec::new();
    }
    // SAFETY: sender 是 AppKit 传入的 NSDraggingInfo 对象，调用其 draggingPasteboard。
    let pasteboard: Retained<NSPasteboard> =
        unsafe { objc2::msg_send![sender as *mut AnyObject, draggingPasteboard] };
    // Finder 同时提供 public.file-url 与 NSFilenamesPboardType；后者直接是 NSString 数组。
    // SAFETY: pasteboard 在本次调用内有效；propertyListForType 返回其持有的对象。
    let plist: Option<Retained<AnyObject>> =
        unsafe { pasteboard.propertyListForType(NSFilenamesPboardType) };
    let mut out = Vec::new();
    if let Some(plist) = plist {
        // SAFETY: 该 type 对应的 plist 形状固定为 NSArray<NSString>。
        let array: Retained<NSArray<NSString>> = unsafe { Retained::cast_unchecked(plist) };
        for item in array.iter() {
            let s = item.to_string();
            if !s.is_empty() {
                out.push(PathBuf::from(s));
            }
        }
    }
    out
}

unsafe extern "C" fn dragging_entered(_view: *mut c_void, _sel: Sel, sender: *mut c_void) -> usize {
    let paths = paths_from_dragging_info(sender);
    let accepted = simulate_accept(&paths);
    // NSDragOperationCopy = 1 << 2
    if accepted { 4 } else { 0 }
}

unsafe extern "C" fn dragging_updated(_view: *mut c_void, _sel: Sel, sender: *mut c_void) -> usize {
    // SAFETY: 同一 AppKit 拖拽会话的 sender，转发现给已实现的 entered 入口。
    unsafe { dragging_entered(_view, _sel, sender) }
}

unsafe extern "C" fn dragging_exited(_view: *mut c_void, _sel: Sel, _sender: *mut c_void) {}

unsafe extern "C" fn prepare_for_drag_operation(
    _view: *mut c_void,
    _sel: Sel,
    sender: *mut c_void,
) -> bool {
    let paths = paths_from_dragging_info(sender);
    simulate_accept(&paths)
}

unsafe extern "C" fn perform_drag_operation(
    _view: *mut c_void,
    _sel: Sel,
    sender: *mut c_void,
) -> bool {
    let paths = paths_from_dragging_info(sender);
    simulate_paths(&paths)
}

unsafe extern "C" fn conclude_drag_operation(_view: *mut c_void, _sel: Sel, _sender: *mut c_void) {}

/// 在 Slint 窗口的真实 NSView 上安装拖放接收面。只能装一次。
pub fn install(
    ui: &slint::Window,
    accept_handler: DropHandler,
    drop_handler: DropHandler,
) -> Result<(), String> {
    // SAFETY: 该方法由宿主在窗口已显示后调用一次；同一 handler 只装一次。
    HANDLER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_some() {
            return Err("macOS 拖放桥接已安装，拒绝重复安装".to_owned());
        }
        *guard = Some(InstalledHandlers {
            accept: accept_handler,
            drop: drop_handler,
        });
        Ok::<(), String>(())
    })?;

    // SAFETY: window_handle 只在窗口创建后可用；调用方保证在事件循环首帧安装。
    let handle = ui.window_handle();
    let raw = handle.window_handle().map_err(|e| e.to_string())?;
    let RawWindowHandle::AppKit(appkit) = raw.as_raw() else {
        return Err("Slint 窗口不是 AppKit 原生窗口，无法安装文件拖放".to_owned());
    };
    let view_ptr = appkit.ns_view.as_ptr();
    if view_ptr.is_null() {
        return Err("Slint 窗口的 NSView 为空".to_owned());
    }

    // SAFETY: view_ptr 来自 Slint 的原生窗口句柄，存活到事件循环结束。
    let view: Retained<NSView> = unsafe { Retained::retain(view_ptr.cast()) }
        .ok_or_else(|| "无法 retain Slint 的 NSView".to_owned())?;
    // SAFETY: AppKit 的 pasteboard 类型常量在进程生命周期内有效。
    let types = unsafe { NSArray::from_slice(&[NSPasteboardTypeFileURL, NSFilenamesPboardType]) };
    view.registerForDraggedTypes(&types);

    // SAFETY: 给真实 NSView 的类补 NSDraggingDestination 方法；类型编码与签名逐条对应。
    unsafe {
        let cls = ffi::object_getClass(view_ptr.cast()) as *mut AnyClass;
        let add = |name: Sel, imp_addr: usize, enc: &str| {
            let imp: objc2::runtime::Imp = std::mem::transmute(imp_addr);
            let ok = ffi::class_addMethod(cls, name, imp, enc.as_ptr().cast());
            if !ok.as_bool() {
                eprintln!("[macos-drop] class_addMethod 失败: {name:?}");
            }
        };
        add(
            objc2::sel!(draggingEntered:),
            dragging_entered as *const () as usize,
            "Q@:@",
        );
        add(
            objc2::sel!(draggingUpdated:),
            dragging_updated as *const () as usize,
            "Q@:@",
        );
        add(
            objc2::sel!(draggingExited:),
            dragging_exited as *const () as usize,
            "v@:@",
        );
        add(
            objc2::sel!(prepareForDragOperation:),
            prepare_for_drag_operation as *const () as usize,
            "B@:@",
        );
        add(
            objc2::sel!(performDragOperation:),
            perform_drag_operation as *const () as usize,
            "B@:@",
        );
        add(
            objc2::sel!(concludeDragOperation:),
            conclude_drag_operation as *const () as usize,
            "v@:@",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_and_drop_handlers_are_dispatched_separately() {
        let accepts = Rc::new(|paths: &[PathBuf]| paths.iter().all(|p| p.extension().is_some()))
            as DropHandler;
        let drops = Rc::new(|paths: &[PathBuf]| paths.len() == 2) as DropHandler;
        HANDLER.with(|cell| {
            *cell.borrow_mut() = Some(InstalledHandlers {
                accept: accepts,
                drop: drops,
            });
        });
        assert!(simulate_accept(&[PathBuf::from("/tmp/a.yeban")]));
        assert!(!simulate_accept(&[PathBuf::from("/tmp/noext")]));
        assert!(simulate_paths(&[
            PathBuf::from("/tmp/a.yeban"),
            PathBuf::from("/tmp/b.wav")
        ]));
        assert!(!simulate_paths(&[PathBuf::from("/tmp/a.yeban")]));
        HANDLER.with(|cell| *cell.borrow_mut() = None);
    }
}
