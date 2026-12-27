#![cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]

//! Cross-platform native plugin GUI editor host for VST3 (`IPlugView`) and CLAP (`clap.gui`).
//!
//! Supports macOS (Cocoa `NSWindow`/`NSView`), Windows (Win32 `HWND`), and Linux (X11 via runtime
//! `dlopen("libX11.so.6")` through `x11-dl`).

use std::ffi::{c_char, c_void};
use std::ptr;

use crate::clap::{ClapPluginGui, ClapWindow, ClapWindowHandle};
use crate::error::HostError;
use crate::types::{RESULT_NO_INTERFACE, RESULT_OK, RESULT_TRUE, Tuid, tuid};
use crate::vst3::controller_create_view;

const VIEW_TYPE_EDITOR: &[u8] = b"editor\0";

#[cfg(target_os = "macos")]
const VST3_PLATFORM_TYPE: &[u8] = b"NSView\0";
#[cfg(target_os = "windows")]
const VST3_PLATFORM_TYPE: &[u8] = b"HWND\0";
#[cfg(target_os = "linux")]
const VST3_PLATFORM_TYPE: &[u8] = b"X11EmbedWindowID\0";

#[cfg(target_os = "macos")]
const CLAP_WINDOW_API: &[u8] = b"cocoa\0";
#[cfg(target_os = "windows")]
const CLAP_WINDOW_API: &[u8] = b"win32\0";
#[cfg(target_os = "linux")]
const CLAP_WINDOW_API: &[u8] = b"x11\0";

/// `IPlugFrame::iid` (VST3 `gui/iplugview.h`).
const IPLUG_FRAME_IID: Tuid = tuid(0x367F_AF01, 0xAFA9_4693, 0x8D4D_A2A0, 0xED08_82A3);

/// `ViewRect` (VST3 SDK order: `left`, `top`, `right`, `bottom`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewRect {
    /// Left bound (`ViewRect::left`).
    pub left: i32,
    /// Top bound (`ViewRect::top`).
    pub top: i32,
    /// Right bound (`ViewRect::right`).
    pub right: i32,
    /// Bottom bound (`ViewRect::bottom`).
    pub bottom: i32,
}

type QueryFn = unsafe extern "system" fn(*mut c_void, *const Tuid, *mut *mut c_void) -> i32;
type RefFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// `IPlugView` vtable (`FUnknown` 3 slots + 12 `IPlugView` slots).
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

/// Host-side `IPlugFrame` vtable for plugin resize requests.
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
    // SAFETY: Caller passes valid `iid`/`out` pointers per VST3 COM contract.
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
    // SAFETY: `obj` points to `Box<PlugFrameObj>` kept alive by `PluginEditor`.
    unsafe {
        let view = (*obj.cast::<PlugFrameObj>()).view;
        if view.is_null() {
            return RESULT_NO_INTERFACE;
        }
        let vtbl = &*(*view.cast::<*const PlugViewVtbl>());
        (vtbl.on_size)(view, rect)
    }
}

static PLUG_FRAME_VTBL: PlugFrameVtbl = PlugFrameVtbl {
    query_interface: frame_query,
    add_ref: frame_add_ref,
    release: frame_release,
    resize_view: frame_resize_view,
};

enum EditorBackend {
    Vst3 {
        view: *mut c_void,
        #[allow(dead_code)]
        frame: Box<PlugFrameObj>,
    },
    Clap {
        plugin: *const c_void,
        gui: *const c_void,
        floating: bool,
    },
}

