//! 宿主公共类型：接口标识、事件、参数、描述符、状态容器与实例 trait。

use crate::error::HostError;

/// VST3 类型唯一标识（16 字节）。
pub type Tuid = [u8; 16];

/// 由 4 个 u32 拼成 `Tuid`，字节序按 SDK `INLINE_UID` 的平台 ABI。
#[must_use]
pub const fn tuid(a: u32, b: u32, c: u32, d: u32) -> Tuid {
    let mut be = [0_u8; 16];
    be[0] = (a >> 24) as u8;
    be[1] = (a >> 16) as u8;
    be[2] = (a >> 8) as u8;
    be[3] = a as u8;
    be[4] = (b >> 24) as u8;
    be[5] = (b >> 16) as u8;
    be[6] = (b >> 8) as u8;
    be[7] = b as u8;
    be[8] = (c >> 24) as u8;
    be[9] = (c >> 16) as u8;
    be[10] = (c >> 8) as u8;
    be[11] = c as u8;
    be[12] = (d >> 24) as u8;
    be[13] = (d >> 16) as u8;
    be[14] = (d >> 8) as u8;
    be[15] = d as u8;
    if cfg!(windows) {
        [
            be[3], be[2], be[1], be[0], be[5], be[4], be[7], be[6], be[8], be[9], be[10], be[11],
            be[12], be[13], be[14], be[15],
        ]
    } else {
        be
    }
}

/// `FUnknown` 的 IID（与 COM `IUnknown` 同值）。
pub const FUNKNOWN_IID: Tuid = tuid(0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046);

/// `Vst::IComponent` 的 IID（`vst/ivstcomponent.h` 的 `DECLARE_CLASS_IID` 原文）。
pub const ICOMPONENT_IID: Tuid = tuid(0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802);

/// `Vst::IAudioProcessor` 的 IID（`vst/ivstaudioprocessor.h` 原文）。
pub const IAUDIO_PROCESSOR_IID: Tuid = tuid(0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D);

/// `Vst::IEditController` 的 IID（`vst/ivsteditcontroller.h` 原文）。
pub const IEDIT_CONTROLLER_IID: Tuid = tuid(0xDCD7_BBE3, 0x7742_448D, 0xA874_AACC, 0x979C_759E);

/// `Vst::IMidiMapping` 的 IID（`vst/ivsteditcontroller.h` 的 `DECLARE_CLASS_IID` 原文；
pub const IMIDI_MAPPING_IID: Tuid = tuid(0xDF0F_F9F7, 0x49B7_4669, 0xB63A_B732, 0x7ADB_F5E5);

/// `IConnectionPoint`（`pluginterfaces/base/iconnectionpoint.h` 原文；字节取自
pub const ICONNECTIONPOINT_IID: Tuid = tuid(0x70A4_156F, 0x6E6E_4026, 0x9891_48BF, 0xAA60_D8D1);

/// `Vst::IHostApplication`（`vst/ivsthostapplication.h` 原文）。
pub const IHOST_APPLICATION_IID: Tuid = tuid(0x58E5_95CC, 0xDB2D_4969, 0x8B6A_AF8C, 0x36A6_64E5);

/// `Vst::IComponentHandler`（`vst/ivsteditcontroller.h` 原文）。
pub const ICOMPONENT_HANDLER_IID: Tuid = tuid(0x93A0_BEA3, 0x0BD0_45DB, 0x8E89_0B0C, 0xC1E4_6AC6);

/// `Vst::IEventList`（`vst/ivstevents.h` 原文）。
pub const IEVENT_LIST_IID: Tuid = tuid(0x3A2C_4214, 0x3463_49FE, 0xB2C4_F397, 0xB969_5A44);

/// `Vst::IParamValueQueue`（`vst/ivstparameterchanges.h` 原文）。
pub const IPARAM_VALUE_QUEUE_IID: Tuid = tuid(0x0126_3A18, 0xED07_4F6F, 0x98C9_D356, 0x4686_F9BA);

/// `Vst::IParameterChanges`（`vst/ivstparameterchanges.h` 原文）。
pub const IPARAMETER_CHANGES_IID: Tuid = tuid(0xA477_9663, 0x0BB6_4A56, 0xB443_84A8, 0x466F_EB9D);

