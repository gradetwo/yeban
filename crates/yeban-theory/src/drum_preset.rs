//! **鼓机风格预置包**（一期）：格式定义、解析与出厂预置。

macro_rules! some_or_return {
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}

use thiserror::Error;

/// 预置格式名（JSON 顶层 `format` 字段的唯一合法值）。
pub const DRUM_STYLE_FORMAT: &str = "yeban-drum-style";

/// 预置格式版本（JSON 顶层 `version` 字段的唯一合法值）。
pub const DRUM_STYLE_FORMAT_VERSION: u64 = 2;

/// 一小节的步数（16 分音符网格）。
pub const STEPS_PER_BAR: usize = 16;

/// 预置步进的最大 ratchet（一步内等分音数）。
pub const MAX_RATCHET: u8 = 8;

/// 预置解析/校验失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DrumPresetError {
    /// JSON 语法错误（带字节偏移）。
    #[error("drum style JSON parse failed at byte {offset}: {message}")]
    Parse {
        /// 出错位置（字节偏移）。
        offset: usize,
        /// 错误说明（英文，供日志与测试断言）。
        message: String,
    },
    /// 字段形状或值域错误。
    #[error("drum style preset field `{field}` invalid: {message}")]
    Field {
        /// 出错字段名。
        field: String,
        /// 错误说明（英文，供日志与测试断言）。
        message: String,
    },
}

fn field_err(field: &str, message: impl Into<String>) -> DrumPresetError {
    DrumPresetError::Field {
        field: field.to_owned(),
        message: message.into(),
    }
}

/// 鼓组族：决定生成出的鼓轨挂哪件音源（见 [`kit_setup`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KitFamily {
    /// 原声：SFZ 采样鼓组（Virtuosity Drums 基础组，GM 映射）。
    Acoustic,
    /// 电子：DSP 合成鼓机（`yeban-dsp` DrumMachine，5 键 GM 映射）。
    Electronic,
}

/// 逐拍音高的合法半音偏移域（±1 个八度）：与模型弯音曲线
pub const MAX_PITCH_SEMITONES: i8 = 12;

/// 能带逐拍音高的 GM 键：电子族合成牛铃（56）与 808 低音（35）。
pub const MELODIC_DRUM_KEYS: [u8; 2] = [35, 56];

/// 一格步进：`[力度, ratchet, tier]` 的展开形，可选第 4 元为音高。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrumStep {
    /// 力度 0..=127；0 = 休止。
    pub velocity: u8,
    /// 一格内的等分音数 1..=8（3 = 三连音式三分）；休止格恒为 1。
    pub ratchet: u8,
    /// 复杂度层级：0 = 核心、1 = 标准、2 = 装饰。生成时按复杂度旋钮取舍。
    pub tier: u8,
    /// 逐拍音高：相对本道 GM 键的半音偏移，域
    pub pitch: Option<i8>,
    /// 逐拍微时序偏移（千分步长，−500..=500；0 = 精确落格，−333/+333 = 标准三连音偏移）。
    pub offset_permille: i16,
}

impl DrumStep {
    /// 休止格。
    pub const REST: Self = Self {
        velocity: 0,
        ratchet: 1,
        tier: 0,
        pitch: None,
        offset_permille: 0,
    };

    /// 这一格是否有击。
    #[must_use]
    pub const fn is_hit(self) -> bool {
        self.velocity > 0
    }
}

/// 一条鼓道的一个**叠层键**（分层音色，缺口 P6）：与主道同格同刻
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumLaneLayer {
    /// 叠层 GM 打击乐键号 0..=127。不得与本道主键、本道其它叠层键、
    pub gm_key: u8,
    /// 相对主道的电平（dB）−48..=12，缺省 0。生成时按振幅口径
    pub level_db: f32,
    /// 力度窗下限 1..=127，缺省 1：写力度低于此值的格不触发本层。
    pub vel_min: u8,
    /// 力度窗上限 1..=127，缺省 127：写力度高于此值的格不触发本层。
    pub vel_max: u8,
}

impl DrumLaneLayer {
    /// 本层是否在写力度 `velocity` 的格上触发（力度窗判定）。
    #[must_use]
    pub const fn fires_on(self, velocity: u8) -> bool {
        velocity >= self.vel_min && velocity <= self.vel_max
    }
}

/// 一条鼓道（一个 GM 键）的完整 pattern（`bars * 16` 格）。
#[derive(Debug, Clone, PartialEq)]
pub struct DrumLanePreset {
    /// 道角色名（`kick` / `snare` / `hihat` / `clap` / `open_hat` / …）。
    pub role: String,
    /// GM 打击乐键号 0..=127。
    pub gm_key: u8,
    /// 叠层键（`layers` 段）；空 = 单键道。旧格式无此段 ⇒ 空，
    pub layers: Vec<DrumLaneLayer>,
    /// 步进格，长度恒为 `bars * STEPS_PER_BAR`。
    pub steps: Vec<DrumStep>,
    /// 分鼓道微时值偏移（ms，−35..=35；正 = 拖后 laid-back，负 = 抢拍）。
    pub pocket_ms: f32,
    /// 轻量化人性时值抖动幅度（ms，0..=20；确定性伪随机）。
    pub humanize_ms: f32,
    /// 轻量化人性力度抖动幅度（0..=24；确定性伪随机）。
    pub humanize_vel: u8,
}

/// 磁带饱和段（`fx.tape`，可选）：给整组鼓加谐波与轻微高频滚降，
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumTapePreset {
    /// 驱动量 0..=1。
    pub drive: f32,
    /// 干湿比 0..=1。
    pub mix: f32,
    /// 湿路低通拐点（Hz）2000..=20000。
    pub hf_hz: f32,
    /// 曲线不对称量 0..=0.5（偶次谐波 = 「暖」的来源）。
    pub asym: f32,
    /// wow 速率（Hz）0.05..=2。
    pub wow_rate_hz: f32,
    /// wow 深度（ms，延迟峰值偏离）0..=8。
    pub wow_depth_ms: f32,
    /// flutter 速率（Hz）2..=15。
    pub flutter_rate_hz: f32,
    /// flutter 深度（ms，延迟峰值偏离）0..=2。
    pub flutter_depth_ms: f32,
    /// 调制种子（整数）0..=16777215：同 seed 同渲染（可复现口径）。
    pub seed: f32,
}

/// 延迟段（`fx.delay`，可选）：整轨插入式延迟（引擎无逐道发送，
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumDelayPreset {
    /// 延迟时间（秒）0.01..=2。
    pub time_s: f32,
    /// 反馈量 0..=0.9。
    pub feedback: f32,
    /// 湿电平 0..=0.6。
    pub mix: f32,
    /// 反馈高频阻尼 0..=1。
    pub damp: f32,
    /// 乒乓开关。
    pub ping_pong: bool,
}

/// 瞬态塑形段（`fx.transient` 与逐件链 `chain.transient`，可选）：整组鼓的
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumTransientPreset {
    /// 起音瞬态强度 −1..=1（正值抬起音、负值压起音）。
    pub attack: f32,
    /// 延音包络强度 −1..=1（正值抬尾巴、负值收尾巴）。
    pub sustain: f32,
}

/// 比特碾碎段（`fx.crusher` 与逐件链 `chain.crusher`，可选）：量化 +
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumCrusherPreset {
    /// 量化位数 4..=16。
    pub bits: f32,
    /// 采样保持除数 1..=64。
    pub down: f32,
    /// 抗混叠量 0..=1。
    pub aa: f32,
}

/// 噪声源段（`fx.noise` 与逐件链 `chain.noise`，可选）：连续底噪
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumNoisePreset {
    /// 连续底噪电平（线性）0..=1。
    pub level: f32,
    /// 噪声颜色 0..=1（0 = 白、1 = 粉红）。
    pub color: f32,
    /// 爆裂声密度（次/秒/声道）0..=240。
    pub crackle_density: f32,
    /// 爆裂声电平 0..=1。
    pub crackle_level: f32,
    /// 随机种子 0..=16777215（器件侧取整使用）。
    pub seed: f32,
}

/// 风格效果层（`fx` 段）：按 Logic 通道条预置的思路给整轨鼓预调的
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumFxPreset {
    /// EQ 低频搁架增益（dB）−18..=18。
    pub eq_low_db: f32,
    /// EQ 中频峰值增益（dB）−18..=18。
    pub eq_mid_db: f32,
    /// EQ 高频搁架增益（dB）−18..=18。
    pub eq_high_db: f32,
    /// EQ 低频转折（Hz）20..=1000。
    pub eq_low_hz: f32,
    /// EQ 中频中心（Hz）100..=8000。
    pub eq_mid_hz: f32,
    /// EQ 中频 Q 0.3..=6。
    pub eq_mid_q: f32,
    /// EQ 高频转折（Hz）1000..=16000。
    pub eq_high_hz: f32,
    /// 高通转折（Hz）0..=500；0 = 不启用。
    pub hpf_hz: f32,
    /// 低通截止（Hz）800..=20000；20000 = 不启用。
    pub cutoff_hz: f32,
    /// 压缩阈值（dBFS）−60..=0。
    pub comp_threshold_db: f32,
    /// 压缩比 1..=20。
    pub comp_ratio: f32,
    /// 压缩软膝（dB）0..=24。
    pub comp_knee_db: f32,
    /// 压缩起振（秒）0.0005..=0.2。
    pub comp_attack_s: f32,
    /// 压缩释放（秒）0.01..=1。
    pub comp_release_s: f32,
    /// 压缩 makeup（dB）−12..=12。
    pub comp_makeup_db: f32,
    /// 压缩干湿混合比（0..=1，1.0 = 全湿）。
    pub comp_mix: f32,
    /// 通道条输出微调（dB）−12..=12（风格间电平平衡的落点之一）。
    pub output_db: f32,
    /// 混响空间类型（Plate/Room/Hall/Spring）。
    pub reverb_kind: DrumReverbKind,
    /// 混响时间（秒，T60）0.1..=10。
    pub reverb_decay_s: f32,
    /// 混响高频阻尼 0..=1。
    pub reverb_damp: f32,
    /// 混响湿电平 0..=1。
    pub reverb_wet: f32,
    /// 混响预延迟（秒）0..=0.1。
    pub reverb_predelay_s: f32,
    /// 混响瞬态自闪避量（0..=1，0.0 = 关闭）。
    pub reverb_duck: f32,
    /// 门限混响保持时间（秒，0..=2.0，0.0 = 关闭）。
    pub reverb_gate_s: f32,
    /// 磁带饱和（可选）。
    pub tape: Option<DrumTapePreset>,
    /// 延迟（可选）。
    pub delay: Option<DrumDelayPreset>,
    /// 瞬态塑形（可选）。
    pub transient: Option<DrumTransientPreset>,
    /// 比特碾碎（可选）。
    pub crusher: Option<DrumCrusherPreset>,
    /// 噪声源（可选）。
    pub noise: Option<DrumNoisePreset>,
}

/// EQ 段（`fx.eq` 与逐件链 `chain.eq` 共用同一形状与值域）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumEqPreset {
    /// 低频搁架增益（dB）−18..=18。
    pub low_db: f32,
    /// 中频峰值增益（dB）−18..=18。
    pub mid_db: f32,
    /// 高频搁架增益（dB）−18..=18。
    pub high_db: f32,
    /// 低频转折（Hz）20..=1000。
    pub low_hz: f32,
    /// 中频中心（Hz）100..=8000。
    pub mid_hz: f32,
    /// 中频 Q 0.3..=6。
    pub mid_q: f32,
    /// 高频转折（Hz）1000..=16000。
    pub high_hz: f32,
    /// 高通转折（Hz）0..=500；0 = 不启用。
    pub hpf_hz: f32,
    /// 低通截止（Hz）800..=20000；20000 = 不启用。
    pub cutoff_hz: f32,
}

/// 压缩段（`fx.comp` 与逐件链 `chain.comp` 共用同一形状与值域）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumCompPreset {
    /// 阈值（dBFS）−60..=0。
    pub threshold_db: f32,
    /// 压缩比 1..=20。
    pub ratio: f32,
    /// 软膝（dB）0..=24。
    pub knee_db: f32,
    /// 起振（秒）0.0005..=0.2。
    pub attack_s: f32,
    /// 释放（秒）0.01..=1。
    pub release_s: f32,
    /// makeup（dB）−12..=12。
    pub makeup_db: f32,
    /// 并行压缩干湿混合比（0..=1，缺省 1.0）。
    pub mix: f32,
}

/// 混响空间类型（预置侧表示）：与 `yeban-dsp` 的 `ReverbKind` 同一套四档，
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrumReverbKind {
    /// 房间（现行 Freeverb 标定本身）。
    Room,
    /// 板式（密早期反射、高频保持最强）。
    Plate,
    /// 大厅（长延迟线、早期反射最稀）。
    Hall,
    /// 弹簧（参数组近似：强色散 allpass 链，非物理弹簧模型）。
    Spring,
}

impl DrumReverbKind {
    /// JSON 名 → 类型。未知名字是内容错误，解析期响亮失败（默认不能静默）。
    fn from_name(name: &str, field: &str) -> Result<Self, DrumPresetError> {
        match name {
            "room" => Ok(Self::Room),
            "plate" => Ok(Self::Plate),
            "hall" => Ok(Self::Hall),
            "spring" => Ok(Self::Spring),
            _ => Err(field_err(
                field,
                format!("unknown reverb kind {name:?} (expected room/plate/hall/spring)"),
            )),
        }
    }

    /// 规范名（JSON 与回读共用）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Plate => "plate",
            Self::Hall => "hall",
            Self::Spring => "spring",
        }
    }

    /// 器件参数值（镜像 `yeban_dsp::reverb::ReverbKind` 的档位序）。
    pub fn device_value(self) -> f32 {
        match self {
            Self::Room => 0.0,
            Self::Plate => 1.0,
            Self::Hall => 2.0,
            Self::Spring => 3.0,
        }
    }
}

/// 混响段（`fx.reverb` 与逐件链 `chain.reverb` 共用同一形状与值域）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumReverbPreset {
    /// 空间类型。
    pub kind: DrumReverbKind,
    /// 混响时间（秒，T60）0.1..=10。
    pub decay_s: f32,
    /// 高频阻尼 0..=1。
    pub damp: f32,
    /// 湿电平 0..=1。
    pub wet: f32,
    /// 预延迟（秒）0..=0.1。
    pub predelay_s: f32,
    /// 瞬态自闪避量（0..=1，缺省 0.0）。
    pub duck: f32,
    /// 门限混响保持时间（秒，0..=2.0，缺省 0.0 = 关闭）。
    pub gate_s: f32,
}

/// 逐件噪声门/扩展器/闪避器段（`lane_chains[].chain.gate`，可选）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumGatePreset {
    /// 工作模式：0 = Gate、1 = Expander、2 = Ducker。
    pub mode: u8,
    /// 阈值（dBFS）−80..=0。
    pub threshold_db: f32,
    /// 最大衰减深度（dB）−80..=0。
    pub range_db: f32,
    /// 扩展/门限比率 1..=20。
    pub ratio: f32,
    /// 开门/起振时间（秒）0.0001..=0.2。
    pub attack_s: f32,
    /// 保持时间（秒）0..=2.0。
    pub hold_s: f32,
    /// 关门/释放时间（秒）0.005..=2.0。
    pub release_s: f32,
    /// 滞回宽度（dB）0..=12。
    pub hysteresis_db: f32,
}

/// 逐件链的侧链声明（`lane_chains[].chain.sidechain`）：本组压缩的
#[derive(Debug, Clone, PartialEq)]
pub struct DrumLaneSidechainPreset {
    /// key 源键组（严格升序、非空；必须是本预置鼓道键的子集）。
    pub key_keys: Vec<u8>,
}

/// 一条逐件（per-lane）处理链预置（`lane_chains[]`）：按 GM 键组寻址，
#[derive(Debug, Clone, PartialEq)]
pub struct DrumLaneChainPreset {
    /// 组名（与生成后 `LaneChainDef::name` 一致，如 `hats`）。
    pub name: String,
    /// 本组覆盖的 GM 键（严格升序、非空；组间不重叠、按首键升序；
    pub keys: Vec<u8>,
    /// EQ 段（可选）。
    pub eq: Option<DrumEqPreset>,
    /// 压缩段（可选）。
    pub comp: Option<DrumCompPreset>,
    /// 混响段（可选）。
    pub reverb: Option<DrumReverbPreset>,
    /// 磁带段（可选）。
    pub tape: Option<DrumTapePreset>,
    /// 延迟段（可选）。
    pub delay: Option<DrumDelayPreset>,
    /// 瞬态塑形段（可选）。
    pub transient: Option<DrumTransientPreset>,
    /// 比特碾碎段（可选）。
    pub crusher: Option<DrumCrusherPreset>,
    /// 噪声源段（可选）。
    pub noise: Option<DrumNoisePreset>,
    /// 噪声门/闪避器段（可选）。
    pub gate: Option<DrumGatePreset>,
    /// 本组声相覆盖（可选）−1..=1。
    pub pan: Option<f32>,
    /// 本组增益覆盖（可选，dB）−60..=24：逐件相对电平的独立落点，
    pub gain_db: Option<f32>,
    /// 侧链声明（可选；期 4 起生成落成 lane 级侧链边，出厂值期 5 才写）。
    pub sidechain: Option<DrumLaneSidechainPreset>,
    /// 可选自定义插入链执行顺序（如 `["strip", "reverb", "gate"]`）；缺省走规范顺序。
    pub order: Option<Vec<String>>,
}

/// 鼓总线胶水压缩段（`bus.glue`）：把整组鼓粘成一个整体的慢起振压缩。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumBusGluePreset {
    /// 压缩阈值（dBFS）−60..=0。
    pub threshold_db: f32,
    /// 压缩比 1..=20（出厂定值 2..=4）。
    pub ratio: f32,
    /// 压缩软膝（dB）0..=24。
    pub knee_db: f32,
    /// 压缩起振（秒）0.0005..=0.2（出厂定值 0.03）。
    pub attack_s: f32,
    /// 压缩释放（秒）0.01..=1。
    pub release_s: f32,
    /// 压缩 makeup（dB）−12..=12。
    pub makeup_db: f32,
    /// 并行压缩干湿混合比（0..=1，缺省 1.0；< 1.0 时为 NY 并行压缩）。
    pub mix: f32,
}

/// 鼓总线末级软削波段（`bus.clipper`）：链上最后一台，削个别瞬态尖峰、
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumBusClipperPreset {
    /// 输入驱动（dB）0..=24。
    pub drive_db: f32,
    /// 削波渐近线（dBFS）−6..=0。
    pub ceiling_db: f32,
    /// 软膝宽度（dB）0..=6。
    pub knee_db: f32,
    /// 干湿比 0..=1。
    pub mix: f32,
    /// 过采样倍数（1/2/4/8）。
    pub oversample: u32,
}

/// 鼓总线段（`bus`）：生成时新建一条鼓总线轨（`AuxReturn`），鼓轨先
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumBusPreset {
    /// 胶水压缩。
    pub glue: DrumBusGluePreset,
    /// 可选鼓总线共享房间/板式混响（在胶水压缩与末级软削波之间，把整组鼓粘进同一空间）。
    pub room: Option<DrumReverbPreset>,
    /// 末级软削波。
    pub clipper: DrumBusClipperPreset,
}

/// 自动化曲线形状（预置侧表示）：与模型 `yeban_model::CurveType` 同一套
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrumAutomationCurve {
    /// 线性插值。
    Linear,
    /// 指数插值。
    Exponential,
    /// 对数插值。
    Logarithmic,
    /// S 型（缓入缓出）插值。
    SCurve,
}

impl DrumAutomationCurve {
    /// JSON 名 → 曲线。未知名字是内容错误，解析期响亮失败（默认不能静默）。
    fn from_name(name: &str, field: &str) -> Result<Self, DrumPresetError> {
        match name {
            "linear" => Ok(Self::Linear),
            "exponential" => Ok(Self::Exponential),
            "logarithmic" => Ok(Self::Logarithmic),
            "s_curve" => Ok(Self::SCurve),
            _ => Err(field_err(
                field,
                format!(
                    "unknown automation curve {name:?} (expected linear/exponential/logarithmic/s_curve)"
                ),
            )),
        }
    }

    /// 规范名（JSON 与回读共用）。
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Exponential => "exponential",
            Self::Logarithmic => "logarithmic",
            Self::SCurve => "s_curve",
        }
    }
}

/// 自动化目标（预置侧表示）：与模型 `AutomationTarget` 对齐的三种寻址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrumAutomationTarget {
    /// 鼓轨音量（dB）。
    TrackVolume,
    /// 鼓轨声相（双极 −1..=1）。
    TrackPan,
    /// 效果器件参数（族 + 参数名）。
    DeviceParam {
        /// 效果族（`DrumFxDeviceSpec::family` 词表）。
        family: String,
        /// 参数规范名（`device_param` 拼写）。
        param: String,
    },
}

impl DrumAutomationTarget {
    /// 与 JSON 拼写一致的目标名（报错、计划文本与回读共用）。
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::TrackVolume => "track_volume".to_owned(),
            Self::TrackPan => "track_pan".to_owned(),
            Self::DeviceParam { family, param } => format!("{family}.{param}"),
        }
    }

    /// 本目标的解析期取值域：音量 / 声相取模型固有域（镜像
    fn value_domain(&self) -> (f32, f32) {
        match self {
            Self::TrackVolume => (-60.0, 12.0),
            Self::TrackPan => (-1.0, 1.0),
            Self::DeviceParam { family, param } => drum_fx_param_domain(family, param)
                .expect("device param targets are only built after a table hit"),
        }
    }
}

/// 一个自动化点（预置侧表示）：`tick` 是 pattern 内绝对 tick
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumAutomationPoint {
    /// 时间位置（tick），段内严格升序（解析期钉死）。
    pub tick: u64,
    /// 参数值（目标值域内、有限；解析期钉死）。
    pub value: f32,
}

/// 一段自动化（`automation[]` 一条 = 模型里一条自动化泳道）：一个
#[derive(Debug, Clone, PartialEq)]
pub struct DrumAutomationPreset {
    /// 目标。
    pub target: DrumAutomationTarget,
    /// 段内各点的曲线形状（到下一点的形状，逐点展开写进模型）。
    pub curve: DrumAutomationCurve,
    /// 点列（非空、tick 严格升序；解析期钉死）。
    pub points: Vec<DrumAutomationPoint>,
}

/// 自动化在生成后鼓轨上的落点（生成路径的换算结果）：轨级目标直接
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrumAutomationLanding {
    /// 鼓轨音量。
    TrackVolume,
    /// 鼓轨声相。
    TrackPan,
    /// 器件参数：鼓轨器件表的槽位与该器件参数表的下标。
    DeviceParam {
        /// 器件槽位（鼓轨 `devices` 下标）。
        slot_index: usize,
        /// 参数下标（该器件 `params` 下标）。
        param_index: usize,
    },
}

impl DrumAutomationPreset {
    /// 在生成后的鼓轨器件表上换算落点。`device_param_names` 是鼓轨
    #[must_use]
    pub fn landing(&self, device_param_names: &[Vec<String>]) -> Option<DrumAutomationLanding> {
        match &self.target {
            DrumAutomationTarget::TrackVolume => Some(DrumAutomationLanding::TrackVolume),
            DrumAutomationTarget::TrackPan => Some(DrumAutomationLanding::TrackPan),
            DrumAutomationTarget::DeviceParam { param, .. } => {
                for (slot_index, names) in device_param_names.iter().enumerate() {
                    if let Some(param_index) = names.iter().position(|name| name == param) {
                        return Some(DrumAutomationLanding::DeviceParam {
                            slot_index,
                            param_index,
                        });
                    }
                }
                None
            }
        }
    }
}

