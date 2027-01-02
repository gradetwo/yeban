//! VST3 宿主：COM 虚表、宿主侧对象、模块加载与实例。

use std::ffi::{c_char, c_void};
use std::ptr;

use crate::dylib::Library;
use crate::error::HostError;
use crate::types::{
    FUNKNOWN_IID, IAUDIO_PROCESSOR_IID, IBSTREAM_IID, ICOMPONENT_HANDLER_IID, ICOMPONENT_IID,
    ICONNECTIONPOINT_IID, IEDIT_CONTROLLER_IID, IEVENT_LIST_IID, IHOST_APPLICATION_IID,
    IMIDI_MAPPING_IID, IPARAM_VALUE_QUEUE_IID, IPARAMETER_CHANGES_IID, MidiEvent, MidiEventKind,
    NON_COMPONENT_SKIP_REASON, ParamInfo, PluginClass, PluginInstance, PluginKind, PluginState,
    RESULT_FALSE, RESULT_INVALID_ARGUMENT, RESULT_NO_INTERFACE, RESULT_NOT_IMPLEMENTED,
    RESULT_NOT_IMPLEMENTED_POSIX, RESULT_OK, RESULT_OUT_OF_MEMORY, RESULT_TRUE, TUID_INVALID, Tuid,
    tuid,
};

/// 媒体类型：音频。
pub const MEDIA_AUDIO: i32 = 0;
/// 媒体类型：事件。
pub const MEDIA_EVENT: i32 = 1;
/// 总线方向：输入。
pub const DIR_INPUT: i32 = 0;
/// 总线方向：输出。
pub const DIR_OUTPUT: i32 = 1;
/// I/O 模式：简单（插件不区分输入输出通道数）。
pub const IO_SIMPLE: i32 = 0;
/// 处理模式：实时。
pub const PROCESS_REALTIME: i32 = 0;
/// 符号样本大小：32 位浮点。
pub const SAMPLE_32: i32 = 0;
/// 符号样本大小：64 位浮点（PitchNet 这类 double 精度插件只接受此值；
pub const SAMPLE_64: i32 = 1;
/// 立体声扬声器排布（`SpeakerArrangement`，`kStereo = 0x3`）。
pub const ARRANGEMENT_STEREO: u64 = 0x3;
/// 事件类型：音符开（`Event.type` 为 i16，见模块文档）。
pub const EVENT_NOTE_ON: i16 = 0;
/// 事件类型：音符关（`Event.type` 为 i16，见模块文档）。
pub const EVENT_NOTE_OFF: i16 = 1;
/// MIDI CC 弯音号（`CtrlNumber`，`kPitchBend`＝129；128＝通道触后）。
pub const MIDI_CC_PITCH_BEND: i16 = 129;
/// nih-plug 的 MIDI 参数区段首（`VST3_MIDI_PARAMS_START`＝2^31－2080；
pub const VST3_MIDI_PARAMS_START: u32 = 2_147_481_568;
/// nih-plug 的每通道 MIDI 参数数（128 CC＋触后＋弯音＝130）。
pub const VST3_MIDI_CCS: u32 = 130;
/// `IBStream::seek` 模式：从头。
pub const SEEK_SET: i32 = 0;
/// `IBStream::seek` 模式：从当前位置。
pub const SEEK_CUR: i32 = 1;
/// `IBStream::seek` 模式：从尾。
pub const SEEK_END: i32 = 2;

/// 校验通用调用（非负＝成功；负值 ⇒ `CallFailed`）。
fn check(method: &'static str, code: i32) -> Result<(), HostError> {
    if code < 0 {
        Err(HostError::CallFailed { method, code })
    } else {
        Ok(())
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
/// T-FIX-1943：调用 `IEditController::createView`（虚表最后一槽）取编辑器视图。
pub(crate) fn controller_create_view(
    controller: *mut c_void,
    view_type: *const c_char,
) -> Result<*mut c_void, HostError> {
    // SAFETY: `controller` 是本实例的有效控制器指针（由 Vst3Instance 持有）。
    let vtbl = unsafe { vtbl::<EditControllerVtbl>(controller) };
    // SAFETY: controller 是本实例持有的有效控制器；create_view 是 SDK 虚表末槽。
    let view = unsafe { (vtbl.create_view)(controller, view_type) };
    if view.is_null() {
        Err(HostError::Other(
            "IEditController::createView 返回空指针（插件没有编辑器视图）".to_owned(),
        ))
    } else {
        Ok(view)
    }
}

/// 校验 `queryInterface`（严格等于 `kResultOk` 才算拿到接口）。
fn check_query(method: &'static str, code: i32) -> Result<(), HostError> {
    if code != RESULT_OK {
        Err(HostError::CallFailed { method, code })
    } else {
        Ok(())
    }
}

fn check_state_call(method: &'static str, code: i32) -> Result<(), HostError> {
    if code == RESULT_OK
        || code == RESULT_FALSE
        || code == RESULT_NOT_IMPLEMENTED
        || code == RESULT_NOT_IMPLEMENTED_POSIX
    {
        Ok(())
    } else {
        Err(HostError::CallFailed { method, code })
    }
}

/// ⭐ T-FIX-536：`IEditController::setComponentState` 的验收口径。
fn check_component_state(code: i32) -> Result<(), HostError> {
    check_state_call("setComponentState", code)
}

/// 解码 `String128`（UTF-16，遇 NUL 截断，非法序列按 `from_utf16_lossy`）。
fn decode_string128(units: &[u16; 128]) -> String {
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(128);
    String::from_utf16_lossy(&units[..end])
}

/// 解码 `char` 串（遇 NUL 截断，非 UTF-8 字节按丢失替换）。
fn decode_char_str(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// `PFactoryInfo`：452 字节（`vendor` 64＋`url` 256＋`email` 128＋`flags` 4；皆单字节 `char` 串）。
#[repr(C)]
#[derive(Clone, Copy)]
struct PFactoryInfo {
    vendor: [u8; 64],
    url: [u8; 256],
    email: [u8; 128],
    flags: i32,
}

/// `PClassInfo`：116 字节。
#[repr(C)]
#[derive(Clone, Copy)]
struct PClassInfo {
    cid: Tuid,
    cardinality: i32,
    category: [u8; 32],
    name: [u8; 64],
}

/// `PClassInfo2`：440 字节（VST3 SDK `ipluginbase.h` 的 `PClassInfo` 扩展）。
///
/// 字段顺序必须与 SDK 一致：`category@20`、`name@52`、`classFlags@116`、
/// `subCategories@120`、`vendor@248`、`version@312`、`sdkVersion@376`。
#[repr(C)]
#[derive(Clone, Copy)]
struct PClassInfo2 {
    cid: Tuid,
    cardinality: i32,
    category: [u8; 32],
    name: [u8; 64],
    class_flags: u32,
    sub_categories: [u8; 128],
    vendor: [u8; 64],
    version: [u8; 64],
    sdk_version: [u8; 64],
}

/// `IPluginFactory2` 的 IID（VST3 SDK `ipluginbase.h`:
const IPLUGIN_FACTORY2_IID: Tuid = tuid(0x0007_B650, 0xF24B_4C0B, 0xA464_EDB9, 0xF00B_2ABB);

/// 枚举出的一个类（扫描侧内部形状；`sub_categories` 来自 `PClassInfo2`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawClassInfo {
    /// 类标识。
    pub(crate) cid: Tuid,
    /// 类名。
    pub(crate) name: String,
    /// 类类别（通常 `Audio Module Class`）。
    pub(crate) category: String,
    /// `PClassInfo2.subCategories`（`Instrument|Synth`、`Fx|Reverb` 等）。
    pub(crate) sub_categories: String,
}

/// `BusInfo`：276 字节。
#[repr(C)]
#[derive(Clone, Copy)]
struct BusInfo {
    media_type: i32,
    direction: i32,
    channel_count: i32,
    name: [u16; 128],
    bus_type: i32,
    flags: u32,
}

/// `ParameterInfo`：792 字节。
#[repr(C)]
#[derive(Clone, Copy)]
struct ParameterInfoRaw {
    id: u32,
    title: [u16; 128],
    short_title: [u16; 128],
    units: [u16; 128],
    step_count: i32,
    default_normalized: f64,
    unit_id: i32,
    flags: i32,
}

/// `RoutingInfo`：12 字节（`getRoutingInfo` 用，一期不调，只定布局备用）。
#[repr(C)]
#[derive(Clone, Copy)]
struct RoutingInfo {
    media_type: i32,
    bus_index: i32,
    channel: i32,
}

/// `ProcessSetup`：24 字节。
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessSetup {
    process_mode: i32,
    symbolic_sample_size: i32,
    max_samples_per_block: i32,
    _pad: i32,
    sample_rate: f64,
}

/// `AudioBusBuffers` 的声道指针联合（32 位或 64 位浮点，由 `symbolic_sample_size` 决定）。
#[repr(C)]
#[derive(Clone, Copy)]
union ChannelBuffers {
    f32_ptrs: *mut *mut f32,
    f64_ptrs: *mut *mut f64,
}

/// `AudioBusBuffers`：24 字节。
#[repr(C)]
#[derive(Clone, Copy)]
struct AudioBusBuffers {
    num_channels: i32,
    _pad: i32,
    silence_flags: u64,
    channel_buffers: ChannelBuffers,
}

/// `ProcessContext`：112 字节（Steinberg `pluginterfaces/vst/ivstprocesscontext.h`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessContext {
    /// 走带与有效性位（见 `STATE_*` 常量）。
    pub state: u32,
    pub(crate) _pad: u32,
    /// 采样率（Hz）。
    pub sample_rate: f64,
    /// 工程时间（采样帧；ARA 渲染器据此定位 region 内音频）。
    pub project_time_samples: i64,
    /// 系统时间（原型不用，置 0）。
    pub system_time: i64,
    /// 连续时间（原型与工程时间同值）。
    pub continuous_time_samples: i64,
    /// 工程音乐时间（四分音符数）。
    pub project_time_music: f64,
    /// 小节位置（四分音符数；原型与工程音乐时间同值）。
    pub bar_position_music: f64,
    /// 循环起点（四分音符；原型不用，置 0）。
    pub cycle_start_music: f64,
    /// 循环终点（四分音符；原型不用，置 0）。
    pub cycle_end_music: f64,
    /// 速度（BPM）。
    pub tempo: f64,
    /// 拍号分子。
    pub time_sig_numerator: i32,
    /// 拍号分母。
    pub time_sig_denominator: i32,
    /// 和弦调（`Chord.key`；原型不用，置 0）。
    pub chord_key: u8,
    /// 和弦根音（`Chord.root`；原型不用，置 0）。
    pub chord_root: u8,
    /// 和弦掩码（`Chord.chordMask`；原型不用，置 0）。
    pub chord_mask: i16,
    /// SMPTE 子帧偏移（原型不用，置 0）。
    pub smpte_offset_subframes: i32,
    /// 帧率分子（原型不用，置 0）。
    pub frame_rate_numerator: i32,
    /// 帧率分母（原型不用，置 0）。
    pub frame_rate_denominator: i32,
    /// 到下一时钟的采样数（原型不用，置 0）。
    pub samples_to_next_clock: i32,
    pub(crate) _pad2: i32,
}

impl ProcessContext {
    /// 走带播放中（`kPlaying`）。
    pub const STATE_PLAYING: u32 = 1 << 1;
    /// 循环激活（`kCycleActive`；原型不用，仅备查）。
    pub const STATE_CYCLE_ACTIVE: u32 = 1 << 2;
    /// 录音中（`kRecording`；原型不用，仅备查）。
    pub const STATE_RECORDING: u32 = 1 << 3;
    /// 系统时间有效（`kSystemTimeValid`；原型不用，仅备查）。
    pub const STATE_SYSTEM_TIME_VALID: u32 = 1 << 8;
    /// 连续时间有效（`kContTimeValid`；原型不用，仅备查）。
    pub const STATE_CONT_TIME_VALID: u32 = 1 << 9;
    /// 工程音乐时间有效（`kProjectTimeMusicValid`）。
    pub const STATE_PROJECT_TIME_MUSIC_VALID: u32 = 1 << 10;
    /// 小节位置有效（`kBarPositionValid`）。
    pub const STATE_BAR_POSITION_VALID: u32 = 1 << 11;
    /// 循环区间有效（`kCycleValid`；原型不用，仅备查）。
    pub const STATE_CYCLE_VALID: u32 = 1 << 12;
    /// 速度有效（`kTempoValid`）。
    pub const STATE_TEMPO_VALID: u32 = 1 << 13;
    /// 拍号有效（`kTimeSigValid`）。
    pub const STATE_TIME_SIG_VALID: u32 = 1 << 14;
    /// 和弦有效（`kChordValid`；原型不用，仅备查）。
    pub const STATE_CHORD_VALID: u32 = 1 << 15;
    /// SMPTE 有效（`kSmpteValid`；原型不用，仅备查）。
    pub const STATE_SMPTE_VALID: u32 = 1 << 16;
    /// 时钟有效（`kClockValid`；原型不用，仅备查）。
    pub const STATE_CLOCK_VALID: u32 = 1 << 17;
}

/// `ProcessData`：80 字节。
#[repr(C)]
struct ProcessData {
    process_mode: i32,
    symbolic_sample_size: i32,
    num_samples: i32,
    num_inputs: i32,
    num_outputs: i32,
    _pad: i32,
    inputs: *mut AudioBusBuffers,
    outputs: *mut AudioBusBuffers,
    input_parameter_changes: *mut c_void,
    output_parameter_changes: *mut c_void,
    input_events: *mut c_void,
    output_events: *mut c_void,
    process_context: *mut c_void,
}

/// `Event`：48 字节（头 24＋联合 20，尾部补齐至 8 对齐；联合只写 NoteOn／NoteOff，见模块文档）。
#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    bus_index: i32,
    sample_offset: i32,
    ppq_position: f64,
    flags: u16,
    event_type: i16,
    _reserved: u32,
    data: [u8; 20],
}

