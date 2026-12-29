//! CLAP 宿主：扫描、实例化、状态/延迟扩展与 process 调用。

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::sync::Arc;

use crate::dylib::Library;
use crate::error::HostError;
use crate::types::{
    MidiEvent, MidiEventKind, ParamInfo, PluginClass, PluginInstance, PluginKind, PluginState, Tuid,
};

const FACTORY_ID: &[u8] = b"clap.plugin-factory\0";
const AUDIO_PORTS_ID: &[u8] = b"clap.audio-ports\0";
const STATE_ID: &[u8] = b"clap.state\0";
const LATENCY_ID: &[u8] = b"clap.latency\0";
const PARAMS_ID: &[u8] = b"clap.params\0";
const GUI_ID: &[u8] = b"clap.gui\0";
const NAME_SIZE: usize = 256;
const PATH_SIZE: usize = 1024;
const EVENT_PARAM_VALUE: u16 = 5;
const INVALID_ID: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
struct Version {
    major: u32,
    minor: u32,
    revision: u32,
}

#[repr(C)]
struct Entry {
    version: Version,
    init: Option<unsafe extern "C" fn(*const c_char) -> bool>,
    deinit: Option<unsafe extern "C" fn()>,
    get_factory: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
}

#[repr(C)]
struct Descriptor {
    version: Version,
    id: *const c_char,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    manual_url: *const c_char,
    support_url: *const c_char,
    version_str: *const c_char,
    description: *const c_char,
    features: *const *const c_char,
}

#[repr(C)]
struct Factory {
    get_plugin_count: Option<unsafe extern "C" fn(*const Factory) -> u32>,
    get_plugin_descriptor: Option<unsafe extern "C" fn(*const Factory, u32) -> *const Descriptor>,
    create_plugin:
        Option<unsafe extern "C" fn(*const Factory, *const Host, *const c_char) -> *const Plugin>,
}

#[repr(C)]
struct Host {
    version: Version,
    host_data: *mut c_void,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    version_str: *const c_char,
    get_extension: Option<unsafe extern "C" fn(*const Host, *const c_char) -> *const c_void>,
    request_restart: Option<unsafe extern "C" fn(*const Host)>,
    request_process: Option<unsafe extern "C" fn(*const Host)>,
    request_callback: Option<unsafe extern "C" fn(*const Host)>,
}

#[repr(C)]
pub(crate) struct Plugin {
    desc: *const Descriptor,
    plugin_data: *mut c_void,
    init: Option<unsafe extern "C" fn(*const Plugin) -> bool>,
    destroy: Option<unsafe extern "C" fn(*const Plugin)>,
    activate: Option<unsafe extern "C" fn(*const Plugin, f64, u32, u32) -> bool>,
    deactivate: Option<unsafe extern "C" fn(*const Plugin)>,
    start_processing: Option<unsafe extern "C" fn(*const Plugin) -> bool>,
    stop_processing: Option<unsafe extern "C" fn(*const Plugin)>,
    reset: Option<unsafe extern "C" fn(*const Plugin)>,
    process: Option<unsafe extern "C" fn(*const Plugin, *const Process) -> i32>,
    get_extension: Option<unsafe extern "C" fn(*const Plugin, *const c_char) -> *const c_void>,
    on_main_thread: Option<unsafe extern "C" fn(*const Plugin)>,
}