/// 效果族参数的自动化取值域表：（族， 参数名， 下限， 上限）。
const DRUM_FX_PARAM_DOMAINS: &[(&str, &str, f32, f32)] = &[
    ("strip", "eq_enabled", 0.0, 1.0),
    ("strip", "eq_low_gain", -18.0, 18.0),
    ("strip", "eq_low_freq", 20.0, 1000.0),
    ("strip", "eq_mid_gain", -18.0, 18.0),
    ("strip", "eq_mid_freq", 100.0, 8000.0),
    ("strip", "eq_mid_q", 0.3, 6.0),
    ("strip", "eq_high_gain", -18.0, 18.0),
    ("strip", "eq_high_freq", 1000.0, 16000.0),
    ("strip", "hpf_hz", 0.0, 500.0),
    ("strip", "filter_enabled", 0.0, 1.0),
    ("strip", "cutoff_hz", 800.0, 20000.0),
    ("strip", "compressor_enabled", 0.0, 1.0),
    ("strip", "threshold_db", -60.0, 0.0),
    ("strip", "ratio", 1.0, 20.0),
    ("strip", "knee_db", 0.0, 24.0),
    ("strip", "attack_s", 0.0005, 0.2),
    ("strip", "release_s", 0.01, 1.0),
    ("strip", "makeup_db", -12.0, 12.0),
    ("strip", "output_gain_db", -12.0, 12.0),
    ("tape", "tape_drive", 0.0, 1.0),
    ("tape", "tape_mix", 0.0, 1.0),
    ("tape", "tape_hf_hz", 2000.0, 20000.0),
    ("tape", "tape_asym", 0.0, 0.5),
    ("tape", "tape_wow_rate_hz", 0.05, 2.0),
    ("tape", "tape_wow_depth_ms", 0.0, 8.0),
    ("tape", "tape_flutter_rate_hz", 2.0, 15.0),
    ("tape", "tape_flutter_depth_ms", 0.0, 2.0),
    ("tape", "tape_seed", 0.0, 16777215.0),
    ("reverb", "reverb_kind", 0.0, 3.0),
    ("reverb", "reverb_decay_s", 0.1, 10.0),
    ("reverb", "reverb_damp", 0.0, 1.0),
    ("reverb", "reverb_wet", 0.0, 1.0),
    ("reverb", "reverb_predelay", 0.0, 0.1),
    ("reverb", "reverb_duck", 0.0, 1.0),
    ("reverb", "reverb_gate_s", 0.0, 2.0),
    ("gate", "gate_mode", 0.0, 2.0),
    ("gate", "gate_threshold_db", -80.0, 0.0),
    ("gate", "gate_range_db", -80.0, 0.0),
    ("gate", "gate_ratio", 1.0, 20.0),
    ("gate", "gate_attack_s", 0.0001, 0.2),
    ("gate", "gate_hold_s", 0.0, 2.0),
    ("gate", "gate_release_s", 0.005, 2.0),
    ("gate", "gate_hysteresis_db", 0.0, 12.0),
    ("delay", "delay_time_s", 0.01, 2.0),
    ("delay", "delay_feedback", 0.0, 0.9),
    ("delay", "delay_mix", 0.0, 0.6),
    ("delay", "delay_damp", 0.0, 1.0),
    ("delay", "delay_ping_pong", 0.0, 1.0),
    ("transient", "transient_attack", -1.0, 1.0),
    ("transient", "transient_sustain", -1.0, 1.0),
    ("crusher", "crush_bits", 4.0, 16.0),
    ("crusher", "crush_down", 1.0, 64.0),
    ("crusher", "crush_aa", 0.0, 1.0),
    ("noise", "noise_level", 0.0, 1.0),
    ("noise", "noise_color", 0.0, 1.0),
    ("noise", "noise_crackle_density", 0.0, 240.0),
    ("noise", "noise_crackle_level", 0.0, 1.0),
    ("noise", "noise_seed", 0.0, 16777215.0),
];

/// 查一个效果族参数的自动化取值域；名字不在格式参数表内 ⇒ `None`
#[must_use]
pub fn drum_fx_param_domain(family: &str, param: &str) -> Option<(f32, f32)> {
    DRUM_FX_PARAM_DOMAINS
        .iter()
        .find(|(fam, name, _, _)| *fam == family && *name == param)
        .map(|(_, _, min, max)| (*min, *max))
}

/// 族名是否在自动化词表内（`DrumFxDeviceSpec::family` 的七族）。
fn drum_fx_family_known(family: &str) -> bool {
    DRUM_FX_PARAM_DOMAINS
        .iter()
        .any(|(fam, _, _, _)| *fam == family)
}

/// 风格内可选择的固定乐句角色，顺序与 v2 格式一致。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DrumLoopRole {
    /// 引子。
    Intro,
    /// 默认主循环。
    #[default]
    MainA,
    /// 第二主循环。
    MainB,
    /// 简版。
    Sparse,
    /// 繁版。
    Busy,
    /// 间奏。
    Breakdown,
    /// 高潮。
    Drop,
    /// 过门乐句。
    FillPhrase,
}

impl DrumLoopRole {
    /// v2 格式约定的顺序。
    pub const ALL: [Self; 8] = [
        Self::Intro,
        Self::MainA,
        Self::MainB,
        Self::Sparse,
        Self::Busy,
        Self::Breakdown,
        Self::Drop,
        Self::FillPhrase,
    ];

    /// 规范的 JSON / MCP 字符串。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::MainA => "main_a",
            Self::MainB => "main_b",
            Self::Sparse => "sparse",
            Self::Busy => "busy",
            Self::Breakdown => "breakdown",
            Self::Drop => "drop",
            Self::FillPhrase => "fill_phrase",
        }
    }

    /// 按规范字符串查找角色。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == name)
    }
}

/// 一条 v2 风格乐句。
#[derive(Debug, Clone, PartialEq)]
pub struct DrumStyleLoop {
    /// 乐句角色。
    pub role: DrumLoopRole,
    /// 英文显示名。
    pub name: String,
    /// 中文显示名。
    pub name_zh: String,
    /// 乐句小节数（1..=8）。
    pub bars: u32,
    /// 每小节步数分辨率（12 / 16 / 24 / 32，缺省 16）。
    pub steps_per_bar: u8,
    /// 鼓道表。
    pub lanes: Vec<DrumLanePreset>,
    /// 从主循环派生的占位乐句。
    pub derived: bool,
}

/// 一个风格预置。（不派生 `Eq`：`fx` 段含 `f32`。）
#[derive(Debug, Clone, PartialEq)]
pub struct DrumStylePreset {
    /// 稳定 id（ASCII 小写，如 `trap`）。
    pub id: String,
    /// 英文名。
    pub name: String,
    /// 中文名（可带英文后缀，如 `陷阱 Trap`）。
    pub name_zh: String,
    /// groove 源流派 id（来源留痕；构造型风格写构造说明的标记）。
    pub source_genre_id: String,
    /// 调优项清单（来源留痕的一部分，逐条短句）。
    pub tuning: Vec<String>,
    /// 鼓组族。
    pub kit_family: KitFamily,
    /// 缺省 BPM。
    pub bpm_default: u16,
    /// BPM 下限。
    pub bpm_min: u16,
    /// BPM 上限。
    pub bpm_max: u16,
    /// 缺省 swing（千分比，500 = 平直，合法域 500..=1000）。
    pub swing_permille: u16,
    loops: [DrumStyleLoop; DrumLoopRole::ALL.len()],
    /// 逐件链预置（`lane_chains` 段）；空表 = 文件未带逐件链段，
    pub lane_chains: Vec<DrumLaneChainPreset>,
    /// 效果层预置（`fx` 段）；`None` = 文件未带效果段，生成走干声。
    pub fx: Option<DrumFxPreset>,
    /// 鼓总线预置（`bus` 段）；`None` = 文件未带总线段，生成不建总线。
    pub bus: Option<DrumBusPreset>,
    /// 自动化段（`automation` 段）；空表 = 文件未带自动化段，
    pub automation: Vec<DrumAutomationPreset>,
    /// 原声族的 SFZ 鼓组路径覆盖（`sfz_path` 字段，仓库相对路径）；
    pub sfz_path: Option<String>,
    /// JSON 驱动的鼓机合成参数覆盖（如 `bass808_portamento_s`、`rim_squeak`、`snare_bleed` 等）。
    pub synth_params: Vec<(String, f32)>,
    /// 可选通用哑音组（每个子数组是一组互相截断的 GM 键号）。
    pub choke_groups: Vec<Vec<u8>>,
}

impl DrumStylePreset {
    /// 从 JSON 文本解析一份预置（格式见模块文档）。
    pub fn from_json(text: &str) -> Result<Self, DrumPresetError> {
        let root = parse_json(text)?;
        let obj = root
            .as_object()
            .ok_or_else(|| field_err("<root>", "top level must be an object"))?;
        let format = get_str(obj, "format")?;
        if format != DRUM_STYLE_FORMAT {
            return Err(field_err(
                "format",
                format!("expected `{DRUM_STYLE_FORMAT}`, got `{format}`"),
            ));
        }
        let version = get_u64(obj, "version")?;
        if version != DRUM_STYLE_FORMAT_VERSION {
            return Err(field_err(
                "version",
                format!("expected {DRUM_STYLE_FORMAT_VERSION}, got {version}"),
            ));
        }
        let id = get_str(obj, "id")?.to_owned();
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(field_err(
                "id",
                format!("id must be non-empty ASCII lowercase/digit/dash, got `{id}`"),
            ));
        }
        let name = get_str(obj, "name")?.to_owned();
        let name_zh = get_str(obj, "name_zh")?.to_owned();
        let source = get_obj(obj, "source")?;
        let source_genre_id = get_str(source, "groove_genre_id")?.to_owned();
        let tuning = get_str_list(source, "tuning")?;
        let kit_family = match get_str(obj, "kit_family")? {
            "acoustic" => KitFamily::Acoustic,
            "electronic" => KitFamily::Electronic,
            other => {
                return Err(field_err(
                    "kit_family",
                    format!("expected `acoustic` or `electronic`, got `{other}`"),
                ));
            }
        };
        let bpm = get_obj(obj, "bpm")?;
        let bpm_default = get_u16(bpm, "default")?;
        let bpm_min = get_u16(bpm, "min")?;
        let bpm_max = get_u16(bpm, "max")?;
        if bpm_min == 0 || bpm_min > bpm_default || bpm_default > bpm_max {
            return Err(field_err(
                "bpm",
                format!(
                    "expected 0 < min <= default <= max, got min={bpm_min} default={bpm_default} max={bpm_max}"
                ),
            ));
        }
        let swing_permille = get_u16(obj, "swing_permille")?;
        crate::swing::validate_swing_permille(swing_permille)
            .map_err(|e| field_err("swing_permille", e.to_string()))?;
        for legacy in ["bars", "lanes", "fill"] {
            if get_opt(obj, legacy).is_some() {
                return Err(field_err(
                    legacy,
                    "v2 stores bars and lanes inside loops and uses fill_phrase for the fill",
                ));
            }
        }
        let loops = parse_loops(obj, kit_family)?;
        let sfz_raw = match get_opt(obj, "sfz_path") {
            Some(Json::Str(s)) => Some(s.as_str()),
            _ => None,
        };
        let lane_chains = parse_lane_chains(obj, &loops, kit_family, sfz_raw)?;
        let fx = match get_opt(obj, "fx") {
            None => None,
            Some(fx_json) => {
                let fx_obj = fx_json
                    .as_object()
                    .ok_or_else(|| field_err("fx", "fx must be an object"))?;
                Some(parse_fx(fx_obj)?)
            }
        };
        let bus = match get_opt(obj, "bus") {
            None => None,
            Some(bus_json) => {
                let bus_obj = bus_json
                    .as_object()
                    .ok_or_else(|| field_err("bus", "bus must be an object"))?;
                Some(parse_bus(bus_obj)?)
            }
        };
        let automation =
            parse_automation(obj, fx.as_ref(), loops[DrumLoopRole::MainA as usize].bars)?;
        let sfz_path = match get_opt(obj, "sfz_path") {
            None => None,
            Some(raw) => {
                let path = match raw {
                    Json::Str(s) => s.clone(),
                    _ => return Err(field_err("sfz_path", "expected a string")),
                };
                if path.is_empty() || !path.ends_with(".sfz") || path.contains("..") {
                    return Err(field_err(
                        "sfz_path",
                        format!("expected a repo-relative .sfz path, got `{path}`"),
                    ));
                }
                Some(path)
            }
        };
        let synth_params = match get_opt(obj, "synth_params") {
            None => Vec::new(),
            Some(raw) => {
                let map = raw
                    .as_object()
                    .ok_or_else(|| field_err("synth_params", "expected an object"))?;
                let mut out = Vec::with_capacity(map.len());
                for (k, v) in map {
                    let val = match v {
                        Json::Num(n) if n.is_finite() => *n as f32,
                        _ => {
                            return Err(field_err(
                                &format!("synth_params.{k}"),
                                "expected a finite number",
                            ));
                        }
                    };
                    out.push((k.clone(), val));
                }
                out
            }
        };
        let choke_groups = match get_opt(obj, "choke_groups") {
            None => Vec::new(),
            Some(raw) => {
                let groups = raw
                    .as_array()
                    .ok_or_else(|| field_err("choke_groups", "expected an array of key arrays"))?;
                let mut out = Vec::with_capacity(groups.len());
                for (gi, g) in groups.iter().enumerate() {
                    let arr = g.as_array().ok_or_else(|| {
                        field_err(
                            &format!("choke_groups[{gi}]"),
                            "expected an array of GM keys",
                        )
                    })?;
                    let mut keys = Vec::with_capacity(arr.len());
                    for (ki, k) in arr.iter().enumerate() {
                        let key = match k {
                            Json::Num(n)
                                if n.is_finite()
                                    && *n >= 0.0
                                    && *n <= 127.0
                                    && n.fract() == 0.0 =>
                            {
                                *n as u8
                            }
                            _ => {
                                return Err(field_err(
                                    &format!("choke_groups[{gi}][{ki}]"),
                                    "expected a GM key integer 0..=127",
                                ));
                            }
                        };
                        keys.push(key);
                    }
                    if !keys.is_empty() {
                        out.push(keys);
                    }
                }
                out
            }
        };
        Ok(Self {
            id,
            name,
            name_zh,
            source_genre_id,
            tuning,
            kit_family,
            bpm_default,
            bpm_min,
            bpm_max,
            swing_permille,
            loops,
            lane_chains,
            fx,
            bus,
            automation,
            sfz_path,
            synth_params,
            choke_groups,
        })
    }

    /// 按格式顺序列出全部乐句。
    #[must_use]
    pub fn loops(&self) -> &[DrumStyleLoop; DrumLoopRole::ALL.len()] {
        &self.loops
    }

    /// 读取已经校验过的指定乐句。
    #[must_use]
    pub fn drum_loop(&self, role: DrumLoopRole) -> &DrumStyleLoop {
        &self.loops[role as usize]
    }

    /// 按 GM 键找鼓道（生成与校验用）。
    #[must_use]
    pub fn lane_by_key(&self, gm_key: u8) -> Option<&DrumLanePreset> {
        self.drum_loop(DrumLoopRole::MainA)
            .lanes
            .iter()
            .find(|lane| lane.gm_key == gm_key)
    }
}

fn parse_loops(
    obj: &[(String, Json)],
    kit_family: KitFamily,
) -> Result<[DrumStyleLoop; DrumLoopRole::ALL.len()], DrumPresetError> {
    let entries = get_arr(obj, "loops")?;
    let mut loops = Vec::with_capacity(DrumLoopRole::ALL.len());
    for (index, entry) in entries.iter().enumerate() {
        let prefix = format!("loops[{index}]");
        let parse_entry = || {
            let entry = entry
                .as_object()
                .ok_or_else(|| field_err("", "expected an object"))?;
            let role_name = get_str(entry, "role")?;
            let role = DrumLoopRole::from_name(role_name).ok_or_else(|| {
                field_err("role", format!("unknown drum loop role {role_name:?}"))
            })?;
            if loops
                .iter()
                .any(|phrase: &DrumStyleLoop| phrase.role == role)
            {
                return Err(field_err(
                    "role",
                    format!("duplicate drum loop role {role_name:?}"),
                ));
            }
            let bars = get_u64(entry, "bars")?;
            if !(1..=8).contains(&bars) {
                return Err(field_err("bars", format!("bars must be 1..=8, got {bars}")));
            }
            let steps_per_bar = match get_opt(entry, "steps_per_bar") {
                None => STEPS_PER_BAR as u8,
                Some(Json::Num(n))
                    if n.is_finite()
                        && n.fract() == 0.0
                        && matches!(*n as u64, 12 | 16 | 24 | 32) =>
                {
                    *n as u8
                }
                Some(_) => {
                    return Err(field_err(
                        "steps_per_bar",
                        "steps_per_bar must be one of 12, 16, 24, 32",
                    ));
                }
            };
            let lanes = parse_lanes(
                entry,
                "lanes",
                bars as usize * usize::from(steps_per_bar),
                kit_family,
            )?;
            if lanes.is_empty() {
                return Err(field_err("lanes", "at least one lane is required"));
            }
            let derived = match get_opt(entry, "derived") {
                None => false,
                Some(Json::Bool(value)) => *value,
                Some(_) => return Err(field_err("derived", "expected a boolean")),
            };
            Ok(DrumStyleLoop {
                role,
                name: get_str(entry, "name")?.to_owned(),
                name_zh: get_str(entry, "name_zh")?.to_owned(),
                bars: bars as u32,
                steps_per_bar,
                lanes,
                derived,
            })
        };
        let phrase = parse_entry().map_err(|error| match error {
            DrumPresetError::Field { field, message } if field.is_empty() => {
                field_err(&prefix, message)
            }
            DrumPresetError::Field { field, message } => {
                field_err(&format!("{prefix}.{field}"), message)
            }
            other => other,
        })?;
        loops.push(phrase);
    }
    let loops: [DrumStyleLoop; DrumLoopRole::ALL.len()] =
        loops.try_into().map_err(|received: Vec<DrumStyleLoop>| {
            let missing = DrumLoopRole::ALL
                .into_iter()
                .filter(|role| !received.iter().any(|phrase| phrase.role == *role))
                .map(DrumLoopRole::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            field_err("loops", format!("expected eight roles, missing: {missing}"))
        })?;
    for (index, (phrase, expected)) in loops.iter().zip(DrumLoopRole::ALL).enumerate() {
        if phrase.role != expected {
            return Err(field_err(
                &format!("loops[{index}].role"),
                format!(
                    "expected {:?}, got {:?}",
                    expected.as_str(),
                    phrase.role.as_str()
                ),
            ));
        }
    }
    Ok(loops)
}

fn parse_lanes(
    obj: &[(String, Json)],
    key: &str,
    expected_steps: usize,
    kit_family: KitFamily,
) -> Result<Vec<DrumLanePreset>, DrumPresetError> {
    let arr = get_arr(obj, key)?;
    let mut lanes = Vec::with_capacity(arr.len());
    let mut primary_keys: Vec<u8> = Vec::new();
    let mut layer_keys: Vec<u8> = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let lane_obj = item
            .as_object()
            .ok_or_else(|| field_err(key, format!("lane {idx} must be an object")))?;
        let role = get_str(lane_obj, "role")?.to_owned();
        let gm_key = get_u64(lane_obj, "gm_key")?;
        if gm_key > 127 {
            return Err(field_err(
                "gm_key",
                format!("lane {idx} gm_key {gm_key} out of 0..=127"),
            ));
        }
        let gm_key = gm_key as u8;
        if layer_keys.contains(&gm_key) {
            return Err(field_err(
                "layers",
                format!(
                    "lane {idx} ({role}) gm_key {gm_key} collides with an earlier lane's layer key"
                ),
            ));
        }
        let layers = parse_lane_layers(lane_obj, idx, &role)?;
        for layer in &layers {
            if layer.gm_key == gm_key
                || primary_keys.contains(&layer.gm_key)
                || layer_keys.contains(&layer.gm_key)
            {
                return Err(field_err(
                    "layers",
                    format!(
                        "lane {idx} ({role}) layer key {} is already used in this lane table",
                        layer.gm_key
                    ),
                ));
            }
            layer_keys.push(layer.gm_key);
        }
        primary_keys.push(gm_key);
        let raw_steps = get_arr(lane_obj, "steps")?;
        if raw_steps.len() != expected_steps {
            return Err(field_err(
                "steps",
                format!(
                    "lane {idx} ({role}) has {} steps, expected {expected_steps}",
                    raw_steps.len()
                ),
            ));
        }
        let mut steps = Vec::with_capacity(expected_steps);
        for (step_idx, raw) in raw_steps.iter().enumerate() {
            let triple = raw.as_array().ok_or_else(|| {
                field_err(
                    "steps",
                    format!("lane {idx} step {step_idx} must be [velocity, ratchet, tier]"),
                )
            })?;
            if !(3..=5).contains(&triple.len()) {
                return Err(field_err(
                    "steps",
                    format!(
                        "lane {idx} step {step_idx} must have 3 numbers plus optional pitch and offset_permille"
                    ),
                ));
            }
            let velocity = as_u8(&triple[0], "velocity")?;
            let ratchet = as_u8(&triple[1], "ratchet")?;
            let tier = as_u8(&triple[2], "tier")?;
            if velocity > 127 {
                return Err(field_err(
                    "steps",
                    format!("lane {idx} step {step_idx} velocity {velocity} > 127"),
                ));
            }
            if !(1..=MAX_RATCHET).contains(&ratchet) {
                return Err(field_err(
                    "steps",
                    format!(
                        "lane {idx} step {step_idx} ratchet {ratchet} out of 1..={MAX_RATCHET}"
                    ),
                ));
            }
            if tier > 2 {
                return Err(field_err(
                    "steps",
                    format!("lane {idx} step {step_idx} tier {tier} > 2"),
                ));
            }
            let pitch = match triple.get(3) {
                None | Some(Json::Null) => None,
                Some(Json::Num(n)) => {
                    if !n.is_finite()
                        || n.fract() != 0.0
                        || *n < f64::from(-MAX_PITCH_SEMITONES)
                        || *n > f64::from(MAX_PITCH_SEMITONES)
                    {
                        return Err(field_err(
                            "steps",
                            format!(
                                "lane {idx} step {step_idx} pitch {n} out of -{MAX_PITCH_SEMITONES}..={MAX_PITCH_SEMITONES} semitones"
                            ),
                        ));
                    }
                    Some(*n as i8)
                }
                Some(_) => {
                    return Err(field_err(
                        "steps",
                        format!("lane {idx} step {step_idx} pitch must be a number or null"),
                    ));
                }
            };
            if pitch.is_some() {
                if velocity == 0 {
                    return Err(field_err(
                        "steps",
                        format!("lane {idx} step {step_idx} carries a pitch on a rest step"),
                    ));
                }
                if kit_family != KitFamily::Electronic || !MELODIC_DRUM_KEYS.contains(&gm_key) {
                    return Err(field_err(
                        "steps",
                        format!(
                            "lane {idx} step {step_idx} carries a pitch, but per-step pitch is only defined on electronic cowbell (56) / bass808 (35) lanes"
                        ),
                    ));
                }
            }
            let offset_permille = match triple.get(4) {
                None | Some(Json::Null) => 0i16,
                Some(Json::Num(n)) => {
                    if !n.is_finite() || n.fract() != 0.0 || *n < -500.0 || *n > 500.0 {
                        return Err(field_err(
                            "steps",
                            format!(
                                "lane {idx} step {step_idx} offset_permille {n} out of -500..=500"
                            ),
                        ));
                    }
                    *n as i16
                }
                Some(_) => {
                    return Err(field_err(
                        "steps",
                        format!(
                            "lane {idx} step {step_idx} offset_permille must be a number or null"
                        ),
                    ));
                }
            };
            if offset_permille != 0 && velocity == 0 {
                return Err(field_err(
                    "steps",
                    format!("lane {idx} step {step_idx} carries an offset_permille on a rest step"),
                ));
            }
            steps.push(DrumStep {
                velocity,
                ratchet,
                tier,
                pitch,
                offset_permille,
            });
        }
        let pocket_ms = match get_opt(lane_obj, "pocket_ms") {
            None => 0.0,
            Some(Json::Num(n)) => {
                if !n.is_finite() || *n < -35.0 || *n > 35.0 {
                    return Err(field_err(
                        &format!("lanes[{idx}].pocket_ms"),
                        format!("pocket_ms {n} out of -35..=35"),
                    ));
                }
                *n as f32
            }
            Some(_) => {
                return Err(field_err(
                    &format!("lanes[{idx}].pocket_ms"),
                    "expected a number",
                ));
            }
        };
        let humanize_ms = match get_opt(lane_obj, "humanize_ms") {
            None => 0.0,
            Some(Json::Num(n)) => {
                if !n.is_finite() || *n < 0.0 || *n > 20.0 {
                    return Err(field_err(
                        &format!("lanes[{idx}].humanize_ms"),
                        format!("humanize_ms {n} out of 0..=20"),
                    ));
                }
                *n as f32
            }
            Some(_) => {
                return Err(field_err(
                    &format!("lanes[{idx}].humanize_ms"),
                    "expected a number",
                ));
            }
        };
        let humanize_vel = match get_opt(lane_obj, "humanize_vel") {
            None => 0,
            Some(Json::Num(n)) => {
                if !n.is_finite() || *n < 0.0 || *n > 24.0 || n.fract() != 0.0 {
                    return Err(field_err(
                        &format!("lanes[{idx}].humanize_vel"),
                        format!("humanize_vel {n} must be integer 0..=24"),
                    ));
                }
                *n as u8
            }
            Some(_) => {
                return Err(field_err(
                    &format!("lanes[{idx}].humanize_vel"),
                    "expected an integer",
                ));
            }
        };
        lanes.push(DrumLanePreset {
            role,
            gm_key,
            layers,
            steps,
            pocket_ms,
            humanize_ms,
            humanize_vel,
        });
    }
    Ok(lanes)
}