impl Event {
    /// 写 NoteOn 联合体（`channel` i16＋`pitch` i16＋`length` i32（0＝未知）＋
    fn note_on(channel: u8, pitch: u8, velocity: f32, note_id: i32, offset: u32) -> Self {
        let mut data = [0_u8; 20];
        data[0..2].copy_from_slice(&(channel as i16).to_le_bytes());
        data[2..4].copy_from_slice(&(pitch as i16).to_le_bytes());
        data[8..12].copy_from_slice(&velocity.to_le_bytes());
        data[16..20].copy_from_slice(&note_id.to_le_bytes());
        Self {
            bus_index: 0,
            sample_offset: offset as i32,
            ppq_position: 0.0,
            flags: 0,
            event_type: EVENT_NOTE_ON,
            _reserved: 0,
            data,
        }
    }

    /// 写 NoteOff 联合体（`channel`＋`pitch`＋`velocity`＋`noteId`＋`tuning`）。
    fn note_off(channel: u8, pitch: u8, velocity: f32, note_id: i32, offset: u32) -> Self {
        let mut data = [0_u8; 20];
        data[0..2].copy_from_slice(&(channel as i16).to_le_bytes());
        data[2..4].copy_from_slice(&(pitch as i16).to_le_bytes());
        data[4..8].copy_from_slice(&velocity.to_le_bytes());
        data[8..12].copy_from_slice(&note_id.to_le_bytes());
        Self {
            bus_index: 0,
            sample_offset: offset as i32,
            ppq_position: 0.0,
            flags: 0,
            _reserved: 0,
            event_type: EVENT_NOTE_OFF,
            data,
        }
    }
}

type QueryFn = unsafe extern "system" fn(*mut c_void, *const Tuid, *mut *mut c_void) -> i32;
type RefFn = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct FUnknownVtbl {
    query_interface: QueryFn,
    add_ref: RefFn,
    release: RefFn,
}

/// `IConnectionPoint` 虚表（`FUnknown` 3 项＋`connect`／`disconnect`）。
#[repr(C)]
struct ConnectionPointVtbl {
    base: FUnknownVtbl,
    connect: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    disconnect: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
}

#[repr(C)]
struct PluginFactoryVtbl {
    base: FUnknownVtbl,
    get_factory_info: unsafe extern "system" fn(*mut c_void, *mut PFactoryInfo) -> i32,
    count_classes: unsafe extern "system" fn(*mut c_void) -> i32,
    get_class_info: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo) -> i32,
    create_instance:
        unsafe extern "system" fn(*mut c_void, *const Tuid, *const Tuid, *mut *mut c_void) -> i32,
}

/// `IPluginFactory2` 虚表（`IPluginFactory` 的 7 个槽之后追加 `getClassInfo2`）。
#[repr(C)]
struct PluginFactory2Vtbl {
    base: PluginFactoryVtbl,
    get_class_info_2: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo2) -> i32,
}

#[repr(C)]
struct PluginBaseVtbl {
    base: FUnknownVtbl,
    initialize: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    terminate: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct ComponentVtbl {
    base: PluginBaseVtbl,
    get_controller_class_id: unsafe extern "system" fn(*mut c_void, *mut Tuid) -> i32,
    set_io_mode: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_bus_count: unsafe extern "system" fn(*mut c_void, i32, i32) -> i32,
    get_bus_info: unsafe extern "system" fn(*mut c_void, i32, i32, i32, *mut BusInfo) -> i32,
    get_routing_info:
        unsafe extern "system" fn(*mut c_void, *mut RoutingInfo, *mut RoutingInfo) -> i32,
    activate_bus: unsafe extern "system" fn(*mut c_void, i32, i32, i32, u8) -> i32,
    set_active: unsafe extern "system" fn(*mut c_void, u8) -> i32,
    set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
}

/// `IAudioProcessor` 虚表（⛔ 直接继承 `FUnknown`，不是 `IPluginBase`：见模块文档继承陷阱）。
#[repr(C)]
struct AudioProcessorVtbl {
    base: FUnknownVtbl,
    set_bus_arrangements:
        unsafe extern "system" fn(*mut c_void, *mut u64, i32, *mut u64, i32) -> i32,
    get_bus_arrangement: unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64) -> i32,
    can_process_sample_size: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_latency_samples: unsafe extern "system" fn(*mut c_void) -> u32,
    setup_processing: unsafe extern "system" fn(*mut c_void, *const ProcessSetup) -> i32,
    set_processing: unsafe extern "system" fn(*mut c_void, u8) -> i32,
    process: unsafe extern "system" fn(*mut c_void, *mut ProcessData) -> i32,
    get_tail_samples: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct EditControllerVtbl {
    base: PluginBaseVtbl,
    set_component_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    set_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_state: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_parameter_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_parameter_info: unsafe extern "system" fn(*mut c_void, i32, *mut ParameterInfoRaw) -> i32,
    get_param_string_by_value: unsafe extern "system" fn(*mut c_void, u32, f64, *mut u16) -> i32,
    get_param_value_by_string:
        unsafe extern "system" fn(*mut c_void, u32, *const u16, *mut f64) -> i32,
    normalized_param_to_plain: unsafe extern "system" fn(*mut c_void, u32, f64) -> f64,
    plain_param_to_normalized: unsafe extern "system" fn(*mut c_void, u32, f64) -> f64,
    get_param_normalized: unsafe extern "system" fn(*mut c_void, u32) -> f64,
    set_param_normalized: unsafe extern "system" fn(*mut c_void, u32, f64) -> i32,
    set_component_handler: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    create_view: unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void,
}

#[repr(C)]
struct EventListVtbl {
    base: FUnknownVtbl,
    get_event_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_event: unsafe extern "system" fn(*mut c_void, i32, *mut Event) -> i32,
    add_event: unsafe extern "system" fn(*mut c_void, *const Event) -> i32,
}

/// `IParamValueQueue` 虚表（`FUnknown` 3 项＋参数 id／点数／取点／加点；
#[repr(C)]
struct ParamValueQueueVtbl {
    base: FUnknownVtbl,
    get_parameter_id: unsafe extern "system" fn(*mut c_void) -> u32,
    get_point_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_point: unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut f64) -> i32,
    add_point: unsafe extern "system" fn(*mut c_void, i32, f64, *mut i32) -> i32,
}

/// `IParameterChanges` 虚表（`FUnknown` 3 项＋队列数／取队列／加队列；
#[repr(C)]
struct ParameterChangesVtbl {
    base: FUnknownVtbl,
    get_parameter_count: unsafe extern "system" fn(*mut c_void) -> i32,
    get_parameter_data: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void,
    add_parameter_data: unsafe extern "system" fn(*mut c_void, *const u32, *mut i32) -> *mut c_void,
}

/// `IMidiMapping` 虚表（`FUnknown` 3 项＋`getMidiControllerAssignment`；
#[repr(C)]
struct MidiMappingVtbl {
    base: FUnknownVtbl,
    get_midi_controller_assignment:
        unsafe extern "system" fn(*mut c_void, i32, i16, i16, *mut u32) -> i32,
}

#[repr(C)]
struct BStreamVtbl {
    base: FUnknownVtbl,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
    write: unsafe extern "system" fn(*mut c_void, *const c_void, i32, *mut i32) -> i32,
    seek: unsafe extern "system" fn(*mut c_void, i64, i32, *mut i64) -> i32,
    tell: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32,
}

#[repr(C)]
struct HostApplicationVtbl {
    base: FUnknownVtbl,
    get_name: unsafe extern "system" fn(*mut c_void, *mut u16) -> i32,
    create_instance:
        unsafe extern "system" fn(*mut c_void, *const Tuid, *const Tuid, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct ComponentHandlerVtbl {
    base: FUnknownVtbl,
    begin_edit: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    perform_edit: unsafe extern "system" fn(*mut c_void, u32, f64) -> i32,
    end_edit: unsafe extern "system" fn(*mut c_void, u32) -> i32,
    restart_component: unsafe extern "system" fn(*mut c_void, i32) -> i32,
}

/// 从对象指针读虚表（对象首字段恒为虚表指针，COM 约定）。
unsafe fn vtbl<T>(obj: *mut c_void) -> &'static T {
    // SAFETY: 调用方保证对象有效；虚表指针在对象生命周期内恒有效。
    unsafe { &*(*obj.cast::<*const T>()) }
}

/// `IHostApplication` 的宿主实现：只报名字 `Yeban`，不创建实例。
#[repr(C)]
struct HostApplicationObj {
    vtbl: *const HostApplicationVtbl,
}

impl HostApplicationObj {
    fn new() -> Box<Self> {
        static VTBL: HostApplicationVtbl = HostApplicationVtbl {
            base: FUnknownVtbl {
                query_interface: host_app_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            get_name: host_app_get_name,
            create_instance: host_app_create_instance,
        };
        Box::new(Self { vtbl: &VTBL })
    }
}

/// 宿主对象的 `queryInterface` 公共实现：每个宿主对象必须同时应答
unsafe fn host_object_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
    main_iid: Tuid,
) -> i32 {
    if this.is_null() || iid.is_null() || out.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `iid` 非空且由插件按 COM 约定提供；只读 IID 做比较。
    let iid = unsafe { *iid };
    if iid == FUNKNOWN_IID || iid == main_iid {
        // SAFETY: `out` 非空，是插件提供的写槽。
        unsafe { *out = this };
        RESULT_OK
    } else {
        // SAFETY: `out` 非空；未命中接口时按 COM 约定清零出参。
        unsafe { *out = ptr::null_mut() };
        RESULT_NO_INTERFACE
    }
}

unsafe extern "system" fn host_app_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `HostApplicationObj`。
    unsafe { host_object_query(this, iid, out, IHOST_APPLICATION_IID) }
}

unsafe extern "system" fn component_handler_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `ComponentHandlerObj`。
    unsafe { host_object_query(this, iid, out, ICOMPONENT_HANDLER_IID) }
}

unsafe extern "system" fn event_list_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `HostEventList`。
    unsafe { host_object_query(this, iid, out, IEVENT_LIST_IID) }
}

unsafe extern "system" fn param_queue_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `HostParamValueQueue`。
    unsafe { host_object_query(this, iid, out, IPARAM_VALUE_QUEUE_IID) }
}

unsafe extern "system" fn parameter_changes_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `HostParameterChanges`。
    unsafe { host_object_query(this, iid, out, IPARAMETER_CHANGES_IID) }
}

unsafe extern "system" fn stream_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: 参数原样转交公共实现；`this` 是 `MemoryStream`。
    unsafe { host_object_query(this, iid, out, IBSTREAM_IID) }
}

/// 宿主对象的引用计数：空操作（`Box` 拥有所有权，插件的 `release` 不删对象）。
unsafe extern "system" fn host_noop_ref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn host_app_get_name(this: *mut c_void, name: *mut u16) -> i32 {
    if this.is_null() || name.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    let units: Vec<u16> = "Yeban".encode_utf16().collect();
    // SAFETY: `name` 非空，是插件提供的 String128 写槽（128 个 u16）；写入 5 个单元＋NUL，不越界。
    unsafe {
        ptr::copy_nonoverlapping(units.as_ptr(), name, units.len());
        *name.add(units.len()) = 0;
    }
    RESULT_OK
}

unsafe extern "system" fn host_app_create_instance(
    _this: *mut c_void,
    _cid: *const Tuid,
    _iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    if !out.is_null() {
        // SAFETY: `out` 非空；创建接口不支持时清零出参。
        unsafe { *out = ptr::null_mut() };
    }
    RESULT_NO_INTERFACE
}

/// `IComponentHandler` 的宿主实现：一期无自动化队列，编辑通知全部空操作成功。
#[repr(C)]
struct ComponentHandlerObj {
    vtbl: *const ComponentHandlerVtbl,
}

