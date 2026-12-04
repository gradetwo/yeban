//! 坏 CLAP 夹具：entry major=2，宿主必须拒绝并显示原因。
use std::ffi::{c_char, c_void}; use std::ptr;
#[repr(C)] pub struct ClapVersion { pub major: u32, pub minor: u32, pub revision: u32 }
#[repr(C)] pub struct ClapPluginEntry { pub clap_version: ClapVersion, pub init: Option<unsafe extern "C" fn(*const c_char) -> bool>, pub deinit: Option<unsafe extern "C" fn()>, pub get_factory: Option<unsafe extern "C" fn(*const c_char) -> *const c_void> }
unsafe extern "C" fn init(_: *const c_char) -> bool { true }
unsafe extern "C" fn deinit() {}
unsafe extern "C" fn factory(_: *const c_char) -> *const c_void { ptr::null() }
unsafe impl Sync for ClapPluginEntry {}
#[no_mangle] pub static clap_entry: ClapPluginEntry = ClapPluginEntry { clap_version: ClapVersion { major: 2, minor: 0, revision: 0 }, init: Some(init), deinit: Some(deinit), get_factory: Some(factory) };