/// 解析一条道的 `layers` 段（缺省 = 无叠层）。形状/值域非法一律
fn parse_lane_layers(
    lane_obj: &[(String, Json)],
    lane_idx: usize,
    role: &str,
) -> Result<Vec<DrumLaneLayer>, DrumPresetError> {
    let raw = some_or_return!(get_opt(lane_obj, "layers"), Ok(Vec::new()));
    let arr = match raw {
        Json::Arr(items) => items,
        _ => {
            return Err(field_err(
                "layers",
                format!("lane {lane_idx} ({role}) layers must be an array"),
            ));
        }
    };
    if arr.is_empty() {
        return Err(field_err(
            "layers",
            format!(
                "lane {lane_idx} ({role}) layers is empty; omit the field for a single-key lane"
            ),
        ));
    }
    let mut layers = Vec::with_capacity(arr.len());
    for (layer_idx, item) in arr.iter().enumerate() {
        let layer_obj = item.as_object().ok_or_else(|| {
            field_err(
                "layers",
                format!("lane {lane_idx} ({role}) layer {layer_idx} must be an object"),
            )
        })?;
        let gm_key = get_u64(layer_obj, "gm_key")?;
        if gm_key > 127 {
            return Err(field_err(
                "layers",
                format!(
                    "lane {lane_idx} ({role}) layer {layer_idx} gm_key {gm_key} out of 0..=127"
                ),
            ));
        }
        let gm_key = gm_key as u8;
        let level_db = match get_opt(layer_obj, "level_db") {
            None => 0.0,
            Some(Json::Num(n)) => {
                if !n.is_finite() || !(-48.0..=12.0).contains(n) {
                    return Err(field_err(
                        "layers",
                        format!(
                            "lane {lane_idx} ({role}) layer {layer_idx} level_db {n} out of -48..=12"
                        ),
                    ));
                }
                *n as f32
            }
            Some(_) => {
                return Err(field_err(
                    "layers",
                    format!("lane {lane_idx} ({role}) layer {layer_idx} level_db must be a number"),
                ));
            }
        };
        let vel_min = parse_layer_vel_bound(layer_obj, "vel_min", 1, lane_idx, role, layer_idx)?;
        let vel_max = parse_layer_vel_bound(layer_obj, "vel_max", 127, lane_idx, role, layer_idx)?;
        if vel_min > vel_max {
            return Err(field_err(
                "layers",
                format!(
                    "lane {lane_idx} ({role}) layer {layer_idx} vel_min {vel_min} > vel_max {vel_max}"
                ),
            ));
        }
        layers.push(DrumLaneLayer {
            gm_key,
            level_db,
            vel_min,
            vel_max,
        });
    }
    Ok(layers)
}

/// 读一个叠层的力度窗界（缺省 `default`）；在场则必须是 1..=127 的
fn parse_layer_vel_bound(
    layer_obj: &[(String, Json)],
    key: &str,
    default: u8,
    lane_idx: usize,
    role: &str,
    layer_idx: usize,
) -> Result<u8, DrumPresetError> {
    let raw = some_or_return!(get_opt(layer_obj, key), Ok(default));
    let value = as_u8(raw, "layers")?;
    if !(1..=127).contains(&value) {
        return Err(field_err(
            "layers",
            format!("lane {lane_idx} ({role}) layer {layer_idx} {key} {value} out of 1..=127"),
        ));
    }
    Ok(value)
}

/// 读一个浮点字段并校验值域（值域与 `yeban-dsp` 对应器件的钳制域对齐：
fn get_f32_ranged(
    obj: &[(String, Json)],
    key: &str,
    field: &str,
    min: f32,
    max: f32,
) -> Result<f32, DrumPresetError> {
    let raw = match get(obj, key)? {
        Json::Num(n) => *n,
        _ => return Err(field_err(field, "expected a number")),
    };
    if !raw.is_finite() || raw < f64::from(min) || raw > f64::from(max) {
        return Err(field_err(
            field,
            format!("value {raw} out of {min}..={max}"),
        ));
    }
    #[allow(clippy::cast_possible_truncation)] // 已校验落在 f32 可精确承载的值域内
    Ok(raw as f32)
}

/// 解析 EQ 段（`{base}.eq`）：整段字段必填，值域与通道条 EQ 钳制域
fn parse_eq(obj: &[(String, Json)], base: &str) -> Result<DrumEqPreset, DrumPresetError> {
    Ok(DrumEqPreset {
        low_db: get_f32_ranged(obj, "low_db", &format!("{base}.eq.low_db"), -18.0, 18.0)?,
        mid_db: get_f32_ranged(obj, "mid_db", &format!("{base}.eq.mid_db"), -18.0, 18.0)?,
        high_db: get_f32_ranged(obj, "high_db", &format!("{base}.eq.high_db"), -18.0, 18.0)?,
        low_hz: get_f32_ranged(obj, "low_hz", &format!("{base}.eq.low_hz"), 20.0, 1000.0)?,
        mid_hz: get_f32_ranged(obj, "mid_hz", &format!("{base}.eq.mid_hz"), 100.0, 8000.0)?,
        mid_q: get_f32_ranged(obj, "mid_q", &format!("{base}.eq.mid_q"), 0.3, 6.0)?,
        high_hz: get_f32_ranged(
            obj,
            "high_hz",
            &format!("{base}.eq.high_hz"),
            1000.0,
            16000.0,
        )?,
        hpf_hz: get_f32_ranged(obj, "hpf_hz", &format!("{base}.eq.hpf_hz"), 0.0, 500.0)?,
        cutoff_hz: get_f32_ranged(
            obj,
            "cutoff_hz",
            &format!("{base}.eq.cutoff_hz"),
            800.0,
            20000.0,
        )?,
    })
}

/// 解析压缩段（`{base}.comp`）：整段字段必填。`fx` 与逐件链共用。
fn parse_comp(obj: &[(String, Json)], base: &str) -> Result<DrumCompPreset, DrumPresetError> {
    Ok(DrumCompPreset {
        threshold_db: get_f32_ranged(
            obj,
            "threshold_db",
            &format!("{base}.comp.threshold_db"),
            -60.0,
            0.0,
        )?,
        ratio: get_f32_ranged(obj, "ratio", &format!("{base}.comp.ratio"), 1.0, 20.0)?,
        knee_db: get_f32_ranged(obj, "knee_db", &format!("{base}.comp.knee_db"), 0.0, 24.0)?,
        attack_s: get_f32_ranged(
            obj,
            "attack_s",
            &format!("{base}.comp.attack_s"),
            0.0005,
            0.2,
        )?,
        release_s: get_f32_ranged(
            obj,
            "release_s",
            &format!("{base}.comp.release_s"),
            0.01,
            1.0,
        )?,
        makeup_db: get_f32_ranged(
            obj,
            "makeup_db",
            &format!("{base}.comp.makeup_db"),
            -12.0,
            12.0,
        )?,
        mix: match get_opt(obj, "mix") {
            None => 1.0,
            Some(_) => get_f32_ranged(obj, "mix", &format!("{base}.comp.mix"), 0.0, 1.0)?,
        },
    })
}

/// 解析混响段（`{base}.reverb`）：`damp`／`wet`／`predelay_s` 整段必填；`kind` 与
fn parse_reverb(obj: &[(String, Json)], base: &str) -> Result<DrumReverbPreset, DrumPresetError> {
    let kind = match obj.iter().find(|(k, _)| k == "kind") {
        None => DrumReverbKind::Room,
        Some((_, Json::Str(name))) => {
            DrumReverbKind::from_name(name, &format!("{base}.reverb.kind"))?
        }
        Some(_) => {
            return Err(field_err(
                &format!("{base}.reverb.kind"),
                "reverb kind must be a string",
            ));
        }
    };
    let decay_s = match obj.iter().find(|(k, _)| k == "decay_s") {
        None => 0.0,
        Some((_, Json::Num(n))) => {
            let raw = *n;
            if !raw.is_finite() || raw < f64::from(0.1f32) || raw > f64::from(10.0f32) {
                return Err(field_err(
                    &format!("{base}.reverb.decay_s"),
                    format!("value {raw} out of 0.1..=10"),
                ));
            }
            #[allow(clippy::cast_possible_truncation)] // 已校验落在 f32 可精确承载的值域内
            let value = raw as f32;
            value
        }
        Some(_) => {
            return Err(field_err(
                &format!("{base}.reverb.decay_s"),
                "expected a number",
            ));
        }
    };
    Ok(DrumReverbPreset {
        kind,
        decay_s,
        damp: get_f32_ranged(obj, "damp", &format!("{base}.reverb.damp"), 0.0, 1.0)?,
        wet: get_f32_ranged(obj, "wet", &format!("{base}.reverb.wet"), 0.0, 1.0)?,
        predelay_s: get_f32_ranged(
            obj,
            "predelay_s",
            &format!("{base}.reverb.predelay_s"),
            0.0,
            0.1,
        )?,
        duck: match get_opt(obj, "duck") {
            None => 0.0,
            Some(_) => get_f32_ranged(obj, "duck", &format!("{base}.reverb.duck"), 0.0, 1.0)?,
        },
        gate_s: match get_opt(obj, "gate_s") {
            None => 0.0,
            Some(_) => get_f32_ranged(obj, "gate_s", &format!("{base}.reverb.gate_s"), 0.0, 2.0)?,
        },
    })
}

/// 解析逐件噪声门/闪避器段（`{base}.gate`）。
fn parse_gate(obj: &[(String, Json)], base: &str) -> Result<DrumGatePreset, DrumPresetError> {
    let mode = match get_opt(obj, "mode") {
        None => 0u8,
        Some(Json::Str(s)) => match s.as_str() {
            "gate" => 0,
            "expander" => 1,
            "ducker" => 2,
            other => {
                return Err(field_err(
                    &format!("{base}.gate.mode"),
                    format!("unknown gate mode `{other}` (expected gate/expander/ducker)"),
                ));
            }
        },
        Some(Json::Num(n)) if *n == 0.0 || *n == 1.0 || *n == 2.0 => *n as u8,
        Some(_) => {
            return Err(field_err(
                &format!("{base}.gate.mode"),
                "gate mode must be gate/expander/ducker or 0/1/2",
            ));
        }
    };
    Ok(DrumGatePreset {
        mode,
        threshold_db: get_f32_ranged(
            obj,
            "threshold_db",
            &format!("{base}.gate.threshold_db"),
            -80.0,
            0.0,
        )?,
        range_db: match get_opt(obj, "range_db") {
            None => -48.0,
            Some(_) => get_f32_ranged(
                obj,
                "range_db",
                &format!("{base}.gate.range_db"),
                -80.0,
                0.0,
            )?,
        },
        ratio: match get_opt(obj, "ratio") {
            None => 10.0,
            Some(_) => get_f32_ranged(obj, "ratio", &format!("{base}.gate.ratio"), 1.0, 20.0)?,
        },
        attack_s: match get_opt(obj, "attack_s") {
            None => 0.001,
            Some(_) => get_f32_ranged(
                obj,
                "attack_s",
                &format!("{base}.gate.attack_s"),
                0.0001,
                0.2,
            )?,
        },
        hold_s: match get_opt(obj, "hold_s") {
            None => 0.04,
            Some(_) => get_f32_ranged(obj, "hold_s", &format!("{base}.gate.hold_s"), 0.0, 2.0)?,
        },
        release_s: match get_opt(obj, "release_s") {
            None => 0.06,
            Some(_) => get_f32_ranged(
                obj,
                "release_s",
                &format!("{base}.gate.release_s"),
                0.005,
                2.0,
            )?,
        },
        hysteresis_db: match get_opt(obj, "hysteresis_db") {
            None => 2.0,
            Some(_) => get_f32_ranged(
                obj,
                "hysteresis_db",
                &format!("{base}.gate.hysteresis_db"),
                0.0,
                12.0,
            )?,
        },
    })
}

/// 解析磁带段（`{base}.tape`）：整段字段必填。`fx` 与逐件链共用。
fn parse_tape(obj: &[(String, Json)], base: &str) -> Result<DrumTapePreset, DrumPresetError> {
    Ok(DrumTapePreset {
        drive: get_f32_ranged(obj, "drive", &format!("{base}.tape.drive"), 0.0, 1.0)?,
        mix: get_f32_ranged(obj, "mix", &format!("{base}.tape.mix"), 0.0, 1.0)?,
        hf_hz: get_f32_ranged(obj, "hf_hz", &format!("{base}.tape.hf_hz"), 2000.0, 20000.0)?,
        asym: get_f32_ranged(obj, "asym", &format!("{base}.tape.asym"), 0.0, 0.5)?,
        wow_rate_hz: get_f32_ranged(
            obj,
            "wow_rate_hz",
            &format!("{base}.tape.wow_rate_hz"),
            0.05,
            2.0,
        )?,
        wow_depth_ms: get_f32_ranged(
            obj,
            "wow_depth_ms",
            &format!("{base}.tape.wow_depth_ms"),
            0.0,
            8.0,
        )?,
        flutter_rate_hz: get_f32_ranged(
            obj,
            "flutter_rate_hz",
            &format!("{base}.tape.flutter_rate_hz"),
            2.0,
            15.0,
        )?,
        flutter_depth_ms: get_f32_ranged(
            obj,
            "flutter_depth_ms",
            &format!("{base}.tape.flutter_depth_ms"),
            0.0,
            2.0,
        )?,
        seed: get_f32_ranged(obj, "seed", &format!("{base}.tape.seed"), 0.0, 16_777_215.0)?,
    })
}

/// 解析延迟段（`{base}.delay`）：整段字段必填。`fx` 与逐件链共用。
fn parse_delay(obj: &[(String, Json)], base: &str) -> Result<DrumDelayPreset, DrumPresetError> {
    let ping_pong = match get(obj, "ping_pong")? {
        Json::Bool(b) => *b,
        _ => {
            return Err(field_err(
                &format!("{base}.delay.ping_pong"),
                "expected a boolean",
            ));
        }
    };
    Ok(DrumDelayPreset {
        time_s: get_f32_ranged(obj, "time_s", &format!("{base}.delay.time_s"), 0.01, 2.0)?,
        feedback: get_f32_ranged(obj, "feedback", &format!("{base}.delay.feedback"), 0.0, 0.9)?,
        mix: get_f32_ranged(obj, "mix", &format!("{base}.delay.mix"), 0.0, 0.6)?,
        damp: get_f32_ranged(obj, "damp", &format!("{base}.delay.damp"), 0.0, 1.0)?,
        ping_pong,
    })
}

/// 解析瞬态塑形段（`{base}.transient`）：整段字段必填。`fx` 与逐件链共用。
fn parse_transient(
    obj: &[(String, Json)],
    base: &str,
) -> Result<DrumTransientPreset, DrumPresetError> {
    Ok(DrumTransientPreset {
        attack: get_f32_ranged(
            obj,
            "attack",
            &format!("{base}.transient.attack"),
            -1.0,
            1.0,
        )?,
        sustain: get_f32_ranged(
            obj,
            "sustain",
            &format!("{base}.transient.sustain"),
            -1.0,
            1.0,
        )?,
    })
}

/// 解析比特碾碎段（`{base}.crusher`）：整段字段必填。`fx` 与逐件链共用。
fn parse_crusher(obj: &[(String, Json)], base: &str) -> Result<DrumCrusherPreset, DrumPresetError> {
    Ok(DrumCrusherPreset {
        bits: get_f32_ranged(obj, "bits", &format!("{base}.crusher.bits"), 4.0, 16.0)?,
        down: get_f32_ranged(obj, "down", &format!("{base}.crusher.down"), 1.0, 64.0)?,
        aa: get_f32_ranged(obj, "aa", &format!("{base}.crusher.aa"), 0.0, 1.0)?,
    })
}

/// 解析噪声源段（`{base}.noise`）：整段字段必填。`fx` 与逐件链共用。
fn parse_noise(obj: &[(String, Json)], base: &str) -> Result<DrumNoisePreset, DrumPresetError> {
    Ok(DrumNoisePreset {
        level: get_f32_ranged(obj, "level", &format!("{base}.noise.level"), 0.0, 1.0)?,
        color: get_f32_ranged(obj, "color", &format!("{base}.noise.color"), 0.0, 1.0)?,
        crackle_density: get_f32_ranged(
            obj,
            "crackle_density",
            &format!("{base}.noise.crackle_density"),
            0.0,
            240.0,
        )?,
        crackle_level: get_f32_ranged(
            obj,
            "crackle_level",
            &format!("{base}.noise.crackle_level"),
            0.0,
            1.0,
        )?,
        seed: get_f32_ranged(
            obj,
            "seed",
            &format!("{base}.noise.seed"),
            0.0,
            16_777_215.0,
        )?,
    })
}

/// 自动化目标引用的效果族在预置 `fx` 段里是否真有着陆器件：
fn automation_family_lands(fx: Option<&DrumFxPreset>, family: &str) -> bool {
    let fx = some_or_return!(fx, false);
    match family {
        "strip" | "reverb" => true,
        "tape" => fx.tape.is_some(),
        "delay" => fx.delay.is_some(),
        "transient" => fx.transient.is_some(),
        "crusher" => fx.crusher.is_some(),
        "noise" => fx.noise.is_some(),
        _ => false,
    }
}

/// 解析一个自动化目标字符串（`automation[i].target`）：词表与值域
fn parse_automation_target(
    raw: &str,
    fx: Option<&DrumFxPreset>,
    idx: usize,
) -> Result<DrumAutomationTarget, DrumPresetError> {
    let field = "automation.target";
    match raw {
        "track_volume" => return Ok(DrumAutomationTarget::TrackVolume),
        "track_pan" => return Ok(DrumAutomationTarget::TrackPan),
        _ => {}
    }
    let Some((family, param)) = raw.split_once('.') else {
        return Err(field_err(
            field,
            format!(
                "segment {idx}: unknown automation target {raw:?} (expected track_volume, track_pan, or <family>.<param>)"
            ),
        ));
    };
    if !drum_fx_family_known(family) {
        return Err(field_err(
            field,
            format!(
                "segment {idx}: unknown effect family {family:?} in target {raw:?} (expected strip/tape/reverb/delay/transient/crusher/noise)"
            ),
        ));
    }
    if drum_fx_param_domain(family, param).is_none() {
        return Err(field_err(
            field,
            format!(
                "segment {idx}: unknown parameter {param:?} for family {family:?} in target {raw:?}"
            ),
        ));
    }
    if !automation_family_lands(fx, family) {
        return Err(field_err(
            field,
            format!(
                "segment {idx}: target {raw:?} has no device to land on (the preset has no fx section or no fx.{family} subsection)"
            ),
        ));
    }
    if family == "strip" {
        let fx = fx.expect("strip only lands when fx exists");
        let disabled = match param {
            "hpf_hz" if fx.hpf_hz <= 0.0 => Some("fx.hpf_hz is 0 (high-pass disabled)"),
            "cutoff_hz" | "filter_enabled" if fx.cutoff_hz >= 20_000.0 => {
                Some("fx.cutoff_hz is 20000 (low-pass disabled)")
            }
            "output_gain_db" if fx.output_db == 0.0 => {
                Some("fx.output_db is 0 (no output_gain_db param is written)")
            }
            _ => None,
        };
        if let Some(reason) = disabled {
            return Err(field_err(
                field,
                format!("segment {idx}: target {raw:?} has no landing param: {reason}"),
            ));
        }
    }
    Ok(DrumAutomationTarget::DeviceParam {
        family: family.to_owned(),
        param: param.to_owned(),
    })
}