impl ComponentHandlerObj {
    fn new() -> Box<Self> {
        static VTBL: ComponentHandlerVtbl = ComponentHandlerVtbl {
            base: FUnknownVtbl {
                query_interface: component_handler_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            begin_edit: handler_noop_edit,
            perform_edit: handler_noop_perform,
            end_edit: handler_noop_edit,
            restart_component: handler_noop_restart,
        };
        Box::new(Self { vtbl: &VTBL })
    }
}

unsafe extern "system" fn handler_noop_edit(_this: *mut c_void, _id: u32) -> i32 {
    RESULT_OK
}

unsafe extern "system" fn handler_noop_perform(_this: *mut c_void, _id: u32, _value: f64) -> i32 {
    RESULT_OK
}

unsafe extern "system" fn handler_noop_restart(_this: *mut c_void, _flags: i32) -> i32 {
    RESULT_OK
}

/// 宿主侧事件列表（栈上构造，只在一次 `process` 调用内有效）。
#[repr(C)]
struct HostEventList {
    vtbl: *const EventListVtbl,
    events: *const Event,
    count: i32,
}

impl HostEventList {
    fn new(events: &[Event]) -> Self {
        static VTBL: EventListVtbl = EventListVtbl {
            base: FUnknownVtbl {
                query_interface: event_list_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            get_event_count: event_list_count,
            get_event: event_list_get,
            add_event: event_list_add,
        };
        Self {
            vtbl: &VTBL,
            events: events.as_ptr(),
            count: events.len() as i32,
        }
    }
}

unsafe extern "system" fn event_list_count(this: *mut c_void) -> i32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostEventList`，只读。
    unsafe { (*this.cast::<HostEventList>()).count }
}

unsafe extern "system" fn event_list_get(this: *mut c_void, index: i32, out: *mut Event) -> i32 {
    if this.is_null() || out.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostEventList`，只读。
    let list = unsafe { &*this.cast::<HostEventList>() };
    if index < 0 || index >= list.count || list.events.is_null() {
        return RESULT_FALSE; // `kResultFalse`：越界＝无此事件。
    }
    // SAFETY: 下标已在上文越界检查后，且 `list.events` 非空；`out` 非空且由插件提供。
    unsafe {
        ptr::copy_nonoverlapping(list.events.add(index as usize), out, 1);
    }
    RESULT_OK
}

unsafe extern "system" fn event_list_add(_this: *mut c_void, _event: *const Event) -> i32 {
    RESULT_NOT_IMPLEMENTED
}

/// 参数变化点（宿主侧存储；插件只经 `get_point` 的写槽读到偏移与值，
#[derive(Clone, Copy)]
struct ParamPoint {
    sample_offset: i32,
    value: f64,
}

/// 宿主侧参数值队列（栈上构造，只在一次 `process` 调用内有效）。
#[repr(C)]
struct HostParamValueQueue {
    vtbl: *const ParamValueQueueVtbl,
    param_id: u32,
    points: *const ParamPoint,
    count: i32,
}

impl HostParamValueQueue {
    fn new(param_id: u32, points: &[ParamPoint]) -> Self {
        static VTBL: ParamValueQueueVtbl = ParamValueQueueVtbl {
            base: FUnknownVtbl {
                query_interface: param_queue_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            get_parameter_id: param_queue_id,
            get_point_count: param_queue_count,
            get_point: param_queue_get_point,
            add_point: param_queue_add_point,
        };
        Self {
            vtbl: &VTBL,
            param_id,
            points: points.as_ptr(),
            count: i32::try_from(points.len()).unwrap_or(i32::MAX),
        }
    }
}

unsafe extern "system" fn param_queue_id(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostParamValueQueue`，只读。
    unsafe { (*this.cast::<HostParamValueQueue>()).param_id }
}

unsafe extern "system" fn param_queue_count(this: *mut c_void) -> i32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostParamValueQueue`，只读。
    unsafe { (*this.cast::<HostParamValueQueue>()).count }
}

unsafe extern "system" fn param_queue_get_point(
    this: *mut c_void,
    index: i32,
    sample_offset: *mut i32,
    value: *mut f64,
) -> i32 {
    if this.is_null() || sample_offset.is_null() || value.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostParamValueQueue`，只读。
    let queue = unsafe { &*this.cast::<HostParamValueQueue>() };
    if index < 0 || index >= queue.count || queue.points.is_null() {
        return RESULT_FALSE; // `kResultFalse`：越界＝无此点。
    }
    // SAFETY: 下标已越界检查且 `queue.points` 非空；两写槽均已判非空。
    unsafe {
        let point = &*queue.points.add(index as usize);
        *sample_offset = point.sample_offset;
        *value = point.value;
    }
    RESULT_OK
}

unsafe extern "system" fn param_queue_add_point(
    _this: *mut c_void,
    _sample_offset: i32,
    _value: f64,
    _index: *mut i32,
) -> i32 {
    RESULT_NOT_IMPLEMENTED
}

/// 宿主侧参数变化表（栈上构造，只在一次 `process` 调用内有效）。
#[repr(C)]
struct HostParameterChanges {
    vtbl: *const ParameterChangesVtbl,
    queues: *const HostParamValueQueue,
    count: i32,
}

impl HostParameterChanges {
    fn new(queues: &[HostParamValueQueue]) -> Self {
        static VTBL: ParameterChangesVtbl = ParameterChangesVtbl {
            base: FUnknownVtbl {
                query_interface: parameter_changes_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            get_parameter_count: param_changes_count,
            get_parameter_data: param_changes_get_queue,
            add_parameter_data: param_changes_add_queue,
        };
        Self {
            vtbl: &VTBL,
            queues: queues.as_ptr(),
            count: i32::try_from(queues.len()).unwrap_or(i32::MAX),
        }
    }
}

/// 单参数的参数变化队列（纯所有权数据，无自引用裸指针）。
struct ParamQueueData {
    param_id: u32,
    points: Vec<ParamPoint>,
}

/// 在调用作用域内临时构造 `HostParamValueQueue`／`HostParameterChanges` 视图。
fn with_parameter_changes<R>(queues: &[ParamQueueData], call: impl FnOnce(*mut c_void) -> R) -> R {
    if queues.is_empty() {
        return call(ptr::null_mut());
    }
    let host_queues: Vec<HostParamValueQueue> = queues
        .iter()
        .map(|queue| HostParamValueQueue::new(queue.param_id, &queue.points))
        .collect();
    let mut host_changes = HostParameterChanges::new(&host_queues);
    let ptr = (&mut host_changes) as *mut HostParameterChanges as *mut c_void;
    call(ptr)
}

unsafe extern "system" fn param_changes_count(this: *mut c_void) -> i32 {
    if this.is_null() {
        return 0;
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostParameterChanges`，只读。
    unsafe { (*this.cast::<HostParameterChanges>()).count }
}

unsafe extern "system" fn param_changes_get_queue(this: *mut c_void, index: i32) -> *mut c_void {
    if this.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: `this` 非空，是调用帧内的 `HostParameterChanges`，只读。
    let changes = unsafe { &*this.cast::<HostParameterChanges>() };
    if index < 0 || index >= changes.count || changes.queues.is_null() {
        return ptr::null_mut(); // 越界＝无此队列（nih-plug 的 `upgrade()` 会跳过空指针）。
    }
    // SAFETY: 下标已越界检查且 `changes.queues` 非空；队列地址在 `process` 调用内稳定。
    unsafe { changes.queues.add(index as usize) as *mut c_void }
}

unsafe extern "system" fn param_changes_add_queue(
    _this: *mut c_void,
    _id: *const u32,
    _index: *mut i32,
) -> *mut c_void {
    ptr::null_mut()
}

/// 弯音事件按通道归组为参数变化队列（纯函数：可单测，不进插件）。
fn pitch_bend_queues(
    bends: &[(u8, u32, f64)],
    frames: usize,
    map_channel: &dyn Fn(u8) -> Option<u32>,
) -> Vec<(u32, Vec<(u32, f64)>)> {
    let mut by_channel: std::collections::BTreeMap<u8, Vec<(u32, f64)>> =
        std::collections::BTreeMap::new();
    for (channel, offset, value) in bends {
        if (*offset as usize) >= frames {
            continue;
        }
        by_channel
            .entry(*channel)
            .or_default()
            .push((*offset, *value));
    }
    let mut out = Vec::new();
    for (channel, mut points) in by_channel {
        let Some(param_id) = map_channel(channel) else {
            continue;
        };
        points.sort_by_key(|point| point.0);
        out.push((param_id, points));
    }
    out
}

/// 内存流最大字节上限（64 MiB，防恶意/损坏插件状态写爆宿主内存）。
const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;

/// 内存流（`IBStream` 的宿主实现；栈上构造，只在一次 `getState`／`setState` 内有效）。
#[repr(C)]
struct MemoryStream {
    vtbl: *const BStreamVtbl,
    buf: Vec<u8>,
    pos: usize,
}

impl MemoryStream {
    /// 写捕获流（`getState` 用：空缓冲，插件写）。
    fn capture() -> Self {
        static VTBL: BStreamVtbl = BStreamVtbl {
            base: FUnknownVtbl {
                query_interface: stream_query,
                add_ref: host_noop_ref,
                release: host_noop_ref,
            },
            read: stream_read,
            write: stream_write,
            seek: stream_seek,
            tell: stream_tell,
        };
        Self {
            vtbl: &VTBL,
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// 读恢复流（`setState` 用：`buf` 为状态字节，插件读）。
    fn restore(bytes: &[u8]) -> Self {
        let mut stream = Self::capture();
        stream.buf = bytes.to_vec();
        stream
    }
}

unsafe extern "system" fn stream_read(
    this: *mut c_void,
    buffer: *mut c_void,
    num_bytes: i32,
    out: *mut i32,
) -> i32 {
    if this.is_null() || buffer.is_null() || num_bytes < 0 {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `MemoryStream`。
    let stream = unsafe { &mut *this.cast::<MemoryStream>() };
    let want = num_bytes as usize;
    let have = stream.buf.len().saturating_sub(stream.pos);
    let take = want.min(have);
    if take > 0 {
        // SAFETY: `take` ≤ 剩余字节；`buffer` 非空且由插件提供写槽。
        unsafe {
            ptr::copy_nonoverlapping(
                stream.buf.as_ptr().add(stream.pos),
                buffer.cast::<u8>(),
                take,
            );
        }
    }
    if !out.is_null() {
        // SAFETY: `out` 非空（`IBStream::read` 允许 `numBytesRead == nullptr`）。
        unsafe { *out = i32::try_from(take).unwrap_or(i32::MAX) };
    }
    stream.pos = stream.pos.saturating_add(take);
    RESULT_OK
}

unsafe extern "system" fn stream_write(
    this: *mut c_void,
    buffer: *const c_void,
    num_bytes: i32,
    out: *mut i32,
) -> i32 {
    if this.is_null() || buffer.is_null() || num_bytes < 0 {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `MemoryStream`。
    let stream = unsafe { &mut *this.cast::<MemoryStream>() };
    let want = num_bytes as usize;
    if stream.pos > stream.buf.len() {
        stream.pos = stream.buf.len();
    }
    let Some(end) = stream.pos.checked_add(want) else {
        return RESULT_OUT_OF_MEMORY;
    };
    if end > MAX_STREAM_BYTES {
        return RESULT_OUT_OF_MEMORY;
    }
    if end > stream.buf.len() {
        let grow = end - stream.buf.len();
        if stream.buf.try_reserve(grow).is_err() {
            return RESULT_OUT_OF_MEMORY;
        }
        stream.buf.resize(end, 0);
    }
    if want > 0 {
        // SAFETY: 目标区已按需扩容；`buffer` 非空且由插件提供读槽。
        unsafe {
            ptr::copy_nonoverlapping(
                buffer.cast::<u8>(),
                stream.buf.as_mut_ptr().add(stream.pos),
                want,
            );
        }
    }
    if !out.is_null() {
        // SAFETY: `out` 非空（`IBStream::write` 允许 `numBytesWritten == nullptr`）。
        unsafe { *out = i32::try_from(want).unwrap_or(i32::MAX) };
    }
    stream.pos = end;
    RESULT_OK
}

unsafe extern "system" fn stream_seek(
    this: *mut c_void,
    pos: i64,
    mode: i32,
    out: *mut i64,
) -> i32 {
    if this.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `MemoryStream`。
    let stream = unsafe { &mut *this.cast::<MemoryStream>() };
    let Ok(pos_i64) = i64::try_from(stream.pos) else {
        return RESULT_INVALID_ARGUMENT;
    };
    let Ok(len_i64) = i64::try_from(stream.buf.len()) else {
        return RESULT_INVALID_ARGUMENT;
    };
    let base: i64 = match mode {
        SEEK_SET => 0,
        SEEK_CUR => pos_i64,
        SEEK_END => len_i64,
        _ => return RESULT_NOT_IMPLEMENTED,
    };
    let Some(target) = base.checked_add(pos) else {
        return RESULT_INVALID_ARGUMENT;
    };
    if target < 0 || target > len_i64 {
        return RESULT_INVALID_ARGUMENT;
    }
    stream.pos = target as usize;
    if !out.is_null() {
        // SAFETY: `out` 非空（`IBStream::seek` 允许 `result == nullptr`）。
        unsafe { *out = target };
    }
    RESULT_OK
}

unsafe extern "system" fn stream_tell(this: *mut c_void, out: *mut i64) -> i32 {
    if this.is_null() || out.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    // SAFETY: `this` 非空，是调用帧内的 `MemoryStream`，只读。
    let stream = unsafe { &*this.cast::<MemoryStream>() };
    let Ok(pos_i64) = i64::try_from(stream.pos) else {
        return RESULT_INVALID_ARGUMENT;
    };
    // SAFETY: `out` 非空，是插件提供的 i64 写槽。
    unsafe { *out = pos_i64 };
    RESULT_OK
}

/// `GetPluginFactory` 的函数类型（`SMTG_EXPORT_SYMBOL` 导出，返回工厂指针）。
type GetPluginFactoryFn = unsafe extern "system" fn() -> *mut c_void;

/// 模块内芯（`Arc` 共享：扫描探针要从同一个模块开多个类实例，
struct Vst3ModuleInner {
    #[allow(dead_code)]
    lib: std::mem::ManuallyDrop<Library>,
    factory: *mut c_void,
}

// SAFETY: `lib` 单主拥有（`Arc` 只共享所有权，不共享可变访问）；
// 工厂指针在库生命周期内有效，而实例持 `Arc` 故库活得比实例久。
unsafe impl Send for Vst3ModuleInner {}
// SAFETY: 内芯无可变共享状态（`lib` 永不关闭；`factory` 只读）。
unsafe impl Sync for Vst3ModuleInner {}

/// 一个已打开的 VST3 模块（工厂指针向库借用，⛔ 永不 `release`）。
pub struct Vst3Module {
    inner: std::sync::Arc<Vst3ModuleInner>,
}

impl Vst3Module {
    /// T-FIX-1943：列出工厂里的类（判据/应用侧拿 `Tuid` 用，避免重复 dlopen）。
    pub fn classes(&self) -> Result<Vec<PluginClass>, HostError> {
        inspect_loaded_module(self).map(|(_vendor, classes)| classes)
    }
    /// 打开模块（`dlopen` → `GetPluginFactory` → 工厂指针）。
    pub fn load(path: &str) -> Result<Self, HostError> {
        let lib = Library::open(path)?;
        let symbol = lib
            .symbol("GetPluginFactory")
            .map_err(|_| HostError::FactoryMissing)?;
        // SAFETY: 符号已证实存在；按 SDK 签名调用（无参，返回工厂指针）。
        let factory_fn: GetPluginFactoryFn = unsafe { std::mem::transmute(symbol) };
        // SAFETY: 工厂函数指针来自已验证的 GetPluginFactory 符号；无参调用，返回工厂指针。
        let factory = unsafe { factory_fn() };
        if factory.is_null() {
            return Err(HostError::FactoryMissing);
        }
        Ok(Self {
            inner: std::sync::Arc::new(Vst3ModuleInner {
                lib: std::mem::ManuallyDrop::new(lib),
                factory,
            }),
        })
    }

    /// 读工厂信息（厂商名；失败 ⇒ 空串，不阻塞扫描）。
    fn factory_vendor(&self) -> String {
        // SAFETY: `factory` 是 `load` 证实非空的指针；虚表首字段为工厂虚表。
        let vtbl = unsafe { vtbl::<PluginFactoryVtbl>(self.inner.factory) };
        let mut info = PFactoryInfo {
            vendor: [0; 64],
            url: [0; 256],
            email: [0; 128],
            flags: 0,
        };
        // SAFETY: `info` 是栈上写槽；返回值忽略（厂商名读不到不算失败）。
        let code = unsafe { (vtbl.get_factory_info)(self.inner.factory, &mut info) };
        if code < 0 {
            return String::new();
        }
        decode_char_str(&info.vendor)
    }

    /// 枚举全部类（`countClasses`＋`getClassInfo`；任一失败 ⇒ 空表）。
    pub(crate) fn classes_raw(&self) -> Vec<(Tuid, String, String)> {
        // SAFETY: `factory` 有效；虚表调用按 SDK 签名。
        let vtbl = unsafe { vtbl::<PluginFactoryVtbl>(self.inner.factory) };
        // SAFETY: 工厂指针有效；虚表调用按 SDK 签名。
        let count = unsafe { (vtbl.count_classes)(self.inner.factory) };
        if count < 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for index in 0..count {
            let mut info = PClassInfo {
                cid: TUID_INVALID,
                cardinality: 0,
                category: [0; 32],
                name: [0; 64],
            };
            // SAFETY: 工厂指针有效；虚表调用按 SDK 签名。
            let code = unsafe { (vtbl.get_class_info)(self.inner.factory, index, &mut info) };
            if code < 0 {
                continue;
            }
            out.push((
                info.cid,
                decode_char_str(&info.name),
                decode_char_str(&info.category),
            ));
        }
        out
    }

    /// 枚举全部类并带上 `PClassInfo2.subCategories`（扫描侧静态 kind 初判用）。
    pub(crate) fn classes_raw_detailed(&self) -> Vec<RawClassInfo> {
        // SAFETY: `factory` 有效；虚表调用按 SDK 签名。
        let base_vtbl = unsafe { vtbl::<PluginFactoryVtbl>(self.inner.factory) };
        // SAFETY: 工厂指针有效；虚表调用按 SDK 签名。
        let count = unsafe { (base_vtbl.count_classes)(self.inner.factory) };
        if count < 0 {
            return Vec::new();
        }
        let factory2 = Self::query_interface(self.inner.factory, &IPLUGIN_FACTORY2_IID).ok();
        // SAFETY: `obj` 是 `queryInterface(IPluginFactory2)` 成功返回的有效对象；
        // 其虚表前半是 `IPluginFactory`，尾部追加 `getClassInfo2`。
        let factory2_vtbl = factory2.map(|obj| unsafe { vtbl::<PluginFactory2Vtbl>(obj) });
        let mut out = Vec::new();
        for index in 0..count {
            let mut detailed = PClassInfo2 {
                cid: TUID_INVALID,
                cardinality: 0,
                category: [0; 32],
                name: [0; 64],
                class_flags: 0,
                sub_categories: [0; 128],
                vendor: [0; 64],
                version: [0; 64],
                sdk_version: [0; 64],
            };
            if let Some(factory2_vtbl) = factory2_vtbl {
                // SAFETY: `factory2` 是 `queryInterface` 成功返回的 `IPluginFactory2`；
                // 虚表布局按 SDK（基接口 7 个槽 + getClassInfo2）。
                let code = unsafe {
                    (factory2_vtbl.get_class_info_2)(
                        factory2.expect("factory2_vtbl is Some only when factory2 is Some"),
                        index,
                        &mut detailed,
                    )
                };
                if code >= 0 {
                    out.push(RawClassInfo {
                        cid: detailed.cid,
                        name: decode_char_str(&detailed.name),
                        category: decode_char_str(&detailed.category),
                        sub_categories: decode_char_str(&detailed.sub_categories),
                    });
                    continue;
                }
            }
            let mut v1 = PClassInfo {
                cid: TUID_INVALID,
                cardinality: 0,
                category: [0; 32],
                name: [0; 64],
            };
            // SAFETY: 工厂指针有效；虚表调用按 SDK 签名。
            let code = unsafe { (base_vtbl.get_class_info)(self.inner.factory, index, &mut v1) };
            if code < 0 {
                continue;
            }
            out.push(RawClassInfo {
                cid: v1.cid,
                name: decode_char_str(&v1.name),
                category: decode_char_str(&v1.category),
                sub_categories: String::new(),
            });
        }
        if let Some(obj) = factory2 {
            // SAFETY: `factory2` 与一次成功的 `queryInterface` 配对。
            unsafe { Self::release(obj) };
        }
        out
    }

    /// 创建一个类的实例（`createInstance`，IID 由调用方给）。
    pub(crate) fn create_instance(&self, cid: &Tuid, iid: &Tuid) -> Result<*mut c_void, HostError> {
        // SAFETY: `factory` 有效；`cid`／`iid` 是调用方提供的 16 字节标识。
        let vtbl = unsafe { vtbl::<PluginFactoryVtbl>(self.inner.factory) };
        let mut obj: *mut c_void = ptr::null_mut();
        // SAFETY: 工厂指针有效；虚表调用按 SDK 签名。
        let code = unsafe { (vtbl.create_instance)(self.inner.factory, cid, iid, &mut obj) };
        check_query("createInstance", code)?;
        if obj.is_null() {
            return Err(HostError::CallFailed {
                method: "createInstance",
                code,
            });
        }
        Ok(obj)
    }

    /// `queryInterface`（对象 → 目标接口；严格等于 `kResultOk` 才算拿到）。
    pub(crate) fn query_interface(obj: *mut c_void, iid: &Tuid) -> Result<*mut c_void, HostError> {
        // SAFETY: `obj` 是插件对象指针；虚表首 3 项为 `FUnknown`。
        let vtbl = unsafe { vtbl::<FUnknownVtbl>(obj) };
        let mut out: *mut c_void = ptr::null_mut();
        // SAFETY: 对象指针由调用方保证有效；虚表首 3 项为 FUnknown。
        let code = unsafe { (vtbl.query_interface)(obj, iid, &mut out) };
        check_query("queryInterface", code)?;
        if out.is_null() {
            return Err(HostError::CallFailed {
                method: "queryInterface",
                code,
            });
        }
        Ok(out)
    }

    /// 释放一个 COM 引用（`release` 一次；返回值忽略）。
    unsafe fn release(obj: *mut c_void) {
        // SAFETY: 调用方保证配对；虚表首 3 项为 `FUnknown`。
        let vtbl = unsafe { vtbl::<FUnknownVtbl>(obj) };
        // SAFETY: 对象指针由调用方保证有效；虚表首 3 项为 FUnknown。
        unsafe { (vtbl.release)(obj) };
    }
}

/// `getBusCount` 包装（`component` 指针有效时调用；负值 ⇒ `CallFailed`）。
fn bus_count(component: *mut c_void, media: i32, dir: i32) -> Result<i32, HostError> {
    // SAFETY: 调用方保证 `component` 是组件对象指针。
    let vtbl = unsafe { vtbl::<ComponentVtbl>(component) };
    // SAFETY: `component` 是组件对象指针；虚表调用按 SDK 签名。
    let count = unsafe { (vtbl.get_bus_count)(component, media, dir) };
    if count < 0 {
        return Err(HostError::CallFailed {
            method: "getBusCount",
            code: count,
        });
    }
    Ok(count)
}

/// VST3 实例（`PluginInstance` 的 VST3 实现）。
#[derive(Default)]
struct AudioScratch {
    in_l32: Vec<f32>,
    in_r32: Vec<f32>,
    in_l64: Vec<f64>,
    in_r64: Vec<f64>,
    out_l64: Vec<f64>,
    out_r64: Vec<f64>,
}

/// 把 64 位输出暂存写回 32 位调用方缓冲，并遵守 VST3 `silence_flags`（bit 0/1）。
fn copy_f64_bus_to_f32(
    silence_flags: u64,
    src_l: &[f64],
    src_r: &[f64],
    dst_l: &mut [f32],
    dst_r: &mut [f32],
) {
    if (silence_flags & 1) != 0 {
        dst_l.fill(0.0);
    } else {
        for (dst, src) in dst_l.iter_mut().zip(src_l.iter()) {
            *dst = *src as f32;
        }
    }
    if (silence_flags & 2) != 0 {
        dst_r.fill(0.0);
    } else {
        for (dst, src) in dst_r.iter_mut().zip(src_r.iter()) {
            *dst = *src as f32;
        }
    }
}

/// 32 位输出路径遵守 VST3 `silence_flags`（bit 0/1 置位时清零对应声道）。
fn apply_f32_silence_flags(silence_flags: u64, dst_l: &mut [f32], dst_r: &mut [f32]) {
    if (silence_flags & 1) != 0 {
        dst_l.fill(0.0);
    }
    if (silence_flags & 2) != 0 {
        dst_r.fill(0.0);
    }
}

/// 一个已打开的 VST3 插件实例：持有组件／处理器／控制器指针与宿主对象，
pub struct Vst3Instance {
    #[allow(dead_code)]
    module: std::sync::Arc<Vst3ModuleInner>,
    component: *mut c_void,
    processor: *mut c_void,
    controller: Option<*mut c_void>,
    controller_separate: bool,
    midi_mapping: Option<*mut c_void>,
    bend_skip_logged: bool,
    connection: Option<(*mut c_void, *mut c_void)>,
    #[allow(dead_code)]
    handler: Box<ComponentHandlerObj>,
    #[allow(dead_code)]
    host_app: Box<HostApplicationObj>,
    name: String,
    kind: PluginKind,
    has_audio_in: bool,
    active: bool,
    latency: u32,
    sample_rate: f64,
    max_block: usize,
    /// 激活时插件接受的样本大小（`SAMPLE_32` 或 `SAMPLE_64`；未激活为 0）。
    sample_size: i32,
    /// 累计已处理采样帧，供 `ProcessContext` 上报连续播放时间（防止依赖上下文的 VST3 静音）。
    project_time_samples: i64,
    /// Queued live parameter updates (sent via `IParameterChanges` on next process call).
    pending_param_changes: Vec<(u32, f64)>,
    scratch: AudioScratch,
}

// SAFETY: 实例单主持有；全部插件调用都在持有 `&mut self` 的调用方线程上发生；
// `Drop` 的 `release` 调用线程安全（COM 引用计数本身是原子的）；
// 宿主对象 `Box` 的地址在实例生命周期内稳定。
unsafe impl Send for Vst3Instance {}

// SAFETY: `Sync` 契约（见 `PluginInstance` trait 文档）：进插件的方法一律
// `&mut self`（`render_block` 持 `&mut` 调用，`&` 与 `&mut` 不共存）；
// `&self` 方法（`name`／`is_active`／`latency_samples`）只读 Rust 侧缓存字段，
// ⛔ 不进插件；故跨线程共享 `&` 时插件状态不可能被并发触碰。
unsafe impl Sync for Vst3Instance {}

/// 总线探针粗分类（扫描与加载的乐器判定共用）。
fn classify_kind(event_in: i32, audio_in: i32) -> PluginKind {
    if event_in >= 1 {
        PluginKind::Instrument
    } else if audio_in >= 1 {
        PluginKind::Effect
    } else {
        PluginKind::Unknown
    }
}

/// `PClassInfo2.subCategories` 的静态 kind 初判（`Instrument|Synth`／`Fx|Reverb`）。
fn static_kind_from_subcategories(sub_categories: &str) -> PluginKind {
    let mut instrument = false;
    let mut effect = false;
    for token in sub_categories.split('|') {
        match token.trim().to_ascii_lowercase().as_str() {
            "instrument" => instrument = true,
            "fx" => effect = true,
            _ => {}
        }
    }
    match (instrument, effect) {
        (true, false) => PluginKind::Instrument,
        (false, true) => PluginKind::Effect,
        _ => PluginKind::Unknown,
    }
}

/// 非组件类（控制器／兼容类）：不能以 `IComponent` 身份创建，属 VST3 正常现象，
pub(crate) fn is_non_component_class(category: &str) -> bool {
    category == "Component Controller Class" || category == "Plugin Compatibility Class"
}

impl Vst3Instance {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    /// T-FIX-1943：暴露控制器裸指针给同 crate 的 GUI 编辑器桥接。
    pub(crate) fn controller_ptr(&self) -> Option<*mut c_void> {
        self.controller
    }

    /// Open the native GUI editor for this VST3 plugin instance (macOS, Windows, Linux).
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    pub fn open_editor(&mut self) -> Result<crate::editor::PluginEditor, HostError> {
        crate::editor::open_editor(self.controller_ptr())
    }
    /// Platforms outside macOS/Windows/Linux do not support embedded native plugin editors.
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    pub fn open_editor(&mut self) -> Result<(), HostError> {
        Err(HostError::Other(
            "VST3 native GUI editor is only implemented on macOS, Windows, and Linux".to_owned(),
        ))
    }
    /// 打开一个类并初始化到“可探针”状态（⛔ 不激活：激活要采样率，渲染时才定）。
    pub fn open(module: &Vst3Module, class_id: &Tuid, class_name: &str) -> Result<Self, HostError> {
        let handler = ComponentHandlerObj::new();
        let host_app = HostApplicationObj::new();
        let handler_ptr = (&*handler) as *const ComponentHandlerObj as *mut c_void;
        let host_ptr = (&*host_app) as *const HostApplicationObj as *mut c_void;
        let mut component: *mut c_void = ptr::null_mut();
        let mut component_initialized = false;
        let mut processor: *mut c_void = ptr::null_mut();
        let mut controller: Option<*mut c_void> = None;
        let mut controller_separate = false;
        let mut controller_initialized = false;
        let mut connection: Option<(*mut c_void, *mut c_void)> = None;
        let mut midi_mapping: Option<*mut c_void> = None;
        type OpenOutcome = (PluginKind, bool, Option<*mut c_void>);
        let result = (|| -> Result<OpenOutcome, HostError> {
            component = module.create_instance(class_id, &ICOMPONENT_IID)?;
            // SAFETY: `component` 刚创建有效；虚表为组件虚表。
            let comp_vtbl = unsafe { vtbl::<ComponentVtbl>(component) };
            // `setIoMode` 必须在 `initialize` 之前；个别插件返回
            // `kNotImplemented` 也继续（SDK 允许缺省简单模式）。
            // SAFETY: `component` 是刚创建的组件对象；虚表调用按 SDK 签名。
            let _ = unsafe { (comp_vtbl.set_io_mode)(component, IO_SIMPLE) };
            // SAFETY: `component` 是刚创建的组件对象；虚表调用按 SDK 签名。
            let code = unsafe { (comp_vtbl.base.initialize)(component, host_ptr) };
            check("initialize", code)?;
            component_initialized = true;
            processor = Vst3Module::query_interface(component, &IAUDIO_PROCESSOR_IID)
                .map_err(|_| HostError::InterfaceMissing("IAudioProcessor"))?;
            let event_in = bus_count(component, MEDIA_EVENT, DIR_INPUT)?;
            let audio_in = bus_count(component, MEDIA_AUDIO, DIR_INPUT)?;
            let kind = classify_kind(event_in, audio_in);
            let has_audio_in = audio_in >= 1;
            let mut controller_cid = TUID_INVALID;
            // SAFETY: `component` 是刚创建的组件对象；虚表调用按 SDK 签名。
            let code =
                unsafe { (comp_vtbl.get_controller_class_id)(component, &mut controller_cid) };
            if code == RESULT_TRUE && controller_cid != TUID_INVALID {
                controller = Some(module.create_instance(&controller_cid, &IEDIT_CONTROLLER_IID)?);
            } else {
                controller = Vst3Module::query_interface(component, &IEDIT_CONTROLLER_IID).ok();
            }
            controller_separate = code == RESULT_TRUE && controller_cid != TUID_INVALID;
            let ctrl_to_init = if controller_separate {
                controller
            } else {
                None
            };
            if let Some(ctrl) = ctrl_to_init {
                // SAFETY: `ctrl` 是刚工厂创建的控制器指针。
                let ctrl_vtbl = unsafe { vtbl::<EditControllerVtbl>(ctrl) };
                // SAFETY: `ctrl` 是刚工厂创建的控制器指针；`host_ptr` 由实例拥有。
                let code = unsafe { (ctrl_vtbl.base.initialize)(ctrl, host_ptr) };
                check("controller initialize", code)?;
                controller_initialized = true;
            }
            if let Some(ctrl) = controller {
                // SAFETY: `ctrl` 是刚解析的控制器指针。
                let ctrl_vtbl = unsafe { vtbl::<EditControllerVtbl>(ctrl) };
                // SAFETY: `ctrl` 是刚解析的控制器指针；handler 指针由实例拥有，地址稳定。
                let _ = unsafe { (ctrl_vtbl.set_component_handler)(ctrl, handler_ptr) };
            }
            midi_mapping = controller
                .and_then(|ctrl| Vst3Module::query_interface(ctrl, &IMIDI_MAPPING_IID).ok())
                .or_else(|| Vst3Module::query_interface(component, &IMIDI_MAPPING_IID).ok());
            if let Some(ctrl) = controller {
                let comp_cp = Vst3Module::query_interface(component, &ICONNECTIONPOINT_IID).ok();
                let ctrl_cp = Vst3Module::query_interface(ctrl, &ICONNECTIONPOINT_IID).ok();
                match (comp_cp, ctrl_cp) {
                    (Some(comp_cp), Some(ctrl_cp)) if comp_cp != ctrl_cp => {
                        // SAFETY: 两连接点刚查询有效；虚表首 3 项为 `FUnknown`。
                        let comp_cp_vtbl = unsafe { vtbl::<ConnectionPointVtbl>(comp_cp) };
                        // SAFETY: 同上，控制器连接点刚查询有效。
                        let ctrl_cp_vtbl = unsafe { vtbl::<ConnectionPointVtbl>(ctrl_cp) };
                        // SAFETY: 两连接点刚查询有效；`connect` 只存对端指针并 `addRef`。
                        let _ = unsafe { (comp_cp_vtbl.connect)(comp_cp, ctrl_cp) };
                        // SAFETY: 同上，回连只存对端指针并 `addRef`。
                        let _ = unsafe { (ctrl_cp_vtbl.connect)(ctrl_cp, comp_cp) };
                        connection = Some((comp_cp, ctrl_cp));
                    }
                    (Some(comp_cp), Some(ctrl_cp)) => {
                        // 同一指针（组合式）：不自连，各释放一次。
                        // SAFETY: 两引用刚查询有效，未存入实例。
                        unsafe {
                            Vst3Module::release(comp_cp);
                            Vst3Module::release(ctrl_cp);
                        }
                    }
                    (Some(comp_cp), None) => {
                        // SAFETY: 引用刚查询有效，未存入实例。
                        unsafe { Vst3Module::release(comp_cp) };
                    }
                    (None, Some(ctrl_cp)) => {
                        // SAFETY: 引用刚查询有效，未存入实例。
                        unsafe { Vst3Module::release(ctrl_cp) };
                    }
                    (None, None) => {}
                }
            }
            Ok((kind, has_audio_in, midi_mapping))
        })();
        match result {
            Ok((kind, has_audio_in, midi_mapping)) => Ok(Self {
                module: std::sync::Arc::clone(&module.inner),
                component,
                processor,
                controller,
                controller_separate,
                connection,
                midi_mapping,
                bend_skip_logged: false,
                handler,
                host_app,
                name: class_name.to_owned(),
                kind,
                has_audio_in,
                active: false,
                latency: 0,
                sample_rate: 0.0,
                max_block: 0,
                sample_size: SAMPLE_32,
                project_time_samples: 0,
                pending_param_changes: Vec::new(),
                scratch: AudioScratch::default(),
            }),
            Err(error) => {
                // SAFETY: 逆序撤回已完成的步骤（断开连接 → 释 mapping → 对已 initialize
                // 的分离控制器／组件调 terminate → 释 COM 引用；保留 JUCE `ctrl_cp` 规避）。
                unsafe {
                    if let Some((comp_cp, ctrl_cp)) = connection {
                        let comp_cp_vtbl = vtbl::<ConnectionPointVtbl>(comp_cp);
                        let _ = (comp_cp_vtbl.disconnect)(comp_cp, ctrl_cp);
                        Vst3Module::release(comp_cp);
                    }
                    if let Some(mapping) = midi_mapping {
                        Vst3Module::release(mapping);
                    }
                    if controller_separate
                        && controller_initialized
                        && let Some(ctrl) = controller
                    {
                        let ctrl_vtbl = vtbl::<EditControllerVtbl>(ctrl);
                        let _ = (ctrl_vtbl.base.terminate)(ctrl);
                    }
                    if component_initialized && !component.is_null() {
                        let comp_vtbl = vtbl::<ComponentVtbl>(component);
                        let _ = (comp_vtbl.base.terminate)(component);
                    }
                    if let Some(ctrl) = controller {
                        Vst3Module::release(ctrl);
                    }
                    if !processor.is_null() {
                        Vst3Module::release(processor);
                    }
                    if !component.is_null() {
                        Vst3Module::release(component);
                    }
                }
                Err(error)
            }
        }
    }

    /// 总线探针定的粗分类（扫描与加载的乐器判定用）。
    #[must_use]
    pub fn kind(&self) -> PluginKind {
        self.kind
    }

    /// 某通道、某控制器号的 MIDI 参数 id（`IMidiMapping::getMidiControllerAssignment`）。
    fn midi_controller_param_id(&self, channel: u8, controller: i16) -> Option<u32> {
        let mapping = self.midi_mapping?;
        // SAFETY: `mapping` 是 `open` 时查询到的有效 `IMidiMapping` 指针。
        let vtbl = unsafe { vtbl::<MidiMappingVtbl>(mapping) };
        let mut id: u32 = 0;
        // SAFETY: `mapping` 有效；虚表调用按 SDK 签名。
        let code = unsafe {
            (vtbl.get_midi_controller_assignment)(
                mapping,
                0,
                i16::from(channel),
                controller,
                &mut id,
            )
        };
        if code != RESULT_OK { None } else { Some(id) }
    }

    /// 某通道的弯音参数 id（`IMidiMapping::getMidiControllerAssignment`，
    fn midi_param_id(&self, channel: u8) -> Option<u32> {
        self.midi_controller_param_id(channel, MIDI_CC_PITCH_BEND)
    }

    /// 把 MIDI CC 事件映射为 VST3 `IParameterChanges` 队列（与弯音队列统一合并送入 `process`）。
    fn cc_param_queues(&self, ccs: &[(u8, u32, u8, u8)], frames: usize) -> Vec<ParamQueueData> {
        let queues = midi_cc_queues(ccs, frames, &|channel, controller| {
            self.midi_controller_param_id(channel, i16::from(controller))
        });
        queues
            .into_iter()
            .map(|(param_id, points)| ParamQueueData {
                param_id,
                points: points
                    .into_iter()
                    .map(|(offset, value)| ParamPoint {
                        sample_offset: offset as i32,
                        value,
                    })
                    .collect(),
            })
            .collect()
    }

    /// 从弯音事件装配参数变化队列（纯所有权数据，无自引用裸指针；
    fn bend_param_queues(
        &mut self,
        bends: &[(u8, u32, f64)],
        frames: usize,
    ) -> Vec<ParamQueueData> {
        let bend_queues = pitch_bend_queues(bends, frames, &|channel| self.midi_param_id(channel));
        let kept_points: usize = bend_queues.iter().map(|(_, points)| points.len()).sum();
        if bends.len() > kept_points && !self.bend_skip_logged {
            self.bend_skip_logged = true;
            eprintln!(
                "VST3 宿主：{} 个弯音事件因插件未暴露弯音映射被跳过（实例 `{}`）",
                bends.len() - kept_points,
                self.name
            );
        }
        bend_queues
            .into_iter()
            .map(|(param_id, points)| ParamQueueData {
                param_id,
                points: points
                    .into_iter()
                    .map(|(offset, value)| ParamPoint {
                        sample_offset: offset as i32,
                        value,
                    })
                    .collect(),
            })
            .collect()
    }

    /// 组件对象裸指针（ARA 绑定用：`IPlugInEntryPoint2` 从组件上查；
    #[must_use]
    pub(crate) fn component_ptr(&self) -> *mut c_void {
        self.component
    }

    /// 构造默认有效播放上下文（`RT04 #7`：部分 VST3 收到空 `processContext` 会输出全静音）。
    fn build_process_context(&self) -> ProcessContext {
        let tempo = 120.0;
        let sr = if self.sample_rate > 0.0 {
            self.sample_rate
        } else {
            48_000.0
        };
        let music = (self.project_time_samples as f64 / sr) * (tempo / 60.0);
        ProcessContext {
            state: ProcessContext::STATE_PLAYING
                | ProcessContext::STATE_TEMPO_VALID
                | ProcessContext::STATE_TIME_SIG_VALID
                | ProcessContext::STATE_PROJECT_TIME_MUSIC_VALID
                | ProcessContext::STATE_BAR_POSITION_VALID
                | ProcessContext::STATE_CONT_TIME_VALID,
            _pad: 0,
            sample_rate: sr,
            project_time_samples: self.project_time_samples,
            system_time: 0,
            continuous_time_samples: self.project_time_samples,
            project_time_music: music,
            bar_position_music: (music / 4.0).floor() * 4.0,
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
            tempo,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            chord_key: 0,
            chord_root: 0,
            chord_mask: 0,
            smpte_offset_subframes: 0,
            frame_rate_numerator: 0,
            frame_rate_denominator: 0,
            samples_to_next_clock: 0,
            _pad2: 0,
        }
    }

    /// ARA companion 渲染一快（ARA SDK `VST3RenderBuffer` 同款配方）：
    pub(crate) fn process_ara(
        &mut self,
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
        context: &ProcessContext,
    ) -> Result<(), HostError> {
        if !self.active {
            return Err(HostError::NotActivated);
        }
        if out_l.len() != frames || out_r.len() != frames {
            return Err(HostError::Other(format!(
                "输出片长（{}／{}）≠ 帧数 {frames}",
                out_l.len(),
                out_r.len()
            )));
        }
        if frames > self.max_block {
            return Err(HostError::Other(format!(
                "帧数 {frames} ＞ 激活块上限 {}",
                self.max_block
            )));
        }
        for sample in out_l.iter_mut().chain(out_r.iter_mut()) {
            *sample = 0.0;
        }
        match self.sample_size {
            SAMPLE_32 => {
                let mut channel_ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: u64::MAX,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: channel_ptrs.as_mut_ptr(),
                    },
                };
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: channel_ptrs.as_mut_ptr(),
                    },
                };
                let mut data = ProcessData {
                    process_mode: PROCESS_REALTIME,
                    symbolic_sample_size: SAMPLE_32,
                    num_samples: frames as i32,
                    num_inputs: 1,
                    num_outputs: 1,
                    _pad: 0,
                    inputs: &mut in_bus,
                    outputs: &mut out_bus,
                    input_events: ptr::null_mut(),
                    output_events: ptr::null_mut(),
                    input_parameter_changes: ptr::null_mut(),
                    output_parameter_changes: ptr::null_mut(),
                    process_context: context as *const ProcessContext as *mut c_void,
                };
                // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                // 总线与上下文，插件在 `process` 返回前只用它们。
                unsafe {
                    let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                    check("process", (proc_vtbl.process)(self.processor, &mut data))?;
                }
                apply_f32_silence_flags(out_bus.silence_flags, out_l, out_r);
                Ok(())
            }
            SAMPLE_64 => {
                if self.scratch.in_l64.len() < frames
                    || self.scratch.in_r64.len() < frames
                    || self.scratch.out_l64.len() < frames
                    || self.scratch.out_r64.len() < frames
                {
                    return Err(HostError::Other(format!(
                        "帧数 {frames} ＞ 激活块上限 {}",
                        self.max_block
                    )));
                }
                self.scratch.in_l64[..frames].fill(0.0);
                self.scratch.in_r64[..frames].fill(0.0);
                self.scratch.out_l64[..frames].fill(0.0);
                self.scratch.out_r64[..frames].fill(0.0);
                let mut in_ptrs: [*mut f64; 2] = [
                    self.scratch.in_l64.as_mut_ptr(),
                    self.scratch.in_r64.as_mut_ptr(),
                ];
                let mut out_ptrs: [*mut f64; 2] = [
                    self.scratch.out_l64.as_mut_ptr(),
                    self.scratch.out_r64.as_mut_ptr(),
                ];
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: u64::MAX,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: in_ptrs.as_mut_ptr(),
                    },
                };
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: out_ptrs.as_mut_ptr(),
                    },
                };
                let mut data = ProcessData {
                    process_mode: PROCESS_REALTIME,
                    symbolic_sample_size: SAMPLE_64,
                    num_samples: frames as i32,
                    num_inputs: 1,
                    num_outputs: 1,
                    _pad: 0,
                    inputs: &mut in_bus,
                    outputs: &mut out_bus,
                    input_events: ptr::null_mut(),
                    output_events: ptr::null_mut(),
                    input_parameter_changes: ptr::null_mut(),
                    output_parameter_changes: ptr::null_mut(),
                    process_context: context as *const ProcessContext as *mut c_void,
                };
                // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                // 64 位非重叠暂存总线与上下文，插件在 `process` 返回前只用它们。
                unsafe {
                    let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                    check("process", (proc_vtbl.process)(self.processor, &mut data))?;
                }
                copy_f64_bus_to_f32(
                    out_bus.silence_flags,
                    &self.scratch.out_l64[..frames],
                    &self.scratch.out_r64[..frames],
                    out_l,
                    out_r,
                );
                Ok(())
            }
            _ => Err(HostError::SampleSizeUnsupported),
        }
    }

    /// 停用（`setProcessing(false)`＋`setActive(false)`；未激活时为空操作）。
    fn deactivate_inner(&mut self) {
        if !self.active {
            return;
        }
        // SAFETY: `processor`／`component` 是本实例的有效指针。
        unsafe {
            let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
            let _ = (proc_vtbl.set_processing)(self.processor, 0);
            let comp_vtbl = vtbl::<ComponentVtbl>(self.component);
            let _ = (comp_vtbl.set_active)(self.component, 0);
        }
        self.active = false;
    }
}