#[repr(C)]
struct AudioBuffer {
    data32: *const *mut f32,
    data64: *const *mut f64,
    channel_count: u32,
    latency: u32,
    constant_mask: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHeader {
    size: u32,
    time: u32,
    space_id: u16,
    event_type: u16,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventNote {
    header: EventHeader,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    velocity: f64,
}

#[repr(C)]
struct InputEvents {
    ctx: *mut c_void,
    size: Option<unsafe extern "C" fn(*const InputEvents) -> u32>,
    get: Option<unsafe extern "C" fn(*const InputEvents, u32) -> *const EventHeader>,
}

#[repr(C)]
struct OutputEvents {
    ctx: *mut c_void,
    try_push: Option<unsafe extern "C" fn(*const OutputEvents, *const EventHeader) -> bool>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventMidi {
    header: EventHeader,
    port_index: u16,
    data: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
union ClapEvent {
    header: EventHeader,
    note: EventNote,
    midi: EventMidi,
}

const CLAP_EVENT_MIDI: u16 = 10;

struct EventList {
    events: Vec<ClapEvent>,
}

#[repr(C)]
struct Process {
    steady_time: i64,
    frames_count: u32,
    transport: *const c_void,
    audio_inputs: *const AudioBuffer,
    audio_outputs: *mut AudioBuffer,
    audio_inputs_count: u32,
    audio_outputs_count: u32,
    in_events: *const InputEvents,
    out_events: *const c_void,
}

#[repr(C)]
struct AudioPortInfo {
    id: u32,
    name: [c_char; NAME_SIZE],
    flags: u32,
    channel_count: u32,
    port_type: *const c_char,
    in_place_pair: u32,
}

#[repr(C)]
struct AudioPorts {
    count: Option<unsafe extern "C" fn(*const Plugin, bool) -> u32>,
    get: Option<unsafe extern "C" fn(*const Plugin, u32, bool, *mut AudioPortInfo) -> bool>,
}

#[repr(C)]
struct Latency {
    get: Option<unsafe extern "C" fn(*const Plugin) -> u32>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapParamInfo {
    id: u32,
    flags: u32,
    cookie: *mut c_void,
    name: [c_char; NAME_SIZE],
    module: [c_char; PATH_SIZE],
    min_value: f64,
    max_value: f64,
    default_value: f64,
}

#[repr(C)]
struct ClapParams {
    count: Option<unsafe extern "C" fn(*const Plugin) -> u32>,
    get_info: Option<unsafe extern "C" fn(*const Plugin, u32, *mut ClapParamInfo) -> bool>,
    get_value: Option<unsafe extern "C" fn(*const Plugin, u32, *mut f64) -> bool>,
    value_to_text: Option<unsafe extern "C" fn(*const Plugin, u32, f64, *mut c_char, u32) -> bool>,
    text_to_value:
        Option<unsafe extern "C" fn(*const Plugin, u32, *const c_char, *mut f64) -> bool>,
    flush: Option<unsafe extern "C" fn(*const Plugin, *const InputEvents, *const OutputEvents)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventParamValue {
    header: EventHeader,
    param_id: u32,
    cookie: *mut c_void,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    value: f64,
}

#[repr(C)]
struct Ostream {
    ctx: *mut c_void,
    write: Option<unsafe extern "C" fn(*const Ostream, *const c_void, u64) -> i64>,
}
#[repr(C)]
struct Istream {
    ctx: *mut c_void,
    read: Option<unsafe extern "C" fn(*const Istream, *mut c_void, u64) -> i64>,
}
#[repr(C)]
struct StateExt {
    save: Option<unsafe extern "C" fn(*const Plugin, *const Ostream) -> bool>,
    load: Option<unsafe extern "C" fn(*const Plugin, *const Istream) -> bool>,
}

struct Writer {
    bytes: Vec<u8>,
}
struct Reader {
    bytes: Vec<u8>,
    offset: usize,
}

unsafe extern "C" fn write_stream(stream: *const Ostream, data: *const c_void, size: u64) -> i64 {
    if stream.is_null() || data.is_null() {
        return -1;
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let writer = unsafe { &mut *((*stream).ctx as *mut Writer) };
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
    writer.bytes.extend_from_slice(slice);
    size as i64
}
unsafe extern "C" fn read_stream(stream: *const Istream, data: *mut c_void, size: u64) -> i64 {
    if stream.is_null() || data.is_null() {
        return -1;
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let reader = unsafe { &mut *((*stream).ctx as *mut Reader) };
    let left = reader.bytes.len().saturating_sub(reader.offset);
    let take = (size as usize).min(left);
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let dst = unsafe { std::slice::from_raw_parts_mut(data as *mut u8, take) };
    dst.copy_from_slice(&reader.bytes[reader.offset..reader.offset + take]);
    reader.offset += take;
    take as i64
}
unsafe extern "C" fn events_size(list: *const InputEvents) -> u32 {
    if list.is_null() {
        return 0;
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let events = unsafe { &*((*list).ctx as *const EventList) };
    events.events.len() as u32
}
unsafe extern "C" fn events_get(list: *const InputEvents, index: u32) -> *const EventHeader {
    if list.is_null() {
        return ptr::null();
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let events = unsafe { &*((*list).ctx as *const EventList) };
    events
        .events
        .get(index as usize)
        .map_or(ptr::null(), |event| {
            // SAFETY: 本实例构造的每个 Event 联合体都初始化了 header 字段（见事件构造处），
            // 且 index 已由 get 做边界检查，返回的指针在 EventList 存活期内有效。
            unsafe { &event.header }
        })
}
/// Clean-room CLAP 1.2 `clap_gui_resize_hints`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
#[allow(dead_code)]
pub(crate) struct ClapGuiResizeHints {
    pub can_resize_horizontally: bool,
    pub can_resize_vertically: bool,
    pub preserve_aspect_ratio: bool,
    pub aspect_ratio_width: u32,
    pub aspect_ratio_height: u32,
}

/// Clean-room CLAP 1.2 `clap_window` specific handle union.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) union ClapWindowHandle {
    pub cocoa: *mut c_void,
    pub x11: std::ffi::c_ulong,
    pub win32: *mut c_void,
    pub ptr: *mut c_void,
}

/// Clean-room CLAP 1.2 `clap_window`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ClapWindow {
    pub api: *const c_char,
    pub specific: ClapWindowHandle,
}

/// Clean-room CLAP 1.2 `clap_plugin_gui` extension vtable (15 slots in spec order).
#[repr(C)]
pub(crate) struct ClapPluginGui {
    pub is_api_supported: Option<unsafe extern "C" fn(*const Plugin, *const c_char, bool) -> bool>,
    pub get_preferred_api:
        Option<unsafe extern "C" fn(*const Plugin, *mut *const c_char, *mut bool) -> bool>,
    pub create: Option<unsafe extern "C" fn(*const Plugin, *const c_char, bool) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const Plugin)>,
    pub set_scale: Option<unsafe extern "C" fn(*const Plugin, f64) -> bool>,
    pub get_size: Option<unsafe extern "C" fn(*const Plugin, *mut u32, *mut u32) -> bool>,
    pub can_resize: Option<unsafe extern "C" fn(*const Plugin) -> bool>,
    pub get_resize_hints:
        Option<unsafe extern "C" fn(*const Plugin, *mut ClapGuiResizeHints) -> bool>,
    pub adjust_size: Option<unsafe extern "C" fn(*const Plugin, *mut u32, *mut u32) -> bool>,
    pub set_size: Option<unsafe extern "C" fn(*const Plugin, u32, u32) -> bool>,
    pub set_parent: Option<unsafe extern "C" fn(*const Plugin, *const ClapWindow) -> bool>,
    pub set_transient: Option<unsafe extern "C" fn(*const Plugin, *const ClapWindow) -> bool>,
    pub suggest_title: Option<unsafe extern "C" fn(*const Plugin, *const c_char)>,
    pub show: Option<unsafe extern "C" fn(*const Plugin) -> bool>,
    pub hide: Option<unsafe extern "C" fn(*const Plugin) -> bool>,
}

/// Clean-room CLAP 1.2 `clap_host_gui` extension vtable.
#[repr(C)]
struct ClapHostGui {
    resize_hints_changed: Option<unsafe extern "C" fn(*const Host)>,
    request_resize: Option<unsafe extern "C" fn(*const Host, u32, u32) -> bool>,
    request_show: Option<unsafe extern "C" fn(*const Host) -> bool>,
    request_hide: Option<unsafe extern "C" fn(*const Host) -> bool>,
    closed: Option<unsafe extern "C" fn(*const Host, bool)>,
}

unsafe extern "C" fn host_gui_noop(_h: *const Host) {}
unsafe extern "C" fn host_gui_request_resize(_h: *const Host, _w: u32, _ht: u32) -> bool {
    false
}
unsafe extern "C" fn host_gui_request_bool(_h: *const Host) -> bool {
    true
}
unsafe extern "C" fn host_gui_closed(_h: *const Host, _was_destroyed: bool) {}

static HOST_GUI_EXT: ClapHostGui = ClapHostGui {
    resize_hints_changed: Some(host_gui_noop),
    request_resize: Some(host_gui_request_resize),
    request_show: Some(host_gui_request_bool),
    request_hide: Some(host_gui_request_bool),
    closed: Some(host_gui_closed),
};

unsafe extern "C" fn host_extension(_h: *const Host, id: *const c_char) -> *const c_void {
    if !id.is_null() {
        // SAFETY: CLAP passes a valid NUL-terminated extension ID string.
        let bytes = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
        if bytes == GUI_ID {
            return (&HOST_GUI_EXT as *const ClapHostGui).cast();
        }
    }
    ptr::null()
}
unsafe extern "C" fn host_noop(_h: *const Host) {}

fn host() -> Host {
    Host {
        version: Version {
            major: 1,
            minor: 2,
            revision: 10,
        },
        host_data: ptr::null_mut(),
        name: c"Yeban".as_ptr(),
        vendor: c"Yeban contributors".as_ptr(),
        url: c"https://github.com/gradetwo/yeban".as_ptr(),
        version_str: env!("CARGO_PKG_VERSION").as_ptr() as *const c_char,
        get_extension: Some(host_extension),
        request_restart: Some(host_noop),
        request_process: Some(host_noop),
        request_callback: Some(host_noop),
    }
}
fn cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
fn id_tuid(id: &str) -> Tuid {
    let mut out = [0_u8; 16];
    for (lane, seed) in [0x6c62_272e_07bb_0142_u64, 0x9e37_79b9_7f4a_7c15_u64]
        .into_iter()
        .enumerate()
    {
        let mut hash = seed;
        for byte in id.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        out[lane * 8..lane * 8 + 8].copy_from_slice(&hash.to_le_bytes());
    }
    out
}
fn has_feature(features: *const *const c_char, needle: &str) -> bool {
    if features.is_null() {
        return false;
    }
    let mut index = 0;
    loop {
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let ptr = unsafe { *features.add(index) };
        if ptr.is_null() {
            return false;
        }
        if cstr(ptr).eq_ignore_ascii_case(needle) {
            return true;
        }
        index += 1;
    }
}
fn kind_from_features(features: *const *const c_char) -> PluginKind {
    for feature in [
        "instrument",
        "synthesizer",
        "sampler",
        "drum-machine",
        "drum",
    ] {
        if has_feature(features, feature) {
            return PluginKind::Instrument;
        }
    }
    for feature in [
        "audio-effect",
        "note-effect",
        "analyzer",
        "utility",
        "filter",
        "equalizer",
        "compressor",
        "limiter",
        "reverb",
        "delay",
        "chorus",
        "distortion",
        "mastering",
    ] {
        if has_feature(features, feature) {
            return PluginKind::Effect;
        }
    }
    PluginKind::Unknown
}

struct Inner {
    lib: Library,
    entry: *const Entry,
    factory: *const Factory,
    initialized: bool,
}
// SAFETY: CLAP 句柄只在本模块的 FFI 边界内传递；Inner 由 Arc 独占持有，drop 时配对 deinit。
unsafe impl Send for Inner {}
// SAFETY: CLAP 句柄只在本模块的 FFI 边界内传递；Inner 由 Arc 独占持有，drop 时配对 deinit。
unsafe impl Sync for Inner {}
impl Drop for Inner {
    fn drop(&mut self) {
        if self.initialized
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            && let Some(entry) = unsafe { self.entry.as_ref() }
            && let Some(deinit) = entry.deinit
        {
            // SAFETY: init 成功且库仍持有；deinit 与 init 配对。
            unsafe { deinit() };
        }
        let _ = &self.lib;
    }
}

/// 已打开的 CLAP 模块（库＋entry＋factory；实例共享）。
#[derive(Clone)]
pub struct ClapModule {
    inner: Arc<Inner>,
}

impl ClapModule {
    /// 打开 `.clap` 动态库并调用 `clap_entry.init`。
    pub fn load(path: &str) -> Result<Self, HostError> {
        let lib = Library::open(path).map_err(|error| {
            HostError::LibraryLoad(format!("CLAP 动态库打开失败 `{path}`: {error}"))
        })?;
        let symbol = lib
            .symbol("clap_entry")
            .map_err(|_| HostError::Other(format!("CLAP 模块 `{path}` 缺 clap_entry 导出")))?;
        let entry = symbol as *const Entry;
        if entry.is_null() {
            return Err(HostError::Other("clap_entry 为空".to_owned()));
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let version = unsafe { (*entry).version };
        if version.major != 1 {
            return Err(HostError::Other(format!(
                "CLAP 版本不兼容：entry 报 {}.{}.{}，宿主只接 major 1",
                version.major, version.minor, version.revision
            )));
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let init = unsafe { (*entry).init }
            .ok_or_else(|| HostError::Other("CLAP entry 缺 init".to_owned()))?;
        let path_c = CString::new(path)
            .map_err(|_| HostError::InvalidPluginPath(format!("CLAP 路径含 NUL: {path}")))?;
        // SAFETY: 符号已证实为 clap_entry；init 只在加载期调用一次。
        if !unsafe { init(path_c.as_ptr()) } {
            return Err(HostError::Other(format!(
                "CLAP 插件 `{path}` 的 init() 返回 false"
            )));
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let get_factory = unsafe { (*entry).get_factory }
            .ok_or_else(|| HostError::Other("CLAP entry 缺 get_factory".to_owned()))?;
        // SAFETY: factory id 是静态 NUL 串；init 已成功。
        let factory =
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            unsafe { get_factory(FACTORY_ID.as_ptr() as *const c_char) } as *const Factory;
        if factory.is_null() {
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            if let Some(deinit) = unsafe { (*entry).deinit } {
                // SAFETY: init 成功；factory 缺失也必须配对 deinit。
                unsafe { deinit() };
            }
            return Err(HostError::Other(format!(
                "CLAP 模块 `{path}` 没有 plugin-factory"
            )));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                lib,
                entry,
                factory,
                initialized: true,
            }),
        })
    }

    /// 枚举工厂类（`get_plugin_count`＋`get_plugin_descriptor`）。
    pub fn classes(&self) -> Result<(String, Vec<PluginClass>), HostError> {
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let factory = unsafe { &*self.inner.factory };
        let count = factory
            .get_plugin_count
            .ok_or_else(|| HostError::Other("CLAP factory 缺 get_plugin_count".to_owned()))?;
        let descriptor = factory
            .get_plugin_descriptor
            .ok_or_else(|| HostError::Other("CLAP factory 缺 get_plugin_descriptor".to_owned()))?;
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let n = unsafe { count(self.inner.factory) };
        let mut vendor = String::new();
        let mut classes = Vec::new();
        for index in 0..n {
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            let desc = unsafe { descriptor(self.inner.factory, index) };
            if desc.is_null() {
                continue;
            }
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            let desc = unsafe { &*desc };
            let name = cstr(desc.name);
            let id = cstr(desc.id);
            if name.is_empty() || id.is_empty() {
                continue;
            }
            if vendor.is_empty() {
                vendor = cstr(desc.vendor);
            }
            classes.push(PluginClass {
                id: id_tuid(&id),
                name,
                category: "CLAP Plugin Class".to_owned(),
                non_component: false,
                kind: kind_from_features(desc.features),
                error: None,
            });
        }
        Ok((vendor, classes))
    }

    fn factory_ptr(&self) -> *const Factory {
        self.inner.factory
    }
}

/// 一个已实例化的 CLAP 插件。
pub struct ClapInstance {
    module: Arc<Inner>,
    plugin: *const Plugin,
    desc_id: String,
    name: String,
    kind: PluginKind,
    host: Box<Host>,
    active: bool,
    input_channels: u32,
    output_channels: u32,
    latency: u32,
}
// SAFETY: ClapInstance 的 `plugin` 由 `Arc<Inner>` 保活，且 CLAP 实例只在宿主控制线程创建/销毁。
unsafe impl Send for ClapInstance {}
// SAFETY: ClapInstance 的 `plugin` 由 `Arc<Inner>` 保活，且 CLAP 实例只在宿主控制线程创建/销毁。
unsafe impl Sync for ClapInstance {}

impl ClapInstance {
    /// Open a CLAP plugin by name / plugin-id / Tuid hex; picks the first class of `want_kind` when omitted.
    pub fn open(
        module: &ClapModule,
        plugin_id: Option<&str>,
        want_kind: PluginKind,
    ) -> Result<Self, HostError> {
        Self::open_inner(module, plugin_id, Some(want_kind))
    }

    /// Open a CLAP plugin of any kind (instrument or effect), matching `plugin_id` if provided.
    pub fn open_any(module: &ClapModule, plugin_id: Option<&str>) -> Result<Self, HostError> {
        Self::open_inner(module, plugin_id, None)
    }

    fn open_inner(
        module: &ClapModule,
        plugin_id: Option<&str>,
        want_kind: Option<PluginKind>,
    ) -> Result<Self, HostError> {
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let factory = unsafe { &*module.factory_ptr() };
        let count = factory
            .get_plugin_count
            .ok_or_else(|| HostError::Other("CLAP factory 缺 get_plugin_count".to_owned()))?;
        let desc_at = factory
            .get_plugin_descriptor
            .ok_or_else(|| HostError::Other("CLAP factory 缺 get_plugin_descriptor".to_owned()))?;
        let create = factory
            .create_plugin
            .ok_or_else(|| HostError::Other("CLAP factory 缺 create_plugin".to_owned()))?;
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let n = unsafe { count(module.factory_ptr()) };
        let mut chosen: Option<(String, String, PluginKind)> = None;
        for index in 0..n {
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            let desc = unsafe { desc_at(module.factory_ptr(), index) };
            if desc.is_null() {
                continue;
            }
            // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
            let desc_ref = unsafe { &*desc };
            let name = cstr(desc_ref.name);
            let id = cstr(desc_ref.id);
            if name.is_empty() || id.is_empty() {
                continue;
            }
            let kind = kind_from_features(desc_ref.features);
            let matched = match plugin_id {
                None => true,
                Some(want) => {
                    want == name
                        || want == id
                        || want.eq_ignore_ascii_case(&crate::types::tuid_hex(&id_tuid(&id)))
                }
            };
            let kind_ok = match want_kind {
                Some(want) => plugin_id.is_some() || kind == want,
                None => true,
            };
            if matched && kind_ok {
                chosen = Some((name, id, kind));
                break;
            }
        }
        let (name, desc_id, kind) = chosen.ok_or_else(|| match want_kind {
            Some(PluginKind::Instrument) => {
                HostError::NotAnInstrument("CLAP 模块没有乐器插件类".to_owned())
            }
            Some(PluginKind::Effect) => {
                HostError::NotAnEffect("CLAP 模块没有效果器插件类".to_owned())
            }
            Some(PluginKind::Unknown) => HostError::Other("CLAP load 不接受 Unknown".to_owned()),
            None => HostError::Other("CLAP module contains no matching plugin class".to_owned()),
        })?;
        if let Some(want) = want_kind
            && kind != want
        {
            return Err(match want {
                PluginKind::Instrument => {
                    HostError::NotAnInstrument(format!("CLAP 类 `{name}` 的 features 不是乐器"))
                }
                PluginKind::Effect => {
                    HostError::NotAnEffect(format!("CLAP 类 `{name}` 的 features 不是效果器"))
                }
                PluginKind::Unknown => HostError::Other("CLAP load 不接受 Unknown".to_owned()),
            });
        }
        let mut host = Box::new(host());
        let id_c = CString::new(desc_id.clone())
            .map_err(|_| HostError::Other("CLAP plugin id 含 NUL".to_owned()))?;
        // SAFETY: factory/host/id 有效；host 随实例存活。
        let plugin = unsafe { create(module.factory_ptr(), host.as_mut(), id_c.as_ptr()) };
        if plugin.is_null() {
            return Err(HostError::Other(format!(
                "CLAP create_plugin 返回空：`{name}`"
            )));
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let plugin_ref = unsafe { &*plugin };
        let init = plugin_ref
            .init
            .ok_or_else(|| HostError::Other("CLAP plugin 缺 init".to_owned()))?;
        // SAFETY: plugin 由 create 返回；init 失败须 destroy。
        if !unsafe { init(plugin) } {
            if let Some(destroy) = plugin_ref.destroy {
                // SAFETY: create 成功、init 失败 ⇒ destroy。
                unsafe { destroy(plugin) };
            }
            return Err(HostError::Other(format!(
                "CLAP 插件 `{name}` 的 init() 返回 false"
            )));
        }
        let input_channels = audio_channels(plugin, true).unwrap_or(2);
        let output_channels = audio_channels(plugin, false).unwrap_or(2);
        Ok(Self {
            module: Arc::clone(&module.inner),
            plugin,
            desc_id,
            name,
            kind,
            host,
            active: false,
            input_channels,
            output_channels,
            latency: 0,
        })
    }

    fn extension(&self, id: &[u8]) -> *const c_void {
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let plugin = unsafe { &*self.plugin };
        let Some(get) = plugin.get_extension else {
            return ptr::null();
        };
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        unsafe { get(self.plugin, id.as_ptr() as *const c_char) }
    }

    fn run(
        &mut self,
        events: &[MidiEvent],
        frames: usize,
        input: Option<(&[f32], &[f32])>,
        in_place: bool,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if !self.active {
            return Err(HostError::NotActivated);
        }
        if frames == 0 || out_l.len() != frames || out_r.len() != frames {
            return Err(HostError::Other(format!(
                "CLAP 输出片长不符：{frames} 帧，输出 {}/{}",
                out_l.len(),
                out_r.len()
            )));
        }
        let mut list = EventList {
            events: events
                .iter()
                .map(|event| {
                    let time = event.sample_offset.min(frames as u32 - 1);
                    match event.kind {
                        MidiEventKind::NoteOn {
                            channel,
                            pitch,
                            velocity,
                            note_id,
                        } => ClapEvent {
                            note: EventNote {
                                header: EventHeader {
                                    size: std::mem::size_of::<EventNote>() as u32,
                                    time,
                                    space_id: 0,
                                    event_type: 0_u16,
                                    flags: 0,
                                },
                                note_id,
                                port_index: -1,
                                channel: i16::from(channel),
                                key: i16::from(pitch),
                                velocity: f64::from(velocity),
                            },
                        },
                        MidiEventKind::NoteOff {
                            channel,
                            pitch,
                            velocity,
                            note_id,
                        } => ClapEvent {
                            note: EventNote {
                                header: EventHeader {
                                    size: std::mem::size_of::<EventNote>() as u32,
                                    time,
                                    space_id: 0,
                                    event_type: 1_u16,
                                    flags: 0,
                                },
                                note_id,
                                port_index: -1,
                                channel: i16::from(channel),
                                key: i16::from(pitch),
                                velocity: f64::from(velocity),
                            },
                        },
                        MidiEventKind::PitchBend { channel, value } => {
                            let raw = (value.clamp(0.0, 1.0) * 16_383.0).round() as u16;
                            ClapEvent {
                                midi: EventMidi {
                                    header: EventHeader {
                                        size: std::mem::size_of::<EventMidi>() as u32,
                                        time,
                                        space_id: 0,
                                        event_type: CLAP_EVENT_MIDI,
                                        flags: 0,
                                    },
                                    port_index: 0,
                                    data: [
                                        0xE0 | (channel & 0x0F),
                                        (raw & 0x7F) as u8,
                                        ((raw >> 7) & 0x7F) as u8,
                                    ],
                                },
                            }
                        }
                        MidiEventKind::ControlChange {
                            channel,
                            controller,
                            value,
                        } => ClapEvent {
                            midi: EventMidi {
                                header: EventHeader {
                                    size: std::mem::size_of::<EventMidi>() as u32,
                                    time,
                                    space_id: 0,
                                    event_type: CLAP_EVENT_MIDI,
                                    flags: 0,
                                },
                                port_index: 0,
                                data: [0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F],
                            },
                        },
                    }
                })
                .collect(),
        };
        let input_events = InputEvents {
            ctx: &mut list as *mut EventList as *mut c_void,
            size: Some(events_size),
            get: Some(events_get),
        };
        if !in_place {
            out_l.fill(0.0);
            out_r.fill(0.0);
        }
        let out_ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let mut out_buf = AudioBuffer {
            data32: out_ptrs.as_ptr(),
            data64: ptr::null(),
            channel_count: self.output_channels.clamp(1, 2),
            latency: 0,
            constant_mask: 0,
        };
        let (in_ptrs, in_buf, input_count) = match input {
            Some(_) if in_place => {
                let ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
                (
                    Some(ptrs),
                    AudioBuffer {
                        data32: ptrs.as_ptr(),
                        data64: ptr::null(),
                        channel_count: self.input_channels.clamp(1, 2),
                        latency: 0,
                        constant_mask: 0,
                    },
                    1_u32,
                )
            }
            Some((left, right)) => {
                let ptrs: [*mut f32; 2] = [left.as_ptr() as *mut f32, right.as_ptr() as *mut f32];
                (
                    Some(ptrs),
                    AudioBuffer {
                        data32: ptrs.as_ptr(),
                        data64: ptr::null(),
                        channel_count: self.input_channels.clamp(1, 2),
                        latency: 0,
                        constant_mask: 0,
                    },
                    1_u32,
                )
            }
            None => (
                None,
                AudioBuffer {
                    data32: ptr::null(),
                    data64: ptr::null(),
                    channel_count: 0,
                    latency: 0,
                    constant_mask: 0,
                },
                0_u32,
            ),
        };
        let in_ptr = in_ptrs
            .as_ref()
            .map_or(ptr::null(), |_| &in_buf as *const AudioBuffer);
        let process = Process {
            steady_time: -1,
            frames_count: frames as u32,
            transport: ptr::null(),
            audio_inputs: in_ptr,
            audio_outputs: &mut out_buf,
            audio_inputs_count: input_count,
            audio_outputs_count: 1,
            in_events: &input_events,
            out_events: ptr::null(),
        };
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let process_fn = unsafe { (*self.plugin).process }
            .ok_or_else(|| HostError::Other("CLAP plugin 缺 process".to_owned()))?;
        // SAFETY: plugin 已 init/activate；缓冲与事件表在本调用期间存活。
        let status = unsafe { process_fn(self.plugin, &process) };
        if status < 0 {
            return Err(HostError::Other(format!(
                "CLAP process 返回错误码 {status}（插件 {}）",
                self.name
            )));
        }
        if status == 1 {
            out_l.fill(0.0);
            out_r.fill(0.0);
        }
        if self.output_channels < 2 {
            out_r.copy_from_slice(out_l);
        }
        let _ = (&in_ptrs, &list);
        Ok(())
    }

    /// ⭐ T-FIX-2005304：**原地实时立体声入口**（GUI 插入效果器）。
    pub fn process_audio_in_place(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if self.kind != PluginKind::Effect {
            return Err(HostError::NotAnEffect(format!(
                "CLAP 类 `{}` 不是效果器",
                self.name
            )));
        }
        self.run(&[], out_l.len(), Some((&[], &[])), true, out_l, out_r)
    }

    /// 实时执行一台 CLAP 乐器：向插件送入本块 MIDI 事件，并在 `out_l`/`out_r` 写出立体声输出。
    pub fn process_instrument_with_events(
        &mut self,
        events: &[MidiEvent],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if self.kind != PluginKind::Instrument {
            return Err(HostError::NotAnInstrument(format!(
                "CLAP 类 `{}` 不是乐器",
                self.name
            )));
        }
        self.run(events, out_l.len(), None, false, out_l, out_r)
    }

    /// Open the native GUI editor for this CLAP plugin instance (macOS, Windows, Linux).
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    pub fn open_editor(&mut self) -> Result<crate::editor::PluginEditor, HostError> {
        let gui = self.extension(GUI_ID);
        if gui.is_null() {
            return Err(HostError::InterfaceMissing("clap.gui"));
        }
        crate::editor::open_clap_editor(self.plugin.cast(), gui)
    }

    /// Platforms outside macOS/Windows/Linux do not support embedded CLAP editors.
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    pub fn open_editor(&mut self) -> Result<(), HostError> {
        Err(HostError::Other(
            "CLAP native GUI editor is only implemented on macOS, Windows, and Linux".to_owned(),
        ))
    }
}

fn audio_channels(plugin: *const Plugin, is_input: bool) -> Option<u32> {
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let get_ext = unsafe { (*plugin).get_extension }?;
    let ext =
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        unsafe { get_ext(plugin, AUDIO_PORTS_ID.as_ptr() as *const c_char) } as *const AudioPorts;
    if ext.is_null() {
        return None;
    }
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let ports = unsafe { &*ext };
    let count = ports.count?;
    let get = ports.get?;
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    let n = unsafe { count(plugin, is_input) };
    if n == 0 {
        return Some(0);
    }
    let mut info = AudioPortInfo {
        id: INVALID_ID,
        name: [0; NAME_SIZE],
        flags: 0,
        channel_count: 2,
        port_type: ptr::null(),
        in_place_pair: INVALID_ID,
    };
    // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
    if unsafe { get(plugin, 0, is_input, &mut info) } {
        Some(info.channel_count)
    } else {
        None
    }
}

impl PluginInstance for ClapInstance {
    fn name(&self) -> &str {
        &self.name
    }
    fn is_active(&self) -> bool {
        self.active
    }

    fn activate(&mut self, sample_rate: f64, max_block: usize) -> Result<(), HostError> {
        if self.active {
            self.deactivate();
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let activate = unsafe { (*self.plugin).activate }
            .ok_or_else(|| HostError::Other("CLAP plugin 缺 activate".to_owned()))?;
        // SAFETY: plugin 已 init 且未激活；参数由调用方给出。
        if !unsafe { activate(self.plugin, sample_rate, 1, max_block as u32) } {
            return Err(HostError::Other(format!(
                "CLAP 插件 `{}` 拒绝激活（{sample_rate} Hz / {max_block} 帧）",
                self.name
            )));
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        if let Some(start) = unsafe { (*self.plugin).start_processing } {
            // SAFETY: 激活成功后 start_processing。
            if !unsafe { start(self.plugin) } {
                // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
                if let Some(deactivate) = unsafe { (*self.plugin).deactivate } {
                    // SAFETY: 激活成功但 start 失败，停用回滚。
                    unsafe { deactivate(self.plugin) };
                }
                return Err(HostError::Other(format!(
                    "CLAP 插件 `{}` 的 start_processing() 返回 false",
                    self.name
                )));
            }
        }
        self.active = true;
        // T-FIX-2016842：延迟在激活时读入并保留到下一次激活重读；停用不清零，
        // 因为登记方（面板）在验证激活→停用之后才读 latency_samples() 落入工程，
        // 与 VST3 路径语义一致。扩展缺失/读不到时响亮告警，不得静默登记 0
        // 冒充真实值；保留最近一次成功上报值（从未上报则为 0 且已告警）。
        let ext = self.extension(LATENCY_ID) as *const Latency;
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let reported = if ext.is_null() {
            None
        } else {
            // SAFETY: 扩展表已校验非空；get 返回的 latency 接口按 audio-ports 契约有效。
            unsafe { (*ext).get }.map(|get| unsafe { get(self.plugin) })
        };
        match reported {
            Some(latency) => self.latency = latency,
            None => eprintln!(
                "CLAP 宿主：插件 `{}` 未提供 clap.latency 扩展，延迟未知，登记保留 {} 采样（PDC 可能不准）",
                self.name, self.latency
            ),
        }
        Ok(())
    }

    fn deactivate(&mut self) {
        if !self.active {
            return;
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        if let Some(stop) = unsafe { (*self.plugin).stop_processing } {
            // SAFETY: active ⇒ 已 start_processing。
            unsafe { stop(self.plugin) };
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        if let Some(deactivate) = unsafe { (*self.plugin).deactivate } {
            // SAFETY: active ⇒ 已 activate。
            unsafe { deactivate(self.plugin) };
        }
        self.active = false;
        // T-FIX-2016842：不清零 self.latency——登记读数在停用之后发生，
        // 且下一次 activate 必重读；与 VST3 路径语义一致。
    }

    fn latency_samples(&self) -> u32 {
        self.latency
    }

    fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
        let ext = self.extension(PARAMS_ID) as *const ClapParams;
        if ext.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: `ext` is returned by the plugin for `clap.params` while `self.plugin` is alive.
        let (Some(count_fn), Some(info_fn)) = (unsafe { ((*ext).count, (*ext).get_info) }) else {
            return Ok(Vec::new());
        };
        // SAFETY: `self.plugin` is valid and initialized.
        let count = unsafe { count_fn(self.plugin) };
        let mut out = Vec::with_capacity(count.min(256) as usize);
        for index in 0..count {
            let mut raw = ClapParamInfo {
                id: 0,
                flags: 0,
                cookie: ptr::null_mut(),
                name: [0; NAME_SIZE],
                module: [0; PATH_SIZE],
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            };
            // SAFETY: `raw` is a properly aligned writable buffer on the stack matching CLAP ABI.
            if !unsafe { info_fn(self.plugin, index, &mut raw) } {
                continue;
            }
            // SAFETY: `raw.name` is fixed-size NUL-terminated buffer; read bounded slice safely.
            // `c_char` signedness is platform-dependent, so reinterpret the byte bits
            // instead of casting (an `as u8` cast is unnecessary where `c_char` is `u8`).
            let title = {
                let bytes = raw
                    .name
                    .iter()
                    .take_while(|&&c| c != 0)
                    .map(|&c| c.to_ne_bytes()[0])
                    .collect::<Vec<_>>();
                String::from_utf8_lossy(&bytes).into_owned()
            };
            let span = (raw.max_value - raw.min_value).max(f64::EPSILON);
            let default_normalized = if raw.max_value > raw.min_value {
                ((raw.default_value - raw.min_value) / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            out.push(ParamInfo {
                id: raw.id,
                title: title.clone(),
                short_title: title,
                units: String::new(),
                step_count: 0,
                default_normalized,
                flags: raw.flags as i32,
            });
        }
        Ok(out)
    }

    fn parameter_value(&mut self, id: u32) -> Option<f64> {
        let ext = self.extension(PARAMS_ID) as *const ClapParams;
        if ext.is_null() {
            return None;
        }
        // SAFETY: `ext` is a valid `clap.params` table for `self.plugin`.
        let (Some(info_fn), Some(count_fn), Some(get_val_fn)) =
            (unsafe { ((*ext).get_info, (*ext).count, (*ext).get_value) })
        else {
            return None;
        };
        let mut val = 0.0_f64;
        // SAFETY: `val` is a valid writable `f64`.
        if !unsafe { get_val_fn(self.plugin, id, &mut val) } {
            return None;
        }
        // Normalize using parameter's declared [min, max] if found.
        // SAFETY: `self.plugin` is initialized.
        let count = unsafe { count_fn(self.plugin) };
        for index in 0..count {
            let mut raw = ClapParamInfo {
                id: 0,
                flags: 0,
                cookie: ptr::null_mut(),
                name: [0; NAME_SIZE],
                module: [0; PATH_SIZE],
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            };
            // SAFETY: `raw` is properly sized & aligned.
            if unsafe { info_fn(self.plugin, index, &mut raw) } && raw.id == id {
                let span = raw.max_value - raw.min_value;
                return Some(if span > 0.0 && span.is_finite() {
                    ((val - raw.min_value) / span).clamp(0.0, 1.0)
                } else {
                    val.clamp(0.0, 1.0)
                });
            }
        }
        Some(val.clamp(0.0, 1.0))
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), HostError> {
        if !value.is_finite() {
            return Err(HostError::Other(format!(
                "non-finite CLAP parameter value for id {id}"
            )));
        }
        let ext = self.extension(PARAMS_ID) as *const ClapParams;
        if ext.is_null() {
            return Err(HostError::InterfaceMissing("clap.params"));
        }
        // SAFETY: `ext` is valid for `self.plugin`.
        let (Some(count_fn), Some(info_fn), Some(flush_fn)) =
            (unsafe { ((*ext).count, (*ext).get_info, (*ext).flush) })
        else {
            return Err(HostError::InterfaceMissing("clap.params"));
        };
        let norm = value.clamp(0.0, 1.0);
        let mut target_val = norm;
        let mut cookie: *mut c_void = ptr::null_mut();
        // SAFETY: `self.plugin` is initialized.
        let count = unsafe { count_fn(self.plugin) };
        let mut found = false;
        for index in 0..count {
            let mut raw = ClapParamInfo {
                id: 0,
                flags: 0,
                cookie: ptr::null_mut(),
                name: [0; NAME_SIZE],
                module: [0; PATH_SIZE],
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            };
            // SAFETY: `raw` is properly sized & aligned.
            if unsafe { info_fn(self.plugin, index, &mut raw) } && raw.id == id {
                let span = raw.max_value - raw.min_value;
                target_val = if span > 0.0 && span.is_finite() {
                    raw.min_value + norm * span
                } else {
                    norm
                };
                cookie = raw.cookie;
                found = true;
                break;
            }
        }
        if !found {
            return Err(HostError::Other(format!(
                "CLAP parameter id {id} not found"
            )));
        }
        let ev = EventParamValue {
            header: EventHeader {
                size: std::mem::size_of::<EventParamValue>() as u32,
                time: 0,
                space_id: 0,
                event_type: EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: id,
            cookie,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: target_val,
        };
        let ev_ptr = (&ev as *const EventParamValue).cast::<EventHeader>();
        let mut event_slice = [ev_ptr];
        unsafe extern "C" fn param_events_size(list: *const InputEvents) -> u32 {
            if list.is_null() {
                return 0;
            }
            // SAFETY: `ctx` points to `[ *const EventHeader; 1 ]` live for `flush`.
            1
        }
        unsafe extern "C" fn param_events_get(
            list: *const InputEvents,
            index: u32,
        ) -> *const EventHeader {
            if list.is_null() || index != 0 {
                return ptr::null();
            }
            // SAFETY: `ctx` points to `[ *const EventHeader; 1 ]` live for `flush`.
            unsafe { *((*list).ctx as *const *const EventHeader) }
        }
        unsafe extern "C" fn ignore_try_push(
            _list: *const OutputEvents,
            _event: *const EventHeader,
        ) -> bool {
            true
        }
        let in_events = InputEvents {
            ctx: event_slice.as_mut_ptr().cast::<c_void>(),
            size: Some(param_events_size),
            get: Some(param_events_get),
        };
        let out_events = OutputEvents {
            ctx: ptr::null_mut(),
            try_push: Some(ignore_try_push),
        };
        // SAFETY: `in_events`/`out_events` remain valid on stack for the duration of `flush`.
        unsafe { flush_fn(self.plugin, &in_events, &out_events) };
        Ok(())
    }

    fn save_state(&mut self) -> Result<PluginState, HostError> {
        let ext = self.extension(STATE_ID) as *const StateExt;
        if ext.is_null() {
            return Ok(PluginState::default());
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let Some(save) = (unsafe { (*ext).save }) else {
            return Ok(PluginState::default());
        };
        let mut writer = Writer { bytes: Vec::new() };
        let stream = Ostream {
            ctx: &mut writer as *mut Writer as *mut c_void,
            write: Some(write_stream),
        };
        // SAFETY: 扩展存在；流与 writer 存活。
        if !unsafe { save(self.plugin, &stream) } {
            return Err(HostError::Other(format!(
                "CLAP 插件 `{}` 的 save_state 返回 false",
                self.name
            )));
        }
        Ok(PluginState {
            processor: writer.bytes,
            controller: Vec::new(),
        })
    }

    fn restore_state(&mut self, state: &PluginState) -> Result<(), HostError> {
        if state.processor.is_empty() {
            return Ok(());
        }
        let ext = self.extension(STATE_ID) as *const StateExt;
        if ext.is_null() {
            return Ok(());
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        let Some(load) = (unsafe { (*ext).load }) else {
            return Ok(());
        };
        let mut reader = Reader {
            bytes: state.processor.clone(),
            offset: 0,
        };
        let stream = Istream {
            ctx: &mut reader as *mut Reader as *mut c_void,
            read: Some(read_stream),
        };
        // SAFETY: 扩展存在；流与 reader 存活。
        if !unsafe { load(self.plugin, &stream) } {
            return Err(HostError::Other(format!(
                "CLAP 插件 `{}` 的 load_state 返回 false",
                self.name
            )));
        }
        Ok(())
    }

    fn process(
        &mut self,
        events: &[MidiEvent],
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if self.kind != PluginKind::Instrument {
            return Err(HostError::NotAnInstrument(format!(
                "CLAP 类 `{}` 不是乐器",
                self.name
            )));
        }
        self.run(events, frames, None, false, out_l, out_r)
    }

    fn process_audio(
        &mut self,
        events: &[MidiEvent],
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if self.kind != PluginKind::Effect {
            return Err(HostError::NotAnEffect(format!(
                "CLAP 类 `{}` 不是效果器",
                self.name
            )));
        }
        if in_l.len() != out_l.len() || in_r.len() != out_l.len() {
            return Err(HostError::Other(format!(
                "CLAP 输入片长不符：输出 {} 帧，输入 {}/{}",
                out_l.len(),
                in_l.len(),
                in_r.len()
            )));
        }
        self.run(events, out_l.len(), Some((in_l, in_r)), false, out_l, out_r)
    }
}

impl Drop for ClapInstance {
    fn drop(&mut self) {
        if self.active {
            self.deactivate();
        }
        // SAFETY: CLAP C ABI 指针来自已校验的 entry/factory 或本实例持有效句柄；长度与对齐由调用方按 CLAP 契约保证。
        if let Some(destroy) = unsafe { (*self.plugin).destroy } {
            // SAFETY: create 成功且只 destroy 一次。
            unsafe { destroy(self.plugin) };
        }
        let _ = (&self.host, &self.desc_id, &self.module);
    }
}

/// 打开 CLAP 模块并枚举类（扫描用）。
pub fn inspect(path: &str) -> Result<(String, Vec<PluginClass>), HostError> {
    let module = ClapModule::load(path)?;
    module.classes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 桩插件状态（经 `plugin_data` 传递，避免全局静态在并行测试间串扰）。
    struct StubState {
        reported_latency: u32,
        has_latency_extension: bool,
    }

    unsafe extern "C" fn stub_activate(
        _plugin: *const Plugin,
        _sample_rate: f64,
        _min_frames: u32,
        _max_frames: u32,
    ) -> bool {
        true
    }
    unsafe extern "C" fn stub_start(_plugin: *const Plugin) -> bool {
        true
    }
    unsafe extern "C" fn stub_noop(_plugin: *const Plugin) {}
    unsafe extern "C" fn stub_latency_get(plugin: *const Plugin) -> u32 {
        // SAFETY: 测试桩的 plugin_data 指向存活的 StubState。
        unsafe { (*((*plugin).plugin_data as *const StubState)).reported_latency }
    }
    unsafe extern "C" fn stub_get_extension(
        plugin: *const Plugin,
        id: *const c_char,
    ) -> *const c_void {
        static LATENCY: Latency = Latency {
            get: Some(stub_latency_get),
        };
        // SAFETY: 测试桩的 plugin_data 指向存活的 StubState；id 是宿主给的 NUL 串。
        let state = unsafe { &*((*plugin).plugin_data as *const StubState) };
        // SAFETY: id 由宿主 extension() 以 NUL 结尾串传入。
        let id = unsafe { CStr::from_ptr(id) };
        if state.has_latency_extension && id.to_bytes() == b"clap.latency" {
            &raw const LATENCY as *const c_void
        } else {
            ptr::null()
        }
    }

    fn stub_instance(state: &StubState) -> (Box<Plugin>, ClapInstance) {
        let plugin = Box::new(Plugin {
            desc: ptr::null(),
            plugin_data: std::ptr::from_ref(state) as *mut c_void,
            init: None,
            destroy: None,
            activate: Some(stub_activate),
            deactivate: Some(stub_noop),
            start_processing: Some(stub_start),
            stop_processing: Some(stub_noop),
            reset: None,
            process: None,
            get_extension: Some(stub_get_extension),
            on_main_thread: None,
        });
        let instance = ClapInstance {
            module: Arc::new(Inner {
                lib: Library::null_for_test(),
                entry: ptr::null(),
                factory: ptr::null(),
                initialized: false,
            }),
            plugin: &raw const *plugin,
            desc_id: "stub.latency".to_owned(),
            name: "Stub Latency".to_owned(),
            kind: PluginKind::Effect,
            host: Box::new(Host {
                version: Version {
                    major: 1,
                    minor: 0,
                    revision: 0,
                },
                host_data: ptr::null_mut(),
                name: ptr::null(),
                vendor: ptr::null(),
                url: ptr::null(),
                version_str: ptr::null(),
                get_extension: None,
                request_restart: None,
                request_process: None,
                request_callback: None,
            }),
            active: false,
            input_channels: 2,
            output_channels: 2,
            latency: 0,
        };
        (plugin, instance)
    }

    /// T-FIX-2016842：验证激活→停用后登记读数必须等于插件上报延迟，不得清零。
    #[test]
    fn reported_latency_survives_validation_deactivate() {
        let state = StubState {
            reported_latency: 512,
            has_latency_extension: true,
        };
        let (_plugin, mut instance) = stub_instance(&state);
        instance.activate(48_000.0, 4096).expect("桩插件激活应成功");
        assert_eq!(instance.latency_samples(), 512);
        instance.deactivate();
        assert_eq!(
            instance.latency_samples(),
            512,
            "停用后登记读数被清零，PDC 将拿不到插件延迟"
        );
    }

    /// 无 latency 扩展时激活仍成功、登记为 0（告警走 eprintln，不在此断言）。
    #[test]
    fn missing_latency_extension_registers_zero() {
        let state = StubState {
            reported_latency: 512,
            has_latency_extension: false,
        };
        let (_plugin, mut instance) = stub_instance(&state);
        instance
            .activate(48_000.0, 4096)
            .expect("无 latency 扩展不应拒绝激活");
        assert_eq!(instance.latency_samples(), 0);
        instance.deactivate();
        assert_eq!(instance.latency_samples(), 0);
    }

    #[test]
    fn host_gui_extension_is_exposed_for_clap_gui_id() {
        let ext =
            // SAFETY: Valid NUL-terminated static extension ID string.
            unsafe { host_extension(ptr::null(), GUI_ID.as_ptr().cast()) };
        assert!(!ext.is_null(), "host must expose clap.gui extension");
        let unknown =
            // SAFETY: Valid NUL-terminated static extension ID string.
            unsafe { host_extension(ptr::null(), c"clap.nonexistent".as_ptr()) };
        assert!(unknown.is_null());
    }

    #[test]
    fn missing_clap_gui_extension_returns_interface_missing() {
        let state = StubState {
            reported_latency: 0,
            has_latency_extension: false,
        };
        let (_plugin, mut instance) = stub_instance(&state);
        let err = instance
            .open_editor()
            .err()
            .expect("stub without clap.gui must fail loudly");
        assert!(matches!(err, HostError::InterfaceMissing("clap.gui")));
    }
}