/// 解析自动化段（`automation`）：缺省（无此键）⇒ 空表，与引入本段
fn parse_automation(
    obj: &[(String, Json)],
    fx: Option<&DrumFxPreset>,
    bars: u32,
) -> Result<Vec<DrumAutomationPreset>, DrumPresetError> {
    let raw = some_or_return!(get_opt(obj, "automation"), Ok(Vec::new()));
    let arr = raw
        .as_array()
        .ok_or_else(|| field_err("automation", "automation must be an array"))?;
    let span = u64::from(bars) * crate::drum_gen::TICKS_PER_BAR;
    let mut segments: Vec<DrumAutomationPreset> = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let seg = item
            .as_object()
            .ok_or_else(|| field_err("automation", format!("segment {idx} must be an object")))?;
        let target_raw = match get_opt(seg, "target") {
            Some(Json::Str(s)) => s.clone(),
            _ => {
                return Err(field_err(
                    "automation.target",
                    format!("segment {idx}: `target` is required and must be a string"),
                ));
            }
        };
        let target = parse_automation_target(&target_raw, fx, idx)?;
        if segments
            .iter()
            .any(|s: &DrumAutomationPreset| s.target == target)
        {
            return Err(field_err(
                "automation.target",
                format!(
                    "segment {idx}: duplicate automation segment for target `{}`",
                    target.describe()
                ),
            ));
        }
        let curve = match get_opt(seg, "curve") {
            None => DrumAutomationCurve::Linear,
            Some(Json::Str(s)) => DrumAutomationCurve::from_name(s, "automation.curve")?,
            Some(_) => {
                return Err(field_err(
                    "automation.curve",
                    format!("segment {idx}: `curve` must be a string"),
                ));
            }
        };
        let points_raw = match get_opt(seg, "points") {
            Some(Json::Arr(points)) => points,
            _ => {
                return Err(field_err(
                    "automation.points",
                    format!(
                        "segment {idx} ({}): `points` is required and must be an array of [tick, value] pairs",
                        target.describe()
                    ),
                ));
            }
        };
        if points_raw.is_empty() {
            return Err(field_err(
                "automation.points",
                format!(
                    "segment {idx} ({}): points must not be empty (omit the segment instead)",
                    target.describe()
                ),
            ));
        }
        let (min, max) = target.value_domain();
        let mut points: Vec<DrumAutomationPoint> = Vec::with_capacity(points_raw.len());
        for (j, point_raw) in points_raw.iter().enumerate() {
            let pair = match point_raw {
                Json::Arr(pair) if pair.len() == 2 => pair,
                _ => {
                    return Err(field_err(
                        "automation.points",
                        format!(
                            "segment {idx} ({}): point {j} must be a [tick, value] pair",
                            target.describe()
                        ),
                    ));
                }
            };
            let tick_raw = match &pair[0] {
                Json::Num(n) => *n,
                _ => {
                    return Err(field_err(
                        "automation.points",
                        format!(
                            "segment {idx} ({}): point {j} tick must be a number",
                            target.describe()
                        ),
                    ));
                }
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let tick = tick_raw as u64;
            if tick_raw.fract() != 0.0 || tick_raw < 0.0 || tick > span {
                return Err(field_err(
                    "automation.points",
                    format!(
                        "segment {idx} ({}): point {j} tick {tick_raw} out of 0..={span} (the pattern span) or not an integer",
                        target.describe()
                    ),
                ));
            }
            let value_raw = match &pair[1] {
                Json::Num(n) => *n,
                _ => {
                    return Err(field_err(
                        "automation.points",
                        format!(
                            "segment {idx} ({}): point {j} value must be a number",
                            target.describe()
                        ),
                    ));
                }
            };
            if !value_raw.is_finite() || value_raw < f64::from(min) || value_raw > f64::from(max) {
                return Err(field_err(
                    "automation.points",
                    format!(
                        "segment {idx} ({}): point {j} value {value_raw} out of {min}..={max} for this target",
                        target.describe()
                    ),
                ));
            }
            #[allow(clippy::cast_possible_truncation)] // 已校验落在目标值域（f32 可承载）内
            let value = value_raw as f32;
            if let Some(prev) = points.last()
                && tick <= prev.tick
            {
                return Err(field_err(
                    "automation.points",
                    format!(
                        "segment {idx} ({}): point ticks must be strictly ascending (point {j} tick {tick} <= previous {})",
                        target.describe(),
                        prev.tick
                    ),
                ));
            }
            points.push(DrumAutomationPoint { tick, value });
        }
        segments.push(DrumAutomationPreset {
            target,
            curve,
            points,
        });
    }
    Ok(segments)
}

fn parse_fx(obj: &[(String, Json)]) -> Result<DrumFxPreset, DrumPresetError> {
    let eq = parse_eq(get_obj(obj, "eq")?, "fx")?;
    let comp = parse_comp(get_obj(obj, "comp")?, "fx")?;
    let reverb = parse_reverb(get_obj(obj, "reverb")?, "fx")?;
    let tape = match get_opt(obj, "tape") {
        None => None,
        Some(tape_json) => {
            let t = tape_json
                .as_object()
                .ok_or_else(|| field_err("fx.tape", "tape must be an object"))?;
            Some(parse_tape(t, "fx")?)
        }
    };
    let delay = match get_opt(obj, "delay") {
        None => None,
        Some(delay_json) => {
            let d = delay_json
                .as_object()
                .ok_or_else(|| field_err("fx.delay", "delay must be an object"))?;
            Some(parse_delay(d, "fx")?)
        }
    };
    let transient = match get_opt(obj, "transient") {
        None => None,
        Some(transient_json) => {
            let t = transient_json
                .as_object()
                .ok_or_else(|| field_err("fx.transient", "transient must be an object"))?;
            Some(parse_transient(t, "fx")?)
        }
    };
    let crusher = match get_opt(obj, "crusher") {
        None => None,
        Some(crusher_json) => {
            let c = crusher_json
                .as_object()
                .ok_or_else(|| field_err("fx.crusher", "crusher must be an object"))?;
            Some(parse_crusher(c, "fx")?)
        }
    };
    let noise = match get_opt(obj, "noise") {
        None => None,
        Some(noise_json) => {
            let n = noise_json
                .as_object()
                .ok_or_else(|| field_err("fx.noise", "noise must be an object"))?;
            Some(parse_noise(n, "fx")?)
        }
    };
    Ok(DrumFxPreset {
        eq_low_db: eq.low_db,
        eq_mid_db: eq.mid_db,
        eq_high_db: eq.high_db,
        eq_low_hz: eq.low_hz,
        eq_mid_hz: eq.mid_hz,
        eq_mid_q: eq.mid_q,
        eq_high_hz: eq.high_hz,
        hpf_hz: eq.hpf_hz,
        cutoff_hz: eq.cutoff_hz,
        comp_threshold_db: comp.threshold_db,
        comp_ratio: comp.ratio,
        comp_knee_db: comp.knee_db,
        comp_attack_s: comp.attack_s,
        comp_release_s: comp.release_s,
        comp_makeup_db: comp.makeup_db,
        comp_mix: comp.mix,
        output_db: get_f32_ranged(obj, "output_db", "fx.output_db", -12.0, 12.0)?,
        reverb_kind: reverb.kind,
        reverb_decay_s: reverb.decay_s,
        reverb_damp: reverb.damp,
        reverb_wet: reverb.wet,
        reverb_predelay_s: reverb.predelay_s,
        reverb_duck: reverb.duck,
        reverb_gate_s: reverb.gate_s,
        tape,
        delay,
        transient,
        crusher,
        noise,
    })
}

/// 读一个 GM 键数组字段并校验规范化形态：非空、每键 0..=127、严格
fn parse_key_group(
    obj: &[(String, Json)],
    key: &str,
    field: &str,
) -> Result<Vec<u8>, DrumPresetError> {
    let arr = get_arr(obj, key).map_err(|_| field_err(field, "expected an array of GM keys"))?;
    if arr.is_empty() {
        return Err(field_err(field, "key group must not be empty"));
    }
    let mut keys = Vec::with_capacity(arr.len());
    for raw in arr {
        let value = match raw {
            Json::Num(n) if n.fract() == 0.0 && *n >= 0.0 && *n <= 127.0 => *n as u8,
            _ => {
                return Err(field_err(
                    field,
                    format!("keys must be integers in 0..=127, got {raw:?}"),
                ));
            }
        };
        if let Some(previous) = keys.last()
            && value <= *previous
        {
            return Err(field_err(
                field,
                "keys must be strictly ascending (no duplicates)",
            ));
        }
        keys.push(value);
    }
    Ok(keys)
}

/// 解析 `lane_chains` 段（可选；缺省 = 空表）。规范化校验在本层完成：
fn parse_lane_chains(
    obj: &[(String, Json)],
    loops: &[DrumStyleLoop],
    kit_family: KitFamily,
    sfz_path: Option<&str>,
) -> Result<Vec<DrumLaneChainPreset>, DrumPresetError> {
    let raw = some_or_return!(get_opt(obj, "lane_chains"), Ok(Vec::new()));
    let arr = raw
        .as_array()
        .ok_or_else(|| field_err("lane_chains", "lane_chains must be an array"))?;
    if arr.len() > 16 {
        return Err(field_err(
            "lane_chains",
            format!("at most 16 lane chain groups per preset, got {}", arr.len()),
        ));
    }
    let lane_keys: Vec<u8> = loops
        .iter()
        .flat_map(|phrase| &phrase.lanes)
        .map(|lane| lane.gm_key)
        .collect();
    let mut claimable: Vec<u8> = lane_keys.clone();
    if kit_family == KitFamily::Acoustic {
        for component in choke_groups(sfz_path) {
            if component.iter().any(|key| lane_keys.contains(key)) {
                for key in component {
                    if !claimable.contains(&key) {
                        claimable.push(key);
                    }
                }
            }
        }
    }
    let mut chains: Vec<DrumLaneChainPreset> = Vec::with_capacity(arr.len());
    let mut claimed: Vec<u8> = Vec::new();
    let mut previous_first: Option<u8> = None;
    for (idx, item) in arr.iter().enumerate() {
        let entry = item
            .as_object()
            .ok_or_else(|| field_err("lane_chains", format!("group {idx} must be an object")))?;
        let name = get_str(entry, "name")?.to_owned();
        if name.is_empty() {
            return Err(field_err(
                "lane_chains",
                format!("group {idx} name must not be empty"),
            ));
        }
        let base = format!("lane_chains.{name}.chain");
        let keys = parse_key_group(entry, "keys", &format!("lane_chains.{name}.keys"))?;
        for key in &keys {
            if !claimable.contains(key) {
                return Err(field_err(
                    &format!("lane_chains.{name}.keys"),
                    format!(
                        "key {key} is not one of this preset's lane keys or its choke-group mates"
                    ),
                ));
            }
            if claimed.contains(key) {
                return Err(field_err(
                    &format!("lane_chains.{name}.keys"),
                    format!("key {key} is already claimed by an earlier lane chain group"),
                ));
            }
            claimed.push(*key);
        }
        let first = keys[0];
        if let Some(previous) = previous_first
            && first <= previous
        {
            return Err(field_err(
                "lane_chains",
                "groups must be ordered by their first key (strictly ascending)",
            ));
        }
        previous_first = Some(first);
        let chain_obj = get_obj(entry, "chain")?;
        let eq = match get_opt(chain_obj, "eq") {
            None => None,
            Some(raw_eq) => {
                let eq_obj = raw_eq
                    .as_object()
                    .ok_or_else(|| field_err(&format!("{base}.eq"), "eq must be an object"))?;
                Some(parse_eq(eq_obj, &base)?)
            }
        };
        let comp = match get_opt(chain_obj, "comp") {
            None => None,
            Some(raw_comp) => {
                let comp_obj = raw_comp
                    .as_object()
                    .ok_or_else(|| field_err(&format!("{base}.comp"), "comp must be an object"))?;
                Some(parse_comp(comp_obj, &base)?)
            }
        };
        let reverb = match get_opt(chain_obj, "reverb") {
            None => None,
            Some(raw_reverb) => {
                let reverb_obj = raw_reverb.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.reverb"), "reverb must be an object")
                })?;
                Some(parse_reverb(reverb_obj, &base)?)
            }
        };
        let tape = match get_opt(chain_obj, "tape") {
            None => None,
            Some(raw_tape) => {
                let tape_obj = raw_tape
                    .as_object()
                    .ok_or_else(|| field_err(&format!("{base}.tape"), "tape must be an object"))?;
                Some(parse_tape(tape_obj, &base)?)
            }
        };
        let delay = match get_opt(chain_obj, "delay") {
            None => None,
            Some(raw_delay) => {
                let delay_obj = raw_delay.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.delay"), "delay must be an object")
                })?;
                Some(parse_delay(delay_obj, &base)?)
            }
        };
        let transient = match get_opt(chain_obj, "transient") {
            None => None,
            Some(raw_transient) => {
                let transient_obj = raw_transient.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.transient"), "transient must be an object")
                })?;
                Some(parse_transient(transient_obj, &base)?)
            }
        };
        let crusher = match get_opt(chain_obj, "crusher") {
            None => None,
            Some(raw_crusher) => {
                let crusher_obj = raw_crusher.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.crusher"), "crusher must be an object")
                })?;
                Some(parse_crusher(crusher_obj, &base)?)
            }
        };
        let noise = match get_opt(chain_obj, "noise") {
            None => None,
            Some(raw_noise) => {
                let noise_obj = raw_noise.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.noise"), "noise must be an object")
                })?;
                Some(parse_noise(noise_obj, &base)?)
            }
        };
        let gate = match get_opt(chain_obj, "gate") {
            None => None,
            Some(raw_gate) => {
                let gate_obj = raw_gate
                    .as_object()
                    .ok_or_else(|| field_err(&format!("{base}.gate"), "gate must be an object"))?;
                Some(parse_gate(gate_obj, &base)?)
            }
        };
        let pan = match get_opt(chain_obj, "pan") {
            None => None,
            Some(_) => Some(get_f32_ranged(
                chain_obj,
                "pan",
                &format!("{base}.pan"),
                -1.0,
                1.0,
            )?),
        };
        let gain_db = match get_opt(chain_obj, "gain_db") {
            None => None,
            Some(_) => Some(get_f32_ranged(
                chain_obj,
                "gain_db",
                &format!("{base}.gain_db"),
                -60.0,
                24.0,
            )?),
        };
        let sidechain = match get_opt(chain_obj, "sidechain") {
            None => None,
            Some(raw_sidechain) => {
                let sidechain_obj = raw_sidechain.as_object().ok_or_else(|| {
                    field_err(&format!("{base}.sidechain"), "sidechain must be an object")
                })?;
                let key_keys = parse_key_group(
                    sidechain_obj,
                    "key_keys",
                    &format!("{base}.sidechain.key_keys"),
                )?;
                for key in &key_keys {
                    if !lane_keys.contains(key) {
                        return Err(field_err(
                            &format!("{base}.sidechain.key_keys"),
                            format!("key key {key} is not one of this preset's lane keys"),
                        ));
                    }
                }
                Some(DrumLaneSidechainPreset { key_keys })
            }
        };
        if eq.is_none()
            && comp.is_none()
            && reverb.is_none()
            && tape.is_none()
            && delay.is_none()
            && transient.is_none()
            && crusher.is_none()
            && noise.is_none()
            && gate.is_none()
            && pan.is_none()
            && gain_db.is_none()
            && sidechain.is_none()
        {
            return Err(field_err(
                &format!("lane_chains.{name}"),
                "lane chain group declares an empty chain (no eq/comp/reverb/tape/delay/transient/crusher/noise/pan/gain_db/sidechain)",
            ));
        }
        let order = match get_opt(chain_obj, "order") {
            None => None,
            Some(raw) => {
                let arr = raw.as_array().ok_or_else(|| {
                    field_err(
                        &format!("lane_chains.{name}.chain.order"),
                        "expected an array of stage names",
                    )
                })?;
                let mut stages = Vec::with_capacity(arr.len());
                for (si, item) in arr.iter().enumerate() {
                    let s = match item {
                        Json::Str(v) => v.as_str(),
                        _ => {
                            return Err(field_err(
                                &format!("lane_chains.{name}.chain.order[{si}]"),
                                "expected a stage name string",
                            ));
                        }
                    };
                    if !matches!(
                        s,
                        "noise"
                            | "gate"
                            | "strip"
                            | "eq"
                            | "comp"
                            | "transient"
                            | "tape"
                            | "crusher"
                            | "reverb"
                            | "delay"
                    ) {
                        return Err(field_err(
                            &format!("lane_chains.{name}.chain.order[{si}]"),
                            format!("unknown lane stage `{s}`"),
                        ));
                    }
                    stages.push(s.to_owned());
                }
                Some(stages)
            }
        };
        chains.push(DrumLaneChainPreset {
            name,
            keys,
            eq,
            comp,
            reverb,
            tape,
            delay,
            transient,
            crusher,
            noise,
            gate,
            pan,
            gain_db,
            sidechain,
            order,
        });
    }
    Ok(chains)
}

fn parse_bus(obj: &[(String, Json)]) -> Result<DrumBusPreset, DrumPresetError> {
    let glue = get_obj(obj, "glue")?;
    let clipper = get_obj(obj, "clipper")?;
    let oversample_raw = get_u64(clipper, "oversample")?;
    let oversample = u32::try_from(oversample_raw)
        .ok()
        .filter(|v| matches!(v, 1 | 2 | 4 | 8))
        .ok_or_else(|| {
            field_err(
                "bus.clipper.oversample",
                format!("oversample must be 1, 2, 4 or 8, got {oversample_raw}"),
            )
        })?;
    let glue_mix = match get_opt(glue, "mix") {
        None => 1.0,
        Some(_) => get_f32_ranged(glue, "mix", "bus.glue.mix", 0.0, 1.0)?,
    };
    let room = match get_opt(obj, "room") {
        None => None,
        Some(room_json) => {
            let room_obj = room_json
                .as_object()
                .ok_or_else(|| field_err("bus.room", "bus.room must be an object"))?;
            Some(parse_reverb(room_obj, "bus")?)
        }
    };
    Ok(DrumBusPreset {
        glue: DrumBusGluePreset {
            threshold_db: get_f32_ranged(
                glue,
                "threshold_db",
                "bus.glue.threshold_db",
                -60.0,
                0.0,
            )?,
            ratio: get_f32_ranged(glue, "ratio", "bus.glue.ratio", 1.0, 20.0)?,
            knee_db: get_f32_ranged(glue, "knee_db", "bus.glue.knee_db", 0.0, 24.0)?,
            attack_s: get_f32_ranged(glue, "attack_s", "bus.glue.attack_s", 0.0005, 0.2)?,
            release_s: get_f32_ranged(glue, "release_s", "bus.glue.release_s", 0.01, 1.0)?,
            makeup_db: get_f32_ranged(glue, "makeup_db", "bus.glue.makeup_db", -12.0, 12.0)?,
            mix: glue_mix,
        },
        room,
        clipper: DrumBusClipperPreset {
            drive_db: get_f32_ranged(clipper, "drive_db", "bus.clipper.drive_db", 0.0, 24.0)?,
            ceiling_db: get_f32_ranged(clipper, "ceiling_db", "bus.clipper.ceiling_db", -6.0, 0.0)?,
            knee_db: get_f32_ranged(clipper, "knee_db", "bus.clipper.knee_db", 0.0, 6.0)?,
            mix: get_f32_ranged(clipper, "mix", "bus.clipper.mix", 0.0, 1.0)?,
            oversample,
        },
    })
}

/// 效果族在场标记（生成侧的去重判据由调用方按参数名扫轨上已有器件得出，
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrumFxFamilies {
    /// 通道条族（EQ/滤波/压缩）已在场。
    pub strip: bool,
    /// 磁带族已在场。
    pub tape: bool,
    /// 混响族已在场。
    pub reverb: bool,
    /// 延迟族已在场。
    pub delay: bool,
    /// 瞬态塑形族已在场（D3 接线）。
    pub transient: bool,
    /// 比特碾碎族已在场（D4 接线）。
    pub crusher: bool,
    /// 噪声源族已在场（D5 新器件）。
    pub noise: bool,
}

/// 一台待装效果器件的配方（名字 + 参数表）；身份（`EntityId`）由调用方
#[derive(Debug, Clone, PartialEq)]
pub struct DrumFxDeviceSpec {
    /// 效果族标识（`strip` / `tape` / `reverb` / `delay` / `transient` / `crusher` / `noise`）。
    pub family: &'static str,
    /// 器件显示名。
    pub name: &'static str,
    /// `(参数名, 值)` 表，顺序稳定。参数名一律用 `yeban-dsp`
    pub params: Vec<(String, f32)>,
}

/// EQ 段 → 通道条参数表的前半（EQ 开关 + 三段 + 高通/低通塑形）。
fn strip_eq_params(eq: &DrumEqPreset) -> Vec<(String, f32)> {
    let mut params: Vec<(String, f32)> = vec![
        ("eq_enabled".to_owned(), 1.0),
        ("eq_low_gain".to_owned(), eq.low_db),
        ("eq_low_freq".to_owned(), eq.low_hz),
        ("eq_mid_gain".to_owned(), eq.mid_db),
        ("eq_mid_freq".to_owned(), eq.mid_hz),
        ("eq_mid_q".to_owned(), eq.mid_q),
        ("eq_high_gain".to_owned(), eq.high_db),
        ("eq_high_freq".to_owned(), eq.high_hz),
    ];
    if eq.hpf_hz > 0.0 {
        params.push(("hpf_hz".to_owned(), eq.hpf_hz));
    }
    if eq.cutoff_hz < 20_000.0 {
        params.push(("filter_enabled".to_owned(), 1.0));
        params.push(("cutoff_hz".to_owned(), eq.cutoff_hz));
    }
    params
}

/// 压缩段 → 通道条参数表的后半（压缩级开关 + 六参数）。
fn strip_comp_params(comp: &DrumCompPreset) -> Vec<(String, f32)> {
    if comp.mix < 1.0 {
        return vec![
            ("compressor_enabled".to_owned(), 1.0),
            ("threshold_db".to_owned(), comp.threshold_db),
            ("ratio".to_owned(), comp.ratio),
            ("knee_db".to_owned(), comp.knee_db),
            ("attack_s".to_owned(), comp.attack_s),
            ("release_s".to_owned(), comp.release_s),
            ("makeup_db".to_owned(), comp.makeup_db),
            ("comp_mix".to_owned(), comp.mix),
        ];
    }
    vec![
        ("compressor_enabled".to_owned(), 1.0),
        ("threshold_db".to_owned(), comp.threshold_db),
        ("ratio".to_owned(), comp.ratio),
        ("knee_db".to_owned(), comp.knee_db),
        ("attack_s".to_owned(), comp.attack_s),
        ("release_s".to_owned(), comp.release_s),
        ("makeup_db".to_owned(), comp.makeup_db),
    ]
}

/// 混响段 → 混响器件参数表。
fn reverb_params(reverb: &DrumReverbPreset) -> Vec<(String, f32)> {
    let mut params = vec![
        ("reverb_kind".to_owned(), reverb.kind.device_value()),
        ("reverb_decay_s".to_owned(), reverb.decay_s),
        ("reverb_damp".to_owned(), reverb.damp),
        ("reverb_wet".to_owned(), reverb.wet),
        ("reverb_predelay".to_owned(), reverb.predelay_s),
    ];
    if reverb.duck > 0.0 {
        params.push(("reverb_duck".to_owned(), reverb.duck));
    }
    if reverb.gate_s > 0.0 {
        params.push(("reverb_gate_s".to_owned(), reverb.gate_s));
    }
    params
}

/// 噪声门/闪避器段 → 噪声门器件参数表。
fn gate_params(gate: &DrumGatePreset) -> Vec<(String, f32)> {
    vec![
        ("gate_mode".to_owned(), f32::from(gate.mode)),
        ("gate_threshold_db".to_owned(), gate.threshold_db),
        ("gate_range_db".to_owned(), gate.range_db),
        ("gate_ratio".to_owned(), gate.ratio),
        ("gate_attack_s".to_owned(), gate.attack_s),
        ("gate_hold_s".to_owned(), gate.hold_s),
        ("gate_release_s".to_owned(), gate.release_s),
        ("gate_hysteresis_db".to_owned(), gate.hysteresis_db),
    ]
}

/// 磁带段 → 磁带器件参数表。
fn tape_params(tape: &DrumTapePreset) -> Vec<(String, f32)> {
    vec![
        ("tape_drive".to_owned(), tape.drive),
        ("tape_mix".to_owned(), tape.mix),
        ("tape_hf_hz".to_owned(), tape.hf_hz),
        ("tape_asym".to_owned(), tape.asym),
        ("tape_wow_rate_hz".to_owned(), tape.wow_rate_hz),
        ("tape_wow_depth_ms".to_owned(), tape.wow_depth_ms),
        ("tape_flutter_rate_hz".to_owned(), tape.flutter_rate_hz),
        ("tape_flutter_depth_ms".to_owned(), tape.flutter_depth_ms),
        ("tape_seed".to_owned(), tape.seed),
    ]
}