impl Drop for Vst3Instance {
    fn drop(&mut self) {
        // 断开连接须在停用之前：JUCE 控制器的 `disconnect` 会访问处理期状态，
        // 停用（`setActive(0)`）后该状态已拆，控制器侧 `disconnect` 段错误
        //（2026-11-03 实测：先停用后断开，第一实例 ok、已渲染实例 crash 于 disc2）。
        // SAFETY: 三指针的配对关系见结构体文档；各 `release` 一次。
        unsafe {
            if let Some((comp_cp, ctrl_cp)) = self.connection {
                let comp_cp_vtbl = vtbl::<ConnectionPointVtbl>(comp_cp);
                let _ = (comp_cp_vtbl.disconnect)(comp_cp, ctrl_cp);
                Vst3Module::release(comp_cp);
            }
        }
        self.deactivate_inner();
        // SAFETY: `terminate` 在 `release` 之前（SDK 顺序）。
        unsafe {
            if let Some(mapping) = self.midi_mapping {
                Vst3Module::release(mapping);
            }
            let comp_vtbl = vtbl::<ComponentVtbl>(self.component);
            let _ = (comp_vtbl.base.terminate)(self.component);
            if let Some(ctrl) = self.controller {
                if self.controller_separate {
                    let ctrl_vtbl = vtbl::<EditControllerVtbl>(ctrl);
                    let _ = (ctrl_vtbl.base.terminate)(ctrl);
                }
                Vst3Module::release(ctrl);
            }
            Vst3Module::release(self.processor);
            Vst3Module::release(self.component);
        }
    }
}

