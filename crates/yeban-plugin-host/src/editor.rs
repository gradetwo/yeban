#![cfg(target_os = "macos")]

//! VST3 插件 GUI 编辑器一期桥接（T-FIX-1943 / ISS-MX23N9YQ-197227）。
//!
//! 只做 macOS 最小可用面：`IEditController::createView("editor")` →
//! `IPlugView::attached(NSView*, "NSView")` → 宿主 `IPlugFrame::resizeView`
//! → `removed()` + `release()`。Win/Linux 一期不支持且**响亮报错**，不静默。
//!
//! VST3 虚表顺序来自 Steinberg `vst3_pluginterfaces` 的
//! `gui/iplugview.h`（`IPlugView` / `IPlugFrame` / `ViewRect` 原文）。
//! ⚠ `tresult` 真值是 0（`kResultTrue == kResultOk == 0`）、假值是 1 ——
//! 所有布尔型返回值必须显式与 [`RESULT_TRUE`] 比较，⛔ 不能用 `>= 0`。

use std::ffi::{c_char, c_void};
use std::ptr;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::error::HostError;
use crate::types::{RESULT_NO_INTERFACE, RESULT_OK, RESULT_TRUE, Tuid, tuid};
use crate::vst3::controller_create_view;

const VIEW_TYPE_EDITOR: &[u8] = b"editor\0";
const PLATFORM_NS_VIEW: &[u8] = b"NSView\0";

/// `IPlugFrame::iid`（`gui/iplugview.h` 原文）。
const IPLUG_FRAME_IID: Tuid = tuid(0x367F_AF01, 0xAFA9_4693, 0x8D4D_A2A0, 0xED08_82A3);

/// `ViewRect`（SDK 原文：四个 `int32`，顺序 left/top/right/bottom）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewRect {
    /// 左边界（SDK `ViewRect::left`）。
    pub left: i32,
    /// 上边界（`top`）。
    pub top: i32,
    /// 右边界（`right`）。
    pub right: i32,
    /// 下边界（`bottom`）。
    pub bottom: i32,
}

type QueryFn = unsafe extern "system" fn(*mut c_void, *const Tuid, *mut *mut c_void) -> i32;
type RefFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// `IPlugView` 虚表：`FUnknown` 三项 + SDK 原文 12 项。
#[repr(C)]
struct PlugViewVtbl {
    query_interface: QueryFn,
    add_ref: RefFn,
    release: RefFn,
    is_platform_type_supported: unsafe extern "system" fn(*mut c_void, *const c_char) -> i32,
    attached: unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_char) -> i32,
    removed: unsafe extern "system" fn(*mut c_void) -> i32,
    on_wheel: unsafe extern "system" fn(*mut c_void, f32) -> i32,
    on_key_down: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> i32,
    on_key_up: unsafe extern "system" fn(*mut c_void, u16, i16, i16) -> i32,
    get_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
    on_size: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
    on_focus: unsafe extern "system" fn(*mut c_void, u8) -> i32,
    set_frame: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    can_resize: unsafe extern "system" fn(*mut c_void) -> i32,
    check_size_constraint: unsafe extern "system" fn(*mut c_void, *mut ViewRect) -> i32,
}

/// 宿主侧 `IPlugFrame`：让插件在需要时请求 resize。
#[repr(C)]
struct PlugFrameVtbl {
    query_interface: QueryFn,
    add_ref: RefFn,
    release: RefFn,
    resize_view: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut ViewRect) -> i32,
}

#[repr(C)]
struct PlugFrameObj {
    vtbl: *const PlugFrameVtbl,
    view: *mut c_void,
}

unsafe extern "system" fn frame_query(
    obj: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    if iid.is_null() || out.is_null() {
        return RESULT_NO_INTERFACE;
    }
    // SAFETY: 指针与生命周期由本作用域保证，仅调用 SDK 定义的 COM 槽。
    unsafe {
        if *iid == IPLUG_FRAME_IID {
            *out = obj;
            RESULT_OK
        } else {
            *out = ptr::null_mut();
            RESULT_NO_INTERFACE
        }
    }
}

