//! 独立 CLAP 夹具：手写 C ABI，不 import 宿主代码。乐器正弦＋效果器 ×2。
#![allow(non_snake_case)]
use std::ffi::{c_char, c_void};
use std::ptr;

#[repr(C)] #[derive(Clone, Copy)]
struct ClapVersion { major: u32, minor: u32, revision: u32 }
#[repr(C)] struct ClapPluginEntry { clap_version: ClapVersion, init: Option<unsafe extern "C" fn(*const c_char) -> bool>, deinit: Option<unsafe extern "C" fn()>, get_factory: Option<unsafe extern "C" fn(*const c_char) -> *const c_void> }
#[repr(C)] struct ClapPluginDescriptor { clap_version: ClapVersion, id: *const c_char, name: *const c_char, vendor: *const c_char, url: *const c_char, manual_url: *const c_char, support_url: *const c_char, version: *const c_char, description: *const c_char, features: *const *const c_char }
#[repr(C)] struct ClapPluginFactory { get_plugin_count: Option<unsafe extern "C" fn(*const ClapPluginFactory) -> u32>, get_plugin_descriptor: Option<unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor>, create_plugin: Option<unsafe extern "C" fn(*const ClapPluginFactory, *const ClapHost, *const c_char) -> *const ClapPlugin> }
#[repr(C)] struct ClapHost { clap_version: ClapVersion, host_data: *mut c_void, name: *const c_char, vendor: *const c_char, url: *const c_char, version: *const c_char, get_extension: Option<unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void>, request_restart: Option<unsafe extern "C" fn(*const ClapHost)>, request_process: Option<unsafe extern "C" fn(*const ClapHost)>, request_callback: Option<unsafe extern "C" fn(*const ClapHost)> }
#[repr(C)] struct ClapPlugin { desc: *const ClapPluginDescriptor, plugin_data: *mut c_void, init: Option<unsafe extern "C" fn(*const ClapPlugin) -> bool>, destroy: Option<unsafe extern "C" fn(*const ClapPlugin)>, activate: Option<unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool>, deactivate: Option<unsafe extern "C" fn(*const ClapPlugin)>, start_processing: Option<unsafe extern "C" fn(*const ClapPlugin) -> bool>, stop_processing: Option<unsafe extern "C" fn(*const ClapPlugin)>, reset: Option<unsafe extern "C" fn(*const ClapPlugin)>, process: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32>, get_extension: Option<unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void>, on_main_thread: Option<unsafe extern "C" fn(*const ClapPlugin)> }
#[repr(C)] struct ClapAudioBuffer { data32: *const *mut f32, data64: *const *mut f64, channel_count: u32, latency: u32, constant_mask: u64 }
#[repr(C)] struct ClapEventHeader { size: u32, time: u32, space_id: u16, event_type: u16, flags: u32 }
#[repr(C)] struct ClapEventNote { header: ClapEventHeader, note_id: i32, port_index: i16, channel: i16, key: i16, velocity: f64 }
#[repr(C)] struct ClapInputEvents { ctx: *mut c_void, size: Option<unsafe extern "C" fn(*const ClapInputEvents) -> u32>, get: Option<unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader> }
#[repr(C)] struct ClapProcess { steady_time: i64, frames_count: u32, transport: *const c_void, audio_inputs: *const ClapAudioBuffer, audio_outputs: *mut ClapAudioBuffer, audio_inputs_count: u32, audio_outputs_count: u32, in_events: *const ClapInputEvents, out_events: *const c_void }
#[repr(C)] struct ClapAudioPortInfo { id: u32, name: [c_char; 256], flags: u32, channel_count: u32, port_type: *const c_char, in_place_pair: u32 }
#[repr(C)] struct ClapPluginAudioPorts { count: Option<unsafe extern "C" fn(*const ClapPlugin, bool) -> u32>, get: Option<unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapAudioPortInfo) -> bool> }
#[repr(C)] struct ClapPluginState { save: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapOstream) -> bool>, load: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapIstream) -> bool> }
#[repr(C)] struct ClapOstream { ctx: *mut c_void, write: Option<unsafe extern "C" fn(*const ClapOstream, *const c_void, u64) -> i64> }
#[repr(C)] struct ClapIstream { ctx: *mut c_void, read: Option<unsafe extern "C" fn(*const ClapIstream, *mut c_void, u64) -> i64> }

struct Data { kind: u32, active: bool, rate: f64, phase: f64, playing: bool, gain: f32 }
unsafe fn data<'a>(p: *const ClapPlugin) -> &'a mut Data { &mut *((*p).plugin_data as *mut Data) }