impl PluginInstance for Vst3Instance {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn activate(&mut self, sample_rate: f64, max_block: usize) -> Result<(), HostError> {
        self.deactivate_inner();
        self.project_time_samples = 0;
        // SAFETY: `processor`／`component` 是本实例的有效指针。
        unsafe {
            let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
            let sample_size = if (proc_vtbl.can_process_sample_size)(self.processor, SAMPLE_32)
                == RESULT_TRUE
            {
                SAMPLE_32
            } else if (proc_vtbl.can_process_sample_size)(self.processor, SAMPLE_64) == RESULT_TRUE
            {
                SAMPLE_64
            } else {
                return Err(HostError::SampleSizeUnsupported);
            };
            self.sample_size = sample_size;
            let setup = ProcessSetup {
                process_mode: PROCESS_REALTIME,
                symbolic_sample_size: sample_size,
                max_samples_per_block: max_block as i32,
                _pad: 0,
                sample_rate,
            };
            check(
                "setupProcessing",
                (proc_vtbl.setup_processing)(self.processor, &setup),
            )?;
            let event_in = bus_count(self.component, MEDIA_EVENT, DIR_INPUT)?;
            let audio_in = bus_count(self.component, MEDIA_AUDIO, DIR_INPUT)?;
            self.has_audio_in = audio_in >= 1;
            if event_in == 0 && audio_in == 0 {
                return Err(HostError::Other(
                    "插件类未能判定 kind（既无事件输入又无音频输入），无法激活".to_owned(),
                ));
            }
            let mut out_arr = [ARRANGEMENT_STEREO];
            if audio_in >= 1 {
                let mut in_arr = [ARRANGEMENT_STEREO];
                let _ = (proc_vtbl.set_bus_arrangements)(
                    self.processor,
                    in_arr.as_mut_ptr(),
                    1,
                    out_arr.as_mut_ptr(),
                    1,
                );
                let mut actual_in: u64 = 0;
                check(
                    "getBusArrangement",
                    (proc_vtbl.get_bus_arrangement)(self.processor, DIR_INPUT, 0, &mut actual_in),
                )?;
                if actual_in != ARRANGEMENT_STEREO {
                    return Err(HostError::InputNotStereo);
                }
            } else {
                let _ = (proc_vtbl.set_bus_arrangements)(
                    self.processor,
                    ptr::null_mut(),
                    0,
                    out_arr.as_mut_ptr(),
                    1,
                );
            }
            let mut actual: u64 = 0;
            check(
                "getBusArrangement",
                (proc_vtbl.get_bus_arrangement)(self.processor, DIR_OUTPUT, 0, &mut actual),
            )?;
            if actual != ARRANGEMENT_STEREO {
                return Err(HostError::OutputNotStereo);
            }
            let comp_vtbl = vtbl::<ComponentVtbl>(self.component);
            if event_in >= 1 {
                check(
                    "activateBus",
                    (comp_vtbl.activate_bus)(self.component, MEDIA_EVENT, DIR_INPUT, 0, 1),
                )?;
            }
            if audio_in >= 1 {
                check(
                    "activateBus",
                    (comp_vtbl.activate_bus)(self.component, MEDIA_AUDIO, DIR_INPUT, 0, 1),
                )?;
            }
            check(
                "activateBus",
                (comp_vtbl.activate_bus)(self.component, MEDIA_AUDIO, DIR_OUTPUT, 0, 1),
            )?;
            check("setActive", (comp_vtbl.set_active)(self.component, 1))?;
            check(
                "setProcessing",
                (proc_vtbl.set_processing)(self.processor, 1),
            )?;
            self.latency = (proc_vtbl.get_latency_samples)(self.processor);
        }
        if self.sample_size == SAMPLE_64 {
            self.scratch.in_l32.clear();
            self.scratch.in_r32.clear();
            self.scratch.in_l64.resize(max_block, 0.0);
            self.scratch.in_r64.resize(max_block, 0.0);
            self.scratch.out_l64.resize(max_block, 0.0);
            self.scratch.out_r64.resize(max_block, 0.0);
        } else {
            self.scratch.in_l64.clear();
            self.scratch.in_r64.clear();
            self.scratch.out_l64.clear();
            self.scratch.out_r64.clear();
            if self.has_audio_in {
                self.scratch.in_l32.resize(max_block, 0.0);
                self.scratch.in_r32.resize(max_block, 0.0);
            } else {
                self.scratch.in_l32.clear();
                self.scratch.in_r32.clear();
            }
        }
        self.active = true;
        self.sample_rate = sample_rate;
        self.max_block = max_block;
        Ok(())
    }