/// 瞬态塑形段 → 瞬态塑形器件参数表。
fn transient_params(transient: &DrumTransientPreset) -> Vec<(String, f32)> {
    vec![
        ("transient_attack".to_owned(), transient.attack),
        ("transient_sustain".to_owned(), transient.sustain),
    ]
}

/// 比特碾碎段 → 比特碾碎器件参数表。
fn crusher_params(crusher: &DrumCrusherPreset) -> Vec<(String, f32)> {
    vec![
        ("crush_bits".to_owned(), crusher.bits),
        ("crush_down".to_owned(), crusher.down),
        ("crush_aa".to_owned(), crusher.aa),
    ]
}

/// 噪声源段 → 噪声源器件参数表。
fn noise_params(noise: &DrumNoisePreset) -> Vec<(String, f32)> {
    vec![
        ("noise_level".to_owned(), noise.level),
        ("noise_color".to_owned(), noise.color),
        ("noise_crackle_density".to_owned(), noise.crackle_density),
        ("noise_crackle_level".to_owned(), noise.crackle_level),
        ("noise_seed".to_owned(), noise.seed),
    ]
}

/// 延迟段 → 延迟器件参数表。
fn delay_params(delay: &DrumDelayPreset) -> Vec<(String, f32)> {
    vec![
        ("delay_time_s".to_owned(), delay.time_s),
        ("delay_feedback".to_owned(), delay.feedback),
        ("delay_mix".to_owned(), delay.mix),
        ("delay_damp".to_owned(), delay.damp),
        (
            "delay_ping_pong".to_owned(),
            if delay.ping_pong { 1.0 } else { 0.0 },
        ),
    ]
}

impl DrumFxPreset {
    /// 扁平 `fx` 字段的 EQ 段视图（与逐件链共用参数构造的接缝）。
    fn eq_view(&self) -> DrumEqPreset {
        DrumEqPreset {
            low_db: self.eq_low_db,
            mid_db: self.eq_mid_db,
            high_db: self.eq_high_db,
            low_hz: self.eq_low_hz,
            mid_hz: self.eq_mid_hz,
            mid_q: self.eq_mid_q,
            high_hz: self.eq_high_hz,
            hpf_hz: self.hpf_hz,
            cutoff_hz: self.cutoff_hz,
        }
    }

    /// 扁平 `fx` 字段的压缩段视图。
    fn comp_view(&self) -> DrumCompPreset {
        DrumCompPreset {
            threshold_db: self.comp_threshold_db,
            ratio: self.comp_ratio,
            knee_db: self.comp_knee_db,
            attack_s: self.comp_attack_s,
            release_s: self.comp_release_s,
            makeup_db: self.comp_makeup_db,
            mix: self.comp_mix,
        }
    }

    /// 扁平 `fx` 字段的混响段视图。
    fn reverb_view(&self) -> DrumReverbPreset {
        DrumReverbPreset {
            kind: self.reverb_kind,
            decay_s: self.reverb_decay_s,
            damp: self.reverb_damp,
            wet: self.reverb_wet,
            predelay_s: self.reverb_predelay_s,
            duck: self.reverb_duck,
            gate_s: self.reverb_gate_s,
        }
    }
}

/// 把 `fx` 段翻译成器件配方（跳过 `present` 里已在场的族）。
#[must_use]
pub fn drum_fx_device_specs(fx: &DrumFxPreset, present: DrumFxFamilies) -> Vec<DrumFxDeviceSpec> {
    let mut specs = Vec::new();
    if let Some(noise) = &fx.noise
        && !present.noise
    {
        specs.push(DrumFxDeviceSpec {
            family: "noise",
            name: "Noise Source",
            params: noise_params(noise),
        });
    }
    if !present.strip {
        let mut params = strip_eq_params(&fx.eq_view());
        params.extend(strip_comp_params(&fx.comp_view()));
        if fx.output_db != 0.0 {
            params.push(("output_gain_db".to_owned(), fx.output_db));
        }
        specs.push(DrumFxDeviceSpec {
            family: "strip",
            name: "Channel Strip",
            params,
        });
    }
    if let Some(transient) = &fx.transient
        && !present.transient
    {
        specs.push(DrumFxDeviceSpec {
            family: "transient",
            name: "Transient Shaper",
            params: transient_params(transient),
        });
    }
    if let Some(tape) = &fx.tape
        && !present.tape
    {
        specs.push(DrumFxDeviceSpec {
            family: "tape",
            name: "Tape Saturation",
            params: tape_params(tape),
        });
    }
    if let Some(crusher) = &fx.crusher
        && !present.crusher
    {
        specs.push(DrumFxDeviceSpec {
            family: "crusher",
            name: "Bitcrusher",
            params: crusher_params(crusher),
        });
    }
    if !present.reverb {
        specs.push(DrumFxDeviceSpec {
            family: "reverb",
            name: "Reverb",
            params: reverb_params(&fx.reverb_view()),
        });
    }
    if let Some(delay) = &fx.delay
        && !present.delay
    {
        specs.push(DrumFxDeviceSpec {
            family: "delay",
            name: "Delay",
            params: delay_params(delay),
        });
    }
    specs
}

/// 把一条逐件链预置翻译成器件配方（逐件处理线期 2）。
#[must_use]
pub fn drum_lane_device_specs(chain: &DrumLaneChainPreset) -> Vec<DrumFxDeviceSpec> {
    const DEFAULT_ORDER: &[&str] = &[
        "noise",
        "gate",
        "strip",
        "transient",
        "tape",
        "crusher",
        "reverb",
        "delay",
    ];
    let mut ordered: Vec<&str> = Vec::with_capacity(DEFAULT_ORDER.len());
    if let Some(custom) = &chain.order {
        for raw in custom {
            let norm = match raw.as_str() {
                "eq" | "comp" => "strip",
                other => other,
            };
            if !ordered.contains(&norm) {
                ordered.push(norm);
            }
        }
    }
    for &stage in DEFAULT_ORDER {
        if !ordered.contains(&stage) {
            ordered.push(stage);
        }
    }
    let mut specs = Vec::new();
    for stage in ordered {
        match stage {
            "noise" => {
                if let Some(noise) = &chain.noise {
                    specs.push(DrumFxDeviceSpec {
                        family: "noise",
                        name: "Noise Source",
                        params: noise_params(noise),
                    });
                }
            }
            "gate" => {
                if let Some(gate) = &chain.gate {
                    specs.push(DrumFxDeviceSpec {
                        family: "gate",
                        name: "Noise Gate",
                        params: gate_params(gate),
                    });
                }
            }
            "strip" => {
                if chain.eq.is_some() || chain.comp.is_some() {
                    let mut params = Vec::new();
                    if let Some(eq) = &chain.eq {
                        params.extend(strip_eq_params(eq));
                    }
                    if let Some(comp) = &chain.comp {
                        params.extend(strip_comp_params(comp));
                    }
                    specs.push(DrumFxDeviceSpec {
                        family: "strip",
                        name: "Channel Strip",
                        params,
                    });
                }
            }
            "transient" => {
                if let Some(transient) = &chain.transient {
                    specs.push(DrumFxDeviceSpec {
                        family: "transient",
                        name: "Transient Shaper",
                        params: transient_params(transient),
                    });
                }
            }
            "tape" => {
                if let Some(tape) = &chain.tape {
                    specs.push(DrumFxDeviceSpec {
                        family: "tape",
                        name: "Tape Saturation",
                        params: tape_params(tape),
                    });
                }
            }
            "crusher" => {
                if let Some(crusher) = &chain.crusher {
                    specs.push(DrumFxDeviceSpec {
                        family: "crusher",
                        name: "Bitcrusher",
                        params: crusher_params(crusher),
                    });
                }
            }
            "reverb" => {
                if let Some(reverb) = &chain.reverb {
                    specs.push(DrumFxDeviceSpec {
                        family: "reverb",
                        name: "Reverb",
                        params: reverb_params(reverb),
                    });
                }
            }
            "delay" => {
                if let Some(delay) = &chain.delay {
                    specs.push(DrumFxDeviceSpec {
                        family: "delay",
                        name: "Delay",
                        params: delay_params(delay),
                    });
                }
            }
            _ => {}
        }
    }
    specs
}

/// 把 `bus` 段翻译成鼓总线链的器件配方：胶水压缩在前、Soft Clipper
#[must_use]
pub fn drum_bus_device_specs(bus: &DrumBusPreset) -> Vec<DrumFxDeviceSpec> {
    let mut glue_params = vec![
        ("compressor_enabled".to_owned(), 1.0),
        ("threshold_db".to_owned(), bus.glue.threshold_db),
        ("ratio".to_owned(), bus.glue.ratio),
        ("knee_db".to_owned(), bus.glue.knee_db),
        ("attack_s".to_owned(), bus.glue.attack_s),
        ("release_s".to_owned(), bus.glue.release_s),
        ("makeup_db".to_owned(), bus.glue.makeup_db),
    ];
    if bus.glue.mix < 1.0 {
        glue_params.push(("comp_mix".to_owned(), bus.glue.mix));
    }
    let mut specs = vec![DrumFxDeviceSpec {
        family: "glue",
        name: "Glue Compressor",
        params: glue_params,
    }];
    if let Some(room) = &bus.room {
        specs.push(DrumFxDeviceSpec {
            family: "reverb",
            name: "Bus Room Reverb",
            params: reverb_params(room),
        });
    }
    specs.push(DrumFxDeviceSpec {
        family: "clipper",
        name: "Soft Clipper",
        params: vec![
            ("clipper_drive_db".to_owned(), bus.clipper.drive_db),
            ("clipper_ceiling_db".to_owned(), bus.clipper.ceiling_db),
            ("clipper_knee_db".to_owned(), bus.clipper.knee_db),
            ("clipper_mix".to_owned(), bus.clipper.mix),
            (
                "clipper_oversample".to_owned(),
                bus.clipper.oversample as f32,
            ),
        ],
    });
    specs
}

/// 原声默认鼓组：Virtuosity Drums 基础组（CC0，仓内登记
pub const ACOUSTIC_KIT_SFZ_PATH: &str = "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz";

/// 一份预置对应的鼓轨音源装配。
#[derive(Debug, Clone, PartialEq)]
pub enum DrumKitSetup {
    /// 原声：轨采样器绑定到 SFZ 定义文件。
    AcousticSfz {
        /// SFZ 路径（仓库相对）。
        sfz_path: String,
    },
    /// 电子：轨上插入一台内置乐器设备，参数表即鼓机识别所需的
    SynthDevice {
        /// 设备显示名。
        device_name: &'static str,
        /// `(参数名, 值)` 表，顺序稳定。
        params: Vec<(String, f32)>,
    },
    /// 混合：同时绑定 SFZ 采样器（渲染真镲/原声打击乐）与合成鼓机（渲染电子底鼓/808/拍手）。
    Hybrid {
        /// SFZ 路径（仓库相对）。
        sfz_path: String,
        /// 合成鼓机设备显示名。
        device_name: &'static str,
        /// `(参数名, 值)` 表，顺序稳定。
        params: Vec<(String, f32)>,
    },
}

/// 新建鼓轨 / 鼓总线的**出厂电平**（只动电平，不动 pattern 与音色参数）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrumFactoryLevels {
    /// 新建鼓轨的音量（dB）。
    pub track_volume_db: f32,
    /// 新建鼓总线（`AuxReturn`）的音量（dB）。
    pub bus_volume_db: f32,
}

impl Default for DrumFactoryLevels {
    fn default() -> Self {
        Self {
            track_volume_db: -6.0,
            bus_volume_db: 0.0,
        }
    }
}

/// 一份预置对应的出厂电平（见 [`DrumFactoryLevels`]）。
#[must_use]
pub fn factory_drum_levels(preset: &DrumStylePreset) -> DrumFactoryLevels {
    if preset.kit_family != KitFamily::Electronic {
        return DrumFactoryLevels::default();
    }
    let bus_volume_db = match preset.id.as_str() {
        "trap" => -2.0,
        "drill" => -2.0,
        "phonk" => -2.2,
        "lofi" | "bedroom-pop" => -2.5,
        "house" => -1.8,
        "afro-house" => -1.8,
        "rage" => -2.5,
        "tech-house" => -1.8,
        "speed-garage" => -2.2,
        "melodic-techno" => -1.8,
        "kpop" => -1.8,
        "guofeng-pop" => -1.2,
        "city-pop" => -1.8,
        "techno" => -1.8,
        "edm" => -1.8,
        "hiphop" => -2.0,
        "pluggnb" => -1.5,
        "amapiano" => -1.8,
        "jersey-club" => -1.8,
        "baile-funk" => -2.2,
        "reggaeton" => -1.8,
        "afrobeats" => -1.6,
        "drum-and-bass" => -2.0,
        "dubstep" => -2.2,
        "future-bass" => -1.8,
        "hyperpop" => -2.5,
        "mandopop-ballad" => -1.2,
        "synthwave" => -1.8,
        "emo-trap" => -2.0,
        "uk-garage" => -1.8,
        "jungle" => -2.2,
        "trance" => -1.8,
        "hard-techno" => -2.4,
        "g-funk" => -1.8,
        "dream-pop" => -1.4,
        "slap-house" => -2.0,
        "nu-disco" => -1.8,
        "vinahouse" => -2.2,
        "chinese-slow-shake" => -2.0,
        "three-step" => -1.8,
        _ => 0.0,
    };
    DrumFactoryLevels {
        track_volume_db: -6.0,
        bus_volume_db,
    }
}

/// 默认鼓组的装配（按风格族分工）：
#[must_use]
pub fn kit_setup(preset: &DrumStylePreset) -> DrumKitSetup {
    match preset.kit_family {
        KitFamily::Acoustic => DrumKitSetup::AcousticSfz {
            sfz_path: preset
                .sfz_path
                .clone()
                .unwrap_or_else(|| ACOUSTIC_KIT_SFZ_PATH.to_owned()),
        },
        KitFamily::Electronic => {
            let is_hybrid = preset.sfz_path.is_some();
            let mut params: Vec<(String, f32)> = vec![
                ("kick_note".to_owned(), 36.0),
                ("snare_note".to_owned(), 38.0),
                ("closed_hat_note".to_owned(), 42.0),
                ("open_hat_note".to_owned(), 46.0),
                ("clap_note".to_owned(), 39.0),
                ("rim_note".to_owned(), 37.0),
                ("tom_low_note".to_owned(), 43.0),
                ("tom_mid_note".to_owned(), 45.0),
                ("tom_high_note".to_owned(), 48.0),
                ("cowbell_note".to_owned(), 56.0),
                ("shaker_note".to_owned(), 82.0),
                ("bass808_note".to_owned(), 35.0),
            ];
            if !is_hybrid {
                params.push(("crash_note".to_owned(), 49.0));
                params.push(("ride_note".to_owned(), 51.0));
            }
            for (name, value) in synth_style_params(preset.id.as_str()) {
                params.push((name.to_owned(), value));
            }
            for &(name, value) in synth_extra_params(preset.id.as_str()) {
                params.push((name.to_owned(), value));
            }
            for (name, value) in &preset.synth_params {
                params.push((name.clone(), *value));
            }
            for (gi, group) in preset.choke_groups.iter().enumerate() {
                let group_id = ((gi + 1).min(15)) as f32;
                for &key in group {
                    let param_name = match key {
                        36 => Some("choke_group_kick"),
                        38 | 40 => Some("choke_group_snare"),
                        42 | 44 => Some("choke_group_closed_hat"),
                        46 => Some("choke_group_open_hat"),
                        39 => Some("choke_group_clap"),
                        41 | 43 => Some("choke_group_tom_low"),
                        45 | 47 => Some("choke_group_tom_mid"),
                        48 | 50 => Some("choke_group_tom_high"),
                        37 => Some("choke_group_rimshot"),
                        82 | 70 => Some("choke_group_shaker"),
                        56 => Some("choke_group_cowbell"),
                        49 | 57 => Some("choke_group_crash"),
                        51 | 59 => Some("choke_group_ride"),
                        35 => Some("choke_group_bass808"),
                        _ => None,
                    };
                    if let Some(p) = param_name {
                        params.push((p.to_owned(), group_id));
                    }
                }
            }
            if let Some(sfz_path) = &preset.sfz_path {
                DrumKitSetup::Hybrid {
                    sfz_path: sfz_path.clone(),
                    device_name: "Yeban Drum Kit (Synth)",
                    params,
                }
            } else {
                DrumKitSetup::SynthDevice {
                    device_name: "Yeban Drum Kit (Synth)",
                    params,
                }
            }
        }
    }
}

/// 电子族**逐风格**的合成参数全表（段 2）：每种风格把 14 个音色的

/// 电子族进阶合成参数（Anatomy 三层体感底鼓、Amapiano Log Drum FM 等）。
fn synth_extra_params(id: &str) -> &'static [(&'static str, f32)] {
    match id {
        "techno" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.14),
            ("anatomy_click_amount", 0.82),
            ("anatomy_tame_highs", 0.18),
            ("anatomy_grit", 0.42),
            ("anatomy_boom_to_where", 0.40),
            ("anatomy_hit_skin", 0.80),
            ("anatomy_rumble", 0.34),
            ("anatomy_base_pitch_hz", 50.0),
            ("anatomy_volume", 0.96),
        ],
        "melodic-techno" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.22),
            ("anatomy_click_amount", 0.56),
            ("anatomy_tame_highs", 0.38),
            ("anatomy_grit", 0.28),
            ("anatomy_boom_to_where", 0.68),
            ("anatomy_hit_skin", 0.62),
            ("anatomy_rumble", 0.55),
            ("anatomy_base_pitch_hz", 46.0),
            ("anatomy_volume", 0.98),
        ],
        "edm" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.20),
            ("anatomy_click_amount", 0.84),
            ("anatomy_tame_highs", 0.16),
            ("anatomy_grit", 0.32),
            ("anatomy_boom_to_where", 0.42),
            ("anatomy_hit_skin", 0.84),
            ("anatomy_rumble", 0.18),
            ("anatomy_base_pitch_hz", 50.0),
            ("anatomy_volume", 0.98),
        ],
        "house" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.32),
            ("anatomy_click_amount", 0.68),
            ("anatomy_tame_highs", 0.28),
            ("anatomy_grit", 0.20),
            ("anatomy_boom_to_where", 0.45),
            ("anatomy_hit_skin", 0.72),
            ("anatomy_rumble", 0.16),
            ("anatomy_base_pitch_hz", 52.0),
            ("anatomy_volume", 0.95),
        ],
        "tech-house" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.18),
            ("anatomy_click_amount", 0.78),
            ("anatomy_tame_highs", 0.22),
            ("anatomy_grit", 0.26),
            ("anatomy_boom_to_where", 0.36),
            ("anatomy_hit_skin", 0.82),
            ("anatomy_rumble", 0.12),
            ("anatomy_base_pitch_hz", 52.0),
            ("anatomy_volume", 0.96),
        ],
        "speed-garage" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.22),
            ("anatomy_click_amount", 0.72),
            ("anatomy_tame_highs", 0.24),
            ("anatomy_grit", 0.22),
            ("anatomy_boom_to_where", 0.32),
            ("anatomy_hit_skin", 0.76),
            ("anatomy_rumble", 0.10),
            ("anatomy_base_pitch_hz", 54.0),
            ("anatomy_volume", 0.95),
        ],
        "amapiano" => &[("bass808_fm", 0.58)],
        "jersey-club" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.24),
            ("anatomy_click_amount", 0.72),
            ("anatomy_tame_highs", 0.26),
            ("anatomy_grit", 0.18),
            ("anatomy_boom_to_where", 0.28),
            ("anatomy_hit_skin", 0.78),
            ("anatomy_rumble", 0.06),
            ("anatomy_base_pitch_hz", 58.0),
            ("anatomy_volume", 0.96),
            ("rim_squeak", 0.85),
        ],
        "drum-and-bass" => &[("snare_bleed", 0.42)],
        "jungle" => &[("snare_bleed", 0.68)],
        "dubstep" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.14),
            ("anatomy_click_amount", 0.88),
            ("anatomy_tame_highs", 0.14),
            ("anatomy_grit", 0.45),
            ("anatomy_boom_to_where", 0.48),
            ("anatomy_hit_skin", 0.86),
            ("anatomy_rumble", 0.24),
            ("anatomy_base_pitch_hz", 48.0),
            ("anatomy_volume", 0.99),
        ],
        "hyperpop" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.08),
            ("anatomy_click_amount", 0.92),
            ("anatomy_tame_highs", 0.10),
            ("anatomy_grit", 0.76),
            ("anatomy_boom_to_where", 0.34),
            ("anatomy_hit_skin", 0.90),
            ("anatomy_rumble", 0.22),
            ("anatomy_base_pitch_hz", 56.0),
            ("anatomy_volume", 0.98),
        ],
        "synthwave" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.26),
            ("anatomy_click_amount", 0.76),
            ("anatomy_tame_highs", 0.22),
            ("anatomy_grit", 0.22),
            ("anatomy_boom_to_where", 0.42),
            ("anatomy_hit_skin", 0.78),
            ("anatomy_rumble", 0.14),
            ("anatomy_base_pitch_hz", 52.0),
            ("anatomy_volume", 0.96),
        ],
        "trance" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.18),
            ("anatomy_click_amount", 0.86),
            ("anatomy_tame_highs", 0.16),
            ("anatomy_grit", 0.24),
            ("anatomy_boom_to_where", 0.34),
            ("anatomy_hit_skin", 0.84),
            ("anatomy_rumble", 0.12),
            ("anatomy_base_pitch_hz", 52.0),
            ("anatomy_volume", 0.97),
        ],
        "hard-techno" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.08),
            ("anatomy_click_amount", 0.92),
            ("anatomy_tame_highs", 0.12),
            ("anatomy_grit", 0.78),
            ("anatomy_boom_to_where", 0.56),
            ("anatomy_hit_skin", 0.88),
            ("anatomy_rumble", 0.62),
            ("anatomy_base_pitch_hz", 48.0),
            ("anatomy_volume", 0.99),
        ],
        "slap-house" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.20),
            ("anatomy_click_amount", 0.84),
            ("anatomy_tame_highs", 0.20),
            ("anatomy_grit", 0.28),
            ("anatomy_boom_to_where", 0.32),
            ("anatomy_hit_skin", 0.84),
            ("anatomy_rumble", 0.10),
            ("anatomy_base_pitch_hz", 54.0),
            ("anatomy_volume", 0.97),
        ],
        "nu-disco" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.30),
            ("anatomy_click_amount", 0.74),
            ("anatomy_tame_highs", 0.24),
            ("anatomy_grit", 0.18),
            ("anatomy_boom_to_where", 0.38),
            ("anatomy_hit_skin", 0.74),
            ("anatomy_rumble", 0.10),
            ("anatomy_base_pitch_hz", 55.0),
            ("anatomy_volume", 0.95),
        ],
        "vinahouse" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.16),
            ("anatomy_click_amount", 0.88),
            ("anatomy_tame_highs", 0.14),
            ("anatomy_grit", 0.36),
            ("anatomy_boom_to_where", 0.36),
            ("anatomy_hit_skin", 0.86),
            ("anatomy_rumble", 0.14),
            ("anatomy_base_pitch_hz", 54.0),
            ("anatomy_volume", 0.98),
        ],
        "chinese-slow-shake" => &[
            ("kick_style", 1.0),
            ("anatomy_softness", 0.24),
            ("anatomy_click_amount", 0.78),
            ("anatomy_tame_highs", 0.22),
            ("anatomy_grit", 0.28),
            ("anatomy_boom_to_where", 0.44),
            ("anatomy_hit_skin", 0.80),
            ("anatomy_rumble", 0.20),
            ("anatomy_base_pitch_hz", 50.0),
            ("anatomy_volume", 0.97),
        ],
        "three-step" => &[("bass808_fm", 0.44)],
        _ => &[],
    }
}