static SYNTH_ID: &[u8] = b"yeban.clap.fixture.synth\0";
static SYNTH_NAME: &[u8] = b"Fixture CLAP Synth\0";
static EFFECT_ID: &[u8] = b"yeban.clap.fixture.gain\0";
static EFFECT_NAME: &[u8] = b"Fixture CLAP Gain\0";
static VENDOR: &[u8] = b"Yeban Tests\0";
static VERSION: &[u8] = b"1.0.0\0";
static DESCRIPTION: &[u8] = b"CLAP fixture\0";
static URL: &[u8] = b"https://yeban.org\0";
struct Feats<const N: usize>([*const c_char; N]);
unsafe impl<const N: usize> Sync for Feats<N> {}
static SYNTH_FEATS: Feats<4> = Feats([b"instrument\0".as_ptr() as *const c_char, b"synthesizer\0".as_ptr() as *const c_char, b"stereo\0".as_ptr() as *const c_char, ptr::null()]);
static EFFECT_FEATS: Feats<3> = Feats([b"audio-effect\0".as_ptr() as *const c_char, b"stereo\0".as_ptr() as *const c_char, ptr::null()]);

static SYNTH_DESC: ClapPluginDescriptor = ClapPluginDescriptor { clap_version: ClapVersion { major: 1, minor: 2, revision: 10 }, id: SYNTH_ID.as_ptr() as *const c_char, name: SYNTH_NAME.as_ptr() as *const c_char, vendor: VENDOR.as_ptr() as *const c_char, url: URL.as_ptr() as *const c_char, manual_url: ptr::null(), support_url: ptr::null(), version: VERSION.as_ptr() as *const c_char, description: DESCRIPTION.as_ptr() as *const c_char, features: SYNTH_FEATS.0.as_ptr() };
static EFFECT_DESC: ClapPluginDescriptor = ClapPluginDescriptor { clap_version: ClapVersion { major: 1, minor: 2, revision: 10 }, id: EFFECT_ID.as_ptr() as *const c_char, name: EFFECT_NAME.as_ptr() as *const c_char, vendor: VENDOR.as_ptr() as *const c_char, url: URL.as_ptr() as *const c_char, manual_url: ptr::null(), support_url: ptr::null(), version: VERSION.as_ptr() as *const c_char, description: DESCRIPTION.as_ptr() as *const c_char, features: EFFECT_FEATS.0.as_ptr() };
unsafe impl Sync for ClapPluginDescriptor {}
unsafe impl Sync for ClapPluginFactory {}