/// `IBStream`（`base/ibstream.h` 原文）。
pub const IBSTREAM_IID: Tuid = tuid(0xC3BF_6EA2, 0x3099_4752, 0x9B6B_F990, 0x1EE3_3E9B);

/// `tresult` 成功（`kResultOk`）。
pub const RESULT_OK: i32 = 0;

/// `tresult` 真（`kResultTrue`）。注意 SDK 原文：`kResultTrue == kResultOk == 0`，
pub const RESULT_TRUE: i32 = 0;

/// `tresult` 假（`kResultFalse`）。
pub const RESULT_FALSE: i32 = 1;

/// `tresult` 无接口（`kNoInterface`）。
pub const RESULT_NO_INTERFACE: i32 = -1;

/// `tresult` 未实现（`kNotImplemented`，`0x80004001`）。
pub const RESULT_NOT_IMPLEMENTED: i32 = 0x8000_4001_u32 as i32;

/// Non-COM `kNotImplemented` (`3`) returned by some Steinberg VST3 builds on `getState`/`setState`.
pub const RESULT_NOT_IMPLEMENTED_POSIX: i32 = 3;

/// `tresult` 参数非法（`kInvalidArgument`／COM `E_INVALIDARG`，`0x80070057`）。
pub const RESULT_INVALID_ARGUMENT: i32 = 0x8007_0057_u32 as i32;

/// `tresult` 内存不足（`kOutOfMemory`／COM `E_OUTOFMEMORY`，`0x8007000E`）。
pub const RESULT_OUT_OF_MEMORY: i32 = 0x8007_000E_u32 as i32;

/// 全零 TUID（`FUID::isValid` 的否定：全零＝无效类标识）。
pub const TUID_INVALID: Tuid = [0_u8; 16];

/// 把 `Tuid` 写成 32 位十六进制（小写，无分隔符；诊断与 `plugin_id` 的 CID 拼法用）。
#[must_use]
pub fn tuid_hex(id: &Tuid) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 把 32 位十六进制串解析回 `Tuid`（[`tuid_hex`] 的逆；子进程探测协议用）。
#[must_use]
pub fn tuid_from_hex(hex: &str) -> Tuid {
    let mut id = TUID_INVALID;
    let bytes = hex.as_bytes();
    if bytes.len() != 32 {
        return id;
    }
    let mut buf = [0_u8; 16];
    for (i, slot) in buf.iter_mut().enumerate() {
        let hi = match (bytes[2 * i] as char).to_digit(16) {
            Some(v) => v as u8,
            None => return TUID_INVALID,
        };
        let lo = match (bytes[2 * i + 1] as char).to_digit(16) {
            Some(v) => v as u8,
            None => return TUID_INVALID,
        };
        *slot = (hi << 4) | lo;
    }
    id = buf;
    id
}

/// 一期宿主发给插件的 MIDI 事件（只含音符 on／off；CC 一期不发，见 ADR-0069 D7）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiEvent {
    /// 块内偏移（帧；`0..frames`）。
    pub sample_offset: u32,
    /// 事件体。
    pub kind: MidiEventKind,
}

/// 音符事件体。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiEventKind {
    /// 音符开：`note_id` 在一次渲染里唯一（调度下标），off 必须带同一个 `note_id`。
    NoteOn {
        /// MIDI 通道（0..=15）。
        channel: u8,
        /// MIDI 音高（0..=127）。
        pitch: u8,
        /// 力度（0.0..=1.0）。
        velocity: f32,
        /// 音符标识（调度下标）。
        note_id: i32,
    },
    /// 音符关。
    NoteOff {
        /// MIDI 通道（0..=15）。
        channel: u8,
        /// MIDI 音高（0..=127）。
        pitch: u8,
        /// 释音力度（0.0..=1.0；多数插件忽略）。
        velocity: f32,
        /// 与对应 NoteOn 相同的 `note_id`。
        note_id: i32,
    },
    /// 弯音：不走 VST3 事件表，经每块参数变化通道送达（见 `vst3.rs` 的通道装配；
    PitchBend {
        /// MIDI 通道（0..=15）。
        channel: u8,
        /// 归一化弯音值（0.0..=1.0；0.5＝中心）。
        value: f64,
    },
    /// 连续控制器（MIDI CC 0..=127）。
    ControlChange {
        /// MIDI 通道（0..=15）。
        channel: u8,
        /// 控制器编号（0..=127）。
        controller: u8,
        /// 控制器值（0..=127）。
        value: u8,
    },
}