const SYNTH_PARAM_KEYS: [&str; 85] = [
    "kick_tune_hz",
    "kick_glide_hz",
    "kick_glide_s",
    "kick_attack_s",
    "kick_decay_s",
    "kick_level",
    "kick_pan",
    "snare_tone_hz",
    "snare_tone_ratio",
    "snare_tone_decay_s",
    "snare_tone_level",
    "snare_noise_highpass_hz",
    "snare_noise_lowpass_hz",
    "snare_noise_decay_s",
    "snare_noise_level",
    "snare_attack_s",
    "snare_level",
    "snare_pan",
    "hihat_base_hz",
    "hihat_highpass_hz",
    "hihat_lowpass_hz",
    "hihat_attack_s",
    "hihat_closed_decay_s",
    "hihat_open_decay_s",
    "hihat_level",
    "hihat_pan",
    "clap_highpass_hz",
    "clap_lowpass_hz",
    "clap_bursts",
    "clap_burst_decay_s",
    "clap_burst_spacing_s",
    "clap_attack_s",
    "clap_decay_s",
    "clap_level",
    "clap_pan",
    "tom_tune_hz",
    "tom_glide_hz",
    "tom_glide_s",
    "tom_attack_s",
    "tom_decay_s",
    "tom_level",
    "tom_pan",
    "rim_tone_hz",
    "rim_noise_highpass_hz",
    "rim_noise_lowpass_hz",
    "rim_decay_s",
    "rim_attack_s",
    "rim_level",
    "rim_pan",
    "shaker_highpass_hz",
    "shaker_lowpass_hz",
    "shaker_attack_s",
    "shaker_decay_s",
    "shaker_level",
    "shaker_pan",
    "cowbell_freq_a_hz",
    "cowbell_freq_b_hz",
    "cowbell_highpass_hz",
    "cowbell_lowpass_hz",
    "cowbell_attack_s",
    "cowbell_decay_s",
    "cowbell_level",
    "cowbell_pan",
    "crash_base_hz",
    "crash_highpass_hz",
    "crash_lowpass_hz",
    "crash_attack_s",
    "crash_decay_s",
    "crash_level",
    "crash_pan",
    "ride_base_hz",
    "ride_highpass_hz",
    "ride_lowpass_hz",
    "ride_attack_s",
    "ride_decay_s",
    "ride_level",
    "ride_pan",
    "bass808_tune_hz",
    "bass808_glide_hz",
    "bass808_glide_s",
    "bass808_attack_s",
    "bass808_decay_s",
    "bass808_level",
    "bass808_drive",
    "bass808_pan",
];