    fn deactivate(&mut self) {
        self.deactivate_inner();
    }

    fn latency_samples(&self) -> u32 {
        self.latency
    }

    fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
        let Some(ctrl) = self.controller else {
            return Ok(Vec::new());
        };
        // SAFETY: `ctrl` 是本实例的控制器指针。
        unsafe {
            let vtbl = vtbl::<EditControllerVtbl>(ctrl);
            let count = (vtbl.get_parameter_count)(ctrl);
            if count < 0 {
                return Err(HostError::CallFailed {
                    method: "getParameterCount",
                    code: count,
                });
            }
            let mut out = Vec::new();
            for index in 0..count {
                let mut raw = ParameterInfoRaw {
                    id: 0,
                    title: [0; 128],
                    short_title: [0; 128],
                    units: [0; 128],
                    step_count: 0,
                    default_normalized: 0.0,
                    unit_id: 0,
                    flags: 0,
                };
                check(
                    "getParameterInfo",
                    (vtbl.get_parameter_info)(ctrl, index, &mut raw),
                )?;
                out.push(ParamInfo {
                    id: raw.id,
                    title: decode_string128(&raw.title),
                    short_title: decode_string128(&raw.short_title),
                    units: decode_string128(&raw.units),
                    step_count: raw.step_count,
                    default_normalized: raw.default_normalized,
                    flags: raw.flags,
                });
            }
            Ok(out)
        }
    }

    fn parameter_value(&mut self, id: u32) -> Option<f64> {
        let ctrl = self.controller?;
        // SAFETY: `ctrl` 是本实例的控制器指针；`getParamNormalized` 无错误通道。
        unsafe {
            let vtbl = vtbl::<EditControllerVtbl>(ctrl);
            Some((vtbl.get_param_normalized)(ctrl, id))
        }
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), HostError> {
        let clamped = value.clamp(0.0, 1.0);
        if !clamped.is_finite() {
            return Err(HostError::Other(format!(
                "non-finite parameter value for id {id}"
            )));
        }
        if let Some(ctrl) = self.controller {
            // SAFETY: `ctrl` is this instance's valid controller pointer.
            unsafe {
                let vtbl = vtbl::<EditControllerVtbl>(ctrl);
                let code = (vtbl.set_param_normalized)(ctrl, id, clamped);
                if !self.active {
                    check("setParamNormalized", code)?;
                }
            }
        } else if !self.active {
            return Err(HostError::InterfaceMissing("IEditController"));
        }
        if self.active {
            if let Some(slot) = self
                .pending_param_changes
                .iter_mut()
                .find(|(existing_id, _)| *existing_id == id)
            {
                slot.1 = clamped;
            } else {
                self.pending_param_changes.push((id, clamped));
            }
        }
        Ok(())
    }

    fn save_state(&mut self) -> Result<PluginState, HostError> {
        let mut proc_stream = MemoryStream::capture();
        // SAFETY: 流对象在调用帧内；插件在 `getState` 返回前只用它。
        let proc_ptr = (&mut proc_stream) as *mut MemoryStream as *mut c_void;
        // SAFETY: `component` 是本实例的组件指针；流对象在调用帧内，插件只在 getState 返回前用它。
        let proc_code = unsafe {
            let comp_vtbl = vtbl::<ComponentVtbl>(self.component);
            (comp_vtbl.get_state)(self.component, proc_ptr)
        };
        let processor = match proc_code {
            RESULT_OK => proc_stream.buf.clone(),
            RESULT_FALSE | RESULT_NOT_IMPLEMENTED | RESULT_NOT_IMPLEMENTED_POSIX => Vec::new(),
            code => {
                return Err(HostError::CallFailed {
                    method: "getState",
                    code,
                });
            }
        };
        let mut controller = Vec::new();
        if let Some(ctrl) = self.controller {
            let mut ctrl_stream = MemoryStream::capture();
            let ctrl_ptr = (&mut ctrl_stream) as *mut MemoryStream as *mut c_void;
            // SAFETY: `ctrl` 是本实例的控制器指针；流对象在调用帧内。
            let ctrl_code = unsafe {
                let ctrl_vtbl = vtbl::<EditControllerVtbl>(ctrl);
                (ctrl_vtbl.get_state)(ctrl, ctrl_ptr)
            };
            controller = match ctrl_code {
                RESULT_OK => ctrl_stream.buf.clone(),
                RESULT_FALSE | RESULT_NOT_IMPLEMENTED | RESULT_NOT_IMPLEMENTED_POSIX => Vec::new(),
                code => {
                    return Err(HostError::CallFailed {
                        method: "getState",
                        code,
                    });
                }
            };
        }
        Ok(PluginState {
            processor,
            controller,
        })
    }

    fn restore_state(&mut self, state: &PluginState) -> Result<(), HostError> {
        if !state.processor.is_empty() {
            let mut proc_stream = MemoryStream::restore(&state.processor);
            let proc_ptr = (&mut proc_stream) as *mut MemoryStream as *mut c_void;
            // SAFETY: `component` 是本实例的组件指针；流对象在调用帧内，插件只在 setState 返回前用它。
            unsafe {
                let comp_vtbl = vtbl::<ComponentVtbl>(self.component);
                check_state_call("setState", (comp_vtbl.set_state)(self.component, proc_ptr))?;
            }
        }
        if let Some(ctrl) = self.controller {
            let mut comp_stream = MemoryStream::restore(&state.processor);
            let comp_ptr = (&mut comp_stream) as *mut MemoryStream as *mut c_void;
            // SAFETY: `ctrl` 是本实例的控制器指针；流对象在调用帧内。
            unsafe {
                let ctrl_vtbl = vtbl::<EditControllerVtbl>(ctrl);
                check_component_state((ctrl_vtbl.set_component_state)(ctrl, comp_ptr))?;
                if !state.controller.is_empty() {
                    let mut ctrl_stream = MemoryStream::restore(&state.controller);
                    let ctrl_ptr = (&mut ctrl_stream) as *mut MemoryStream as *mut c_void;
                    check_state_call("setState", (ctrl_vtbl.set_state)(ctrl, ctrl_ptr))?;
                }
            }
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
        if !self.active {
            return Err(HostError::NotActivated);
        }
        if self.kind == PluginKind::Effect {
            return Err(HostError::Other(
                "效果器实例不能走乐器 process 路径（须用 process_audio）".to_owned(),
            ));
        }
        if out_l.len() != frames || out_r.len() != frames {
            return Err(HostError::Other(format!(
                "输出片长（{}／{}）≠ 帧数 {frames}",
                out_l.len(),
                out_r.len()
            )));
        }
        if frames > self.max_block {
            return Err(HostError::Other(format!(
                "帧数 {frames} ＞ 激活块上限 {}",
                self.max_block
            )));
        }
        let mut vst_events = Vec::with_capacity(events.len());
        let mut bends: Vec<(u8, u32, f64)> = Vec::new();
        let mut ccs: Vec<(u8, u32, u8, u8)> = Vec::new();
        for event in events {
            if (event.sample_offset as usize) >= frames {
                continue; // 越界事件丢弃（调用方应保证窗口内；不响亮失败是为容错）。
            }
            match event.kind {
                MidiEventKind::NoteOn {
                    channel,
                    pitch,
                    velocity,
                    note_id,
                } => vst_events.push(Event::note_on(
                    channel,
                    pitch,
                    velocity,
                    note_id,
                    event.sample_offset,
                )),
                MidiEventKind::NoteOff {
                    channel,
                    pitch,
                    velocity,
                    note_id,
                } => vst_events.push(Event::note_off(
                    channel,
                    pitch,
                    velocity,
                    note_id,
                    event.sample_offset,
                )),
                MidiEventKind::PitchBend { channel, value } => {
                    bends.push((channel, event.sample_offset, value));
                }
                MidiEventKind::ControlChange {
                    channel,
                    controller,
                    value,
                } => {
                    ccs.push((channel, event.sample_offset, controller, value));
                }
            }
        }
        vst_events.sort_by_key(|event| {
            (
                event.sample_offset,
                if event.event_type == EVENT_NOTE_OFF {
                    0
                } else {
                    1
                },
            )
        });
        let mut event_list = HostEventList::new(&vst_events);
        let event_ptr = (&mut event_list) as *mut HostEventList as *mut c_void;
        let mut bend_queues = self.bend_param_queues(&bends, frames);
        if !ccs.is_empty() {
            let cc_queues = self.cc_param_queues(&ccs, frames);
            for cc_queue in cc_queues {
                if let Some(existing) = bend_queues
                    .iter_mut()
                    .find(|q| q.param_id == cc_queue.param_id)
                {
                    existing.points.extend(cc_queue.points);
                    existing.points.sort_by_key(|p| p.sample_offset);
                } else {
                    bend_queues.push(cc_queue);
                }
            }
            bend_queues.sort_by_key(|q| q.param_id);
        }
        if !self.pending_param_changes.is_empty() {
            let pending = std::mem::take(&mut self.pending_param_changes);
            for (param_id, value) in pending {
                if let Some(existing) = bend_queues.iter_mut().find(|q| q.param_id == param_id) {
                    existing.points.push(ParamPoint {
                        sample_offset: 0,
                        value,
                    });
                    existing.points.sort_by_key(|p| p.sample_offset);
                } else {
                    bend_queues.push(ParamQueueData {
                        param_id,
                        points: vec![ParamPoint {
                            sample_offset: 0,
                            value,
                        }],
                    });
                }
            }
            bend_queues.sort_by_key(|q| q.param_id);
        }
        match self.sample_size {
            SAMPLE_32 => {
                let mut in_ptrs: [*mut f32; 2] = if self.has_audio_in {
                    if self.scratch.in_l32.len() < frames || self.scratch.in_r32.len() < frames {
                        return Err(HostError::Other(format!(
                            "帧数 {frames} ＞ 激活块上限 {}",
                            self.max_block
                        )));
                    }
                    self.scratch.in_l32[..frames].fill(0.0);
                    self.scratch.in_r32[..frames].fill(0.0);
                    [
                        self.scratch.in_l32.as_mut_ptr(),
                        self.scratch.in_r32.as_mut_ptr(),
                    ]
                } else {
                    [ptr::null_mut(), ptr::null_mut()]
                };
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0x3,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: in_ptrs.as_mut_ptr(),
                    },
                };
                let mut channel_ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: channel_ptrs.as_mut_ptr(),
                    },
                };
                with_parameter_changes(&bend_queues, |param_changes_ptr| {
                    let mut process_context = self.build_process_context();
                    let mut data = ProcessData {
                        process_mode: PROCESS_REALTIME,
                        symbolic_sample_size: SAMPLE_32,
                        num_samples: frames as i32,
                        num_inputs: i32::from(self.has_audio_in),
                        num_outputs: 1,
                        _pad: 0,
                        inputs: if self.has_audio_in {
                            &mut in_bus
                        } else {
                            ptr::null_mut()
                        },
                        outputs: &mut out_bus,
                        input_events: event_ptr,
                        output_events: ptr::null_mut(),
                        input_parameter_changes: param_changes_ptr,
                        output_parameter_changes: ptr::null_mut(),
                        process_context: &mut process_context as *mut ProcessContext as *mut c_void,
                    };
                    // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                    // 总线与事件列表，插件在 `process` 返回前只用它们。
                    unsafe {
                        let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                        check("process", (proc_vtbl.process)(self.processor, &mut data))
                    }
                })?;
                self.project_time_samples = self.project_time_samples.saturating_add(frames as i64);
                apply_f32_silence_flags(out_bus.silence_flags, out_l, out_r);
                Ok(())
            }
            SAMPLE_64 => {
                if self.scratch.out_l64.len() < frames || self.scratch.out_r64.len() < frames {
                    return Err(HostError::Other(format!(
                        "帧数 {frames} ＞ 激活块上限 {}",
                        self.max_block
                    )));
                }
                let mut in_ptrs: [*mut f64; 2] = if self.has_audio_in {
                    if self.scratch.in_l64.len() < frames || self.scratch.in_r64.len() < frames {
                        return Err(HostError::Other(format!(
                            "帧数 {frames} ＞ 激活块上限 {}",
                            self.max_block
                        )));
                    }
                    self.scratch.in_l64[..frames].fill(0.0);
                    self.scratch.in_r64[..frames].fill(0.0);
                    [
                        self.scratch.in_l64.as_mut_ptr(),
                        self.scratch.in_r64.as_mut_ptr(),
                    ]
                } else {
                    [ptr::null_mut(), ptr::null_mut()]
                };
                self.scratch.out_l64[..frames].fill(0.0);
                self.scratch.out_r64[..frames].fill(0.0);
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0x3,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: in_ptrs.as_mut_ptr(),
                    },
                };
                let mut channel_ptrs: [*mut f64; 2] = [
                    self.scratch.out_l64.as_mut_ptr(),
                    self.scratch.out_r64.as_mut_ptr(),
                ];
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: channel_ptrs.as_mut_ptr(),
                    },
                };
                with_parameter_changes(&bend_queues, |param_changes_ptr| {
                    let mut process_context = self.build_process_context();
                    let mut data = ProcessData {
                        process_mode: PROCESS_REALTIME,
                        symbolic_sample_size: SAMPLE_64,
                        num_samples: frames as i32,
                        num_inputs: i32::from(self.has_audio_in),
                        num_outputs: 1,
                        _pad: 0,
                        inputs: if self.has_audio_in {
                            &mut in_bus
                        } else {
                            ptr::null_mut()
                        },
                        outputs: &mut out_bus,
                        input_events: event_ptr,
                        output_events: ptr::null_mut(),
                        input_parameter_changes: param_changes_ptr,
                        output_parameter_changes: ptr::null_mut(),
                        process_context: &mut process_context as *mut ProcessContext as *mut c_void,
                    };
                    // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                    // 64 位暂存总线与事件列表，插件在 `process` 返回前只用它们。
                    unsafe {
                        let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                        check("process", (proc_vtbl.process)(self.processor, &mut data))
                    }
                })?;
                self.project_time_samples = self.project_time_samples.saturating_add(frames as i64);
                copy_f64_bus_to_f32(
                    out_bus.silence_flags,
                    &self.scratch.out_l64[..frames],
                    &self.scratch.out_r64[..frames],
                    out_l,
                    out_r,
                );
                Ok(())
            }
            _ => Err(HostError::SampleSizeUnsupported),
        }
    }

    fn process_audio(
        &mut self,
        events: &[MidiEvent],
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if !self.active {
            return Err(HostError::NotActivated);
        }
        if self.kind != PluginKind::Effect {
            return Err(HostError::NotAnEffect(
                "乐器实例没有音频输入总线，不能走效果器 process_audio 路径".to_owned(),
            ));
        }
        let frames = out_l.len();
        if in_l.len() != frames || in_r.len() != frames || out_r.len() != frames {
            return Err(HostError::Other(format!(
                "效果器片长不对（入 {}／{}，出 {}／{}）",
                in_l.len(),
                in_r.len(),
                out_l.len(),
                out_r.len()
            )));
        }
        if frames > self.max_block {
            return Err(HostError::Other(format!(
                "帧数 {frames} ＞ 激活块上限 {}",
                self.max_block
            )));
        }
        let bends: Vec<(u8, u32, f64)> = events
            .iter()
            .filter_map(|event| match event.kind {
                MidiEventKind::PitchBend { channel, value } => {
                    Some((channel, event.sample_offset, value))
                }
                _ => None,
            })
            .collect();
        let mut bend_queues = self.bend_param_queues(&bends, frames);
        if !self.pending_param_changes.is_empty() {
            let pending = std::mem::take(&mut self.pending_param_changes);
            for (param_id, value) in pending {
                if let Some(existing) = bend_queues.iter_mut().find(|q| q.param_id == param_id) {
                    existing.points.push(ParamPoint {
                        sample_offset: 0,
                        value,
                    });
                    existing.points.sort_by_key(|p| p.sample_offset);
                } else {
                    bend_queues.push(ParamQueueData {
                        param_id,
                        points: vec![ParamPoint {
                            sample_offset: 0,
                            value,
                        }],
                    });
                }
            }
            bend_queues.sort_by_key(|q| q.param_id);
        }
        match self.sample_size {
            SAMPLE_32 => {
                // 输入指针：VST3 契约里输入与输出片分离时插件 ⛔ 不得写输入；
                // 本方法只在输入／输出片分离的前提下被调用（见 trait 文档）。
                // SAFETY: `in_l`／`in_r` 在调用帧内有效；插件在 `process` 返回前只读它们。
                let mut in_ptrs: [*mut f32; 2] =
                    [in_l.as_ptr() as *mut f32, in_r.as_ptr() as *mut f32];
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: in_ptrs.as_mut_ptr(),
                    },
                };
                let mut out_ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f32_ptrs: out_ptrs.as_mut_ptr(),
                    },
                };
                with_parameter_changes(&bend_queues, |param_changes_ptr| {
                    let mut process_context = self.build_process_context();
                    let mut data = ProcessData {
                        process_mode: PROCESS_REALTIME,
                        symbolic_sample_size: SAMPLE_32,
                        num_samples: frames as i32,
                        num_inputs: 1,
                        num_outputs: 1,
                        _pad: 0,
                        inputs: &mut in_bus,
                        outputs: &mut out_bus,
                        input_events: ptr::null_mut(),
                        output_events: ptr::null_mut(),
                        input_parameter_changes: param_changes_ptr,
                        output_parameter_changes: ptr::null_mut(),
                        process_context: &mut process_context as *mut ProcessContext as *mut c_void,
                    };
                    // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                    // 总线，插件在 `process` 返回前只用它们。
                    unsafe {
                        let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                        check("process", (proc_vtbl.process)(self.processor, &mut data))
                    }
                })?;
                self.project_time_samples = self.project_time_samples.saturating_add(frames as i64);
                apply_f32_silence_flags(out_bus.silence_flags, out_l, out_r);
                Ok(())
            }
            SAMPLE_64 => {
                if self.scratch.in_l64.len() < frames
                    || self.scratch.in_r64.len() < frames
                    || self.scratch.out_l64.len() < frames
                    || self.scratch.out_r64.len() < frames
                {
                    return Err(HostError::Other(format!(
                        "帧数 {frames} ＞ 激活块上限 {}",
                        self.max_block
                    )));
                }
                for (dst, src) in self.scratch.in_l64[..frames].iter_mut().zip(in_l.iter()) {
                    *dst = f64::from(*src);
                }
                for (dst, src) in self.scratch.in_r64[..frames].iter_mut().zip(in_r.iter()) {
                    *dst = f64::from(*src);
                }
                self.scratch.out_l64[..frames].fill(0.0);
                self.scratch.out_r64[..frames].fill(0.0);
                let mut in_ptrs: [*mut f64; 2] = [
                    self.scratch.in_l64.as_mut_ptr(),
                    self.scratch.in_r64.as_mut_ptr(),
                ];
                let mut in_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: in_ptrs.as_mut_ptr(),
                    },
                };
                let mut out_ptrs: [*mut f64; 2] = [
                    self.scratch.out_l64.as_mut_ptr(),
                    self.scratch.out_r64.as_mut_ptr(),
                ];
                let mut out_bus = AudioBusBuffers {
                    num_channels: 2,
                    _pad: 0,
                    silence_flags: 0,
                    channel_buffers: ChannelBuffers {
                        f64_ptrs: out_ptrs.as_mut_ptr(),
                    },
                };
                with_parameter_changes(&bend_queues, |param_changes_ptr| {
                    let mut process_context = self.build_process_context();
                    let mut data = ProcessData {
                        process_mode: PROCESS_REALTIME,
                        symbolic_sample_size: SAMPLE_64,
                        num_samples: frames as i32,
                        num_inputs: 1,
                        num_outputs: 1,
                        _pad: 0,
                        inputs: &mut in_bus,
                        outputs: &mut out_bus,
                        input_events: ptr::null_mut(),
                        output_events: ptr::null_mut(),
                        input_parameter_changes: param_changes_ptr,
                        output_parameter_changes: ptr::null_mut(),
                        process_context: &mut process_context as *mut ProcessContext as *mut c_void,
                    };
                    // SAFETY: `processor` 是本实例的有效指针；`data` 指向调用帧内的
                    // 64 位非重叠暂存总线，插件在 `process` 返回前只用它们。
                    unsafe {
                        let proc_vtbl = vtbl::<AudioProcessorVtbl>(self.processor);
                        check("process", (proc_vtbl.process)(self.processor, &mut data))
                    }
                })?;
                self.project_time_samples = self.project_time_samples.saturating_add(frames as i64);
                copy_f64_bus_to_f32(
                    out_bus.silence_flags,
                    &self.scratch.out_l64[..frames],
                    &self.scratch.out_r64[..frames],
                    out_l,
                    out_r,
                );
                Ok(())
            }
            _ => Err(HostError::SampleSizeUnsupported),
        }
    }
}