/// 插件参数的一条描述（来自控制器 `getParameterInfo`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    /// 参数标识（`ParamID`，u32）。
    pub id: u32,
    /// 标题（UTF-16 解码，丢失字符按 `from_utf16_lossy`）。
    pub title: String,
    /// 短标题。
    pub short_title: String,
    /// 单位串（可为空）。
    pub units: String,
    /// 离散步数（0＝连续）。
    pub step_count: i32,
    /// 缺省归一化值（0.0..=1.0）。
    pub default_normalized: f64,
    /// 标志（`ParameterFlags`；bit 0＝`kCanAutomate`）。
    pub flags: i32,
}

impl ParamInfo {
    /// 是否可自动化（`kCanAutomate`，bit 0）。
    #[must_use]
    pub const fn can_automate(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// 插件类的粗分类（扫描与加载时的乐器判定用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    /// 乐器（可当轨音源）。
    Instrument,
    /// 效果器（可装载并实时接链执行：VST3 见 `vst3_live.rs`，CLAP 见 `clap_live.rs`）。
    Effect,
    /// 未能判定（实例化失败等）。
    Unknown,
}

/// 控制器／兼容类跳过原因的中文源串（T-FIX-819）：扫描行 `error` 原样带它，
/// 界面侧以此串为 msgid 查九语词表（T-FIX-2021451），两边共用同一定义防漂移。
pub const NON_COMPONENT_SKIP_REASON: &str = "控制器／兼容类：不作组件实例化（VST3 正常现象）";

/// 工厂里的一个类（扫描枚举结果）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginClass {
    /// 类标识（`PClassInfo.cid`）。
    pub id: Tuid,
    /// 类名（`PClassInfo.name`，`char` 串）。
    pub name: String,
    /// 类别（`PClassInfo.category`，恒为 `"Audio Module Class"` 的插件类）。
    pub category: String,
    /// 是否是控制器／兼容类（T-FIX-819）：这类只能以 `IEditController` 或兼容
    pub non_component: bool,
    /// 粗分类（实例化探针的结论；模块级枚举失败时为 `Unknown`）。
    pub kind: PluginKind,
    /// 该类实例化／探针失败的原因（`None`＝探针通过）。
    pub error: Option<String>,
}

/// 一个插件模块的扫描描述（`yeban_scan_plugins` 的一行）。
///
/// 格式（VST3／CLAP）由 `path` 的扩展名决定，不另设字段：本描述只回答“哪个模块、
/// 有哪些类”，装载门按扩展名分流（见 [`crate::host::Host::validate_plugin_path`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDescriptor {
    /// 模块路径（`.vst3` 包路径、`.clap` 文件或动态库路径；`stub:` 桩不在扫描里出现）。
    pub path: String,
    /// 厂商名（`PFactoryInfo.vendor`，UTF-16 解码；读不到为空串）。
    pub vendor: String,
    /// 工厂里的类表。
    pub classes: Vec<PluginClass>,
    /// 模块级失败原因（打不开／无工厂／无类时 `Some`，此时 `classes` 为空）。
    pub error: Option<String>,
    /// ARA 能力（模块含 `ARA Main Factory Class` 时 `Some`；扫描的 ARA 列）。
    pub ara: Option<crate::ara::AraFactoryInfo>,
}

impl PluginDescriptor {
    /// 该模块是否可用（模块级无失败，且至少有一个类探针通过）。
    #[must_use]
    pub fn usable(&self) -> bool {
        self.error.is_none() && self.classes.iter().any(|class| class.error.is_none())
    }
}

/// 插件状态容器（一期格式，见 ADR-0069 D9）。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PluginState {
    /// 处理器状态字节（`IComponent::getState` 原样）。
    pub processor: Vec<u8>,
    /// 控制器状态字节（`IEditController::getState` 原样；无控制器时为空）。
    pub controller: Vec<u8>,
}

impl PluginState {
    /// 容器 magic。
    pub const MAGIC: [u8; 8] = *b"YBPGST01";
    /// 容器版本。
    pub const VERSION: u32 = 1;