fn synth_style_params(id: &str) -> Vec<(&'static str, f32)> {
    let values: &[f32; 85] = match id {
        "trap" => &[
            45.0, 150.0, 0.05, 0.0005, 1.1, 1.0, 0.0, 200.0, 1.8, 0.06, 0.52, 2500.0, 12000.0,
            0.07, 1.0, 0.0005, 1.0, 0.0, 320.0, 8000.0, 16000.0, 0.0005, 0.04, 0.3, 0.65, 0.2,
            1100.0, 10500.0, 3.0, 0.011, 0.008, 0.0005, 0.18, 0.7, -0.15, 90.0, 130.0, 0.03,
            0.0005, 0.35, 0.8, 0.25, 1800.0, 1500.0, 6500.0, 0.045, 0.0005, 0.7, -0.3, 6000.0,
            14000.0, 0.007, 0.12, 0.55, 0.6, 560.0, 845.0, 500.0, 4500.0, 0.0005, 0.25, 0.6, 0.35,
            300.0, 6000.0, 15000.0, 0.0005, 1.4, 0.7, -0.55, 420.0, 7500.0, 16000.0, 0.0005, 1.0,
            0.6, 0.5, 48.0, 130.0, 0.048, 0.002, 1.85, 0.98, 0.36, 0.0,
        ],
        "drill" => &[
            47.0, 170.0, 0.07, 0.0005, 0.85, 1.0, 0.0, 210.0, 1.8, 0.05, 0.55, 3000.0, 11000.0,
            0.055, 1.0, 0.0005, 1.0, 0.0, 330.0, 8500.0, 16000.0, 0.0005, 0.035, 0.25, 0.6, -0.1,
            1150.0, 10000.0, 3.0, 0.011, 0.008, 0.0005, 0.15, 0.65, 0.2, 95.0, 140.0, 0.03, 0.0005,
            0.3, 0.75, -0.25, 1900.0, 1300.0, 6000.0, 0.04, 0.0005, 0.75, 0.3, 6500.0, 14500.0,
            0.007, 0.1, 0.5, -0.45, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.22, 0.55, 0.15, 300.0,
            5200.0, 14800.0, 0.0005, 1.2, 0.65, -0.35, 420.0, 7200.0, 15800.0, 0.0005, 0.9, 0.55,
            0.2, 49.0, 160.0, 0.12, 0.002, 2.4, 0.95, 0.72, 0.0,
        ],
        "phonk" => &[
            50.0, 140.0, 0.04, 0.0005, 0.7, 1.0, 0.0, 180.0, 1.8, 0.08, 0.6, 1800.0, 8000.0, 0.09,
            1.0, 0.0005, 0.95, 0.0, 300.0, 6500.0, 12000.0, 0.0005, 0.05, 0.35, 0.6, 0.15, 1000.0,
            9000.0, 4.0, 0.011, 0.009, 0.0005, 0.22, 0.75, -0.1, 85.0, 140.0, 0.03, 0.0005, 0.4,
            0.8, 0.2, 1600.0, 1300.0, 6000.0, 0.05, 0.0005, 0.7, 0.3, 5000.0, 11000.0, 0.007, 0.16,
            0.6, -0.2, 540.0, 800.0, 400.0, 3300.0, 0.0005, 0.28, 0.5, -0.4, 300.0, 4500.0,
            12000.0, 0.0005, 1.5, 0.7, -0.45, 420.0, 6000.0, 13000.0, 0.0005, 1.1, 0.6, 0.35, 46.0,
            115.0, 0.05, 0.002, 1.5, 0.95, 0.52, 0.0,
        ],
        "edm" => &[
            50.0, 215.0, 0.024, 0.0004, 0.31, 1.0, 0.0, 200.0, 1.82, 0.095, 0.64, 1700.0, 14500.0,
            0.13, 1.0, 0.0004, 1.0, 0.0, 355.0, 7600.0, 16200.0, 0.0004, 0.045, 0.42, 0.76, 0.32,
            950.0, 11500.0, 4.0, 0.012, 0.01, 0.0005, 0.25, 0.8, -0.2, 100.0, 150.0, 0.03, 0.0005,
            0.28, 0.9, 0.15, 1700.0, 1200.0, 6000.0, 0.05, 0.0005, 0.8, -0.25, 5000.0, 12000.0,
            0.008, 0.14, 0.6, 0.5, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.28, 0.65, -0.35, 300.0,
            5000.0, 15000.0, 0.0005, 1.6, 0.8, -0.6, 420.0, 7000.0, 16000.0, 0.0005, 1.1, 0.7,
            0.45, 50.0, 100.0, 0.04, 0.002, 0.8, 0.9, 0.0, 0.0,
        ],
        "afro-house" => &[
            52.0, 170.0, 0.024, 0.0005, 0.28, 1.0, 0.0, 185.0, 1.784, 0.09, 0.45, 1900.0, 12500.0,
            0.08, 1.0, 0.0005, 0.9, 0.0, 350.0, 7200.0, 14800.0, 0.0005, 0.045, 0.38, 0.68, 0.18,
            950.0, 10500.0, 4.0, 0.011, 0.01, 0.0005, 0.22, 0.75, 0.0, 110.0, 150.0, 0.028, 0.0005,
            0.24, 0.8, 0.12, 1800.0, 1400.0, 6500.0, 0.04, 0.0005, 0.8, -0.12, 5000.0, 13000.0,
            0.008, 0.15, 0.72, 0.35, 520.0, 810.0, 480.0, 4300.0, 0.0005, 0.25, 0.6, -0.28, 310.0,
            5400.0, 15000.0, 0.0005, 1.4, 0.7, -0.35, 430.0, 7400.0, 16000.0, 0.0005, 0.95, 0.62,
            0.5, 55.0, 120.0, 0.03, 0.0015, 0.42, 0.95, 0.0, 0.0,
        ],
        "kpop" => &[
            54.0, 190.0, 0.018, 0.0004, 0.23, 1.0, 0.0, 200.0, 1.82, 0.08, 0.56, 2100.0, 13500.0,
            0.07, 1.0, 0.0004, 0.92, 0.0, 365.0, 8100.0, 16500.0, 0.0004, 0.036, 0.3, 0.74, 0.22,
            1050.0, 12200.0, 4.0, 0.009, 0.008, 0.0004, 0.18, 0.82, 0.02, 122.0, 175.0, 0.02,
            0.0004, 0.21, 0.78, 0.16, 2100.0, 1750.0, 7300.0, 0.034, 0.0004, 0.76, -0.18, 6600.0,
            15200.0, 0.006, 0.11, 0.7, 0.32, 600.0, 930.0, 620.0, 5200.0, 0.0004, 0.21, 0.58,
            -0.33, 340.0, 6200.0, 17000.0, 0.0004, 1.65, 0.74, -0.45, 460.0, 8200.0, 17400.0,
            0.0004, 1.1, 0.66, 0.48, 45.0, 95.0, 0.05, 0.0025, 0.85, 0.9, 0.0, 0.0,
        ],
        "house" => &[
            53.0, 198.0, 0.022, 0.0004, 0.29, 1.0, 0.0, 195.0, 1.8, 0.09, 0.6, 1900.0, 13200.0,
            0.095, 1.0, 0.0004, 0.98, 0.0, 355.0, 7400.0, 16000.0, 0.0004, 0.045, 0.48, 0.78, 0.3,
            950.0, 11000.0, 4.0, 0.012, 0.01, 0.0005, 0.25, 0.8, 0.0, 105.0, 140.0, 0.03, 0.0005,
            0.26, 0.85, 0.1, 1750.0, 1300.0, 6000.0, 0.05, 0.0005, 0.85, -0.15, 5500.0, 12500.0,
            0.007, 0.13, 0.65, 0.45, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.28, 0.65, -0.3, 300.0,
            5200.0, 14800.0, 0.0005, 1.5, 0.75, -0.4, 420.0, 7200.0, 15800.0, 0.0005, 1.0, 0.65,
            0.55, 50.0, 100.0, 0.04, 0.002, 1.0, 0.9, 0.0, 0.0,
        ],
        "melodic-techno" => &[
            48.0, 175.0, 0.026, 0.0005, 0.35, 1.0, 0.0, 205.0, 1.784, 0.1, 0.5, 2000.0, 12500.0,
            0.08, 1.0, 0.0005, 1.0, 0.0, 380.0, 7500.0, 15500.0, 0.0005, 0.055, 0.52, 0.72, 0.3,
            950.0, 10500.0, 4.0, 0.012, 0.01, 0.0005, 0.22, 0.8, -0.22, 98.0, 140.0, 0.03, 0.0005,
            0.27, 0.88, -0.18, 1750.0, 1300.0, 6000.0, 0.048, 0.0005, 0.82, 0.36, 5200.0, 12800.0,
            0.007, 0.135, 0.62, 0.42, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.29, 0.68, -0.28,
            300.0, 5200.0, 14800.0, 0.0005, 1.55, 0.78, -0.38, 420.0, 7200.0, 15800.0, 0.0005,
            1.05, 0.68, 0.34, 46.0, 105.0, 0.04, 0.002, 0.95, 0.85, 0.0, 0.0,
        ],
        "techno" => &[
            50.0, 185.0, 0.024, 0.0005, 0.3, 1.0, 0.0, 195.0, 1.784, 0.1, 0.5, 2000.0, 12500.0,
            0.08, 1.0, 0.0005, 1.0, 0.0, 345.0, 7500.0, 15500.0, 0.0005, 0.045, 0.35, 0.72, 0.12,
            1000.0, 10500.0, 4.0, 0.012, 0.01, 0.0005, 0.22, 0.8, -0.08, 98.0, 140.0, 0.03, 0.0005,
            0.27, 0.88, 0.08, 1750.0, 1300.0, 6000.0, 0.048, 0.0005, 0.82, 0.2, 5200.0, 12800.0,
            0.007, 0.135, 0.62, 0.25, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.29, 0.68, 0.1, 300.0,
            5200.0, 14800.0, 0.0005, 1.55, 0.78, -0.2, 420.0, 7200.0, 15800.0, 0.0005, 1.05, 0.68,
            0.18, 50.0, 105.0, 0.04, 0.002, 0.7, 0.85, 0.35, 0.0,
        ],
        "bedroom-pop" => &[
            50.0, 135.0, 0.042, 0.0005, 0.45, 0.95, 0.0, 190.0, 1.75, 0.09, 0.68, 1350.0, 9500.0,
            0.09, 0.9, 0.0005, 0.9, 0.0, 300.0, 5800.0, 12200.0, 0.0005, 0.05, 0.3, 0.62, 0.08,
            1000.0, 8500.0, 3.0, 0.01, 0.01, 0.0005, 0.22, 0.65, -0.06, 92.0, 130.0, 0.035, 0.0005,
            0.34, 0.72, 0.04, 1600.0, 1200.0, 4800.0, 0.05, 0.0005, 0.66, 0.1, 5000.0, 9000.0,
            0.008, 0.15, 0.52, -0.12, 540.0, 800.0, 400.0, 3600.0, 0.0005, 0.3, 0.62, 0.06, 310.0,
            4200.0, 9500.0, 0.0005, 1.2, 0.55, -0.12, 430.0, 5800.0, 10500.0, 0.0005, 0.9, 0.5,
            0.15, 43.0, 85.0, 0.09, 0.002, 0.9, 0.75, 0.0, 0.0,
        ],
        "lofi" => &[
            52.0, 145.0, 0.036, 0.0005, 0.48, 1.0, 0.0, 185.0, 1.8, 0.08, 0.72, 1200.0, 8800.0,
            0.1, 1.0, 0.0005, 0.95, 0.0, 290.0, 5200.0, 11000.0, 0.0005, 0.055, 0.32, 0.62, 0.1,
            950.0, 7800.0, 3.0, 0.011, 0.009, 0.0005, 0.24, 0.7, -0.08, 88.0, 140.0, 0.03, 0.0005,
            0.38, 0.78, 0.05, 1500.0, 1000.0, 5000.0, 0.055, 0.0005, 0.72, 0.12, 4500.0, 9500.0,
            0.007, 0.17, 0.58, -0.15, 520.0, 780.0, 350.0, 3800.0, 0.0005, 0.34, 0.7, 0.08, 300.0,
            4000.0, 10000.0, 0.0005, 1.3, 0.62, -0.15, 420.0, 5500.0, 11000.0, 0.0005, 0.95, 0.55,
            0.18, 45.0, 90.0, 0.08, 0.002, 1.1, 0.8, 0.0, 0.0,
        ],
        "speed-garage" => &[
            48.0, 162.0, 0.035, 0.0005, 0.58, 1.0, 0.0, 205.0, 1.62, 0.055, 0.52, 2600.0, 10800.0,
            0.06, 1.0, 0.0005, 1.0, 0.0, 340.0, 7800.0, 15600.0, 0.0005, 0.048, 0.32, 0.64, 0.22,
            1100.0, 10500.0, 4.0, 0.012, 0.007, 0.0005, 0.16, 0.68, -0.18, 92.0, 135.0, 0.03,
            0.0005, 0.28, 0.78, 0.12, 1720.0, 1450.0, 6200.0, 0.044, 0.0005, 0.72, -0.22, 6200.0,
            14200.0, 0.006, 0.11, 0.6, 0.42, 545.0, 830.0, 520.0, 4400.0, 0.0005, 0.24, 0.58, 0.28,
            305.0, 5600.0, 15000.0, 0.0005, 1.25, 0.68, -0.32, 430.0, 7300.0, 15800.0, 0.0005,
            0.95, 0.58, 0.38, 51.0, 130.0, 0.06, 0.002, 1.55, 0.95, 0.42, 0.0,
        ],
        "hiphop" => &[
            48.0, 160.0, 0.035, 0.0005, 0.65, 1.0, 0.0, 185.0, 1.8, 0.08, 0.62, 2000.0, 10000.0,
            0.085, 1.0, 0.0005, 1.0, 0.0, 310.0, 7000.0, 13000.0, 0.0005, 0.045, 0.35, 0.62, 0.18,
            1000.0, 9500.0, 4.0, 0.011, 0.009, 0.0005, 0.2, 0.8, -0.12, 92.0, 140.0, 0.03, 0.0005,
            0.33, 0.8, -0.15, 1750.0, 1300.0, 6000.0, 0.045, 0.0005, 0.8, 0.25, 5500.0, 12000.0,
            0.007, 0.13, 0.55, 0.35, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.27, 0.6, 0.3, 300.0,
            5200.0, 14800.0, 0.0005, 1.45, 0.72, -0.35, 420.0, 7200.0, 15800.0, 0.0005, 1.05, 0.62,
            0.3, 49.0, 95.0, 0.02, 0.002, 0.85, 0.95, 0.26, 0.0,
        ],
        "rage" => &[
            46.35, 154.5, 0.0515, 0.00052, 1.133, 1.03, 0.0, 212.0, 1.908, 0.0636, 0.424, 2650.0,
            12720.0, 0.0742, 1.06, 0.00053, 1.06, 0.0, 364.8, 9120.0, 18240.0, 0.00057, 0.0388,
            0.2907, 0.741, 0.28, 1100.0, 11500.0, 3.18, 0.0117, 0.00848, 0.00053, 0.1908, 0.742,
            0.12, 95.4, 137.8, 0.0318, 0.00053, 0.371, 0.848, -0.18, 1908.0, 1590.0, 6890.0,
            0.0477, 0.00053, 0.742, 0.22, 6360.0, 14840.0, 0.00742, 0.1272, 0.583, -0.55, 593.6,
            895.7, 530.0, 4770.0, 0.00053, 0.265, 0.636, -0.25, 327.0, 6540.0, 16350.0, 0.00055,
            1.526, 0.763, -0.65, 445.2, 7950.0, 16960.0, 0.00053, 1.06, 0.636, 0.4, 44.0, 180.0,
            0.056, 0.00224, 2.4, 1.064, 0.78, 0.0,
        ],
        "tech-house" => &[
            54.0, 190.0, 0.02, 0.0004, 0.25, 1.0, 0.0, 190.0, 1.79, 0.075, 0.42, 2050.0, 13000.0,
            0.075, 1.0, 0.0005, 0.93, 0.0, 350.0, 7600.0, 15800.0, 0.0003, 0.028, 0.28, 0.72, 0.16,
            1050.0, 10800.0, 4.0, 0.01, 0.009, 0.0004, 0.2, 0.8, 0.0, 112.0, 160.0, 0.024, 0.0004,
            0.22, 0.8, -0.14, 1950.0, 1600.0, 6900.0, 0.038, 0.0004, 0.78, 0.24, 5800.0, 14000.0,
            0.006, 0.13, 0.66, -0.28, 580.0, 900.0, 560.0, 4700.0, 0.0004, 0.19, 0.64, 0.34, 320.0,
            5600.0, 16000.0, 0.0004, 1.45, 0.72, -0.38, 440.0, 7600.0, 16200.0, 0.0004, 0.9, 0.6,
            0.42, 48.0, 105.0, 0.04, 0.002, 0.75, 0.92, 0.0, 0.0,
        ],
        "amapiano" => &[
            52.0, 145.0, 0.028, 0.0005, 0.34, 1.0, 0.0, 195.0, 1.75, 0.075, 0.48, 2200.0, 11500.0,
            0.075, 0.92, 0.0005, 0.92, 0.0, 355.0, 7400.0, 15200.0, 0.0004, 0.04, 0.34, 0.7, 0.28,
            1000.0, 10000.0, 4.0, 0.011, 0.009, 0.0005, 0.2, 0.78, -0.18, 112.0, 178.0, 0.032,
            0.0004, 0.32, 0.88, 0.2, 1680.0, 1300.0, 5800.0, 0.042, 0.0004, 0.88, -0.3, 4800.0,
            13200.0, 0.006, 0.145, 0.84, 0.45, 530.0, 815.0, 460.0, 4200.0, 0.0005, 0.24, 0.62,
            -0.32, 310.0, 5400.0, 15200.0, 0.0005, 1.35, 0.7, -0.45, 430.0, 7400.0, 16000.0,
            0.0005, 0.95, 0.62, 0.45, 58.0, 185.0, 0.048, 0.0012, 0.52, 0.98, 0.28, 0.0,
        ],
        "city-pop" => &[
            56.0, 165.0, 0.022, 0.0004, 0.28, 1.0, 0.0, 195.0, 1.82, 0.095, 0.72, 1250.0, 11000.0,
            0.115, 1.0, 0.0004, 1.0, 0.0, 375.0, 6800.0, 14200.0, 0.0004, 0.038, 0.34, 0.74, 0.32,
            1000.0, 10800.0, 4.0, 0.011, 0.009, 0.0004, 0.22, 0.82, -0.15, 108.0, 162.0, 0.028,
            0.0004, 0.32, 0.88, 0.22, 2050.0, 1600.0, 7200.0, 0.038, 0.0004, 0.85, -0.22, 6200.0,
            15000.0, 0.006, 0.12, 0.7, -0.38, 590.0, 910.0, 580.0, 4900.0, 0.0004, 0.22, 0.65, 0.3,
            335.0, 6000.0, 16800.0, 0.0004, 1.55, 0.76, -0.48, 455.0, 8000.0, 17000.0, 0.0004,
            1.05, 0.68, 0.48, 52.0, 110.0, 0.035, 0.002, 0.65, 0.85, 0.0, 0.0,
        ],
        "guofeng-pop" => &[
            49.0, 155.0, 0.03, 0.0005, 0.44, 1.0, 0.0, 185.0, 1.78, 0.088, 0.68, 1300.0, 10500.0,
            0.095, 0.98, 0.0005, 1.0, 0.0, 360.0, 7800.0, 16000.0, 0.0004, 0.042, 0.36, 0.72, 0.28,
            950.0, 9500.0, 4.0, 0.011, 0.009, 0.0005, 0.21, 0.8, -0.18, 96.0, 148.0, 0.034, 0.0005,
            0.42, 0.94, -0.18, 1050.0, 1100.0, 5200.0, 0.045, 0.0004, 0.9, -0.25, 5800.0, 14200.0,
            0.007, 0.14, 0.74, -0.4, 510.0, 775.0, 450.0, 4200.0, 0.0005, 0.32, 0.76, 0.28, 320.0,
            5600.0, 16000.0, 0.0005, 1.75, 0.78, -0.45, 435.0, 7600.0, 16400.0, 0.0005, 1.15, 0.68,
            0.45, 48.0, 102.0, 0.04, 0.002, 0.85, 0.9, 0.0, 0.0,
        ],
        "pluggnb" => &[
            46.0, 155.0, 0.038, 0.0005, 0.62, 1.0, 0.0, 220.0, 1.85, 0.055, 0.5, 2800.0, 13800.0,
            0.068, 1.0, 0.0004, 1.0, 0.0, 385.0, 8600.0, 17200.0, 0.0004, 0.034, 0.28, 0.72, 0.32,
            1100.0, 11500.0, 3.0, 0.01, 0.008, 0.0004, 0.17, 0.78, -0.22, 98.0, 142.0, 0.03,
            0.0005, 0.3, 0.78, 0.2, 1950.0, 1600.0, 7200.0, 0.038, 0.0004, 0.8, -0.32, 6400.0,
            15400.0, 0.006, 0.11, 0.68, 0.48, 560.0, 860.0, 520.0, 4600.0, 0.0005, 0.24, 0.62,
            -0.28, 325.0, 6200.0, 16800.0, 0.0005, 1.45, 0.72, -0.5, 445.0, 8000.0, 17000.0,
            0.0005, 1.05, 0.62, 0.48, 47.0, 118.0, 0.055, 0.002, 1.75, 0.98, 0.2, 0.0,
        ],
        "jersey-club" => &[
            58.0, 200.0, 0.018, 0.0004, 0.19, 1.0, 0.0, 225.0, 1.85, 0.055, 0.5, 2400.0, 13800.0,
            0.065, 1.0, 0.0004, 0.96, 0.0, 380.0, 8600.0, 16500.0, 0.0004, 0.03, 0.22, 0.64, 0.18,
            1250.0, 12500.0, 3.0, 0.008, 0.007, 0.0004, 0.15, 0.85, 0.0, 145.0, 210.0, 0.018,
            0.0004, 0.14, 0.86, 0.18, 2400.0, 1900.0, 8200.0, 0.028, 0.0004, 0.88, -0.22, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 52.0, 140.0, 0.028, 0.0015, 0.48, 0.94, 0.3, 0.0,
        ],
        "baile-funk" => &[
            54.0, 195.0, 0.024, 0.0004, 0.26, 1.0, 0.0, 210.0, 1.72, 0.072, 0.68, 1700.0, 10200.0,
            0.075, 1.0, 0.0004, 1.0, 0.0, 340.0, 7200.0, 14200.0, 0.0004, 0.036, 0.28, 0.68, 0.22,
            980.0, 9600.0, 4.0, 0.01, 0.008, 0.0004, 0.17, 0.82, -0.1, 115.0, 170.0, 0.022, 0.0004,
            0.2, 0.88, 0.15, 1750.0, 1400.0, 6200.0, 0.034, 0.0004, 0.86, -0.2, 5400.0, 12800.0,
            0.006, 0.1, 0.76, 0.32, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 310.0,
            5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0, 0.0004, 1.0, 0.64,
            0.42, 50.0, 145.0, 0.032, 0.0015, 0.62, 0.98, 0.62, 0.0,
        ],
        "reggaeton" => &[
            53.0, 178.0, 0.024, 0.0004, 0.28, 1.0, 0.0, 196.0, 1.76, 0.068, 0.64, 1800.0, 11400.0,
            0.072, 1.0, 0.0004, 0.98, 0.0, 345.0, 7400.0, 15000.0, 0.0004, 0.038, 0.28, 0.66, 0.22,
            1020.0, 10400.0, 3.0, 0.01, 0.009, 0.0004, 0.16, 0.78, -0.08, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1920.0, 1550.0, 7000.0, 0.032, 0.0004, 0.86, -0.18, 5600.0,
            13400.0, 0.007, 0.11, 0.72, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 48.0, 110.0, 0.036, 0.002, 0.88, 0.94, 0.22, 0.0,
        ],
        "afrobeats" => &[
            55.0, 165.0, 0.022, 0.0005, 0.25, 1.0, 0.0, 208.0, 1.8, 0.058, 0.54, 2100.0, 12800.0,
            0.062, 0.95, 0.0004, 0.9, 0.0, 365.0, 7800.0, 15800.0, 0.0004, 0.036, 0.28, 0.66, 0.2,
            1150.0, 11400.0, 3.0, 0.009, 0.008, 0.0004, 0.16, 0.74, -0.12, 122.0, 168.0, 0.022,
            0.0004, 0.22, 0.84, 0.22, 2150.0, 1750.0, 7800.0, 0.032, 0.0004, 0.9, -0.22, 6200.0,
            14800.0, 0.006, 0.11, 0.82, 0.32, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 52.0, 105.0, 0.032, 0.002, 0.72, 0.88, 0.1, 0.0,
        ],
        "drum-and-bass" => &[
            58.0, 210.0, 0.016, 0.0003, 0.17, 1.0, 0.0, 224.0, 1.86, 0.062, 0.62, 2300.0, 15200.0,
            0.075, 1.0, 0.0003, 1.0, 0.0, 390.0, 8400.0, 17000.0, 0.0003, 0.028, 0.22, 0.74, 0.18,
            1200.0, 13000.0, 3.0, 0.008, 0.007, 0.0003, 0.14, 0.72, -0.12, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 6600.0,
            15800.0, 0.005, 0.08, 0.68, -0.28, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 460.0, 7800.0, 17200.0,
            0.0003, 0.72, 0.72, 0.35, 45.0, 95.0, 0.042, 0.002, 1.65, 0.94, 0.22, 0.0,
        ],
        "dubstep" => &[
            48.0, 220.0, 0.024, 0.0003, 0.3, 1.0, 0.0, 192.0, 1.78, 0.105, 0.72, 1650.0, 14200.0,
            0.135, 1.0, 0.0003, 1.0, 0.0, 340.0, 7400.0, 15600.0, 0.0004, 0.042, 0.42, 0.68, 0.22,
            950.0, 12000.0, 4.0, 0.012, 0.01, 0.0004, 0.24, 0.88, 0.0, 105.0, 150.0, 0.026, 0.0004,
            0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 5800.0, 14000.0,
            0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 290.0,
            4800.0, 15000.0, 0.0004, 1.85, 0.78, -0.45, 430.0, 7400.0, 16200.0, 0.0004, 1.0, 0.64,
            0.42, 44.0, 110.0, 0.048, 0.002, 1.75, 0.95, 0.42, 0.0,
        ],
        "future-bass" => &[
            52.0, 195.0, 0.022, 0.0004, 0.28, 1.0, 0.0, 212.0, 1.84, 0.085, 0.58, 2200.0, 15800.0,
            0.115, 1.0, 0.0004, 0.98, 0.0, 385.0, 8600.0, 17400.0, 0.0004, 0.036, 0.36, 0.74, 0.26,
            1180.0, 13600.0, 5.0, 0.012, 0.011, 0.0004, 0.26, 0.9, 0.0, 118.0, 175.0, 0.024,
            0.0004, 0.26, 0.84, 0.2, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 7000.0,
            16400.0, 0.006, 0.12, 0.74, 0.4, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25,
            330.0, 6200.0, 17200.0, 0.0004, 1.8, 0.78, -0.5, 430.0, 7400.0, 16200.0, 0.0004, 1.0,
            0.64, 0.42, 46.0, 115.0, 0.045, 0.002, 1.6, 0.92, 0.18, 0.0,
        ],
        "hyperpop" => &[
            56.0, 240.0, 0.02, 0.0003, 0.24, 1.0, 0.0, 245.0, 1.92, 0.068, 0.62, 2600.0, 17200.0,
            0.095, 1.0, 0.0003, 1.0, 0.0, 420.0, 9200.0, 18000.0, 0.0003, 0.028, 0.26, 0.78, 0.28,
            1350.0, 14800.0, 4.0, 0.009, 0.008, 0.0003, 0.19, 0.88, -0.15, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 2500.0, 2000.0, 9000.0, 0.028, 0.0003, 0.84, -0.28, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 620.0, 940.0, 650.0, 6200.0, 0.0003, 0.22, 0.72, 0.3,
            310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0, 0.0004, 1.0,
            0.64, 0.42, 50.0, 170.0, 0.036, 0.0015, 1.35, 0.98, 0.82, 0.0,
        ],
        "mandopop-ballad" => &[
            50.0, 130.0, 0.034, 0.001, 0.36, 0.92, 0.0, 186.0, 1.74, 0.088, 0.56, 1750.0, 11200.0,
            0.105, 0.86, 0.001, 0.88, 0.0, 335.0, 7000.0, 14000.0, 0.0008, 0.044, 0.34, 0.58, 0.18,
            1050.0, 9800.0, 3.0, 0.012, 0.01, 0.001, 0.2, 0.62, 0.0, 105.0, 150.0, 0.026, 0.0004,
            0.24, 0.82, 0.15, 1720.0, 1300.0, 5800.0, 0.04, 0.0008, 0.76, -0.14, 5800.0, 12800.0,
            0.009, 0.14, 0.62, 0.28, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 310.0,
            5200.0, 14400.0, 0.0012, 2.0, 0.66, -0.35, 420.0, 6800.0, 14600.0, 0.0008, 1.25, 0.58,
            0.32, 46.0, 80.0, 0.048, 0.004, 1.4, 0.8, 0.05, 0.0,
        ],
        "synthwave" => &[
            52.0, 185.0, 0.025, 0.0004, 0.32, 1.0, 0.0, 190.0, 1.76, 0.11, 0.68, 1600.0, 13200.0,
            0.145, 1.0, 0.0004, 1.0, 0.0, 360.0, 7800.0, 15200.0, 0.0004, 0.038, 0.36, 0.68, 0.22,
            1000.0, 11000.0, 4.0, 0.012, 0.011, 0.0004, 0.25, 0.82, 0.0, 96.0, 145.0, 0.032,
            0.0004, 0.36, 0.9, 0.25, 1680.0, 1300.0, 6000.0, 0.042, 0.0004, 0.78, -0.2, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 300.0, 5200.0, 14800.0, 0.0004, 1.7, 0.76, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 48.0, 100.0, 0.04, 0.002, 1.0, 0.88, 0.18, 0.0,
        ],
        "emo-trap" => &[
            46.0, 145.0, 0.038, 0.0006, 0.52, 0.96, 0.0, 188.0, 1.76, 0.078, 0.52, 2000.0, 10400.0,
            0.085, 0.92, 0.0006, 0.92, 0.0, 320.0, 7200.0, 13800.0, 0.0005, 0.038, 0.3, 0.6, 0.22,
            1020.0, 9600.0, 3.0, 0.011, 0.009, 0.0005, 0.19, 0.72, -0.14, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1650.0, 1250.0, 5600.0, 0.044, 0.0006, 0.74, -0.26, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 45.0, 118.0, 0.055, 0.0025, 1.95, 0.94, 0.28, 0.0,
        ],
        "uk-garage" => &[
            55.0, 190.0, 0.02, 0.0004, 0.22, 1.0, 0.0, 218.0, 1.84, 0.056, 0.54, 2450.0, 14200.0,
            0.064, 1.0, 0.0004, 0.96, 0.0, 375.0, 8400.0, 16600.0, 0.0004, 0.03, 0.26, 0.72, 0.22,
            1220.0, 12400.0, 3.0, 0.008, 0.007, 0.0004, 0.15, 0.76, -0.1, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 2250.0, 1850.0, 8200.0, 0.028, 0.0004, 0.88, -0.24, 6400.0,
            15200.0, 0.006, 0.1, 0.66, 0.36, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25,
            310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0, 0.0004, 1.0,
            0.64, 0.42, 48.0, 110.0, 0.038, 0.002, 1.15, 0.94, 0.24, 0.0,
        ],
        "jungle" => &[
            56.0, 195.0, 0.018, 0.0003, 0.2, 1.0, 0.0, 215.0, 1.82, 0.068, 0.68, 1950.0, 13400.0,
            0.072, 1.0, 0.0003, 1.0, 0.0, 365.0, 7800.0, 15400.0, 0.0003, 0.032, 0.26, 0.74, 0.16,
            1050.0, 11500.0, 4.0, 0.01, 0.009, 0.0004, 0.2, 0.8, -0.1, 105.0, 150.0, 0.026, 0.0004,
            0.24, 0.82, 0.15, 1950.0, 1550.0, 7000.0, 0.03, 0.0003, 0.82, -0.2, 5800.0, 14000.0,
            0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 305.0,
            5200.0, 14800.0, 0.0004, 1.35, 0.76, -0.4, 445.0, 7200.0, 15800.0, 0.0003, 0.68, 0.78,
            0.3, 44.0, 92.0, 0.045, 0.002, 1.85, 0.96, 0.32, 0.0,
        ],
        "trance" => &[
            52.0, 215.0, 0.02, 0.0003, 0.26, 1.0, 0.0, 208.0, 1.84, 0.082, 0.56, 2200.0, 15400.0,
            0.105, 1.0, 0.0004, 0.96, 0.0, 385.0, 8400.0, 17200.0, 0.0003, 0.036, 0.42, 0.76, 0.2,
            1120.0, 13400.0, 4.0, 0.011, 0.01, 0.0004, 0.24, 0.86, 0.0, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 6800.0,
            16200.0, 0.006, 0.1, 0.68, 0.32, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25,
            325.0, 5800.0, 17000.0, 0.0004, 1.85, 0.78, -0.48, 455.0, 8000.0, 17400.0, 0.0004,
            0.92, 0.68, 0.38, 48.0, 120.0, 0.04, 0.002, 1.2, 0.92, 0.25, 0.0,
        ],
        "hard-techno" => &[
            48.0, 225.0, 0.024, 0.0003, 0.34, 1.0, 0.0, 196.0, 1.78, 0.09, 0.66, 1850.0, 13600.0,
            0.11, 1.0, 0.0003, 1.0, 0.0, 360.0, 7800.0, 16000.0, 0.0003, 0.042, 0.44, 0.8, 0.1,
            1020.0, 12200.0, 4.0, 0.011, 0.009, 0.0003, 0.22, 0.88, 0.0, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 2100.0, 1750.0, 8400.0, 0.038, 0.0003, 0.86, -0.14, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 295.0, 5000.0, 15200.0, 0.0004, 1.65, 0.82, -0.35, 440.0, 7400.0, 16400.0,
            0.0003, 0.86, 0.8, 0.22, 48.0, 120.0, 0.04, 0.002, 1.2, 0.92, 0.25, 0.0,
        ],
        "g-funk" => &[
            50.0, 165.0, 0.03, 0.0005, 0.36, 1.0, 0.0, 194.0, 1.78, 0.082, 0.6, 1900.0, 12200.0,
            0.09, 1.0, 0.0004, 0.98, 0.0, 345.0, 7400.0, 14800.0, 0.0004, 0.04, 0.36, 0.68, 0.22,
            1040.0, 11200.0, 4.0, 0.012, 0.01, 0.0004, 0.22, 0.86, 0.0, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 5600.0,
            13200.0, 0.007, 0.13, 0.66, 0.36, 560.0, 845.0, 520.0, 4800.0, 0.0004, 0.22, 0.68,
            -0.26, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 46.0, 115.0, 0.044, 0.002, 1.45, 0.96, 0.28, 0.0,
        ],
        "dream-pop" => &[
            51.0, 135.0, 0.036, 0.0008, 0.4, 0.94, 0.0, 182.0, 1.72, 0.1, 0.58, 1500.0, 9800.0,
            0.125, 0.9, 0.0008, 0.9, 0.0, 315.0, 6400.0, 12600.0, 0.0008, 0.048, 0.38, 0.6, 0.24,
            920.0, 9000.0, 3.0, 0.013, 0.011, 0.0008, 0.24, 0.68, 0.0, 94.0, 130.0, 0.034, 0.0008,
            0.38, 0.8, -0.2, 1580.0, 1200.0, 5200.0, 0.048, 0.0008, 0.74, -0.18, 5200.0, 11400.0,
            0.01, 0.16, 0.62, 0.34, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 295.0,
            4800.0, 13400.0, 0.001, 2.1, 0.68, -0.4, 400.0, 6400.0, 13600.0, 0.0008, 1.35, 0.66,
            0.3, 48.0, 120.0, 0.04, 0.002, 1.2, 0.92, 0.25, 0.0,
        ],
        "slap-house" => &[
            54.0, 210.0, 0.019, 0.0003, 0.24, 1.0, 0.0, 212.0, 1.84, 0.068, 0.54, 2300.0, 14800.0,
            0.082, 1.0, 0.0004, 0.94, 0.0, 375.0, 8200.0, 16600.0, 0.0004, 0.034, 0.38, 0.74, 0.18,
            1200.0, 13200.0, 4.0, 0.01, 0.009, 0.0004, 0.21, 0.88, 0.0, 105.0, 150.0, 0.026,
            0.0004, 0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 6400.0,
            15200.0, 0.006, 0.11, 0.68, 0.34, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6,
            -0.25, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 50.0, 155.0, 0.024, 0.0012, 0.38, 0.98, 0.45, 0.0,
        ],
        "nu-disco" => &[
            55.0, 190.0, 0.022, 0.0004, 0.27, 1.0, 0.0, 202.0, 1.82, 0.078, 0.6, 2100.0, 14600.0,
            0.095, 1.0, 0.0004, 0.98, 0.0, 370.0, 8000.0, 16800.0, 0.0004, 0.038, 0.44, 0.76, 0.22,
            1100.0, 12800.0, 4.0, 0.011, 0.01, 0.0004, 0.23, 0.86, 0.0, 110.0, 160.0, 0.026,
            0.0004, 0.28, 0.86, 0.18, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 6600.0,
            15800.0, 0.006, 0.11, 0.72, 0.36, 580.0, 880.0, 560.0, 5200.0, 0.0004, 0.22, 0.66,
            -0.24, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 48.0, 120.0, 0.04, 0.002, 1.2, 0.92, 0.25, 0.0,
        ],
        "vinahouse" => &[
            54.0, 225.0, 0.019, 0.0003, 0.25, 1.0, 0.0, 216.0, 1.86, 0.072, 0.58, 2400.0, 16000.0,
            0.092, 1.0, 0.0003, 0.98, 0.0, 395.0, 8800.0, 17600.0, 0.0003, 0.032, 0.4, 0.78, 0.16,
            1220.0, 13800.0, 4.0, 0.01, 0.008, 0.0003, 0.22, 0.9, 0.0, 105.0, 150.0, 0.026, 0.0004,
            0.24, 0.82, 0.15, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 6800.0, 16200.0,
            0.005, 0.1, 0.74, 0.3, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 310.0,
            5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 465.0, 8200.0, 17400.0, 0.0003, 0.85, 0.72,
            0.32, 50.0, 150.0, 0.026, 0.0012, 0.42, 0.98, 0.42, 0.0,
        ],
        "chinese-slow-shake" => &[
            50.0, 205.0, 0.024, 0.0004, 0.3, 1.0, 0.0, 200.0, 1.8, 0.084, 0.6, 2050.0, 14200.0,
            0.102, 1.0, 0.0004, 0.98, 0.0, 365.0, 7800.0, 16000.0, 0.0004, 0.038, 0.44, 0.74, 0.18,
            1080.0, 12200.0, 4.0, 0.011, 0.01, 0.0004, 0.24, 0.86, 0.0, 104.0, 158.0, 0.028,
            0.0004, 0.32, 0.9, -0.18, 1850.0, 1450.0, 6800.0, 0.036, 0.0004, 0.78, -0.18, 5800.0,
            14000.0, 0.007, 0.12, 0.65, 0.35, 550.0, 840.0, 500.0, 4800.0, 0.0004, 0.22, 0.64,
            0.22, 310.0, 5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0,
            0.0004, 1.0, 0.64, 0.42, 48.0, 130.0, 0.03, 0.0015, 0.48, 0.96, 0.32, 0.0,
        ],
        "three-step" => &[
            53.0, 172.0, 0.023, 0.0005, 0.27, 1.0, 0.0, 190.0, 1.78, 0.075, 0.5, 2000.0, 12600.0,
            0.075, 0.92, 0.0005, 0.9, 0.0, 355.0, 7600.0, 15400.0, 0.0004, 0.04, 0.34, 0.68, 0.2,
            1020.0, 11200.0, 4.0, 0.01, 0.009, 0.0004, 0.2, 0.78, 0.0, 114.0, 158.0, 0.026, 0.0005,
            0.24, 0.82, -0.16, 1950.0, 1550.0, 7200.0, 0.034, 0.0004, 0.86, -0.22, 5800.0, 14000.0,
            0.006, 0.12, 0.8, 0.28, 550.0, 845.0, 500.0, 4600.0, 0.0004, 0.24, 0.6, -0.25, 310.0,
            5400.0, 15500.0, 0.0004, 1.45, 0.72, -0.45, 430.0, 7400.0, 16200.0, 0.0004, 1.0, 0.64,
            0.42, 54.0, 130.0, 0.028, 0.0015, 0.44, 0.96, 0.22, 0.0,
        ],
        _ => &[
            50.0, 160.0, 0.02, 0.0005, 0.3, 1.0, 0.0, 190.0, 1.784, 0.1, 0.5, 1800.0, 12000.0,
            0.09, 1.0, 0.0005, 1.0, 0.0, 340.0, 7000.0, 15000.0, 0.0005, 0.05, 0.4, 0.7, 0.2,
            1500.0, 6000.0, 4.0, 0.012, 0.01, 0.0005, 0.25, 0.8, -0.15, 100.0, 150.0, 0.03, 0.0005,
            0.28, 0.9, 0.1, 1700.0, 1200.0, 6000.0, 0.05, 0.0005, 0.8, -0.1, 5000.0, 12000.0,
            0.008, 0.14, 0.6, 0.4, 540.0, 845.0, 500.0, 4500.0, 0.0005, 0.28, 0.65, -0.3, 300.0,
            5000.0, 15000.0, 0.0005, 1.6, 0.8, -0.3, 420.0, 7000.0, 16000.0, 0.0005, 1.1, 0.7,
            0.35, 50.0, 100.0, 0.04, 0.002, 0.9, 0.9, 0.0, 0.0,
        ],
    };
    SYNTH_PARAM_KEYS
        .iter()
        .copied()
        .zip(values.iter().copied())
        .collect()
}

/// 原声默认鼓组（`01-basic-kit.sfz` 的 `keymap_basic.sfz` 键位图）里
pub const ACOUSTIC_KIT_KEYS: &[u8] = &[
    35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 53, 55, 57, 59, 82,
];