/// 扫描一个已加载模块：枚举类，并逐个实例化探针定 `kind`（失败的类记 `error`，不中断）。
pub(crate) fn inspect_loaded_module(
    module: &Vst3Module,
) -> Result<(String, Vec<PluginClass>), HostError> {
    let vendor = module.factory_vendor();
    let raw = module.classes_raw_detailed();
    if raw.is_empty() {
        return Err(HostError::ClassNotFound("工厂没有登记任何类".to_owned()));
    }
    let mut classes = Vec::new();
    for class in raw {
        let RawClassInfo {
            cid,
            name,
            category,
            sub_categories,
        } = class;
        let static_kind = static_kind_from_subcategories(&sub_categories);
        let non_component = is_non_component_class(&category);
        if non_component {
            classes.push(PluginClass {
                id: cid,
                name,
                category,
                non_component: true,
                kind: PluginKind::Unknown,
                error: Some(NON_COMPONENT_SKIP_REASON.to_owned()),
            });
            continue;
        }
        match Vst3Instance::open(module, &cid, &name) {
            Ok(instance) => classes.push(PluginClass {
                id: cid,
                name,
                category,
                non_component: false,
                kind: instance.kind(),
                error: None,
            }),
            Err(error) => classes.push(PluginClass {
                id: cid,
                name,
                category,
                non_component: false,
                kind: static_kind,
                error: Some(error.to_string()),
            }),
        }
    }
    Ok((vendor, classes))
}