unsafe extern "C" fn entry_init(_: *const c_char) -> bool { true }
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    if id.is_null() { return ptr::null(); }
    if std::ffi::CStr::from_ptr(id).to_bytes() == b"clap.plugin-factory" { &FACTORY as *const ClapPluginFactory as *const c_void } else { ptr::null() }
}
static FACTORY: ClapPluginFactory = ClapPluginFactory { get_plugin_count: Some(count), get_plugin_descriptor: Some(descriptor), create_plugin: Some(create) };
unsafe extern "C" fn count(_: *const ClapPluginFactory) -> u32 { 2 }
unsafe extern "C" fn descriptor(_: *const ClapPluginFactory, i: u32) -> *const ClapPluginDescriptor { match i { 0 => &SYNTH_DESC, 1 => &EFFECT_DESC, _ => ptr::null() } }
unsafe extern "C" fn create(_: *const ClapPluginFactory, _: *const ClapHost, id: *const c_char) -> *const ClapPlugin {
    if id.is_null() { return ptr::null(); }
    let bytes = std::ffi::CStr::from_ptr(id).to_bytes();
    let kind = if bytes == b"yeban.clap.fixture.synth" { 0 } else if bytes == b"yeban.clap.fixture.gain" { 1 } else { return ptr::null(); };
    let d = Box::into_raw(Box::new(Data { kind, active: false, rate: 48_000.0, phase: 0.0, playing: false, gain: 2.0 }));
    Box::into_raw(Box::new(ClapPlugin { desc: if kind == 0 { &SYNTH_DESC } else { &EFFECT_DESC }, plugin_data: d as *mut c_void, init: Some(init), destroy: Some(destroy), activate: Some(activate), deactivate: Some(deactivate), start_processing: Some(start), stop_processing: Some(stop), reset: Some(reset), process: Some(process), get_extension: Some(extension), on_main_thread: None }))
}
unsafe extern "C" fn init(_: *const ClapPlugin) -> bool { true }
unsafe extern "C" fn destroy(p: *const ClapPlugin) { drop(Box::from_raw((*p).plugin_data as *mut Data)); drop(Box::from_raw(p as *mut ClapPlugin)); }
unsafe extern "C" fn activate(p: *const ClapPlugin, rate: f64, _: u32, _: u32) -> bool { let d = data(p); d.active = true; d.rate = rate; true }
unsafe extern "C" fn deactivate(p: *const ClapPlugin) { data(p).active = false; }
unsafe extern "C" fn start(p: *const ClapPlugin) -> bool { data(p).playing = true; true }
unsafe extern "C" fn stop(p: *const ClapPlugin) { data(p).playing = false; }
unsafe extern "C" fn reset(p: *const ClapPlugin) { data(p).phase = 0.0; }
unsafe extern "C" fn process(p: *const ClapPlugin, proc: *const ClapProcess) -> i32 {
    if p.is_null() || proc.is_null() { return -1; }
    let d = data(p); if !d.active { return -1; }
    let frames = (*proc).frames_count as usize;
    if d.kind == 0 {
        if !(*proc).in_events.is_null() {
            let list = &*(*proc).in_events;
            let n = list.size.map_or(0, |f| f(list));
            for i in 0..n {
                let ev = list.get.map(|f| f(list, i)).unwrap_or(ptr::null());
                if ev.is_null() { continue; }
                let note = &*(ev as *const ClapEventNote);
                if note.header.event_type == 0 { d.playing = true; } else if note.header.event_type == 1 { d.playing = false; }
            }
        }
        if (*proc).audio_outputs_count == 0 { return 0; }
        let out = &mut *(*proc).audio_outputs;
        if out.channel_count == 0 || out.data32.is_null() { return 0; }
        let left = *out.data32;
        let right = if out.channel_count > 1 { *out.data32.add(1) } else { left };
        if left.is_null() { return 0; }
        for i in 0..frames {
            let s = if d.playing { d.phase += 2.0 * std::f64::consts::PI * 440.0 / d.rate; if d.phase > std::f64::consts::TAU { d.phase -= std::f64::consts::TAU; } (d.phase.sin() * 0.5) as f32 } else { 0.0 };
            *left.add(i) = s; if out.channel_count > 1 { *right.add(i) = s; }
        }
    } else {
        if (*proc).audio_inputs_count == 0 || (*proc).audio_outputs_count == 0 { return 0; }
        let input = &*(*proc).audio_inputs; let output = &mut *(*proc).audio_outputs;
        let out_l = *output.data32; let out_r = if output.channel_count > 1 { *output.data32.add(1) } else { out_l };
        let in_l = *input.data32; let in_r = if input.channel_count > 1 { *input.data32.add(1) } else { in_l };
        for i in 0..frames { *out_l.add(i) = *in_l.add(i) * d.gain; *out_r.add(i) = *in_r.add(i) * d.gain; }
    }
    0
}
static PORTS: ClapPluginAudioPorts = ClapPluginAudioPorts { count: Some(port_count), get: Some(port_get) };
unsafe extern "C" fn port_count(p: *const ClapPlugin, is_input: bool) -> u32 { if data(p).kind == 0 { if is_input { 0 } else { 1 } } else { 1 } }
unsafe extern "C" fn port_get(_: *const ClapPlugin, i: u32, _: bool, info: *mut ClapAudioPortInfo) -> bool {
    if i != 0 || info.is_null() { return false; }
    (*info).id = 0; (*info).flags = 1; (*info).channel_count = 2; (*info).port_type = b"stereo\0".as_ptr() as *const c_char; (*info).in_place_pair = u32::MAX; true
}
static STATE: ClapPluginState = ClapPluginState { save: Some(save), load: Some(load) };
unsafe extern "C" fn save(p: *const ClapPlugin, stream: *const ClapOstream) -> bool {
    if stream.is_null() { return false; }
    let bytes = data(p).gain.to_le_bytes();
    ((*stream).write.unwrap())(stream, bytes.as_ptr() as *const c_void, 4) == 4
}
unsafe extern "C" fn load(p: *const ClapPlugin, stream: *const ClapIstream) -> bool {
    if stream.is_null() { return false; }
    let mut bytes = [0_u8; 4];
    if ((*stream).read.unwrap())(stream, bytes.as_mut_ptr() as *mut c_void, 4) != 4 { return false; }
    data(p).gain = f32::from_le_bytes(bytes); true
}
unsafe extern "C" fn extension(_: *const ClapPlugin, id: *const c_char) -> *const c_void {
    if id.is_null() { return ptr::null(); }
    match std::ffi::CStr::from_ptr(id).to_bytes() {
        b"clap.audio-ports" => &PORTS as *const ClapPluginAudioPorts as *const c_void,
        b"clap.state" => &STATE as *const ClapPluginState as *const c_void,
        _ => ptr::null(),
    }
}
unsafe impl Sync for ClapPluginEntry {}
#[no_mangle]
pub static clap_entry: ClapPluginEntry = ClapPluginEntry { clap_version: ClapVersion { major: 1, minor: 2, revision: 10 }, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(get_factory) };