unsafe extern "system" fn frame_add_ref(_obj: *mut c_void) -> u32 {
    2
}

unsafe extern "system" fn frame_release(_obj: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn frame_resize_view(
    obj: *mut c_void,
    _view: *mut c_void,
    rect: *mut ViewRect,
) -> i32 {
    if obj.is_null() || rect.is_null() {
        return RESULT_NO_INTERFACE;
    }
    // SAFETY: 指针与生命周期由本作用域保证，仅调用 SDK 定义的 COM 槽。
    unsafe {
        let view = (*obj.cast::<PlugFrameObj>()).view;
        if view.is_null() {
            return RESULT_NO_INTERFACE;
        }
        let vtbl = &*(*view.cast::<*const PlugViewVtbl>());
        (vtbl.on_size)(view, rect)
    }
}

/// 已打开的插件编辑器。Drop 时按 SDK 顺序 removed + release，并关窗口。
pub struct PluginEditor {
    view: *mut c_void,
    // 仅为保活持有：插件在 setFrame 后持有这个裸指针。
    #[allow(dead_code)]
    frame: Box<PlugFrameObj>,
    #[allow(dead_code)]
    parent: Retained<NSView>,
    window: Retained<NSWindow>,
}

impl PluginEditor {
    /// 已附着的原生父视图（判据用它读插件是否真的建了 UI 子树）。
    #[must_use]
    pub fn parent_view(&self) -> &NSView {
        &self.parent
    }

    /// 以模态窗口运行编辑器，直到用户关闭它（真实用户入口）。
    ///
    /// # Panics
    /// 只能在 macOS 主线程调用；其它线程直接 panic（⛔ 静默无窗口）。
    #[cfg(target_os = "macos")]
    pub fn run_modal(&self) {
        let mtm = MainThreadMarker::new().expect("插件编辑器模态窗口必须在 macOS 主线程运行");
        let app = NSApplication::sharedApplication(mtm);
        app.activate();
        let _ = app.runModalForWindow(&self.window);
    }

    /// 编辑器视图初始尺寸（`getSize` 的读数）。
    ///
    /// # Errors
    /// 插件拒绝 `getSize`。
    pub fn size(&self) -> Result<ViewRect, HostError> {
        let mut rect = ViewRect::default();
        // SAFETY: COM 对象首字段为虚表指针，对象在本作用域内有效。
        let vtbl = unsafe { &*(*self.view.cast::<*const PlugViewVtbl>()) };
        // SAFETY: self.view 由 EditorHandle 持有且未释放，get_size 槽序按 SDK 原文。
        let code = unsafe { (vtbl.get_size)(self.view, &mut rect) };
        if code != RESULT_OK {
            return Err(HostError::CallFailed {
                method: "IPlugView::getSize",
                code,
            });
        }
        Ok(rect)
    }
}

impl Drop for PluginEditor {
    fn drop(&mut self) {
        // SAFETY: COM 对象首字段为虚表指针，对象在本作用域内有效。
        let vtbl = unsafe { &*(*self.view.cast::<*const PlugViewVtbl>()) };
        // setFrame(null) → removed → release（SDK 的卸载顺序）。
        // SAFETY: 指针与生命周期由本作用域保证，仅调用 SDK 定义的 COM 槽。
        unsafe {
            let _ = (vtbl.set_frame)(self.view, ptr::null_mut());
            let _ = (vtbl.removed)(self.view);
            (vtbl.release)(self.view);
        }
        self.window.orderOut(None);
    }
}

/// 在 macOS 真机打开一个真实 VST3 插件的编辑器窗口。
///
/// # Errors
/// 非 macOS、没有主线程标记、控制器缺席、`createView` 空、插件不支持
/// `NSView` 平台类型、`attached` 拒绝 —— 全部响亮上抛，⛔ 不静默无窗口。
pub fn open_editor(controller: Option<*mut c_void>) -> Result<PluginEditor, HostError> {
    {
        let controller = controller.ok_or(HostError::InterfaceMissing("IEditController"))?;
        let view = controller_create_view(controller, VIEW_TYPE_EDITOR.as_ptr().cast())?;
        // SAFETY: COM 对象首字段为虚表指针，对象在本作用域内有效。
        let vtbl = unsafe { &*(*view.cast::<*const PlugViewVtbl>()) };

        // ① 平台类型必须真的支持 NSView，否则响亮拒绝。
        let supported =
            // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
            unsafe { (vtbl.is_platform_type_supported)(view, PLATFORM_NS_VIEW.as_ptr().cast()) };
        if supported != RESULT_TRUE {
            // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
            let _ = unsafe { (vtbl.release)(view) };
            return Err(HostError::CallFailed {
                method: "IPlugView::isPlatformTypeSupported(NSView)",
                code: supported,
            });
        }

        // ② 真机原生父视图 + 窗口（NSView 必须是有效 Objective-C 对象）。
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| HostError::Other("创建插件编辑器需要 macOS 主线程".to_owned()))?;
        let parent = NSView::new(mtm);
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
        if unsafe { (vtbl.get_size)(view, &mut rect) } == RESULT_OK && rect.right > rect.left {
            let width = f64::from(rect.right - rect.left);
            let height = f64::from(rect.bottom - rect.top);
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
            let style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable;
            // SAFETY: 指针与生命周期由本作用域保证，仅调用 SDK 定义的 COM 槽。
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc::<NSWindow>(),
                    frame,
                    style,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            window.setContentView(Some(&parent));
            window.makeKeyAndOrderFront(None);
            let mut frame_obj = Box::new(PlugFrameObj {
                vtbl: &PlugFrameVtbl {
                    query_interface: frame_query,
                    add_ref: frame_add_ref,
                    release: frame_release,
                    resize_view: frame_resize_view,
                },
                view,
            });
            // ③ attached + setFrame + onSize（插件据此建立 UI 子树）。
            // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
            let attached = unsafe {
                (vtbl.attached)(
                    view,
                    (&*parent as *const NSView).cast_mut().cast(),
                    PLATFORM_NS_VIEW.as_ptr().cast(),
                )
            };
            if attached != RESULT_OK {
                // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
                // SAFETY: view 是本作用域刚创建的 COM 视图，异常路径配对释放一次。
                // SAFETY: view 是本作用域刚创建的 COM 视图，异常路径配对释放一次。
                let _ = unsafe { (vtbl.release)(view) };
                return Err(HostError::CallFailed {
                    method: "IPlugView::attached(NSView)",
                    code: attached,
                });
            }
            let frame_ptr = ((&mut *frame_obj) as *mut PlugFrameObj).cast::<c_void>();
            // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
            let set_code = unsafe { (vtbl.set_frame)(view, frame_ptr) };
            if set_code != RESULT_OK {
                // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
                let _ = unsafe { (vtbl.removed)(view) };
                // SAFETY: view 是本作用域刚创建的 COM 视图，异常路径配对释放一次。
                let _ = unsafe { (vtbl.release)(view) };
                return Err(HostError::CallFailed {
                    method: "IPlugView::setFrame",
                    code: set_code,
                });
            }
            // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
            let _ = unsafe { (vtbl.on_size)(view, &mut rect) };
            return Ok(PluginEditor {
                view,
                frame: frame_obj,
                parent,
                window,
            });
        }
        // SAFETY: `view` 是 createView 返回且由本作用域持有的有效 COM 指针；槽序按 SDK 原文。
        let _ = unsafe { (vtbl.release)(view) };
        Err(HostError::Other(
            "IPlugView::getSize 没给出有效编辑器尺寸（不静默造窗口）".to_owned(),
        ))
    }
}