    /// 编码成容器字节。
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.processor.len() + self.controller.len());
        out.extend_from_slice(&Self::MAGIC);
        out.extend_from_slice(&Self::VERSION.to_le_bytes());
        out.extend_from_slice(&(self.processor.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.processor);
        out.extend_from_slice(&(self.controller.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.controller);
        out
    }

    /// 从容器字节解码（长度／magic／版本逐项校验，⛔ 不信任输入长度）。
    pub fn decode(bytes: &[u8]) -> Result<Self, HostError> {
        let read_u32 = |at: usize| -> Result<u32, HostError> {
            bytes
                .get(at..at + 4)
                .and_then(|slice| slice.try_into().ok())
                .map(u32::from_le_bytes)
                .ok_or_else(|| {
                    HostError::StateCorrupt(format!(
                        "容器在偏移 {at} 处截断（总长 {}）",
                        bytes.len()
                    ))
                })
        };
        if bytes.len() < 16 || bytes[..8] != Self::MAGIC {
            return Err(HostError::StateCorrupt("magic 不是 YBPGST01".to_owned()));
        }
        let version = read_u32(8)?;
        if version != Self::VERSION {
            return Err(HostError::StateCorrupt(format!("版本 {version} 不是 1")));
        }
        let proc_len = read_u32(12)? as usize;
        let proc_start: usize = 16;
        let proc_end = proc_start.saturating_add(proc_len);
        let ctrl_len_at = proc_end;
        let ctrl_len = read_u32(ctrl_len_at)? as usize;
        let ctrl_start = ctrl_len_at + 4;
        let ctrl_end = ctrl_start.saturating_add(ctrl_len);
        if ctrl_end != bytes.len() {
            return Err(HostError::StateCorrupt(format!(
                "长度对不上（控制器段尾 {ctrl_end} ≠ 总长 {}）",
                bytes.len()
            )));
        }
        Ok(Self {
            processor: bytes[proc_start..proc_end].to_vec(),
            controller: bytes[ctrl_start..ctrl_end].to_vec(),
        })
    }
}

/// 一期宿主的插件实例（格式无关的 trait；VST3 实例与测试桩都实现它）。
pub trait PluginInstance: Send + Sync {
    /// 显示名（VST3＝类名；桩＝`stub:` 标识）。
    fn name(&self) -> &str;

    /// 是否已激活（`activate` 之后为真，`deactivate` 之后为假）。
    fn is_active(&self) -> bool;

    /// 激活：`setupProcessing`＋`setActive(true)`＋`setProcessing(true)`。
    fn activate(&mut self, sample_rate: f64, max_block: usize) -> Result<(), HostError>;

    /// 停用：`setProcessing(false)`＋`setActive(false)`（未激活时为空操作）。
    fn deactivate(&mut self);

    /// 插件上报的处理延迟（采样点；`getLatencySamples`，激活后读）。
    fn latency_samples(&self) -> u32;

    /// 参数表（控制器枚举；无控制器时为空）。
    fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError>;

    /// 读一个参数的归一化值（无控制器时为 `None`；`getParamNormalized` 本身
    fn parameter_value(&mut self, id: u32) -> Option<f64>;

    /// 直接设一个参数的归一化值（⛔ 仅停用态可用：激活态调用返回
    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), HostError>;

    /// 保存状态（两段 `getState`，见 ADR-0069 D9）。
    fn save_state(&mut self) -> Result<PluginState, HostError>;

    /// 恢复状态（处理器 `setState` → 控制器 `setComponentState` → 控制器 `setState`）。
    fn restore_state(&mut self, state: &PluginState) -> Result<(), HostError>;

    /// 渲染一块：事件按块内偏移发给插件，输出写进左右声道片（长度必须等于 `frames`）。
    fn process(
        &mut self,
        events: &[MidiEvent],
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError>;

    /// 效果器渲染一块：立体声输入 → 立体声输出（长度必须等于 `frames`）。
    fn process_audio(
        &mut self,
        events: &[MidiEvent],
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        let _ = (events, in_l, in_r, out_l, out_r);
        Err(HostError::NotAnEffect(
            "该实例不是效果器（process_audio 只有效果器实现）".to_owned(),
        ))
    }
}