/// 将 MIDI CC `(channel, sample_offset, controller, value)` 经 `IMidiMapping` 映射为
/// 确定性排序的 `(param_id, Vec<(sample_offset, normalized_value)>)` 队列。
#[must_use]
pub fn midi_cc_queues(
    ccs: &[(u8, u32, u8, u8)],
    frames: usize,
    resolve: &dyn Fn(u8, u8) -> Option<u32>,
) -> Vec<(u32, Vec<(u32, f64)>)> {
    if ccs.is_empty() || frames == 0 {
        return Vec::new();
    }
    let last = frames.saturating_sub(1) as u32;
    let mut grouped: std::collections::BTreeMap<u32, Vec<(u32, f64)>> =
        std::collections::BTreeMap::new();
    for &(channel, offset, controller, value) in ccs {
        let Some(param_id) = resolve(channel & 0x0F, controller & 0x7F) else {
            continue;
        };
        let norm = (f64::from(value.min(127)) / 127.0).clamp(0.0, 1.0);
        grouped
            .entry(param_id)
            .or_default()
            .push((offset.min(last), norm));
    }
    for points in grouped.values_mut() {
        points.sort_by_key(|(offset, _)| *offset);
    }
    grouped.into_iter().collect()
}

#[cfg(test)]
mod vst3_midi_cc_tests {
    use super::midi_cc_queues;

    #[test]
    fn midi_cc_queues_maps_normalizes_and_orders_deterministically() {
        let ccs = vec![
            (0_u8, 64_u32, 1_u8, 127_u8),
            (0_u8, 16_u32, 1_u8, 0_u8),
            (1_u8, 32_u32, 64_u8, 64_u8),
            (0_u8, 10_u32, 99_u8, 50_u8),
            (0_u8, 999_u32, 11_u8, 127_u8),
        ];
        let queues = midi_cc_queues(&ccs, 128, &|ch, cc| match (ch, cc) {
            (0, 1) => Some(1001),
            (1, 64) => Some(2064),
            (0, 11) => Some(1011),
            _ => None,
        });
        assert_eq!(queues.len(), 3);
        assert_eq!(queues[0].0, 1001);
        assert_eq!(queues[0].1, vec![(16, 0.0), (64, 1.0)]);
        assert_eq!(queues[1].0, 1011);
        assert_eq!(queues[1].1, vec![(127, 1.0)]);
        assert_eq!(queues[2].0, 2064);
        assert!((queues[2].1[0].1 - (64.0 / 127.0)).abs() < 1e-12);
    }
}

#[cfg(test)]
mod pclassinfo2_layout_tests {
    use std::mem::{offset_of, size_of};

    use super::{PClassInfo2, decode_char_str};

    #[test]
    fn pclassinfo2_field_offsets_match_vst3_sdk() {
        assert_eq!(size_of::<PClassInfo2>(), 440);
        assert_eq!(offset_of!(PClassInfo2, cid), 0);
        assert_eq!(offset_of!(PClassInfo2, cardinality), 16);
        assert_eq!(offset_of!(PClassInfo2, category), 20);
        assert_eq!(offset_of!(PClassInfo2, name), 52);
        assert_eq!(offset_of!(PClassInfo2, class_flags), 116);
        assert_eq!(offset_of!(PClassInfo2, sub_categories), 120);
        assert_eq!(offset_of!(PClassInfo2, vendor), 248);
        assert_eq!(offset_of!(PClassInfo2, version), 312);
        assert_eq!(offset_of!(PClassInfo2, sdk_version), 376);
    }

    #[test]
    fn pclassinfo2_reads_sdk_written_raw_buffer() {
        let mut raw = [0_u8; 440];
        raw[16..20].copy_from_slice(&1_i32.to_ne_bytes());
        raw[20..38].copy_from_slice(b"Audio Module Class");
        raw[52..57].copy_from_slice(b"Dexed");
        raw[116..120].copy_from_slice(&0x0102_0304_u32.to_ne_bytes());
        raw[120..136].copy_from_slice(b"Instrument|Synth");
        raw[248..264].copy_from_slice(b"Digital Suburban");
        raw[312..317].copy_from_slice(b"1.1.1");
        raw[376..381].copy_from_slice(b"3.7.0");
        // SAFETY: `raw` 是 440 字节缓冲区，`PClassInfo2` 是 repr(C) 440 字节；
        // read_unaligned 按 SDK 布局逐字段复制，不要求缓冲区 4 字节对齐。
        let info = unsafe { std::ptr::read_unaligned(raw.as_ptr().cast::<PClassInfo2>()) };
        assert_eq!(info.cardinality, 1);
        assert_eq!(decode_char_str(&info.category), "Audio Module Class");
        assert_eq!(decode_char_str(&info.name), "Dexed");
        assert_eq!(info.class_flags, 0x0102_0304);
        assert_eq!(decode_char_str(&info.sub_categories), "Instrument|Synth");
        assert_eq!(decode_char_str(&info.vendor), "Digital Suburban");
        assert_eq!(decode_char_str(&info.version), "1.1.1");
        assert_eq!(decode_char_str(&info.sdk_version), "3.7.0");
    }
}