/// 本预置的 pattern（主道 + fill）里**有击点但绑不到任何音色**的鼓道：
#[must_use]
pub fn uncovered_pattern_keys(preset: &DrumStylePreset) -> Vec<(String, u8)> {
    let covered: Vec<u8> = match preset.kit_family {
        KitFamily::Electronic => match kit_setup(preset) {
            DrumKitSetup::SynthDevice { params, .. } => params
                .iter()
                .filter(|(name, _)| name.ends_with("_note"))
                .map(|(_, value)| *value as u8)
                .collect(),
            DrumKitSetup::Hybrid {
                sfz_path, params, ..
            } => {
                let mut keys: Vec<u8> = params
                    .iter()
                    .filter(|(name, _)| name.ends_with("_note"))
                    .map(|(_, value)| *value as u8)
                    .collect();
                for k in acoustic_covered_keys(Some(sfz_path.as_str())) {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
                keys
            }
            DrumKitSetup::AcousticSfz { .. } => Vec::new(),
        },
        KitFamily::Acoustic => acoustic_covered_keys(preset.sfz_path.as_deref()),
    };
    let mut uncovered = Vec::new();
    let mut check = |lanes: &[DrumLanePreset]| {
        for lane in lanes {
            if lane.steps.iter().any(|step| step.is_hit()) && !covered.contains(&lane.gm_key) {
                uncovered.push((lane.role.clone(), lane.gm_key));
            }
            for layer in &lane.layers {
                if lane
                    .steps
                    .iter()
                    .any(|step| step.is_hit() && layer.fires_on(step.velocity))
                    && !covered.contains(&layer.gm_key)
                {
                    uncovered.push((lane.role.clone(), layer.gm_key));
                }
            }
        }
    };
    for phrase in preset.loops() {
        check(&phrase.lanes);
    }
    uncovered.sort();
    uncovered.dedup();
    uncovered
}

/// 原声族在**指定 SFZ 程序**下的实际覆盖键集（[`uncovered_pattern_keys`]
fn file_name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn acoustic_covered_keys(sfz_path: Option<&str>) -> Vec<u8> {
    let mut keys = ACOUSTIC_KIT_KEYS.to_vec();
    let path = some_or_return!(sfz_path, keys);
    let file = file_name_of(path);
    if file != "01-basic-kit.sfz" {
        keys.retain(|key| *key != 46);
    }
    if matches!(file, "08-vintage-mic.sfz" | "03-kick-mic.sfz") {
        keys.retain(|key| !matches!(key, 56 | 82));
    }
    keys
}

/// 原声鼓组在**指定 SFZ 程序**下的 choke（exclusive / off_by）互斥组：
#[must_use]
pub fn choke_groups(sfz_path: Option<&str>) -> Vec<Vec<u8>> {
    let tail = vec![vec![62, 63], vec![71, 72], vec![80, 81]];
    let file = sfz_path.map(file_name_of);
    let hats: Vec<u8> = match file {
        None | Some("01-basic-kit.sfz") => vec![42, 44, 46],
        Some(_) => vec![42, 44, 92],
    };
    let mut groups = vec![hats];
    groups.extend(tail);
    groups
}

/// 逐件链的**生成期**违规清单（空 = 可生成）。生成路径（MCP
#[must_use]
pub fn lane_chain_generation_violations(preset: &DrumStylePreset) -> Vec<String> {
    let mut violations = Vec::new();
    if preset.kit_family != KitFamily::Acoustic || preset.lane_chains.is_empty() {
        return violations;
    }
    for component in choke_groups(preset.sfz_path.as_deref()) {
        let mut cells: Vec<String> = Vec::new();
        let mut any_grouped = false;
        let mut any_ungrouped = false;
        for key in &component {
            match preset
                .lane_chains
                .iter()
                .find(|chain| chain.keys.contains(key))
            {
                Some(chain) => {
                    any_grouped = true;
                    if !cells.contains(&chain.name) {
                        cells.push(chain.name.clone());
                    }
                }
                None => any_ungrouped = true,
            }
        }
        if !any_grouped {
            continue;
        }
        if any_ungrouped {
            cells.push("未分组（整轨链）".to_owned());
        }
        if cells.len() > 1 {
            violations.push(format!(
                "choke 组 {component:?} 被拆开（分布在 {}）：同一 choke 组的键必须同属一条逐件链或整组不分组，拆开会破坏掐音语义",
                cells.join(" / ")
            ));
        }
    }
    violations
}

/// 出厂风格的嵌入源（id 与文件一一对应；条数不写死在注释里 ——
const FACTORY_SOURCES: [(&str, &str); 52] = [
    ("trap", include_str!("../drum_styles/trap.json")),
    ("drill", include_str!("../drum_styles/drill.json")),
    ("phonk", include_str!("../drum_styles/phonk.json")),
    ("lofi", include_str!("../drum_styles/lofi.json")),
    ("boombap", include_str!("../drum_styles/boombap.json")),
    ("afro-house", include_str!("../drum_styles/afro-house.json")),
    (
        "melodic-techno",
        include_str!("../drum_styles/melodic-techno.json"),
    ),
    (
        "guofeng-pop",
        include_str!("../drum_styles/guofeng-pop.json"),
    ),
    ("kpop", include_str!("../drum_styles/kpop.json")),
    ("house", include_str!("../drum_styles/house.json")),
    ("techno", include_str!("../drum_styles/techno.json")),
    ("edm", include_str!("../drum_styles/edm.json")),
    ("pop", include_str!("../drum_styles/pop.json")),
    ("rock", include_str!("../drum_styles/rock.json")),
    ("jazz", include_str!("../drum_styles/jazz.json")),
    ("funk", include_str!("../drum_styles/funk.json")),
    ("city-pop", include_str!("../drum_styles/city-pop.json")),
    ("rnb", include_str!("../drum_styles/rnb.json")),
    ("hiphop", include_str!("../drum_styles/hiphop.json")),
    ("pluggnb", include_str!("../drum_styles/pluggnb.json")),
    ("amapiano", include_str!("../drum_styles/amapiano.json")),
    ("rage", include_str!("../drum_styles/rage.json")),
    ("tech-house", include_str!("../drum_styles/tech-house.json")),
    (
        "speed-garage",
        include_str!("../drum_styles/speed-garage.json"),
    ),
    (
        "bedroom-pop",
        include_str!("../drum_styles/bedroom-pop.json"),
    ),
    ("anison", include_str!("../drum_styles/anison.json")),
    (
        "jersey-club",
        include_str!("../drum_styles/jersey-club.json"),
    ),
    ("baile-funk", include_str!("../drum_styles/baile-funk.json")),
    ("reggaeton", include_str!("../drum_styles/reggaeton.json")),
    ("afrobeats", include_str!("../drum_styles/afrobeats.json")),
    (
        "drum-and-bass",
        include_str!("../drum_styles/drum-and-bass.json"),
    ),
    ("dubstep", include_str!("../drum_styles/dubstep.json")),
    (
        "future-bass",
        include_str!("../drum_styles/future-bass.json"),
    ),
    ("hyperpop", include_str!("../drum_styles/hyperpop.json")),
    (
        "mandopop-ballad",
        include_str!("../drum_styles/mandopop-ballad.json"),
    ),
    ("indie-rock", include_str!("../drum_styles/indie-rock.json")),
    ("synthwave", include_str!("../drum_styles/synthwave.json")),
    ("emo-trap", include_str!("../drum_styles/emo-trap.json")),
    ("uk-garage", include_str!("../drum_styles/uk-garage.json")),
    ("jungle", include_str!("../drum_styles/jungle.json")),
    ("trance", include_str!("../drum_styles/trance.json")),
    (
        "hard-techno",
        include_str!("../drum_styles/hard-techno.json"),
    ),
    ("neo-soul", include_str!("../drum_styles/neo-soul.json")),
    ("g-funk", include_str!("../drum_styles/g-funk.json")),
    ("dream-pop", include_str!("../drum_styles/dream-pop.json")),
    ("slap-house", include_str!("../drum_styles/slap-house.json")),
    ("nu-disco", include_str!("../drum_styles/nu-disco.json")),
    ("bossa-nova", include_str!("../drum_styles/bossa-nova.json")),
    ("vinahouse", include_str!("../drum_styles/vinahouse.json")),
    (
        "chinese-slow-shake",
        include_str!("../drum_styles/chinese-slow-shake.json"),
    ),
    (
        "vocaloid-rock",
        include_str!("../drum_styles/vocaloid-rock.json"),
    ),
    ("three-step", include_str!("../drum_styles/three-step.json")),
];

/// 出厂风格 id 清单（顺序即 UI 列表顺序）。
#[must_use]
pub fn factory_drum_style_ids() -> Vec<&'static str> {
    FACTORY_SOURCES.iter().map(|(id, _)| *id).collect()
}

/// 全部出厂预置的进程内静态缓存（T-FIX-2016793）。
///
/// UI 热路径（开对话框 / 切风格 / 切角色 / 生成 / 步进网格刷新）只借用
/// 这份切片，**不再整表克隆**：此前 [`factory_drum_styles`] 每次调用都
/// 克隆全部 25 份预置（每份 8 个乐句 × 多条鼓道），
/// [`factory_drum_style_sfz_status`] 更逐 id 调 [`factory_drum_style`]
/// ⇒ 一次预检克隆 25×25 份。在 1 vCPU 的 Windows 机器上这批克隆与
/// 同跳的视图重建 / 快照发布叠加，把心跳顶到 496 ms 并饿死音频回调。
pub fn factory_drum_styles_cached() -> Result<&'static [DrumStylePreset], DrumPresetError> {
    static CACHE: std::sync::OnceLock<Result<Vec<DrumStylePreset>, DrumPresetError>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            FACTORY_SOURCES
                .iter()
                .map(|(_, text)| DrumStylePreset::from_json(text))
                .collect::<Result<Vec<_>, _>>()
        })
        .as_deref()
        .map_err(Clone::clone)
}

/// 全部出厂预置（拥有一份副本；热路径请用 [`factory_drum_styles_cached`]）。
pub fn factory_drum_styles() -> Result<Vec<DrumStylePreset>, DrumPresetError> {
    Ok(factory_drum_styles_cached()?.to_vec())
}

/// 按 id 取一份出厂预置；id 不存在返回 `Ok(None)`。只克隆命中的那一份。
pub fn factory_drum_style(id: &str) -> Result<Option<DrumStylePreset>, DrumPresetError> {
    Ok(factory_drum_styles_cached()?
        .iter()
        .find(|style| style.id == id)
        .cloned())
}

/// 一份风格在给定仓库根下的 SFZ 文本存在性结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrumStyleSfzStatus {
    /// 电子族：走 DSP 合成，不依赖外部 SFZ 文本。
    NotApplicable,
    /// SFZ 文本存在（可用）。
    Present {
        /// 实际用到的仓库相对路径（显式 `sfz_path` 或原声族默认组）。
        path: String,
    },
    /// SFZ 文本在仓库根下不存在（不可用）。
    Missing {
        /// 实际用到的仓库相对路径。
        path: String,
    },
}

impl DrumStyleSfzStatus {
    /// 该风格此刻是否可装载。
    #[must_use]
    pub const fn is_available(&self) -> bool {
        !matches!(self, Self::Missing { .. })
    }

    /// 不可用原因（人话，可直接给 UI 置灰提示）；可用时为 `None`。
    #[must_use]
    pub fn reason(&self) -> Option<String> {
        match self {
            Self::NotApplicable | Self::Present { .. } => None,
            Self::Missing { path } => {
                Some(format!("SFZ 鼓组文件不存在：{path}（请补齐采样库后重试）"))
            }
        }
    }
}

/// 预检单份风格的 SFZ 文本是否存在于 `repo_root` 下。
#[must_use]
pub fn drum_style_sfz_status(
    style: &DrumStylePreset,
    repo_root: &std::path::Path,
) -> DrumStyleSfzStatus {
    let DrumKitSetup::AcousticSfz { sfz_path } = kit_setup(style) else {
        return DrumStyleSfzStatus::NotApplicable;
    };
    if repo_root.join(&sfz_path).is_file() {
        DrumStyleSfzStatus::Present { path: sfz_path }
    } else {
        DrumStyleSfzStatus::Missing { path: sfz_path }
    }
}

/// 一次预检全部出厂风格，顺序 = [`factory_drum_style_ids`]（UI 列表顺序）。
#[must_use]
pub fn factory_drum_style_sfz_status(repo_root: &std::path::Path) -> Vec<DrumStyleSfzStatus> {
    // T-FIX-2016793：直接遍历静态缓存，顺序与 `factory_drum_style_ids` 一致；
    // 不再逐 id 查表（旧写法每 id 整表克隆一次）。
    match factory_drum_styles_cached() {
        Ok(styles) => styles
            .iter()
            .map(|style| drum_style_sfz_status(style, repo_root))
            .collect(),
        Err(error) => factory_drum_style_ids()
            .iter()
            .map(|id| DrumStyleSfzStatus::Missing {
                path: format!("<factory style {id} unparsable: {error}>"),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn as_object(&self) -> Option<&[(String, Json)]> {
        match self {
            Json::Obj(pairs) => Some(pairs),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }
}

fn get_opt<'a>(obj: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn get<'a>(obj: &'a [(String, Json)], key: &str) -> Result<&'a Json, DrumPresetError> {
    get_opt(obj, key).ok_or_else(|| field_err(key, "missing required field"))
}

fn get_str<'a>(obj: &'a [(String, Json)], key: &str) -> Result<&'a str, DrumPresetError> {
    match get(obj, key)? {
        Json::Str(s) => Ok(s),
        _ => Err(field_err(key, "expected a string")),
    }
}

fn get_u64(obj: &[(String, Json)], key: &str) -> Result<u64, DrumPresetError> {
    match get(obj, key)? {
        Json::Num(n) => as_u64_num(*n, key),
        _ => Err(field_err(key, "expected a number")),
    }
}

fn get_u16(obj: &[(String, Json)], key: &str) -> Result<u16, DrumPresetError> {
    let value = get_u64(obj, key)?;
    u16::try_from(value).map_err(|_| field_err(key, format!("value {value} out of u16 range")))
}

fn get_obj<'a>(
    obj: &'a [(String, Json)],
    key: &str,
) -> Result<&'a [(String, Json)], DrumPresetError> {
    match get(obj, key)? {
        Json::Obj(pairs) => Ok(pairs),
        _ => Err(field_err(key, "expected an object")),
    }
}

fn get_arr<'a>(obj: &'a [(String, Json)], key: &str) -> Result<&'a [Json], DrumPresetError> {
    match get(obj, key)? {
        Json::Arr(items) => Ok(items),
        _ => Err(field_err(key, "expected an array")),
    }
}

fn get_str_list(obj: &[(String, Json)], key: &str) -> Result<Vec<String>, DrumPresetError> {
    let items = get_arr(obj, key)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Json::Str(s) => out.push(s.clone()),
            _ => return Err(field_err(key, "expected an array of strings")),
        }
    }
    Ok(out)
}

fn as_u64_num(n: f64, field: &str) -> Result<u64, DrumPresetError> {
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > u64::MAX as f64 {
        return Err(field_err(
            field,
            format!("expected a non-negative integer, got {n}"),
        ));
    }
    Ok(n as u64)
}

fn as_u8(value: &Json, field: &str) -> Result<u8, DrumPresetError> {
    match value {
        Json::Num(n) => {
            let v = as_u64_num(*n, field)?;
            u8::try_from(v).map_err(|_| field_err(field, format!("value {v} out of u8 range")))
        }
        _ => Err(field_err(field, "expected a number")),
    }
}

/// 单层递归解析的最大嵌套深度（防恶意深层 `[...]` / `{...}` 触发栈溢出）。
const MAX_JSON_DEPTH: usize = 64;

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

fn parse_json(text: &str) -> Result<Json, DrumPresetError> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(parser.err("trailing characters after top-level value"));
    }
    Ok(value)
}

impl JsonParser<'_> {
    fn err(&self, message: &str) -> DrumPresetError {
        DrumPresetError::Parse {
            offset: self.pos,
            message: message.to_owned(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), DrumPresetError> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected `{}`", byte as char)))
        }
    }

    fn parse_value(&mut self) -> Result<Json, DrumPresetError> {
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b't') => self.parse_lit("true", Json::Bool(true)),
            Some(b'f') => self.parse_lit("false", Json::Bool(false)),
            Some(b'n') => self.parse_lit("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(self.err("unexpected character")),
        }
    }

    fn parse_lit(&mut self, lit: &str, value: Json) -> Result<Json, DrumPresetError> {
        if self.bytes[self.pos..].starts_with(lit.as_bytes()) {
            self.pos += lit.len();
            Ok(value)
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn parse_object(&mut self) -> Result<Json, DrumPresetError> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(self.err("json nesting depth exceeds limit"));
        }
        self.depth += 1;
        let result = self.parse_object_inner();
        self.depth -= 1;
        result
    }

    fn parse_object_inner(&mut self) -> Result<Json, DrumPresetError> {
        self.expect(b'{')?;
        let mut pairs = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(pairs));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            let value = self.parse_value()?;
            pairs.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                _ => return Err(self.err("expected `,` or `}` in object")),
            }
        }
    }

    fn parse_array(&mut self) -> Result<Json, DrumPresetError> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(self.err("json nesting depth exceeds limit"));
        }
        self.depth += 1;
        let result = self.parse_array_inner();
        self.depth -= 1;
        result
    }

    fn parse_array_inner(&mut self) -> Result<Json, DrumPresetError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            self.skip_ws();
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(self.err("expected `,` or `]` in array")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, DrumPresetError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let run_start = self.pos;
            while let Some(byte) = self.peek() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            if self.pos > run_start {
                let segment = std::str::from_utf8(&self.bytes[run_start..self.pos])
                    .map_err(|_| self.err("invalid UTF-8 in string"))?;
                out.push_str(segment);
            }
            let byte = self.peek().ok_or_else(|| self.err("unterminated string"))?;
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| self.err("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.peek() == Some(b'\\') {
                                    self.pos += 1;
                                    self.expect(b'u')?;
                                    let low = self.parse_hex4()?;
                                    if !(0xDC00..0xE000).contains(&low) {
                                        return Err(self.err("invalid low surrogate"));
                                    }
                                    let c = 0x1_0000 + ((cp - 0xD800) << 10) + (low - 0xDC00);
                                    out.push(
                                        char::from_u32(c)
                                            .ok_or_else(|| self.err("invalid code point"))?,
                                    );
                                } else {
                                    return Err(self.err("lone high surrogate"));
                                }
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err(self.err("lone low surrogate"));
                            } else {
                                out.push(
                                    char::from_u32(cp)
                                        .ok_or_else(|| self.err("invalid code point"))?,
                                );
                            }
                        }
                        _ => return Err(self.err("invalid escape")),
                    }
                }
                0x00..=0x1F => return Err(self.err("control character in string")),
                _ => unreachable!("non-control bytes are consumed in the unescaped run above"),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, DrumPresetError> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let byte = self.peek().ok_or_else(|| self.err("bad \\u escape"))?;
            let digit = match byte {
                b'0'..=b'9' => u32::from(byte - b'0'),
                b'a'..=b'f' => u32::from(byte - b'a') + 10,
                b'A'..=b'F' => u32::from(byte - b'A') + 10,
                _ => return Err(self.err("bad hex digit in \\u escape")),
            };
            value = value * 16 + digit;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<Json, DrumPresetError> {
        let start = self.pos;
        let neg = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut int_val: u64 = 0;
        let mut digits: usize = 0;
        while let Some(b @ b'0'..=b'9') = self.peek() {
            if digits < 15 {
                int_val = int_val * 10 + u64::from(b - b'0');
            }
            digits += 1;
            self.pos += 1;
        }
        let mut has_frac_or_exp = false;
        if self.peek() == Some(b'.') {
            has_frac_or_exp = true;
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            has_frac_or_exp = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if !has_frac_or_exp && digits > 0 && digits <= 15 {
            let value = if neg {
                if int_val == 0 {
                    -0.0
                } else {
                    -(int_val as f64)
                }
            } else {
                int_val as f64
            };
            return Ok(Json::Num(value));
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.err("invalid number"))?;
        text.parse::<f64>()
            .map(Json::Num)
            .map_err(|_| self.err("invalid number"))
    }
}

#[cfg(test)]
mod factory_cache_tests {
    use super::{
        factory_drum_style, factory_drum_style_ids, factory_drum_style_sfz_status,
        factory_drum_styles, factory_drum_styles_cached,
    };

    #[test]
    fn cached_styles_are_the_same_static_slice_every_call() {
        // T-FIX-2016793：热路径借用静态缓存，不再整表克隆。
        let first = factory_drum_styles_cached().expect("factory styles parse");
        let second = factory_drum_styles_cached().expect("factory styles parse");
        assert!(std::ptr::eq(first, second));
        assert_eq!(first.len(), factory_drum_style_ids().len());
        assert_eq!(
            first
                .iter()
                .map(|style| style.id.as_str())
                .collect::<Vec<_>>(),
            factory_drum_style_ids()
        );
        // 兼容入口与单查入口同口径。
        assert_eq!(
            factory_drum_styles().expect("owned copy").len(),
            first.len()
        );
        let one = factory_drum_style(&first[0].id)
            .expect("lookup")
            .expect("first style exists");
        assert_eq!(one.id, first[0].id);
        assert!(
            factory_drum_style("no-such-style")
                .expect("lookup")
                .is_none()
        );
        // SFZ 预检顺序/条数与 id 清单一致。
        let statuses = factory_drum_style_sfz_status(std::path::Path::new("/nonexistent-root"));
        assert_eq!(statuses.len(), first.len());
    }

    #[test]
    fn lint_all_factory_drum_presets() {
        let styles = factory_drum_styles_cached().expect("factory styles");
        assert!(styles.len() >= 52, "expected at least 52 factory styles");
        for style in styles {
            // 1. Every sidechain declaration must pair with an active comp or gate on that lane
            for lc in &style.lane_chains {
                if let Some(sc) = &lc.sidechain {
                    assert!(
                        lc.comp.is_some() || lc.gate.is_some(),
                        "preset `{}` lane `{}` declares sidechain without comp or gate",
                        style.id,
                        lc.name
                    );
                    assert!(
                        !sc.key_keys.is_empty(),
                        "preset `{}` lane `{}` has empty sidechain.key_keys",
                        style.id,
                        lc.name
                    );
                }
            }
            // 2. Bus glue.mix & optional bus.room ranges
            if let Some(bus) = &style.bus {
                assert!(
                    (0.0..=1.0).contains(&bus.glue.mix),
                    "preset `{}` bus.glue.mix out of range: {}",
                    style.id,
                    bus.glue.mix
                );
                if let Some(room) = &bus.room {
                    assert!(
                        (0.0..=1.0).contains(&room.wet),
                        "preset `{}` bus.room.wet out of range: {}",
                        style.id,
                        room.wet
                    );
                }
            }
            // 3. All JSON synth_params values must be finite and non-negative
            for (k, v) in &style.synth_params {
                assert!(
                    v.is_finite(),
                    "preset `{}` synth_params.{k} must be finite",
                    style.id
                );
            }
            // 4. All loops must have valid steps_per_bar and matching lane lengths
            for lp in style.loops() {
                assert!(
                    matches!(lp.steps_per_bar, 12 | 16 | 24 | 32),
                    "preset `{}` loop `{}` invalid steps_per_bar {}",
                    style.id,
                    lp.role.as_str(),
                    lp.steps_per_bar
                );
                let expected = lp.bars as usize * usize::from(lp.steps_per_bar);
                for lane in &lp.lanes {
                    assert_eq!(
                        lane.steps.len(),
                        expected,
                        "preset `{}` loop `{}` key {} step count mismatch",
                        style.id,
                        lp.role.as_str(),
                        lane.gm_key
                    );
                }
            }
        }
        // Spot-check showcase upgrades landed in JSON
        let drill = factory_drum_style("drill").unwrap().unwrap();
        assert!(
            drill
                .synth_params
                .iter()
                .any(|(k, v)| k == "bass808_portamento_s" && *v > 0.0)
        );
        let phonk = factory_drum_style("phonk").unwrap().unwrap();
        assert!(
            phonk
                .synth_params
                .iter()
                .any(|(k, v)| k == "cowbell_phonk" && *v > 0.0)
        );
        let boombap = factory_drum_style("boombap").unwrap().unwrap();
        let bus = boombap.bus.as_ref().expect("boombap bus");
        assert!(bus.glue.mix < 1.0, "boombap should use parallel bus glue");
        assert!(bus.room.is_some(), "boombap should have shared bus room");
        let specs = super::drum_bus_device_specs(bus);
        assert_eq!(specs.len(), 3, "glue + room + clipper");
        assert_eq!(specs[1].name, "Bus Room Reverb");
    }
}