// ---------------------------------------------------------------------------
// Platform-specific native host window
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    pub(super) struct NativeHostWindow {
        pub(super) parent: Retained<NSView>,
        pub(super) window: Retained<NSWindow>,
    }

    impl NativeHostWindow {
        pub(super) fn create(width: i32, height: i32) -> Result<Self, HostError> {
            let mtm = MainThreadMarker::new().ok_or_else(|| {
                HostError::Other("creating a plugin editor requires the macOS main thread".into())
            })?;
            let parent = NSView::new(mtm);
            let frame = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(width.max(1)), f64::from(height.max(1))),
            );
            let style = NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable;
            // SAFETY: Called on macOS main thread with valid frame/style arguments.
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
            Ok(Self { parent, window })
        }

        pub(super) fn vst3_parent_ptr(&self) -> *mut c_void {
            (&*self.parent as *const NSView).cast_mut().cast()
        }

        pub(super) fn clap_window(&self) -> ClapWindow {
            ClapWindow {
                api: CLAP_WINDOW_API.as_ptr().cast(),
                specific: ClapWindowHandle {
                    cocoa: self.vst3_parent_ptr(),
                },
            }
        }

        pub(super) fn show(&self) {
            if let Some(mtm) = MainThreadMarker::new() {
                let app = NSApplication::sharedApplication(mtm);
                app.activate();
            }
            self.window.makeKeyAndOrderFront(None);
        }

        pub(super) fn run_modal(&self) {
            let mtm =
                MainThreadMarker::new().expect("plugin editor modal requires macOS main thread");
            let app = NSApplication::sharedApplication(mtm);
            app.activate();
            let _ = app.runModalForWindow(&self.window);
        }

        pub(super) fn hide(&self) {
            self.window.orderOut(None);
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::sync::Once;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::COLOR_WINDOW;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
        RegisterClassExW, SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindow, WM_CLOSE, WNDCLASSEXW,
        WS_EX_OVERLAPPEDWINDOW, WS_OVERLAPPEDWINDOW,
    };

    const CLASS_NAME_UTF16: &[u16] = &[
        b'Y' as u16,
        b'e' as u16,
        b'b' as u16,
        b'a' as u16,
        b'n' as u16,
        b'P' as u16,
        b'l' as u16,
        b'u' as u16,
        b'g' as u16,
        b'i' as u16,
        b'n' as u16,
        b'E' as u16,
        b'd' as u16,
        b'i' as u16,
        b't' as u16,
        b'o' as u16,
        b'r' as u16,
        0,
    ];
    const TITLE_UTF16: &[u16] = &[
        b'P' as u16,
        b'l' as u16,
        b'u' as u16,
        b'g' as u16,
        b'i' as u16,
        b'n' as u16,
        b' ' as u16,
        b'E' as u16,
        b'd' as u16,
        b'i' as u16,
        b't' as u16,
        b'o' as u16,
        b'r' as u16,
        0,
    ];

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CLOSE {
            // Hide instead of destroying while PluginEditor still owns the attached plugin view.
            // SAFETY: Valid HWND dispatched by Windows message loop.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            return 0;
        }
        // SAFETY: Forward all other messages to default Win32 window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub(super) struct NativeHostWindow {
        hwnd: HWND,
    }

    impl NativeHostWindow {
        pub(super) fn create(width: i32, height: i32) -> Result<Self, HostError> {
            static REGISTER: Once = Once::new();
            // SAFETY: Process module handle is always valid for the lifetime of the executable.
            let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
            REGISTER.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinstance,
                    hIcon: ptr::null_mut(),
                    hCursor: ptr::null_mut(),
                    hbrBackground: (COLOR_WINDOW as usize + 1) as *mut c_void,
                    lpszMenuName: ptr::null(),
                    lpszClassName: CLASS_NAME_UTF16.as_ptr(),
                    hIconSm: ptr::null_mut(),
                };
                // SAFETY: `wc` is fully initialized with static UTF-16 class name and valid wnd_proc.
                let _ = unsafe { RegisterClassExW(&wc) };
            });
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: width.max(1),
                bottom: height.max(1),
            };
            // SAFETY: Standard Win32 client-to-window rect adjustment.
            unsafe {
                let _ =
                    AdjustWindowRectEx(&mut rect, WS_OVERLAPPEDWINDOW, 0, WS_EX_OVERLAPPEDWINDOW);
            }
            let win_w = (rect.right - rect.left).max(100);
            let win_h = (rect.bottom - rect.top).max(100);
            // SAFETY: Class was registered above; UTF-16 strings are NUL-terminated.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_OVERLAPPEDWINDOW,
                    CLASS_NAME_UTF16.as_ptr(),
                    TITLE_UTF16.as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    win_w,
                    win_h,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinstance,
                    ptr::null(),
                )
            };
            if hwnd.is_null() {
                return Err(HostError::Other(
                    "CreateWindowExW returned null for plugin editor host window".to_owned(),
                ));
            }
            Ok(Self { hwnd })
        }

        pub(super) fn vst3_parent_ptr(&self) -> *mut c_void {
            self.hwnd.cast()
        }

        pub(super) fn clap_window(&self) -> ClapWindow {
            ClapWindow {
                api: CLAP_WINDOW_API.as_ptr().cast(),
                specific: ClapWindowHandle {
                    win32: self.hwnd.cast(),
                },
            }
        }

        pub(super) fn show(&self) {
            // SAFETY: `self.hwnd` is owned by `Self` until Drop.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }

        pub(super) fn hide(&self) {
            // SAFETY: `self.hwnd` is owned by `Self` until Drop.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    impl Drop for NativeHostWindow {
        fn drop(&mut self) {
            if !self.hwnd.is_null() {
                // SAFETY: Plugin view has already been detached/destroyed before `NativeHostWindow::drop`.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use x11_dl::xlib;

    pub(super) struct NativeHostWindow {
        xlib: xlib::Xlib,
        display: *mut xlib::Display,
        window: xlib::Window,
    }

    impl NativeHostWindow {
        pub(super) fn create(width: i32, height: i32) -> Result<Self, HostError> {
            let xlib = xlib::Xlib::open().map_err(|err| {
                HostError::Other(format!("failed to load libX11 for plugin editor: {err}"))
            })?;
            // SAFETY: Opening default X11 display from DISPLAY env var.
            let display = unsafe { (xlib.XOpenDisplay)(ptr::null()) };
            if display.is_null() {
                return Err(HostError::Other(
                    "XOpenDisplay returned null; no X11 DISPLAY available for plugin editor"
                        .to_owned(),
                ));
            }
            // SAFETY: `display` is valid and non-null.
            let screen = unsafe { (xlib.XDefaultScreen)(display) };
            // SAFETY: `display` and `screen` are valid.
            let root = unsafe { (xlib.XRootWindow)(display, screen) };
            // SAFETY: Creates a child top-level window on the open display.
            let window = unsafe {
                (xlib.XCreateSimpleWindow)(
                    display,
                    root,
                    0,
                    0,
                    width.max(1) as u32,
                    height.max(1) as u32,
                    0,
                    0,
                    0,
                )
            };
            if window == 0 {
                // SAFETY: Close display before returning error.
                unsafe { (xlib.XCloseDisplay)(display) };
                return Err(HostError::Other(
                    "XCreateSimpleWindow failed for plugin editor host window".to_owned(),
                ));
            }
            // SAFETY: Map window and flush X11 command queue.
            unsafe {
                (xlib.XMapRaised)(display, window);
                (xlib.XFlush)(display);
            }
            Ok(Self {
                xlib,
                display,
                window,
            })
        }

        pub(super) fn vst3_parent_ptr(&self) -> *mut c_void {
            (self.window as usize) as *mut c_void
        }

        pub(super) fn clap_window(&self) -> ClapWindow {
            ClapWindow {
                api: CLAP_WINDOW_API.as_ptr().cast(),
                specific: ClapWindowHandle { x11: self.window },
            }
        }

        pub(super) fn show(&self) {
            // SAFETY: `display` and `window` remain valid until Drop.
            unsafe {
                (self.xlib.XMapRaised)(self.display, self.window);
                (self.xlib.XFlush)(self.display);
            }
        }

        pub(super) fn hide(&self) {
            // SAFETY: `display` and `window` remain valid until Drop.
            unsafe {
                (self.xlib.XUnmapWindow)(self.display, self.window);
                (self.xlib.XFlush)(self.display);
            }
        }
    }

    impl Drop for NativeHostWindow {
        fn drop(&mut self) {
            if !self.display.is_null() {
                // SAFETY: Plugin view has already been detached/destroyed before `NativeHostWindow::drop`.
                unsafe {
                    if self.window != 0 {
                        (self.xlib.XDestroyWindow)(self.display, self.window);
                    }
                    (self.xlib.XCloseDisplay)(self.display);
                }
            }
        }
    }
}

/// An opened native VST3 or CLAP plugin GUI editor window.
///
/// `Drop` always detaches/hides/destroys the plugin view before tearing down the host window.
pub struct PluginEditor {
    backend: EditorBackend,
    window: Option<platform::NativeHostWindow>,
}

impl PluginEditor {
    /// Attached native parent `NSView` on macOS (used by smoke tests).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn parent_view(&self) -> &objc2_app_kit::NSView {
        &self
            .window
            .as_ref()
            .expect("embedded macOS plugin editor owns an NSView")
            .parent
    }

    /// Whether this editor was opened as a floating plugin-owned window (CLAP floating mode).
    #[must_use]
    pub fn is_floating(&self) -> bool {
        matches!(self.backend, EditorBackend::Clap { floating: true, .. })
    }

    /// Show the native plugin editor window non-modally.
    pub fn show(&self) {
        if let Some(window) = &self.window {
            window.show();
        }
        if let EditorBackend::Clap { plugin, gui, .. } = &self.backend {
            // SAFETY: `plugin` and `gui` stay alive while `PluginEditor` is held with its plugin instance.
            let vtbl = unsafe { &*((*gui).cast::<ClapPluginGui>()) };
            if let Some(show_fn) = vtbl.show {
                // SAFETY: CLAP `gui->show(plugin)` called on the main thread after create/set_parent.
                let _ = unsafe { show_fn((*plugin).cast()) };
            }
        }
    }

    /// Run the macOS editor window modally until closed by the user.
    #[cfg(target_os = "macos")]
    pub fn run_modal(&self) {
        if let Some(window) = &self.window {
            window.run_modal();
        }
    }

    /// Query the current editor view dimensions.
    pub fn size(&self) -> Result<ViewRect, HostError> {
        match &self.backend {
            EditorBackend::Vst3 { view, .. } => {
                let mut rect = ViewRect::default();
                // SAFETY: COM object's first field is its vtable pointer.
                let vtbl = unsafe { &*(*(*view).cast::<*const PlugViewVtbl>()) };
                // SAFETY: `view` is owned by `self` and not yet released.
                let code = unsafe { (vtbl.get_size)(*view, &mut rect) };
                if code != RESULT_OK {
                    return Err(HostError::CallFailed {
                        method: "IPlugView::getSize",
                        code,
                    });
                }
                Ok(rect)
            }
            EditorBackend::Clap { plugin, gui, .. } => {
                let mut width = 0u32;
                let mut height = 0u32;
                // SAFETY: `gui` is a valid `clap_plugin_gui` pointer returned by the live plugin.
                let vtbl = unsafe { &*((*gui).cast::<ClapPluginGui>()) };
                let get_size = vtbl
                    .get_size
                    .ok_or(HostError::InterfaceMissing("clap.gui::get_size"))?;
                // SAFETY: CLAP `gui->get_size(plugin, &w, &h)` after `gui->create`.
                if !unsafe { get_size((*plugin).cast(), &mut width, &mut height) } {
                    return Err(HostError::Other(
                        "CLAP gui->get_size returned false".to_owned(),
                    ));
                }
                Ok(ViewRect {
                    left: 0,
                    top: 0,
                    right: i32::try_from(width).unwrap_or(i32::MAX),
                    bottom: i32::try_from(height).unwrap_or(i32::MAX),
                })
            }
        }
    }
}

impl Drop for PluginEditor {
    fn drop(&mut self) {
        match &self.backend {
            EditorBackend::Vst3 { view, .. } => {
                // SAFETY: COM object's first field is its vtable pointer.
                let vtbl = unsafe { &*(*(*view).cast::<*const PlugViewVtbl>()) };
                // VST3 teardown order: setFrame(null) -> removed -> release, BEFORE destroying host window.
                // SAFETY: `view` is owned by `self` and released exactly once here.
                unsafe {
                    let _ = (vtbl.set_frame)(*view, ptr::null_mut());
                    let _ = (vtbl.removed)(*view);
                    (vtbl.release)(*view);
                }
            }
            EditorBackend::Clap { plugin, gui, .. } => {
                // SAFETY: `gui` is a valid `clap_plugin_gui` pointer returned by the live plugin.
                let vtbl = unsafe { &*((*gui).cast::<ClapPluginGui>()) };
                if let Some(hide_fn) = vtbl.hide {
                    // SAFETY: CLAP teardown order: hide -> destroy, BEFORE destroying host window.
                    let _ = unsafe { hide_fn((*plugin).cast()) };
                }
                if let Some(destroy_fn) = vtbl.destroy {
                    // SAFETY: CLAP `gui->destroy(plugin)` called once for matching `create`.
                    unsafe { destroy_fn((*plugin).cast()) };
                }
            }
        }
        if let Some(window) = self.window.take() {
            window.hide();
            drop(window);
        }
    }
}

/// Open a native VST3 `IPlugView` editor window on macOS, Windows, or Linux.
pub fn open_editor(controller: Option<*mut c_void>) -> Result<PluginEditor, HostError> {
    let controller = controller.ok_or(HostError::InterfaceMissing("IEditController"))?;
    let view = controller_create_view(controller, VIEW_TYPE_EDITOR.as_ptr().cast())?;
    // SAFETY: COM object's first field is its vtable pointer.
    let vtbl = unsafe { &*(*view.cast::<*const PlugViewVtbl>()) };

    let supported =
        // SAFETY: `view` is owned by this scope; slot order matches VST3 SDK.
        unsafe { (vtbl.is_platform_type_supported)(view, VST3_PLATFORM_TYPE.as_ptr().cast()) };
    if supported != RESULT_TRUE {
        // SAFETY: Release owned COM view on error path.
        let _ = unsafe { (vtbl.release)(view) };
        return Err(HostError::CallFailed {
            method: "IPlugView::isPlatformTypeSupported",
            code: supported,
        });
    }

    let mut rect = ViewRect {
        left: 0,
        top: 0,
        right: 800,
        bottom: 600,
    };
    // SAFETY: `view` is valid and owned by this scope.
    let got_size = unsafe { (vtbl.get_size)(view, &mut rect) };
    if got_size != RESULT_OK || rect.right <= rect.left || rect.bottom <= rect.top {
        // SAFETY: Release owned COM view on error path.
        let _ = unsafe { (vtbl.release)(view) };
        return Err(HostError::Other(
            "IPlugView::getSize did not return valid editor dimensions".to_owned(),
        ));
    }

    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let window = match platform::NativeHostWindow::create(width, height) {
        Ok(window) => window,
        Err(err) => {
            // SAFETY: Release owned COM view on error path.
            let _ = unsafe { (vtbl.release)(view) };
            return Err(err);
        }
    };

    let mut frame_obj = Box::new(PlugFrameObj {
        vtbl: &PLUG_FRAME_VTBL,
        view,
    });
    // SAFETY: `window` is alive and `parent_ptr` matches `VST3_PLATFORM_TYPE`.
    let attached = unsafe {
        (vtbl.attached)(
            view,
            window.vst3_parent_ptr(),
            VST3_PLATFORM_TYPE.as_ptr().cast(),
        )
    };
    if attached != RESULT_OK {
        // SAFETY: Release owned COM view on error path.
        let _ = unsafe { (vtbl.release)(view) };
        return Err(HostError::CallFailed {
            method: "IPlugView::attached",
            code: attached,
        });
    }

    let frame_ptr = ((&mut *frame_obj) as *mut PlugFrameObj).cast::<c_void>();
    // SAFETY: `frame_obj` stays pinned on heap inside `PluginEditor`.
    let set_code = unsafe { (vtbl.set_frame)(view, frame_ptr) };
    if set_code != RESULT_OK {
        // SAFETY: Pair `removed` + `release` on error path.
        unsafe {
            let _ = (vtbl.removed)(view);
            let _ = (vtbl.release)(view);
        }
        return Err(HostError::CallFailed {
            method: "IPlugView::setFrame",
            code: set_code,
        });
    }
    // SAFETY: Notify plugin of initial editor bounds.
    let _ = unsafe { (vtbl.on_size)(view, &mut rect) };
    Ok(PluginEditor {
        backend: EditorBackend::Vst3 {
            view,
            frame: frame_obj,
        },
        window: Some(window),
    })
}

/// Open a native CLAP `clap.gui` editor window on macOS, Windows, or Linux.
///
/// Prefers embedded mode inside a host-owned native window (`cocoa` / `win32` / `x11`)
/// and falls back cleanly to floating mode if the plugin only supports floating windows.
pub fn open_clap_editor(
    plugin: *const c_void,
    gui: *const c_void,
) -> Result<PluginEditor, HostError> {
    if plugin.is_null() || gui.is_null() {
        return Err(HostError::InterfaceMissing("clap.gui"));
    }
    // SAFETY: `gui` is a non-null `clap_plugin_gui` pointer returned by the live plugin instance.
    let vtbl = unsafe { &*(gui.cast::<ClapPluginGui>()) };
    let is_supported = vtbl
        .is_api_supported
        .ok_or(HostError::InterfaceMissing("clap.gui::is_api_supported"))?;
    let create = vtbl
        .create
        .ok_or(HostError::InterfaceMissing("clap.gui::create"))?;
    let api_ptr = CLAP_WINDOW_API.as_ptr().cast::<c_char>();

    // SAFETY: Query embedded first, then floating support for this platform API.
    let embedded = unsafe { is_supported(plugin.cast(), api_ptr, false) };
    // SAFETY: Query floating fallback only when embedded is unsupported.
    let floating = !embedded && unsafe { is_supported(plugin.cast(), api_ptr, true) };
    if !embedded && !floating {
        return Err(HostError::Other(
            "CLAP plugin does not support the host platform GUI API".to_owned(),
        ));
    }

    // SAFETY: Create the plugin GUI for the negotiated API and floating flag.
    if !unsafe { create(plugin.cast(), api_ptr, floating) } {
        return Err(HostError::Other(
            "CLAP gui->create returned false".to_owned(),
        ));
    }

    let destroy_on_err = || {
        if let Some(destroy_fn) = vtbl.destroy {
            // SAFETY: Paired cleanup for a successful `gui->create` call.
            unsafe { destroy_fn(plugin.cast()) };
        }
    };

    let host_window = if embedded {
        let mut width = 800u32;
        let mut height = 600u32;
        if let Some(get_size) = vtbl.get_size {
            // SAFETY: `gui->get_size` called after `gui->create`.
            let _ = unsafe { get_size(plugin.cast(), &mut width, &mut height) };
        }
        let w = i32::try_from(width.max(1)).unwrap_or(800);
        let h = i32::try_from(height.max(1)).unwrap_or(600);
        let win = match platform::NativeHostWindow::create(w, h) {
            Ok(win) => win,
            Err(err) => {
                destroy_on_err();
                return Err(err);
            }
        };
        let set_parent = match vtbl.set_parent {
            Some(f) => f,
            None => {
                destroy_on_err();
                return Err(HostError::InterfaceMissing("clap.gui::set_parent"));
            }
        };
        let clap_win = win.clap_window();
        // SAFETY: `win` stays alive inside `PluginEditor` and matches `CLAP_WINDOW_API`.
        if !unsafe { set_parent(plugin.cast(), &clap_win) } {
            destroy_on_err();
            return Err(HostError::Other(
                "CLAP gui->set_parent returned false".to_owned(),
            ));
        }
        Some(win)
    } else {
        None
    };

    if let Some(show_fn) = vtbl.show {
        // SAFETY: `gui->show` called after `set_parent` (or directly in floating mode).
        if !unsafe { show_fn(plugin.cast()) } {
            destroy_on_err();
            return Err(HostError::Other("CLAP gui->show returned false".to_owned()));
        }
    }

    Ok(PluginEditor {
        backend: EditorBackend::Clap {
            plugin,
            gui,
            floating,
        },
        window: host_window,
    })
}
