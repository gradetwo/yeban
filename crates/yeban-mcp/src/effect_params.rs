//! **效果器参数契约**：`yeban_edit_notes` 的 `ops[].device.params[]` 认哪些名字、

use serde_json::{Value, json};

use yeban_model::effect_defaults::deesser as deesser_spec;
use yeban_model::effect_defaults::gate as gate_spec;
use yeban_model::effect_defaults::multiband as multiband_spec;

/// `f32` 常量 `-> f64` 的无损提升（契约字段是 `f64`，DSP 定义域是 `f32`）。
const fn as_f64(value: f32) -> f64 {
    value as f64
}

/// 一个**引擎真正认**的效果器参数（规范名 + 别名 + 单位 + 钳制域 + 缺省值）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectParam {
    /// 规范名（表里的第一拼写，也是读回的 `canonicalName`）。
    pub name: &'static str,
    /// 引擎**同样认**的别名（逐字来自 `insert.rs` 的 `match` 分支）。
    pub aliases: &'static [&'static str],
    /// 单位（`"dB"` / `"Hz"` / `"s"` / `"Q"`；空串 = 无量纲）。
    pub unit: &'static str,
    /// 有效值域下界（引擎越界时钳到这里）。
    pub min: f64,
    /// 有效值域上界（引擎越界时钳到这里）。
    pub max: f64,
    /// 缺省值（引擎侧的投影基值）。
    pub default: f64,
    /// 一句话语义。
    pub doc: &'static str,
}

/// 一个效果器件分组（通道条 / EQ / 滤波 / 动态 / 混响 / 卷积混响）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectGroup {
    /// 分组 id（读回的 `effects[]` 用它）。
    pub id: &'static str,
    /// 给人看的标题。
    pub title: &'static str,
    /// 这句话会出现在 schema 的描述里。
    pub summary: &'static str,
    /// 本组认的全部参数。
    pub params: &'static [EffectParam],
}

/// 通道条：增益级、三个级开关、低切（`#341`）、立体声宽度（`#343`）、
/// 无一键插入变体（T-FIX-2019759 豁免登记）：每轨恒有通道条，参数写既有
/// 通道条，不另装一台；豁免表见 app bridge 的 `RACK_INSERT_EXEMPT_GROUPS`。
const CHANNEL_STRIP: EffectGroup = EffectGroup {
    id: "channelStrip",
    title: "通道条",
    summary: "`kind:\"InternalEffect\"` 的设备写这些名字会武装引擎内置通道条（增益级 + 低切 + EQ + 低通 + 压缩 + 宽度 / mono-maker / M/S 中频）",
    params: &[
        EffectParam {
            name: "input_gain_db",
            aliases: &["input_gain", "trim_db"],
            unit: "dB",
            min: -60.0,
            max: 36.0,
            default: 0.0,
            doc: "输入增益（trim，链上第一级，−60..=+36 dB）；它与末级 output_gain_db 串联，两级可叠出 −120..=+72 dB，请留意削波",
        },
        EffectParam {
            name: "output_gain_db",
            aliases: &["output_gain", "fader_db"],
            unit: "dB",
            min: -60.0,
            max: 36.0,
            default: 0.0,
            doc: "输出增益（通道条末级，非推子，−60..=+36 dB；与 input_gain_db 串联可叠到 +72 dB。注意它在通道条内部位于插入效果之前，并非整条插入链的最后一级；过量时用 strip_ceiling_db 兜底或降低增益）",
        },
        EffectParam {
            name: "strip_ceiling_db",
            aliases: &["channel_ceiling_db", "strip_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "通道条输出硬上限（−24..=0 dBFS，默认 0 即 ±1.0 满幅钳制）：在 output_gain_db、balance 与极性/声道交换之后逐样本限幅，兜住 input/output 双 trim 叠加与宽度增益造成的削波；越界写入被 MCP 拒绝，器件内部钳制",
        },
        EffectParam {
            name: "eq_enabled",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "EQ 级开关；值是 f32，0.0 = 关，非零 = 开（引擎按 `!= 0.0` 判）",
        },
        EffectParam {
            name: "filter_enabled",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "低通级开关；0.0 = 关，非零 = 开",
        },
        EffectParam {
            name: "compressor_enabled",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "动态级开关；0.0 = 关，非零 = 开",
        },
        EffectParam {
            name: "hpf_hz",
            aliases: &["high_pass_hz"],
            unit: "Hz",
            min: 0.0,
            max: 1000.0,
            default: 0.0,
            doc: "低切转折频率（`#341`，链上第二级，在 EQ 之前；≤ 0 = 旁通，20..=1000 = 真实滤波）",
        },
        EffectParam {
            name: "strip_width",
            aliases: &["channel_width"],
            unit: "",
            min: -2.0,
            max: 2.0,
            default: 1.0,
            doc: "立体声宽度（`#343`，M/S 缩放；1.0 = 原样，0.0 = 单声道，2.0 = 加倍，-1.0 = 侧声道反相并交换左右声道，-2.0 = 反相加倍）。纯单声道源（side=0）在数学上恒等不变，不会凭空制造立体声宽度；+2 档会把 side 提升约 +6 dB，可能让本来接近满幅的立体声素材削波，请观察 exportClipping",
        },
        EffectParam {
            name: "mono_below_hz",
            aliases: &["mono_maker_hz"],
            unit: "Hz",
            min: 0.0,
            max: 1000.0,
            default: 0.0,
            doc: "mono-maker 转折频率（`#344`；≤ 0 = 旁通）。实现是四阶 Butterworth side 高通（24 dB/oct，转折处约 -3 dB），不是 brickwall；低于转折一个八度处约 -24 dB，仍非硬静音开关",
        },
        EffectParam {
            name: "ms_side_gain_db",
            aliases: &["ms_side_gain"],
            unit: "dB",
            min: -18.0,
            max: 18.0,
            default: 0.0,
            doc: "M/S 侧频增益：全频段 side 线性缩放（0 = 旁通，+ 增强宽度，− 收窄；±18 dB 钳制）；与 width 叠加，负值可实现反相取宽的反向宽度",
        },
        EffectParam {
            name: "ms_mid_gain_db",
            aliases: &["ms_mid_gain"],
            unit: "dB",
            min: -60.0,
            max: 24.0,
            default: 0.0,
            doc: "M/S 中频增益（`#346`，只加在 mid 上的峰值均衡；0.0 = 旁通）",
        },
        EffectParam {
            name: "ms_mid_freq_hz",
            aliases: &["ms_mid_freq"],
            unit: "Hz",
            min: 100.0,
            max: 12000.0,
            default: 2000.0,
            doc: "M/S 中频峰值的中心频率（`#346`）",
        },
        EffectParam {
            name: "comp_mix",
            aliases: &["compressor_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "并行压缩干湿混合比（0..=1，1.0 = 全湿；复用 `CompressorParams::mix`）",
        },
        EffectParam {
            name: "sidechain_hpf_hz",
            aliases: &["comp_sc_hpf_hz"],
            unit: "Hz",
            min: 0.0,
            max: 300.0,
            default: 0.0,
            doc: "侧链检波路径一阶高通截止（0.0 = 关闭；> 0 时钳到 20..=300 Hz，只作用于检波路径）",
        },
        EffectParam {
            name: "comp_hold_s",
            aliases: &["compressor_hold_s"],
            unit: "s",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "压缩器增益保持时长（秒，0.0..=1.0；进入释放前保持当前压降电平）",
        },
        EffectParam {
            name: "comp_auto_makeup",
            aliases: &["compressor_auto_makeup"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "压缩器自动补偿增益开关（0.0 = 关，1.0 = 开；≥0.5 为真）",
        },
        EffectParam {
            name: "comp_lookahead_ms",
            aliases: &["compressor_lookahead_ms"],
            unit: "ms",
            min: 0.0,
            max: 5.0,
            default: 0.0,
            doc: "压缩器零分配前瞻缓冲时长（ms，0.0..=5.0；48 kHz 下最长 240 帧）",
        },
        EffectParam {
            name: "deq_upward",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "动态 EQ 向上动态：0.0 = 传统超阈衰减，1.0 = 超阈向上提升（≥0.5 为真，<0.5 为假，与 DeviceParam 一致）",
        },
        EffectParam {
            name: "strip_width_crossover_hz",
            aliases: &["width_crossover_hz"],
            unit: "Hz",
            min: 0.0,
            max: 2_000.0,
            default: 0.0,
            doc: "分频立体声宽度转折频率（0 = 全频段 M/S 宽度；>0 时按 S_lo + (S_raw - S_lo) * width 仅对高于该频率的 side 应用 strip_width，位于压缩器之后、M/S 与输出增益之前；width=1 时旁通）",
        },
        EffectParam {
            name: "strip_width_bass_mono",
            aliases: &["width_bass_mono"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "分频宽度低频单声道化量（0..=1）：仅 `strip_width_crossover_hz > 0` 时生效，位于转折频率以下的 side 乘以 `1 - 值`，而高于转折的 side 仍按 `strip_width` 展宽。`1` 即 bass-mono + wide-highs 组合；缺省 0 保持旧行为",
        },
        EffectParam {
            name: "strip_width_slope",
            aliases: &["width_slope"],
            unit: "dB/oct",
            min: 12.0,
            max: 24.0,
            default: 12.0,
            doc: "分频立体声宽度低通斜率（12 = 单级二阶 Butterworth；24 = 两级级联四阶低通，REQ-13）",
        },
        EffectParam {
            name: "balance",
            aliases: &["stereo_balance", "balance_lr"],
            unit: "",
            min: -1.0,
            max: 1.0,
            default: 0.0,
            doc: "立体声平衡（-1..=1，缺省 0 = 居中）：正数线性衰减左声道（+1 左静音），负数衰减右声道（-1 右静音）。位于通道条末级输出增益处，单声道路径只受极性开关影响",
        },
        EffectParam {
            name: "swap_lr",
            aliases: &["swap_channels", "channel_swap"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "交换左右声道开关（≥0.5 为真，缺省 0 = 不交换）",
        },
        EffectParam {
            name: "invert_left",
            aliases: &["polarity_left", "phase_invert_left"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "左声道极性反转开关（≥0.5 为真，缺省 0 = 不反转）",
        },
        EffectParam {
            name: "invert_right",
            aliases: &["polarity_right", "phase_invert_right"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "右声道极性反转开关（≥0.5 为真，缺省 0 = 不反转）",
        },
    ],
};

/// EQ：六段塑形（低架 / 四个中峰 / 高架），含每段的 `eq_*_ms` 声场路由。
const EQ: EffectGroup = EffectGroup {
    id: "eq",
    title: "EQ",
    summary: "六段塑形 EQ（低架 + 中峰 ×4 + 高架，含每段 `eq_*_ms` 声场路由）；名字见 `eq_*`，增益/频率/Q 的别名是去掉 `eq_` 前缀的短名",
    params: &[
        EffectParam {
            name: "eq_low_gain",
            aliases: &["low_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "低架增益",
        },
        EffectParam {
            name: "eq_low_freq",
            aliases: &["low_freq"],
            unit: "Hz",
            min: 20.0,
            max: 1_000.0,
            default: 200.0,
            doc: "低架转折频率",
        },
        EffectParam {
            name: "eq_mid_gain",
            aliases: &["mid_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "中频峰值增益",
        },
        EffectParam {
            name: "eq_mid_freq",
            aliases: &["mid_freq"],
            unit: "Hz",
            min: 20.0,
            max: 20_000.0,
            default: 1_000.0,
            doc: "中频中心频率（全频段 20..=20000 Hz）",
        },
        EffectParam {
            name: "eq_mid_q",
            aliases: &["mid_q"],
            unit: "Q",
            min: 0.3,
            max: 24.0,
            default: 0.9,
            doc: "中频品质因数（频带宽度，0.3..=24；高 Q 可做窄带陷波）",
        },
        EffectParam {
            name: "eq_mid2_gain",
            aliases: &["mid2_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "第二中频增益（规范 §5.1 的 high-mid）",
        },
        EffectParam {
            name: "eq_mid2_freq",
            aliases: &["mid2_freq"],
            unit: "Hz",
            min: 20.0,
            max: 20_000.0,
            default: 3_000.0,
            doc: "第二中频中心频率（全频段 20..=20000 Hz）",
        },
        EffectParam {
            name: "eq_mid2_q",
            aliases: &["mid2_q"],
            unit: "Q",
            min: 0.3,
            max: 24.0,
            default: 0.9,
            doc: "第二中频品质因数（频带宽度，0.3..=24）",
        },
        EffectParam {
            name: "eq_high_gain",
            aliases: &["high_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "高架增益",
        },
        EffectParam {
            name: "eq_high_freq",
            aliases: &["high_freq"],
            unit: "Hz",
            min: 1_000.0,
            max: 20_000.0,
            default: 4_000.0,
            doc: "高架转折频率",
        },
        EffectParam {
            name: "eq_mid3_gain",
            aliases: &["mid3_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "第三中频增益（六段 EQ 第 5 段 `#346`；与 `eq_mid3_freq` / `eq_mid3_q` 同段）",
        },
        EffectParam {
            name: "eq_mid3_freq",
            aliases: &["mid3_freq"],
            unit: "Hz",
            min: 20.0,
            max: 20_000.0,
            default: 500.0,
            doc: "第三中频中心频率（全频段 20..=20000 Hz）",
        },
        EffectParam {
            name: "eq_mid3_q",
            aliases: &["mid3_q"],
            unit: "Q",
            min: 0.3,
            max: 24.0,
            default: 1.2,
            doc: "第三中频品质因数（上界 24，可做窄带陷波）",
        },
        EffectParam {
            name: "eq_mid4_gain",
            aliases: &["mid4_gain"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "第四中频增益（六段 EQ 第 6 段 `#346`）",
        },
        EffectParam {
            name: "eq_mid4_freq",
            aliases: &["mid4_freq"],
            unit: "Hz",
            min: 20.0,
            max: 20_000.0,
            default: 5_000.0,
            doc: "第四中频中心频率（全频段 20..=20000 Hz）",
        },
        EffectParam {
            name: "eq_mid4_q",
            aliases: &["mid4_q"],
            unit: "Q",
            min: 0.3,
            max: 24.0,
            default: 1.2,
            doc: "第四中频品质因数（0.3..=24）",
        },
        EffectParam {
            name: "eq_low_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "低架声场路由：0 = Stereo（默认）、1 = Mid、2 = Side",
        },
        EffectParam {
            name: "eq_mid_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "第一中频声场路由：0 = Stereo、1 = Mid、2 = Side",
        },
        EffectParam {
            name: "eq_mid2_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "第二中频声场路由：0 = Stereo、1 = Mid、2 = Side",
        },
        EffectParam {
            name: "eq_mid3_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "第三中频声场路由：0 = Stereo、1 = Mid、2 = Side",
        },
        EffectParam {
            name: "eq_mid4_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "第四中频声场路由：0 = Stereo、1 = Mid、2 = Side",
        },
        EffectParam {
            name: "eq_high_ms",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "高架声场路由：0 = Stereo、1 = Mid、2 = Side",
        },
    ],
};

/// 滤波：低通（截止 / 谐振 / 驱动 / 斜率）。通道条内部级，无一键插入变体（T-FIX-2019759 豁免登记，
/// 豁免表见 app bridge 的 `RACK_INSERT_EXEMPT_GROUPS`）。
const FILTER: EffectGroup = EffectGroup {
    id: "filter",
    title: "低通滤波",
    summary: "低通滤波（截止 / 谐振 / 驱动 / 斜率 12/24 dB/oct）",
    params: &[
        EffectParam {
            name: "cutoff_hz",
            aliases: &[],
            unit: "Hz",
            min: 20.0,
            max: 20_000.0,
            default: 20_000.0,
            doc: "低通截止频率（没有 `filter_cutoff_hz` 这个别名，引擎刻意不认）",
        },
        EffectParam {
            name: "resonance",
            aliases: &["filter_resonance"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "谐振量（0..=1 的旋钮值；仅 `filter_slope=24` 四阶 Ladder 模式生效，`filter_slope=12` 二阶 Butterworth 无谐振反馈，仅改变截止）。Ladder 反馈会同时拉低通带电平且无自动补偿（实测 0.5 约 −9 dB、1.0 约 −14 dB），需要时用轨/片段增益补回",
        },
        EffectParam {
            name: "drive",
            aliases: &["filter_drive"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "驱动量（0..=1 的旋钮，**等 dB** 映射到 0..=+36 dB 预增益）。`0` 是逐位旁通；\
                  输出按 0.25 参考幅度自补偿 ⇒ 只换谐波、不换音量。修前只有 0..=+5.1 dB\
                  （`1.0 + 旋钮 · 0.8`）⇒ 在 −12 dBFS 的声部上谐波比约 −31 dB，听感是\"旋钮没反应\"。\
                  本旋钮是**合成器与通道条唯一的失真级**：要\"后级失真\"就把 `cutoff_hz` 开大再拧它。\
                  落点有两处，别混：通道条一侧（`StripField::Drive` ⇒ `ChannelStripParams::filter.drive`）\
                  对**所有轨**生效，采样器轨同样经插入链真实染色；合成器音色一侧\
                  （`ToneParams::from_devices`）只喂合成器声部，采样器轨不读它。\
                  采样器轨要饱和，首选仍是链级 `tape_drive`——那是推荐，不是通道条无效",
        },
        EffectParam {
            name: "filter_slope",
            aliases: &["lp_slope"],
            unit: "dB/oct",
            min: 12.0,
            max: 24.0,
            default: 24.0,
            doc: "通道条低通滚降斜率，两档：12 = 二阶 Butterworth，24 = 四阶 Ladder（缺省 24）；写入值 ≤18 归 12、>18 归 24（非有限值归 24）。内置合成器（InternalInstrument）固定 24 dB/oct，不接受本参数，写入会响亮拒绝",
        },
    ],
};

/// 动态：压缩器七旋钮。
const DYNAMICS: EffectGroup = EffectGroup {
    id: "dynamics",
    title: "动态（压缩）",
    summary: "软膝压缩器（阈值 / 比率 / 膝宽 / 检波 / 起振 / 释放 / makeup）",
    params: &[
        EffectParam {
            name: "threshold_db",
            aliases: &["threshold"],
            unit: "dBFS",
            min: -120.0,
            max: 24.0,
            default: -12.0,
            doc: "压缩阈值",
        },
        EffectParam {
            name: "ratio",
            aliases: &[],
            unit: ":1",
            min: 1.0,
            max: 1_000.0,
            default: 4.0,
            doc: "压缩比（1 = 不压缩）",
        },
        EffectParam {
            name: "knee_db",
            aliases: &["knee"],
            unit: "dB",
            min: 0.0,
            max: 24.0,
            default: 6.0,
            doc: "软膝宽度",
        },
        EffectParam {
            name: "detector_s",
            aliases: &["detector"],
            unit: "s",
            min: 0.000_1,
            max: 10.0,
            default: 0.005,
            doc: "检波器平均窗口",
        },
        EffectParam {
            name: "attack_s",
            aliases: &["attack"],
            unit: "s",
            min: 0.000_1,
            max: 10.0,
            default: 0.01,
            doc: "起振时间常数",
        },
        EffectParam {
            name: "release_s",
            aliases: &["release"],
            unit: "s",
            min: 0.000_1,
            max: 10.0,
            default: 0.1,
            doc: "释放时间常数",
        },
        EffectParam {
            name: "makeup_db",
            aliases: &["makeup"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "补偿增益（负值合法）",
        },
    ],
};

/// 动态 EQ（`#342`，通道条第四级，在 EQ 之后、低通之前）。
/// 反馈梳状滤波器：单段反馈梳状器的三个旋钮（`yeban-mix` 的 `comb_of` 投影；
/// 本体在 `yeban-dsp::comb::CombParams`，域与缺省逐字取自那里）。
const COMB: EffectGroup = EffectGroup {
    id: "comb",
    title: "梳状滤波器",
    summary: "单段反馈梳状滤波器：`comb_freq_hz` 定谐振基频，`comb_resonance` 定反馈量，`comb_mix` 定干湿；\
              三个字段任一出现即识别该设备为梳状滤波器（`comb_of` 只看这三项）",
    params: &[
        EffectParam {
            name: "comb_freq_hz",
            aliases: &["comb_freq"],
            unit: "Hz",
            min: 30.0,
            max: 18_000.0,
            default: 220.0,
            doc: "梳状谐振基频（波峰间隔；越界由器件钳到 30..=18000）",
        },
        EffectParam {
            name: "comb_feedback",
            aliases: &["comb_resonance"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.6,
            doc: "反馈谐振度（0 = 无反馈，越接近 1 峰越尖）。内部反馈上限 0.96 且带随谐振增大的阻尼（0.15+0.5×resonance），尾音会有限衰减而不会无限自激；没有单独的 damp/decay 参数",
        },
        EffectParam {
            name: "comb_mix",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.5,
            doc: "干湿比（0 = 直通，1 = 全梳状）",
        },
        EffectParam {
            name: "comb_output_db",
            aliases: &["comb_trim_db", "comb_makeup_db", "comb_wet_gain_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "最终输出增益（−24..=24 dB，缺省 0）：干湿混合后统一微调；反馈回路不经过它",
        },
        EffectParam {
            name: "comb_ceiling_db",
            aliases: &["comb_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：防止高 resonance/mix 梳状共振推爆；不改变反馈回路稳定性",
        },
    ],
};

/// 动态 EQ：通道条内部级，无一键插入变体（T-FIX-2019759 豁免登记，
/// 豁免表见 app bridge 的 `RACK_INSERT_EXEMPT_GROUPS`）。
const DYN_EQ: EffectGroup = EffectGroup {
    id: "dynEq",
    title: "动态 EQ",
    summary: "窄带动态衰减（扫描找点、压指定频段的刺 / 齿音）；`deq_cut_db = 0` = 旁通",
    params: &[
        EffectParam {
            name: "deq_freq",
            aliases: &["dyn_eq_freq"],
            unit: "Hz",
            min: 80.0,
            max: 12000.0,
            default: 300.0,
            doc: "被处理频带的中心频率",
        },
        EffectParam {
            name: "deq_threshold_db",
            aliases: &["dyn_eq_threshold_db"],
            unit: "dBFS",
            min: -60.0,
            max: 0.0,
            default: -24.0,
            doc: "触发阈值（带通电平）",
        },
        EffectParam {
            name: "deq_cut_db",
            aliases: &["dyn_eq_cut_db"],
            unit: "dB",
            min: 0.0,
            max: 18.0,
            default: 0.0,
            doc: "最大衰减量（正数；0 = 旁通）",
        },
        EffectParam {
            name: "deq_q",
            aliases: &["dyn_eq_q"],
            unit: "Q",
            min: 0.3,
            max: 8.0,
            default: 0.9,
            doc: "带通 / 峰值的 Q",
        },
        EffectParam {
            name: "deq_ratio",
            aliases: &["dyn_eq_ratio"],
            unit: "",
            min: 1.0,
            max: 20.0,
            default: 4.0,
            doc: "压缩比（1.0 = 不压，等价旁通）",
        },
        EffectParam {
            name: "deq_attack_ms",
            aliases: &["dyn_eq_attack_ms"],
            unit: "ms",
            min: 0.5,
            max: 200.0,
            default: 8.0,
            doc: "动态 EQ 起音时间（0.5..=200 ms，默认 8 ms）",
        },
        EffectParam {
            name: "deq_release_ms",
            aliases: &["dyn_eq_release_ms"],
            unit: "ms",
            min: 5.0,
            max: 2_000.0,
            default: 160.0,
            doc: "动态 EQ 释音时间（5..=2000 ms，默认 160 ms）",
        },
        EffectParam {
            name: "deq_upward",
            aliases: &["dyn_eq_upward"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "Dynamic EQ upward boost switch (0 = cut, 1 = upward boost)",
        },
    ],
};

/// 混响：前四档 Freeverb 调音，Fdn/Shimmer 走 8×8 Hadamard FDN（插入式）。
const REVERB: EffectGroup = EffectGroup {
    id: "reverb",
    title: "混响",
    summary: "插入式混响（Room/Plate/Hall/Spring 走 Freeverb 调音，Fdn/Shimmer 走 8×8 Hadamard FDN）；湿路参数叫 `reverb_wet`（引擎刻意不认 `reverb_mix` / `reverb_width`）",
    params: &[
        EffectParam {
            name: "reverb_size",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.45,
            doc: "衰减长度（映射到梳状反馈 0.70…0.94；reverb_decay_s > 0 时由 T60 覆盖）",
        },
        EffectParam {
            name: "reverb_kind",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 5.0,
            default: 0.0,
            doc: "空间类型（0=Room 1=Plate 2=Hall 3=Spring 4=现代 8×8 FDN 混响 5=Shimmer 八度移调泛音 FDN 混响）",
        },
        EffectParam {
            name: "reverb_shimmer",
            aliases: &["shimmer"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "FDN/Shimmer 混响的 +12 半音八度移调反馈注入量（0..=1）",
        },
        EffectParam {
            name: "reverb_decay_s",
            aliases: &["reverb_decay"],
            unit: "s",
            min: 0.0,
            max: 10.0,
            default: 0.0,
            doc: "混响时间 T60（秒，实测标定 ±8%）；0 = 未设，衰减走 reverb_size 旧公式",
        },
        EffectParam {
            name: "reverb_damp",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.35,
            doc: "尾巴里的高频阻尼",
        },
        EffectParam {
            name: "reverb_wet",
            aliases: &["reverb_wet_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.25,
            doc: "线性干湿交叉淡化（dry = 1 - wet；wet=1 时干声完全消失，只剩湿声）",
        },
        EffectParam {
            name: "reverb_predelay",
            aliases: &["reverb_predelay_s"],
            unit: "s",
            min: 0.0,
            max: 0.1,
            default: 0.012,
            doc: "湿路预延迟",
        },
        EffectParam {
            name: "reverb_duck",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "湿声瞬态自闪避量（0 = 关闭；主输入峰值越大湿声压得越深，干声不受影响）",
        },
        EffectParam {
            name: "reverb_gate_s",
            aliases: &["reverb_gate"],
            unit: "s",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "门限混响保持时间（秒，0 = 关闭；干声峰值触发湿声门打开，保持后陡断）",
        },
    ],
};

/// 卷积混响：合成 IR 的插入式卷积。
const CONVOLUTION: EffectGroup = EffectGroup {
    id: "convolution",
    title: "卷积混响",
    summary: "插入式卷积混响（引擎按 `conv_ir_decay_s` / `conv_ir_seed` 合成 IR；`conv_ir_stereo` 开立体声 IR）",
    params: &[
        EffectParam {
            name: "conv_predelay_s",
            aliases: &["conv_pre_delay_s", "conv_predelay"],
            unit: "s",
            min: 0.0,
            max: 0.1,
            default: 0.0,
            doc: "湿路预延迟",
        },
        EffectParam {
            name: "conv_dry",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干路电平（线性）",
        },
        EffectParam {
            name: "conv_wet",
            aliases: &["conv_wet_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.25,
            doc: "湿路电平（线性）",
        },
        EffectParam {
            name: "conv_ir_gain_db",
            aliases: &["conv_ir_gain"],
            unit: "dB",
            min: -60.0,
            max: 24.0,
            default: 0.0,
            doc: "IR 的增益",
        },
        EffectParam {
            name: "conv_ir_decay_s",
            aliases: &["conv_ir_decay"],
            unit: "s",
            min: 0.005,
            max: 5.0,
            default: 0.35,
            doc: "合成 IR 的指数衰减时间常数；构造期烘焙，不可自动化",
        },
        EffectParam {
            name: "conv_ir_seed",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 4_294_967_295.0,
            default: 1.0,
            doc: "合成 IR 的随机种子（f32 → u32 饱和转换）；构造期烘焙，不可自动化",
        },
        EffectParam {
            name: "conv_ir_stereo",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "IR 立体声开关：0 = 左右同 IR（缺省，老工程不变），非 0 = 左右独立 IR（左 = seed，右 = seed + 黄金比例常数）；构造期烘焙，不可自动化",
        },
        EffectParam {
            name: "conv_ir_len_s",
            aliases: &["conv_ir_len"],
            unit: "s",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "真实 IR 配方开关与长度（秒）：0 = 走旧版 0.1s 峰值归一化合成；>0 = 按 mix3 配方合成该时长的能量归一化 IR，钳到 2.0s；构造期烘焙，不可自动化",
        },
        EffectParam {
            name: "conv_ir_lowpass_hz",
            aliases: &["conv_ir_lp_hz", "conv_lp_hz"],
            unit: "Hz",
            min: 0.0,
            max: 24000.0,
            default: 0.0,
            doc: "mix3 配方 IR 的二阶低通截止（0 = 不过滤；mix3 人声 = 800 + 6000*bright ≈ 4100）。IR 做 L2 能量归一化，调低此截止会把能量集中在低频并可能抬高湿声电平（并非变暗就变轻）",
        },
        EffectParam {
            name: "conv_ir_highpass_hz",
            aliases: &["conv_ir_hp_hz", "conv_hp_hz"],
            unit: "Hz",
            min: 0.0,
            max: 12000.0,
            default: 0.0,
            doc: "mix3 配方 IR 的二阶高通截止（0 = 不过滤；mix3 人声 room = 200）",
        },
        EffectParam {
            name: "conv_ir_predelay_s",
            aliases: &[],
            unit: "s",
            min: 0.0,
            max: 0.5,
            default: 0.0,
            doc: "mix3 配方 IR 头部的前置静音（秒），写进 IR 而非湿路延迟；构造期烘焙",
        },
        EffectParam {
            name: "conv_ir_preset",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 5.0,
            default: 0.0,
            doc: "内置真实感立体声空间 IR 预设（0=关闭/参数合成 1=EMT Plate 2=Wood Studio 3=Concert Hall 4=Vintage Spring 5=Stone Chamber）",
        },
        EffectParam {
            name: "conv_wet_trim_db",
            aliases: &["wet_trim_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "卷积湿声输出微调增益（dB，独立于 conv_wet 线性混合比，可用于精确匹配外部湿声比例）",
        },
    ],
};

/// 乒乓延迟：左右交替回声的插入式延迟（复用 `yeban-dsp` 的 `Delay` 器件）。
const DELAY: EffectGroup = EffectGroup {
    id: "delay",
    title: "乒乓延迟",
    summary: "插入式乒乓延迟（链尾、卷积之后；`delay_mix = 0` 时整级不建）；湿声可经 delay_output_db 微调、整体输出经 delay_ceiling_db 限幅",
    params: &[
        EffectParam {
            name: "delay_time_s",
            aliases: &["delay_time"],
            unit: "s",
            min: 0.001,
            max: 2.0,
            default: 0.3,
            doc: "延迟时间（同步关时直接用它；同步开时由工程拍速换算，超 2.0 s 钳制）",
        },
        EffectParam {
            name: "delay_feedback",
            aliases: &["delay_fb"],
            unit: "",
            min: 0.0,
            max: 0.95,
            default: 0.3,
            doc: "反馈量（上限 0.95，防自激）",
        },
        EffectParam {
            name: "delay_mix",
            aliases: &["delay_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "湿路电平；0 = 整级不建（级缺省关闭）",
        },
        EffectParam {
            name: "delay_damp",
            aliases: &["delay_damping"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "反馈回路里的高频阻尼",
        },
        EffectParam {
            name: "delay_ping_pong",
            aliases: &["delay_pingpong"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "乒乓开关（非零即真；缺省 1 = 功能缺省即乒乓）",
        },
        EffectParam {
            name: "delay_sync_enabled",
            aliases: &["delay_sync"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "音符同步开关（开时延迟时间由工程拍速在投影期换算，不在块边界重算）",
        },
        EffectParam {
            name: "delay_sync_num",
            aliases: &[],
            unit: "",
            min: 1.0,
            max: 16.0,
            default: 1.0,
            doc: "同步分子（整数 1..16，非整数被 MCP 响亮拒绝）；和分母给出全音符比例，换算时长 = 60/bpm×4×num/den×(附点?1.5:1) 秒；缺省 1/8 + 附点 = 标准 dotted-8th 0.75 拍",
        },
        EffectParam {
            name: "delay_sync_den",
            aliases: &[],
            unit: "",
            min: 1.0,
            max: 16.0,
            default: 8.0,
            doc: "同步分母（整数 1..16，非整数被 MCP 响亮拒绝；缺省 8）",
        },
        EffectParam {
            name: "delay_sync_dotted",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 3.0,
            default: 1.0,
            doc: "Subdivision mode: 0=straight (x1.0), 1=dotted (x1.5, default), 2=double-dotted (x1.75), 3=triplet (x2/3); clamped to 2.0 s",
        },
        EffectParam {
            name: "delay_output_db",
            aliases: &["delay_trim_db", "delay_wet_gain_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "湿声输出增益（−24..=24 dB，缺省 0）：只缩放叠入的延迟湿声，不改变干声；反馈回路不经过它",
        },
        EffectParam {
            name: "delay_ceiling_db",
            aliases: &["delay_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：干声与湿声相加后按 ±ceiling 限幅，防止高 mix/feedback 推爆",
        },
    ],
};

/// 磁带饱和：链级饱和器（`ADR-0062`）。
const TAPE: EffectGroup = EffectGroup {
    id: "tape",
    title: "磁带饱和",
    summary: "链级磁带饱和（`pade_tanh`＋2x 过采样＋湿路低通），位置在通道条之后、Freeverb 之前；链级 ⇒ 覆盖采样器轨（通道条的 `drive` 是滤波器驱动，不作用于采样器轨）。级建成条件：`tape_drive > 0` 且 `tape_mix > 0`（任一缺省 ⇒ 不建器件，不另设 enabled 开关）。过采样往返延迟 31 采样（wow/flutter 另加调制中心延迟），由离线 `track_latencies` 的 `tape_latency_frames` 按参数推导并计入离线 PDC；实时也执行磁带但不补这笔延迟，⛔ 不写模型 `latency_samples` 声明（ADR-0078）。",
    params: &[
        EffectParam {
            name: "tape_drive",
            aliases: &["saturation_drive"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "饱和驱动（曲线 `pade_tanh(g·x)/g`，`g = 1 + 9·drive`）；小信号斜率 ≈ 1 但大信号 RMS 会随驱动下降，没有自动补偿，需要时用 `tape_trim_db` 补回",
        },
        EffectParam {
            name: "tape_mix",
            aliases: &["saturation_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "干湿比（0 = 干路直通）",
        },
        EffectParam {
            name: "tape_trim_db",
            aliases: &["saturation_trim_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "输出补偿增益",
        },
        EffectParam {
            name: "tape_hf_hz",
            aliases: &["saturation_hf_hz"],
            unit: "Hz",
            min: 500.0,
            max: 20000.0,
            default: 20000.0,
            doc: "湿路一阶低通截止频率（500..=20000；≥ 20000 时旁通；低于 2000 可用于暗磁带，越界写入被 MCP 拒绝）",
        },
        EffectParam {
            name: "tape_asym",
            aliases: &["saturation_asym"],
            unit: "",
            min: 0.0,
            max: 0.5,
            default: 0.0,
            doc: "曲线不对称量（0 = 对称 ⇒ 纯奇次谐波；> 0 产生偶次谐波，磁带「暖」的来源）。\
                  只在级建成时生效（`tape_drive > 0` 且 `tape_mix > 0`）；\
                  不保证电平不变：实际输出 RMS 会随不对称量明显升高并可能削波（归一化并不抵消 boost），\
                  请同时降低 `tape_drive` 或用负 `tape_trim_db` 校准并观察 exportClipping",
        },
        EffectParam {
            name: "tape_wow_rate_hz",
            aliases: &["saturation_wow_rate_hz"],
            unit: "Hz",
            min: 0.05,
            max: 2.0,
            default: 0.5,
            doc: "wow 速率（走带慢摆；P7 调制段：饱和之后整段过一条种子化调制延迟线，\
                  干声一并调制 —— 走带物理，不是合唱）",
        },
        EffectParam {
            name: "tape_wow_depth_ms",
            aliases: &["saturation_wow_depth_ms"],
            unit: "ms",
            min: 0.0,
            max: 8.0,
            default: 0.0,
            doc: "wow 深度（延迟峰值偏离毫秒数；含 25% 种子漂移分量。0 = 无调制，\
                  与无调制段时逐位一致）。音高偏移约 ±1200·log2(1 ± 2π·rate·depth/1000) 音分\
                  （例如 0.5Hz/1ms ≈ ±5.4 音分）；`tape_mix` 只缩干湿比，不缩 wow/flutter 延迟调制",
        },
        EffectParam {
            name: "tape_flutter_rate_hz",
            aliases: &["saturation_flutter_rate_hz"],
            unit: "Hz",
            min: 2.0,
            max: 15.0,
            default: 6.0,
            doc: "flutter 速率（走带快抖）",
        },
        EffectParam {
            name: "tape_flutter_depth_ms",
            aliases: &["saturation_flutter_depth_ms"],
            unit: "ms",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "flutter 深度（延迟峰值偏离毫秒数；0 = 无调制）。音高偏移约\
                  ±1200·log2(1 ± 2π·rate·depth/1000) 音分（6Hz/0.25ms ≈ ±16 音分，6Hz/2ms ≈ ±130 音分）；\
                  `tape_mix` 不缩 flutter 深度",
        },
        EffectParam {
            name: "tape_seed",
            aliases: &["saturation_seed"],
            unit: "",
            min: 0.0,
            max: 16777215.0,
            default: 0.0,
            doc: "调制种子（整数部分生效；相位与漂移都是 (seed, 帧号) 的纯函数 ⇒ \
                  同 seed 同渲染逐位一致，不同步进随机状态）",
        },
        EffectParam {
            name: "tape_exciter_lo_hz",
            aliases: &[],
            unit: "Hz",
            min: 0.0,
            max: 16_000.0,
            default: 0.0,
            doc: "磁带饱和器内置带通谐波激励下限频率（Hz；0 = 关闭，设为如 3000 Hz 可做高频空气感谐波激励）。只认 tape_exciter_lo_hz；短名 exciter_lo_hz/exc_lo_hz 归属独立 exciter 器件，不再与此处别名碰撞",
        },
        EffectParam {
            name: "tape_exciter_hi_hz",
            aliases: &[],
            unit: "Hz",
            min: 0.0,
            max: 20_000.0,
            default: 0.0,
            doc: "磁带饱和器内置带通谐波激励上限频率（Hz；0 = 关闭，与 tape_exciter_lo_hz 配合构成带通 tanh 激励器）。只认 tape_exciter_hi_hz；短名 exciter_hi_hz/exc_hi_hz 归属独立 exciter 器件",
        },
    ],
};

/// 插入式限制器：前瞻 + 峰值检测的砖墙限制器（**本组是新增器件**）。
const LIMITER: EffectGroup = EffectGroup {
    id: "limiter",
    title: "限制器（前瞻 + 峰值检测）",
    summary: "砖墙限制器：前瞻延迟 + 峰值/真峰值检波 + 软膝天花板。攻击一步到位，\
              释放可调。链上位置在**全部插入之后**（本轨最后一级）。\
              前瞻帧数由渲染计划的 `track_latencies` 在离线累加处计入 PDC（`limiter_latency_frames`）；\
              ⛔ 不写模型 `latency_samples` 声明（内置器件延迟走离线推导，ADR-0078），多轨合流不会相位错位。",
    params: &[
        EffectParam {
            name: "limiter_threshold_db",
            aliases: &[],
            unit: "dB",
            min: -30.0,
            max: 0.0,
            default: -1.0,
            doc: "阈值：增益压限的起始点，窗口峰值超过它就压；实际压峰目标取它与天花板中较低者。默认 −1 dBFS",
        },
        EffectParam {
            name: "limiter_ceiling_db",
            aliases: &[],
            unit: "dB",
            min: -6.0,
            max: 0.0,
            default: -0.3,
            doc: "天花板：输出峰值的硬上限，软膝渐近到它、严格不超过它。可以低于或等于阈值：此时稳态峰值被压到天花板（阈值只决定压限从哪开始）",
        },
        EffectParam {
            name: "limiter_release_ms",
            aliases: &[],
            unit: "ms",
            min: 10.0,
            max: 1000.0,
            default: 80.0,
            doc: "释放：增益从 0 回到 1 所需时间（每样本回升量 = 1/(ms×sr/1000)）",
        },
        EffectParam {
            name: "limiter_lookahead",
            aliases: &[],
            unit: "frames",
            min: 1.0,
            max: 192.0,
            default: 48.0,
            doc: "前瞻帧数（1–192；48 kHz 下 1 帧 ≈ 0.021 ms）。同时是本器件上报的延迟",
        },
        EffectParam {
            name: "limiter_true_peak",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "真峰值检测（1 = 开）：在样本之间做三次插值估计，抓 inter-sample peak。\
                  口径是估计器，⛔ 不是 ITU-R BS.1770-4 的 4× 过采样表",
        },
    ],
};

/// 软削波器：母带软削波（C-1；普通插入器件，母带链首个使用点）。
const CLIPPER: EffectGroup = EffectGroup {
    id: "clipper",
    title: "软削波器",
    summary: "软膝削波：膝以下线性、膝以上渐近 ceiling；纯湿（mix=1）链无论 os1/os2/os8 均在过采样重建后按 ceiling×trim 硬封顶（输出峰值严格不超过 ceiling），带过采样抗混叠与 trim 后级增益。过采样滤波引入的起音延迟（全湿采样级）不纳入离线 PDC 回执。\
              母带链位置在磁带饱和之后、限制器之前：先削 crest 降峰均比，限制器只兜底真峰值。",
    params: &[
        EffectParam {
            name: "clipper_drive_db",
            aliases: &[],
            unit: "dB",
            min: 0.0,
            max: 24.0,
            default: 0.0,
            doc: "输入驱动：把瞬态推过膝点的量，决定削多少 crest。默认 0 dB（0 dB 即仅按 ceiling 限幅，不再因单写 ceiling/knee/oversample 而静默加 +6 dB 驱动）；信号整体在膝点以下时不会削波，只是按驱动量线性放大（输出补偿用 clipper_trim_db）",
        },
        EffectParam {
            name: "clipper_ceiling_db",
            aliases: &[],
            unit: "dB",
            min: -6.0,
            max: 0.0,
            default: -1.0,
            doc: "削波渐近线：输出（全湿时）渐近到它、严格不超过它。默认 −1 dB 与 limiter 天花板对齐",
        },
        EffectParam {
            name: "clipper_knee_db",
            aliases: &[],
            unit: "dB",
            min: 0.0,
            max: 6.0,
            default: 3.0,
            doc: "软膝宽度：0 近硬削（谐波多），6 膝起点在 ceiling 之下 6 dB（谐波少）",
        },
        EffectParam {
            name: "clipper_mix",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿并行比：1 = 全湿；调低保留瞬态质感（并行压缩式）",
        },
        EffectParam {
            name: "clipper_oversample",
            aliases: &[],
            unit: "x",
            min: 1.0,
            max: 8.0,
            default: 4.0,
            doc: "过采样倍数（只认 1/2/4/8，器件吸附到最近档）：削波谐波在过采样域产生、抽取前滤除，不折回可听带。\
                  含抗混叠 FIR 抽取延迟（约 130 采样 @48k，随倍数变化）且当前未做 PDC 补偿；\
                  重建峰值可能略高于 ceiling（约 +0.3 dB），极端高频仍可能越过 -1 dB 天花板",
        },
        EffectParam {
            name: "clipper_curve",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "削波曲线：0 = 指数软膝（缺省），1 = 全幅 tanh，2 = 膝点 tanh（膝点以下线性保峰值因子，以上 tanh 渐近至 ceiling）",
        },
        EffectParam {
            name: "clipper_trim_db",
            aliases: &["clipper_makeup_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "输出 trim / makeup 增益（-24..=24 dB，缺省 0）：在削波曲线与干湿混合之后统一缩放，用于补偿 drive 对安静信号的线性放大或恢复削波后的响度",
        },
    ],
};

/// 采样延迟：手动相位对齐第一层（纯延迟、无反馈、100% 湿）。
const SAMPLE_DELAY: EffectGroup = EffectGroup {
    id: "sampleDelay",
    title: "采样延迟",
    summary: "采样级延迟（手动相位对齐；纯延迟、无反馈；`sample_delay_samples` 整数采样、`sample_delay_invert` 极性反转；`sample_delay_cyclic=1` 的循环块大小固定 128 采样）。延迟量不进入离线 PDC 回执，多轨相位对齐请显式用轨/片段延迟补偿",
    params: &[
        EffectParam {
            name: "sample_delay_samples",
            aliases: &["sample_delay"],
            unit: "samples",
            min: 0.0,
            max: 48_000.0,
            default: 0.0,
            doc: "延迟量（整数采样；小数四舍五入；MCP 写入越界拒绝，器件内部钳到 0..=48000）",
        },
        EffectParam {
            name: "sample_delay_invert",
            aliases: &["sample_delay_polarity_invert"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "极性反转开关（非零即真；缺省 0 = 不反转）",
        },
        EffectParam {
            name: "sample_delay_frac",
            aliases: &["delay_frac"],
            unit: "samples",
            min: 0.0,
            max: 0.9999,
            default: 0.0,
            doc: "亚采样小数延迟（0..1 sample 线性插值，覆盖非整采样毫秒微偏移）",
        },
        EffectParam {
            name: "sample_delay_cyclic",
            aliases: &["delay_cyclic"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "循环移位模式：0 = 标准延迟线，1 = 块内循环 roll（对齐 np.roll 语义；块大小固定 128 采样，因此有效移位 = samples mod 128，例如 48000 会变成 0 即无延迟）",
        },
    ],
};

/// 瞬态塑形：双包络跟随差值塑形（鼓机缺口 D3 接线；本体在 `yeban-dsp`
const TRANSIENT: EffectGroup = EffectGroup {
    id: "transient",
    title: "瞬态塑形",
    summary: "快/慢双包络跟随器的差值塑形：attack 抬/压起音、sustain 抬/收尾巴，两量皆 0 时逐位恒等。\
              插入链位置在通道条之后、磁带饱和之前。",
    params: &[
        EffectParam {
            name: "transient_attack",
            aliases: &[],
            unit: "",
            min: -1.0,
            max: 1.0,
            default: 0.0,
            doc: "起音瞬态强度：正值抬起音（满量程约 +8.5 dB 量级），负值镜像压低；0 = 不动",
        },
        EffectParam {
            name: "transient_sustain",
            aliases: &[],
            unit: "",
            min: -1.0,
            max: 1.0,
            default: 0.0,
            doc: "延音包络强度：正值抬尾巴，负值收尾巴（近门限感）；0 = 不动",
        },
    ],
};

/// 比特碾碎：量化 + 采样保持降采样（鼓机缺口 D4 接线；本体在 `yeban-dsp`
const CRUSHER: EffectGroup = EffectGroup {
    id: "crusher",
    title: "比特碾碎",
    summary: "先量化（bits）再采样保持降采样（down）的老采样器质感；aa 在分频前后各混两级串联单极点低通压混叠。\
              插入链位置在磁带饱和之后、软削波器之前。缺省 16 bit / 1 / 0 不是逐位恒等（量化步长真实改低位）。",
    params: &[
        EffectParam {
            name: "crush_bits",
            aliases: &[],
            unit: "bit",
            min: 4.0,
            max: 16.0,
            default: 16.0,
            doc: "量化位数：16 接近透明，8 是经典采样器味，4 近乎方波化。注意缺省即 16-bit 量化武装（不是干声）；缺省 dither=1 可防止低电平信号被量化归零",
        },
        EffectParam {
            name: "crush_down",
            aliases: &[],
            unit: "x",
            min: 1.0,
            max: 64.0,
            default: 1.0,
            doc: "采样保持除数：有效采样率被它整除，高频镜像折回的来源",
        },
        EffectParam {
            name: "crush_aa",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "抗混叠量：0 = 原始混叠（镜像全留），1 = 分频前后各两级低通全开（暗而顺）；即使 crush_down=1 也会滤波；RMS 会下降，可用 crush_makeup_db 补偿",
        },
        EffectParam {
            name: "crush_dither",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "确定性 TPDF dither 量（0..=1，缺省 1）：在捕获量化前叠加 (u1-u2)*step*dither，防止低电平信号在低位深下被量化归零；零输入仍保持逐位零",
        },
        EffectParam {
            name: "crush_makeup_db",
            aliases: &["crush_trim_db", "crush_trim"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "湿声后级增益（−24..=24 dB，缺省 0）：正值抵消 aa 抗混叠与 down 采样保持的 RMS 下降，负值作 trim 衰减",
        },
        EffectParam {
            name: "crush_mix",
            aliases: &["crush_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿混合比（0=干声，1=全湿；量化/采样保持状态仍推进）",
        },
        EffectParam {
            name: "crush_ceiling_db",
            aliases: &["crush_ceiling"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：混合后按 ±ceiling 限幅，防止 makeup 推爆或采样峰值超限",
        },
    ],
};

/// 噪声源：连续底噪（白 ↔ 粉红）＋爆裂声的加性源（鼓机缺口 D5 新器件；
const NOISE: EffectGroup = EffectGroup {
    id: "noise",
    title: "噪声源",
    summary: "插入链唯一的加性源：静音输入也产出底噪与爆裂声（黑胶表面层）。插入链位置在采样延迟之后、通道条之前（链头），噪声与节目一起被后续全部级处理；末级限制器仍在其后兜底峰值。随机流只由 noise_seed 决定，同种子同输出、双渲逐位一致。level 为 0 且爆裂声关时逐位恒等。当前没有区域/片段跟随与首尾淡入淡出参数，噪声在效果启用期间全程输出；爆裂声累加器被限幅在 ±noise_crackle_level（叠加事件与连续底噪相加后总输出仍可能略高于该值）。",
    params: &[
        EffectParam {
            name: "noise_level",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "连续底噪电平（线性）：0 = 无底噪；0.035 是 lofi 出厂黑胶底噪量级",
        },
        EffectParam {
            name: "noise_color",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "噪声颜色：0 = 白噪声、1 = 粉红噪声，中间为混合；两端响度已归一化（±2 dB 内）。缺省 1（粉红，黑胶底噪的频谱形状）",
        },
        EffectParam {
            name: "noise_crackle_density",
            aliases: &[],
            unit: "/s",
            min: 0.0,
            max: 240.0,
            default: 0.0,
            doc: "爆裂声密度（次/秒/声道）：0 = 无爆裂声；5 是旧唱片量级，左右声道独立排布",
        },
        EffectParam {
            name: "noise_crackle_level",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "爆裂声电平：爆裂声分量的硬上限（累加器钳制 ±该值；再叠加连续底噪后总输出可能略高）；0 = 无爆裂声",
        },
        EffectParam {
            name: "noise_seed",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 16_777_215.0,
            default: 0.0,
            doc: "随机种子（取整使用）：同种子同输出，渲染可复现；换种子换一整套噪声与爆裂排布",
        },
    ],
};

/// 噪声门 / 扩展器 / 闪避器（支持交叉轨侧链输入）。
///
/// 数值（`min`/`max`/`default`）一律取自 `yeban_dsp::gate::spec` 的唯一事实源
/// （经 `yeban_model::effect_defaults` 转出，因为依赖方向门禁不许 MCP 直连音频栈）；
/// 这里的 `as_f64` 只做 `f32 -> f64` 的无损提升，不引入第二份字面量。
const GATE: EffectGroup = EffectGroup {
    id: "gate",
    title: "噪声门",
    summary: "实时噪声门/扩展器/闪避器，支持交叉轨侧链键入（threshold/range/ratio/attack/hold/release/mode）。侧链滤波（hpf/lpf）与迟滞（hysteresis）引擎认、可按名写，但混音台面板没有旋钮（T-FIX-2017160 明示）。一键插入时按插入种子播种（-60 dB / 10:1 / 2 ms / 50 ms / 120 ms），与引擎缺省不同。",
    params: &[
        EffectParam {
            name: "gate_threshold_db",
            aliases: &["gate.threshold_db"],
            unit: "dB",
            min: as_f64(gate_spec::THRESHOLD_DB.0),
            max: as_f64(gate_spec::THRESHOLD_DB.1),
            default: as_f64(gate_spec::THRESHOLD_DB_DEFAULT),
            doc: "开门阈值（dBFS）：低于此电平开始按比率衰减",
        },
        EffectParam {
            name: "gate_range_db",
            aliases: &["gate.range_db"],
            unit: "dB",
            min: as_f64(gate_spec::RANGE_DB.0),
            max: as_f64(gate_spec::RANGE_DB.1),
            default: as_f64(gate_spec::RANGE_DB_DEFAULT),
            doc: "最大衰减下限（dB）：Gate/Expander 关门时的最深增益衰减量；Ducker 模式实际衰减量 = range×(1−1/ratio)，ratio=1 时旁通、ratio 越大越接近 range 名义值",
        },
        EffectParam {
            name: "gate_ratio",
            aliases: &["gate.ratio"],
            unit: ":1",
            min: as_f64(gate_spec::RATIO.0),
            max: as_f64(gate_spec::RATIO.1),
            default: as_f64(gate_spec::RATIO_DEFAULT),
            doc: "关门/扩展斜率比率（1 = 不衰减，100 = 硬门限）；Ducker 模式用于缩放 range 衰减深度，非独立 amount 旋钮",
        },
        EffectParam {
            name: "gate_attack_s",
            aliases: &["gate.attack_s"],
            unit: "s",
            min: as_f64(gate_spec::ATTACK_S.0),
            max: as_f64(gate_spec::ATTACK_S.1),
            default: as_f64(gate_spec::ATTACK_S_DEFAULT),
            doc: "起振开门时间（秒）",
        },
        EffectParam {
            name: "gate_hold_s",
            aliases: &["gate.hold_s"],
            unit: "s",
            min: as_f64(gate_spec::HOLD_S.0),
            max: as_f64(gate_spec::HOLD_S.1),
            default: as_f64(gate_spec::HOLD_S_DEFAULT),
            doc: "保持开门时间（秒）",
        },
        EffectParam {
            name: "gate_release_s",
            aliases: &["gate.release_s"],
            unit: "s",
            min: as_f64(gate_spec::RELEASE_S.0),
            max: as_f64(gate_spec::RELEASE_S.1),
            default: as_f64(gate_spec::RELEASE_S_DEFAULT),
            doc: "释放关门时间（秒）",
        },
        EffectParam {
            name: "gate_mode",
            aliases: &["gate.mode"],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 0.0,
            doc: "工作模式（0 = Gate 噪声门，1 = Expander 扩展器，2 = Ducker 闪避器）",
        },
        EffectParam {
            name: "gate_hpf_hz",
            aliases: &["gate.hpf_hz"],
            unit: "Hz",
            min: as_f64(gate_spec::HPF_HZ.0),
            max: as_f64(gate_spec::HPF_HZ.1),
            default: as_f64(gate_spec::HPF_HZ_DEFAULT),
            doc: "侧链高通截止（Hz）：只让检波看高频侧，<= 20 = 旁通；引擎认、混音台无旋钮",
        },
        EffectParam {
            name: "gate_lpf_hz",
            aliases: &["gate.lpf_hz"],
            unit: "Hz",
            min: as_f64(gate_spec::LPF_HZ.0),
            max: as_f64(gate_spec::LPF_HZ.1),
            default: as_f64(gate_spec::LPF_HZ_DEFAULT),
            doc: "侧链低通截止（Hz）：只让检波看低频侧，>= 20000 = 旁通；引擎认、混音台无旋钮",
        },
        EffectParam {
            name: "gate_hysteresis_db",
            aliases: &["gate.hysteresis_db"],
            unit: "dB",
            min: as_f64(gate_spec::HYSTERESIS_DB.0),
            max: as_f64(gate_spec::HYSTERESIS_DB.1),
            default: as_f64(gate_spec::HYSTERESIS_DB_DEFAULT),
            doc: "关门迟滞（dB）：关门阈值比开门阈值再低这么多，防临界抖动；引擎认、混音台无旋钮",
        },
    ],
};

/// 全部**引擎真正认**的效果器参数，按器件分组（顺序稳定，schema 与读回共用）。
/// 吉他箱头 + 经典箱体 IR 模拟（多级 12AX7 电子管前级 + 电源塌陷 + 4 段 Tone Stack + 5 款经典箱体 IR）。
const AMP_CAB: EffectGroup = EffectGroup {
    id: "ampCab",
    title: "吉他箱头与箱体模拟",
    summary: "2× 过采样双级电子管前级失真 + 电源塌陷 + 音色均衡 + 5 款内置 128-tap 经典箱体 IR（4x12 V30 / Recto / Twin / AC30 / 8x10 Bass）",
    params: &[
        EffectParam {
            name: "amp_drive",
            aliases: &["amp_gain"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.55,
            doc: "电子管前级驱动量",
        },
        EffectParam {
            name: "amp_bass",
            aliases: &["amp_bass_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "箱头低频 Tone Stack（−12..=12 dB）",
        },
        EffectParam {
            name: "amp_mid",
            aliases: &["amp_mid_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "箱头中频 Tone Stack（−12..=12 dB）",
        },
        EffectParam {
            name: "amp_treble",
            aliases: &["amp_treble_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "箱头高频 Tone Stack（−12..=12 dB）",
        },
        EffectParam {
            name: "amp_presence",
            aliases: &["amp_presence_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "后级临场感（Presence，−12..=12 dB）",
        },
        EffectParam {
            name: "amp_sag",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.25,
            doc: "电子管整流电源塌陷压缩感",
        },
        EffectParam {
            name: "amp_cab_model",
            aliases: &["cab_model"],
            unit: "",
            min: 0.0,
            max: 5.0,
            // ISS-MY0WI1FS-29F7A4: match AmpCabParams::DEFAULT.cab_model (CabModel::Bypass == 0).
            default: 0.0,
            doc: "箱体 IR 型号（0=旁通 1=4x12 British V30 2=4x12 Modern Recto 3=2x12 Fender Twin 4=2x12 Vox AC30 5=8x10 Fuzz Bass；若设备设置 ir_asset 如 ir:cab-4x12-v30 或自定义 WAV 则覆盖内置合成 IR）",
        },
        EffectParam {
            name: "amp_output_db",
            aliases: &["amp_output"],
            unit: "dB",
            min: -24.0,
            max: 12.0,
            default: 0.0,
            doc: "箱头输出电平补偿（dB，−24..=12）",
        },
        EffectParam {
            name: "amp_mix",
            aliases: &[],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿混合比（0=旁通 1=全湿）",
        },
        EffectParam {
            name: "amp_ceiling_db",
            aliases: &["cab_ceiling_db", "amp_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：干湿相加后按 ±ceiling 限幅，防止高 drive/output_db/clarity 推爆；mix=0 时干声直通",
        },
    ],
};

/// 三段 Linkwitz-Riley 24dB/oct 相位对齐多段压缩器。
///
/// 数值（`min`/`max`/`default`）一律取自 `yeban_dsp::multiband_comp::spec`
/// 的唯一事实源（经 `yeban_model::effect_defaults` 转发，T-FIX-2019995）；
/// 缺省三段 1:1 透明直通，一键插入另按 `INSERT_SEED` 播可听种子。
const MULTIBAND_COMP: EffectGroup = EffectGroup {
    id: "multibandComp",
    title: "三段多段压缩",
    summary: "相位一致的 LR4 三段分频动态处理器（独立低/中/高三段阈值、压缩比与补偿增益，支持并行混合与单段独奏监听）",
    params: &[
        EffectParam {
            name: "mb_low_xover_hz",
            aliases: &["mb_low_hz", "mb_low_crossover_hz"],
            unit: "Hz",
            min: as_f64(multiband_spec::LOW_XOVER_HZ.0),
            max: as_f64(multiband_spec::LOW_XOVER_HZ.1),
            default: as_f64(multiband_spec::LOW_XOVER_HZ_DEFAULT),
            doc: "低/中分频点（Hz）",
        },
        EffectParam {
            name: "mb_high_xover_hz",
            aliases: &["mb_high_hz", "mb_high_crossover_hz"],
            unit: "Hz",
            min: as_f64(multiband_spec::HIGH_XOVER_HZ.0),
            max: as_f64(multiband_spec::HIGH_XOVER_HZ.1),
            default: as_f64(multiband_spec::HIGH_XOVER_HZ_DEFAULT),
            doc: "中/高分频点（Hz）",
        },
        EffectParam {
            name: "mb_low_thresh_db",
            aliases: &["mb_low_threshold_db"],
            unit: "dB",
            min: as_f64(multiband_spec::THRESHOLD_DB.0),
            max: as_f64(multiband_spec::THRESHOLD_DB.1),
            default: as_f64(multiband_spec::THRESHOLD_DB_DEFAULT),
            doc: "低频段阈值（dB）",
        },
        EffectParam {
            name: "mb_low_ratio",
            aliases: &[],
            unit: ":1",
            min: as_f64(multiband_spec::RATIO.0),
            max: as_f64(multiband_spec::RATIO.1),
            default: as_f64(multiband_spec::RATIO_DEFAULT),
            doc: "低频段压缩比",
        },
        EffectParam {
            name: "mb_low_makeup_db",
            aliases: &["mb_low_gain_db"],
            unit: "dB",
            min: as_f64(multiband_spec::MAKEUP_DB.0),
            max: as_f64(multiband_spec::MAKEUP_DB.1),
            default: as_f64(multiband_spec::MAKEUP_DB_DEFAULT),
            doc: "低频段补偿增益（dB）",
        },
        EffectParam {
            name: "mb_mid_thresh_db",
            aliases: &["mb_mid_threshold_db"],
            unit: "dB",
            min: as_f64(multiband_spec::THRESHOLD_DB.0),
            max: as_f64(multiband_spec::THRESHOLD_DB.1),
            default: as_f64(multiband_spec::THRESHOLD_DB_DEFAULT),
            doc: "中频段阈值（dB）",
        },
        EffectParam {
            name: "mb_mid_ratio",
            aliases: &[],
            unit: ":1",
            min: as_f64(multiband_spec::RATIO.0),
            max: as_f64(multiband_spec::RATIO.1),
            default: as_f64(multiband_spec::RATIO_DEFAULT),
            doc: "中频段压缩比",
        },
        EffectParam {
            name: "mb_mid_makeup_db",
            aliases: &["mb_mid_gain_db"],
            unit: "dB",
            min: as_f64(multiband_spec::MAKEUP_DB.0),
            max: as_f64(multiband_spec::MAKEUP_DB.1),
            default: as_f64(multiband_spec::MAKEUP_DB_DEFAULT),
            doc: "中频段补偿增益（dB）",
        },
        EffectParam {
            name: "mb_high_thresh_db",
            aliases: &["mb_high_threshold_db"],
            unit: "dB",
            min: as_f64(multiband_spec::THRESHOLD_DB.0),
            max: as_f64(multiband_spec::THRESHOLD_DB.1),
            default: as_f64(multiband_spec::THRESHOLD_DB_DEFAULT),
            doc: "高频段阈值（dB）",
        },
        EffectParam {
            name: "mb_high_ratio",
            aliases: &[],
            unit: ":1",
            min: as_f64(multiband_spec::RATIO.0),
            max: as_f64(multiband_spec::RATIO.1),
            default: as_f64(multiband_spec::RATIO_DEFAULT),
            doc: "高频段压缩比",
        },
        EffectParam {
            name: "mb_high_makeup_db",
            aliases: &["mb_high_gain_db"],
            unit: "dB",
            min: as_f64(multiband_spec::MAKEUP_DB.0),
            max: as_f64(multiband_spec::MAKEUP_DB.1),
            default: as_f64(multiband_spec::MAKEUP_DB_DEFAULT),
            doc: "高频段补偿增益（dB）",
        },
        EffectParam {
            name: "mb_attack_ms",
            aliases: &[],
            unit: "ms",
            min: as_f64(multiband_spec::ATTACK_MS.0),
            max: as_f64(multiband_spec::ATTACK_MS.1),
            default: as_f64(multiband_spec::ATTACK_MS_DEFAULT),
            doc: "三段共用起音时间（ms）",
        },
        EffectParam {
            name: "mb_release_ms",
            aliases: &[],
            unit: "ms",
            min: as_f64(multiband_spec::RELEASE_MS.0),
            max: as_f64(multiband_spec::RELEASE_MS.1),
            default: as_f64(multiband_spec::RELEASE_MS_DEFAULT),
            doc: "三段共用释放时间（ms）",
        },
        EffectParam {
            name: "mb_mix",
            aliases: &[],
            unit: "",
            min: as_f64(multiband_spec::MIX.0),
            max: as_f64(multiband_spec::MIX.1),
            default: as_f64(multiband_spec::MIX_DEFAULT),
            doc: "并行混合比（0=旁通 1=全湿）",
        },
        EffectParam {
            name: "mb_solo_band",
            aliases: &[],
            unit: "",
            min: as_f64(multiband_spec::SOLO_BAND.0),
            max: as_f64(multiband_spec::SOLO_BAND.1),
            default: as_f64(multiband_spec::SOLO_BAND_DEFAULT),
            doc: "独奏监听频段（0=全部 1=低频 2=中频 3=高频）",
        },
        EffectParam {
            name: "mb_sc_low_only",
            aliases: &["mb_sidechain_low_only"],
            unit: "",
            min: as_f64(multiband_spec::SC_LOW_ONLY.0),
            max: as_f64(multiband_spec::SC_LOW_ONLY.1),
            default: as_f64(multiband_spec::SC_LOW_ONLY_DEFAULT),
            doc: "外部侧链仅触发低频段（1=仅低频段闪避，适合底鼓→贝斯；0=三段全由外部侧链触发）",
        },
        EffectParam {
            name: "mb_sc_band_mask",
            aliases: &["mb_sc_bands"],
            unit: "",
            min: as_f64(multiband_spec::SC_BAND_MASK.0),
            max: as_f64(multiband_spec::SC_BAND_MASK.1),
            default: as_f64(multiband_spec::SC_BAND_MASK_DEFAULT),
            doc: "外部侧链分频段位掩码（0=跟随 mb_sc_low_only；1=仅低频，2=仅中频如 800–3000 Hz 人声闪避，4=仅高频，7=全三段）",
        },
        EffectParam {
            name: "mb_sc_band_lo_hz",
            aliases: &["mb_sc_lo_hz"],
            unit: "Hz",
            min: as_f64(multiband_spec::SC_BAND_LO_HZ.0),
            max: as_f64(multiband_spec::SC_BAND_LO_HZ.1),
            default: as_f64(multiband_spec::SC_BAND_LO_HZ_DEFAULT),
            doc: "外部侧链带通下限频率（Hz，取下界 20 = 不高通；仅检测该频段内能量触发压缩）",
        },
        EffectParam {
            name: "mb_sc_band_hi_hz",
            aliases: &["mb_sc_hi_hz"],
            unit: "Hz",
            min: as_f64(multiband_spec::SC_BAND_HI_HZ.0),
            max: as_f64(multiband_spec::SC_BAND_HI_HZ.1),
            default: as_f64(multiband_spec::SC_BAND_HI_HZ_DEFAULT),
            doc: "外部侧链带通上限频率（Hz，取上界 20000 = 不低通；与 mb_sc_band_lo_hz 组成侧链带通检测）",
        },
        EffectParam {
            name: "mb_sc_duck_db",
            aliases: &["mb_sc_depth_db"],
            unit: "dB",
            min: as_f64(multiband_spec::SC_DUCK_DB.0),
            max: as_f64(multiband_spec::SC_DUCK_DB.1),
            default: as_f64(multiband_spec::SC_DUCK_DB_DEFAULT),
            doc: "外部侧链固定最大闪避深度（dB，0 = 传统阈值压缩，>0 = 上限封顶的目标闪避深度）",
        },
    ],
};

/// 专属人声齿音消除器（Split-Band / Wideband + 高频侧链监听）。
///
/// 数值（`min`/`max`/`default`）一律取自 `yeban_dsp::deesser::spec`
/// 的唯一事实源（经 `yeban_model::effect_defaults` 转发，T-FIX-2019995）；
/// 缺省 `deesser_range_db = 0` 旁通，一键插入另按 `INSERT_SEED` 播可听种子。
const DEESSER: EffectGroup = EffectGroup {
    id: "deesser",
    title: "人声齿音消除器",
    summary: "高频侧链精准检测与分频/宽带切换的专属 De-Esser，保留人声主体与空气感的同时收紧刺耳齿音",
    params: &[
        EffectParam {
            name: "deesser_freq_hz",
            aliases: &["deesser_freq"],
            unit: "Hz",
            min: as_f64(deesser_spec::FREQ_HZ.0),
            max: as_f64(deesser_spec::FREQ_HZ.1),
            default: as_f64(deesser_spec::FREQ_HZ_DEFAULT),
            doc: "齿音检测中心频点（Hz）",
        },
        EffectParam {
            name: "deesser_q",
            aliases: &[],
            unit: "",
            min: as_f64(deesser_spec::Q.0),
            max: as_f64(deesser_spec::Q.1),
            default: as_f64(deesser_spec::Q_DEFAULT),
            doc: "侧链带通滤波器 Q 值",
        },
        EffectParam {
            name: "deesser_threshold_db",
            aliases: &["deesser_thresh_db"],
            unit: "dB",
            min: as_f64(deesser_spec::THRESHOLD_DB.0),
            max: as_f64(deesser_spec::THRESHOLD_DB.1),
            default: as_f64(deesser_spec::THRESHOLD_DB_DEFAULT),
            doc: "齿音触发阈值（dB）",
        },
        EffectParam {
            name: "deesser_range_db",
            aliases: &["deesser_depth_db"],
            unit: "dB",
            min: as_f64(deesser_spec::RANGE_DB.0),
            max: as_f64(deesser_spec::RANGE_DB.1),
            default: as_f64(deesser_spec::RANGE_DB_DEFAULT),
            doc: "最大齿音衰减深度（dB）",
        },
        EffectParam {
            name: "deesser_ratio",
            aliases: &[],
            unit: ":1",
            min: as_f64(deesser_spec::RATIO.0),
            max: as_f64(deesser_spec::RATIO.1),
            default: as_f64(deesser_spec::RATIO_DEFAULT),
            doc: "齿音压缩比（T-FIX-2019995 补登记：DSP 与 device_param 一直认，契约此前缺字段）",
        },
        EffectParam {
            name: "deesser_split_band",
            aliases: &["deesser_split"],
            unit: "",
            min: as_f64(deesser_spec::SPLIT_BAND.0),
            max: as_f64(deesser_spec::SPLIT_BAND.1),
            default: as_f64(deesser_spec::SPLIT_BAND_DEFAULT),
            doc: "工作模式（1=Split-Band 分频仅压齿音频带，0=Wideband 全频衰减）",
        },
        EffectParam {
            name: "deesser_listen",
            aliases: &[],
            unit: "",
            min: as_f64(deesser_spec::LISTEN.0),
            max: as_f64(deesser_spec::LISTEN.1),
            default: as_f64(deesser_spec::LISTEN_DEFAULT),
            doc: "侧链齿音监听开关（1=仅输出检测频带以便精准找频点）",
        },
        EffectParam {
            name: "deesser_attack_ms",
            aliases: &["deesser_attack"],
            unit: "ms",
            min: as_f64(deesser_spec::ATTACK_MS.0),
            max: as_f64(deesser_spec::ATTACK_MS.1),
            default: as_f64(deesser_spec::ATTACK_MS_DEFAULT),
            doc: "检波起振时间（ms，0.1..=50，缺省 1.5）：控制齿音包络跟上的快慢",
        },
        EffectParam {
            name: "deesser_release_ms",
            aliases: &["deesser_release"],
            unit: "ms",
            min: as_f64(deesser_spec::RELEASE_MS.0),
            max: as_f64(deesser_spec::RELEASE_MS.1),
            default: as_f64(deesser_spec::RELEASE_MS_DEFAULT),
            doc: "检波释放时间（ms，5..=500，缺省 45）：控制齿音处理后增益恢复的快慢",
        },
    ],
};

/// 前瞻式自动人声电平骑乘器（Vocal Rider）。
const VOCAL_RIDER: EffectGroup = EffectGroup {
    id: "vocal_rider",
    title: "自动人声电平骑乘器",
    summary: "前瞻式自动人声推子骑乘：按目标电平平滑提拉低吟/气声、压住副歌嘶喊，带静音呼吸门控避免抬底噪",
    params: &[
        EffectParam {
            name: "vocal_rider_enabled",
            aliases: &["rider_enabled"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "器件总开关（1 = 开启，0 = 零延迟直通旁通；只接受 0/1）",
        },
        EffectParam {
            name: "vocal_rider_target_db",
            aliases: &["rider_target_db"],
            unit: "dBFS",
            min: -36.0,
            max: -6.0,
            default: -18.0,
            doc: "目标人声 RMS 电平（dBFS）",
        },
        EffectParam {
            name: "vocal_rider_max_boost_db",
            aliases: &["rider_max_boost_db"],
            unit: "dB",
            min: 0.0,
            max: 18.0,
            default: 9.0,
            doc: "最大自动提升行程（dB）",
        },
        EffectParam {
            name: "vocal_rider_max_cut_db",
            aliases: &["rider_max_cut_db"],
            unit: "dB",
            min: 0.0,
            max: 18.0,
            default: 9.0,
            doc: "最大自动衰减行程（dB）",
        },
        EffectParam {
            name: "vocal_rider_gate_db",
            aliases: &["rider_gate_db"],
            unit: "dBFS",
            min: -60.0,
            max: -18.0,
            default: -42.0,
            doc: "静音/换气门控阈值（dBFS，低于此值推子平滑回 0 dB）：采用 6 dB 线性软膝（gate_db−3 dB 到 gate_db+3 dB 过渡，非硬开关）；目标稳态是 150 Hz–4.5 kHz 带通侧链 RMS 的近似值，带外窄带信号（如 220 Hz 纯音）稳态可有约 +0.7–1.5 dB 偏差",
        },
        EffectParam {
            name: "vocal_rider_speed_ms",
            aliases: &["rider_speed_ms"],
            unit: "ms",
            min: 15.0,
            max: 400.0,
            default: 80.0,
            doc: "推子骑乘响应速度（ms，越小越跟字，越大越偏乐句级）",
        },
        EffectParam {
            name: "vocal_rider_lookahead_ms",
            aliases: &["rider_lookahead_ms"],
            unit: "ms",
            min: 0.0,
            max: 20.0,
            default: 10.0,
            doc: "前瞻缓冲时间（ms，用于提前接住副歌嘶喊起音）",
        },
        EffectParam {
            name: "vocal_rider_output_db",
            aliases: &["rider_output_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "输出电平微调（dB）",
        },
        EffectParam {
            name: "vocal_rider_mix",
            aliases: &["rider_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿混合比（0=旁通 1=全湿）",
        },
        EffectParam {
            name: "vocal_rider_ceiling_db",
            aliases: &["rider_ceiling_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：推子/输出微调之后按 ±ceiling 限幅，防止高目标电平或 output_db 推爆；mix=0 时保持透明旁通",
        },
    ],
};

/// 实时插入式共振峰移调 / 人声质地塑形器（Little AlterBoy 风格）。
const VOCAL_SHIFTER: EffectGroup = EffectGroup {
    id: "vocal_shifter",
    title: "实时共振峰移调器",
    summary: "支持 ±12 半音实时移调与独立 ±12 半音共振峰塑形（含电子管驱动与干湿混合），可单槽铺底低八度暗嗓或高八度空灵气声。粒度移调引入约 4.7–17 ms 起音延迟（随移调量变化）与短尾拖音，不纳入离线 PDC 回执；输出由 vocal_shifter_ceiling_db 硬封顶（缺省 ±1.0）",
    params: &[
        EffectParam {
            name: "vocal_shifter_pitch_st",
            aliases: &["shifter_pitch_st"],
            unit: "st",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "音高偏移（半音，-12=低八度 +12=高八度）。实时移调带来约 4.7–17 ms 起音延迟（随移调量变化）且当前未作 PDC 补偿；旁通后可能有拖尾",
        },
        EffectParam {
            name: "vocal_shifter_detune_cents",
            aliases: &["shifter_detune_cents"],
            unit: "cents",
            min: -50.0,
            max: 50.0,
            default: 0.0,
            doc: "精细音高微调（音分）",
        },
        EffectParam {
            name: "vocal_shifter_formant_st",
            aliases: &["shifter_formant_st"],
            unit: "st",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "共振峰偏移（半音，负值暗沉厚实，正值明亮空灵）。当前实现按共振峰支路增益旋钮落地，+5/+12 档可能推爆电平；输出由 vocal_shifter_ceiling_db 钳制（缺省 ±1.0）",
        },
        EffectParam {
            name: "vocal_shifter_formant_link",
            aliases: &["shifter_formant_link"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "共振峰联动开关（只接受 0 或 1：0=独立/自动保共振峰，1=随音高联动；中间值会被响亮拒绝，不再静默按 0.5 阈值当布尔）",
        },
        EffectParam {
            name: "vocal_shifter_drive",
            aliases: &["shifter_drive"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "模拟电子管饱和驱动（0..1）。当前实现是电平/增益旋钮而非严格单调的失真曲线，拉高后电平非单调；输出由 vocal_shifter_ceiling_db 钳制（缺省 ±1.0）",
        },
        EffectParam {
            name: "vocal_shifter_output_db",
            aliases: &["shifter_output_db"],
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            doc: "输出电平微调（dB）",
        },
        EffectParam {
            name: "vocal_shifter_mix",
            aliases: &["shifter_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿混合比（0=干声 1=全湿，0.25~0.4 可直接铺底和声层）",
        },
        EffectParam {
            name: "vocal_shifter_ceiling_db",
            aliases: &["shifter_ceiling_db", "vocal_shifter_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：干湿相加后按 ±ceiling 钳制，防止 +12 半音共振峰/驱动/输出推爆削波；mix=0 保持透明旁通",
        },
    ],
};

/// 合唱（Chorus）：较长的基延迟、浅反馈、干湿混合。
const CHORUS: EffectGroup = EffectGroup {
    id: "chorus",
    title: "合唱 (Chorus)",
    summary: "立体声调制延迟合唱：LFO 速率/深度/基延迟/反馈/干湿/右声道相位六参",
    params: &[
        EffectParam {
            name: "chorus_rate_hz",
            aliases: &["chorus_rate"],
            unit: "Hz",
            min: 0.0,
            max: 20.0,
            default: 0.5,
            doc: "LFO 速率（Hz，0..=20）",
        },
        EffectParam {
            name: "chorus_depth_ms",
            aliases: &["chorus_depth", "chorus_cents"],
            unit: "ms",
            min: 0.0,
            max: 10.0,
            default: 8.0,
            doc: "调制深度（ms，0..=10）；别名 depth/cents 是历史陷阱，单位仍是 ms（不是音分）",
        },
        EffectParam {
            name: "chorus_delay_ms",
            aliases: &["chorus_delay"],
            unit: "ms",
            min: 0.0,
            max: 30.0,
            default: 15.0,
            doc: "基延迟（ms，0..=30）",
        },
        EffectParam {
            name: "chorus_feedback",
            aliases: &["chorus_fb"],
            unit: "",
            min: -0.9,
            max: 0.9,
            default: 0.0,
            doc: "反馈量（−0.9..=0.9，负值反相）",
        },
        EffectParam {
            name: "chorus_mix",
            aliases: &["chorus_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.4,
            doc: "干湿混合比（0=干声，1=全湿）",
        },
        EffectParam {
            name: "chorus_stereo_phase",
            aliases: &["chorus_phase", "chorus_width"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.5,
            doc: "右声道 LFO 相对左声道的相位偏移（0..=1 个周期；别名 phase/width 同义，不是立体声宽度）",
        },
        EffectParam {
            name: "chorus_output_db",
            aliases: &["chorus_trim_db", "chorus_wet_gain_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "最终输出增益（−24..=24 dB，缺省 0）：干湿混合后统一微调；反馈回路不经过它",
        },
        EffectParam {
            name: "chorus_ceiling_db",
            aliases: &["chorus_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：防止高 feedback/mix 组合造成输出削波",
        },
    ],
};

/// 镶边（Flanger）：短基延迟、较强反馈。
const FLANGER: EffectGroup = EffectGroup {
    id: "flanger",
    title: "镶边 (Flanger)",
    summary: "短基延迟高反馈的梳状调制效果，与合唱共用六参调制引擎",
    params: &[
        EffectParam {
            name: "flanger_rate_hz",
            aliases: &["flanger_rate"],
            unit: "Hz",
            min: 0.0,
            max: 20.0,
            default: 0.3,
            doc: "LFO 速率（Hz，0..=20）",
        },
        EffectParam {
            name: "flanger_depth_ms",
            aliases: &["flanger_depth", "flanger_cents"],
            unit: "ms",
            min: 0.0,
            max: 10.0,
            default: 4.0,
            doc: "调制深度（ms，0..=10）；别名 depth/cents 是历史陷阱，单位仍是 ms（不是音分）",
        },
        EffectParam {
            name: "flanger_delay_ms",
            aliases: &["flanger_delay"],
            unit: "ms",
            min: 0.0,
            max: 30.0,
            default: 1.0,
            doc: "基延迟（ms，0..=30）",
        },
        EffectParam {
            name: "flanger_feedback",
            aliases: &["flanger_fb"],
            unit: "",
            min: -0.9,
            max: 0.9,
            default: 0.4,
            doc: "反馈量（−0.9..=0.9，负值反相）",
        },
        EffectParam {
            name: "flanger_mix",
            aliases: &["flanger_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.5,
            doc: "干湿混合比（0=干声，1=全湿）",
        },
        EffectParam {
            name: "flanger_stereo_phase",
            aliases: &["flanger_phase", "flanger_width"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "右声道 LFO 相对左声道的相位偏移（0..=1 个周期；别名 phase/width 同义，不是立体声宽度）",
        },
        EffectParam {
            name: "flanger_output_db",
            aliases: &["flanger_trim_db", "flanger_wet_gain_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "最终输出增益（−24..=24 dB，缺省 0）：干湿混合后统一微调；反馈回路不经过它",
        },
        EffectParam {
            name: "flanger_ceiling_db",
            aliases: &["flanger_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：防止高 feedback/mix 组合造成输出削波",
        },
    ],
};

/// 颤音（Vibrato）：全湿、只调频率不混干声。
const VIBRATO: EffectGroup = EffectGroup {
    id: "vibrato",
    title: "颤音 (Vibrato)",
    summary: "全湿调制延迟颤音，与合唱/镶边共用六参调制引擎",
    params: &[
        EffectParam {
            name: "vibrato_rate_hz",
            aliases: &["vibrato_rate"],
            unit: "Hz",
            min: 0.0,
            max: 20.0,
            default: 5.0,
            doc: "LFO 速率（Hz，0..=20）",
        },
        EffectParam {
            name: "vibrato_depth_ms",
            aliases: &["vibrato_depth", "vibrato_cents"],
            unit: "ms",
            min: 0.0,
            max: 10.0,
            default: 0.7,
            doc: "调制深度（ms，0..=10）；别名 depth/cents 是历史陷阱，单位仍是 ms（不是音分）",
        },
        EffectParam {
            name: "vibrato_delay_ms",
            aliases: &["vibrato_delay"],
            unit: "ms",
            min: 0.0,
            max: 30.0,
            default: 3.0,
            doc: "基延迟（ms，0..=30）",
        },
        EffectParam {
            name: "vibrato_feedback",
            aliases: &["vibrato_fb"],
            unit: "",
            min: -0.9,
            max: 0.9,
            default: 0.0,
            doc: "反馈量（−0.9..=0.9，负值反相）",
        },
        EffectParam {
            name: "vibrato_mix",
            aliases: &["vibrato_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "干湿混合比（0=干声，1=全湿；颤音缺省 1.0 = 只输出调制声）",
        },
        EffectParam {
            name: "vibrato_stereo_phase",
            aliases: &["vibrato_phase", "vibrato_width"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "右声道 LFO 相对左声道的相位偏移（0..=1 个周期；别名 phase/width 同义，不是立体声宽度）",
        },
        EffectParam {
            name: "vibrato_output_db",
            aliases: &["vibrato_trim_db", "vibrato_wet_gain_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "最终输出增益（−24..=24 dB，缺省 0）：干湿混合后统一微调；反馈回路不经过它",
        },
        EffectParam {
            name: "vibrato_ceiling_db",
            aliases: &["vibrato_limit_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：防止高 feedback/mix 组合造成输出削波",
        },
    ],
};

/// 人声微移调加厚器（Eventide MicroShift 风格，左右反向 ±音分 + Haas 短延迟）。
const MICRO_PITCH: EffectGroup = EffectGroup {
    id: "microPitch",
    title: "人声微移调加厚器",
    summary: "左/右声道反向恒定微移调加 Haas 短延迟，给人声加宽加厚而不发飘",
    params: &[
        EffectParam {
            name: "micropitch_rate_hz",
            aliases: &["micropitch_rate", "micro_pitch_rate_hz", "micro_pitch_rate"],
            unit: "Hz",
            min: 0.0,
            max: 20.0,
            default: 0.0,
            doc: "调制速率（Hz，0 = 恒定移调）",
        },
        EffectParam {
            name: "micropitch_cents",
            aliases: &[
                "micropitch_depth",
                "micropitch_depth_ms",
                "micro_pitch_cents",
                "micro_pitch_depth",
                "micro_pitch_depth_ms",
            ],
            unit: "cents",
            min: 0.0,
            max: 50.0,
            default: 9.0,
            doc: "左右反向微移调量（音分）",
        },
        EffectParam {
            name: "micropitch_delay_ms",
            aliases: &[
                "micropitch_delay",
                "micro_pitch_delay_ms",
                "micro_pitch_delay",
            ],
            unit: "ms",
            min: 0.0,
            max: 30.0,
            default: 11.0,
            doc: "Haas 基延迟（ms）",
        },
        EffectParam {
            name: "micropitch_feedback",
            aliases: &["micropitch_fb", "micro_pitch_feedback", "micro_pitch_fb"],
            unit: "",
            min: -0.9,
            max: 0.9,
            default: 0.0,
            doc: "反馈量（负值反相）",
        },
        EffectParam {
            name: "micropitch_mix",
            aliases: &["micropitch_wet", "micro_pitch_mix", "micro_pitch_wet"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.35,
            doc: "干湿混合比（0=干声 1=全湿）",
        },
        EffectParam {
            name: "micropitch_width",
            aliases: &[
                "micropitch_phase",
                "micropitch_stereo_phase",
                "micro_pitch_width",
                "micro_pitch_phase",
                "micro_pitch_stereo_phase",
            ],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 1.0,
            doc: "右声道 LFO 相位偏移（0..1 个周期），不是立体声宽度；width=0 时左右仍因反向 ±音分移调保持立体声差异",
        },
        EffectParam {
            name: "micropitch_output_db",
            aliases: &[
                "micropitch_trim_db",
                "micropitch_wet_gain_db",
                "micro_pitch_output_db",
                "micro_pitch_trim_db",
                "micro_pitch_wet_gain_db",
            ],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "最终输出增益（−24..=24 dB，缺省 0）：干湿混合后微调，可补偿 mix=1/高 feedback 带来的响度上升",
        },
        EffectParam {
            name: "micropitch_ceiling_db",
            aliases: &[
                "micropitch_limit_db",
                "micro_pitch_ceiling_db",
                "micro_pitch_limit_db",
            ],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：防止高 mix/feedback 输出削波",
        },
    ],
};

/// 所有内置效果器参数组列表（MCP Schema 与拼写提示的唯一来源）。
/// 独立带通谐波激励器（Exciter）：带通激励 + 偶/奇次谐波 + 过采样 + 输出滤波 + Haas 微延迟。
const EXCITER: EffectGroup = EffectGroup {
    id: "exciter",
    title: "谐波激励器 (Exciter)",
    summary: "独立带通谐波激励器：先带通提取目标频段，再进行可控偶次偏置与 1x/2x/4x 过采样饱和，最后输出滤波与 Haas 微延迟混合",
    params: &[
        EffectParam {
            name: "exc_lo_hz",
            aliases: &["exciter_lo_hz"],
            unit: "Hz",
            min: 20.0,
            max: 16_000.0,
            default: 1_500.0,
            doc: "激励前输入高通截止频率（Hz）",
        },
        EffectParam {
            name: "exc_hi_hz",
            aliases: &["exciter_hi_hz"],
            unit: "Hz",
            min: 200.0,
            max: 20_000.0,
            default: 10_000.0,
            doc: "激励前输入低通截止频率（Hz）",
        },
        EffectParam {
            name: "exc_drive_db",
            aliases: &["exciter_drive_db"],
            unit: "dB",
            min: 0.0,
            max: 36.0,
            default: 12.0,
            doc: "非线性谐波驱动量（dB，0..=36）",
        },
        EffectParam {
            name: "exc_asym",
            aliases: &["exciter_asym"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.25,
            doc: "偶次谐波不对称偏置（0 = 纯奇次，>0 引入偶次谐波；输出有 DC 阻断，但不对称本身仍会改变低频短窗均值）。偶次分量相对基波可能很弱（低 asym/drive 下可达 −35 dB 以下），需要明显暖色请同时提高 asym 与 drive",
        },
        EffectParam {
            name: "exc_oversample",
            aliases: &["exciter_oversample"],
            unit: "",
            min: 0.0,
            max: 2.0,
            default: 1.0,
            doc: "过采样档位（0 = 1x，1 = 2x，2 = 4x）。高激励档下 1x 会有高频谐波折叠；过采样会引入额外抽取延迟且当前不进入 PDC",
        },
        EffectParam {
            name: "exc_out_lo_hz",
            aliases: &["exciter_out_lo_hz"],
            unit: "Hz",
            min: 0.0,
            max: 16_000.0,
            default: 0.0,
            doc: "湿声输出高通频率（Hz，0 = 关闭；非零钳到 20..=18000，默认滤波开启时为 1200）",
        },
        EffectParam {
            name: "exc_out_hi_hz",
            aliases: &["exciter_out_hi_hz"],
            unit: "Hz",
            min: 0.0,
            max: 20_000.0,
            default: 0.0,
            doc: "湿声输出低通频率（Hz，0 = 关闭；非零下限为 out_lo×1.1，写 ≤ out_lo 会被钳到 out_lo×1.1）",
        },
        EffectParam {
            name: "exc_mix",
            aliases: &["exciter_mix"],
            unit: "",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            doc: "谐波激励干湿混合比（0 = 旁通，>0 叠入带通谐波湿声）",
        },
        EffectParam {
            name: "exc_trim_db",
            aliases: &["exciter_trim_db"],
            unit: "dB",
            min: -24.0,
            max: 24.0,
            default: 0.0,
            doc: "湿声输出微调增益（dB，−24..=24）",
        },
        EffectParam {
            name: "exc_r_delay_ms",
            aliases: &["exciter_r_delay_ms"],
            unit: "ms",
            min: 0.0,
            max: 30.0,
            default: 0.0,
            doc: "右声道湿声微延迟（ms，Haas 宽度增强，0 = 关闭）",
        },
        EffectParam {
            name: "exc_ceiling_db",
            aliases: &["exciter_ceiling_db"],
            unit: "dBFS",
            min: -24.0,
            max: 0.0,
            default: 0.0,
            doc: "输出硬上限（−24..=0 dBFS，缺省 0）：干湿相加后按 ±ceiling 限幅，防止高 drive/trim 组合 clipping",
        },
    ],
};

/// 全部内置效果参数组（按展示顺序）。
pub const EFFECT_GROUPS: [EffectGroup; 27] = [
    CHANNEL_STRIP,
    EQ,
    FILTER,
    COMB,
    DYNAMICS,
    DYN_EQ,
    REVERB,
    CONVOLUTION,
    TAPE,
    DELAY,
    LIMITER,
    SAMPLE_DELAY,
    CLIPPER,
    TRANSIENT,
    CRUSHER,
    NOISE,
    GATE,
    AMP_CAB,
    MULTIBAND_COMP,
    DEESSER,
    VOCAL_RIDER,
    VOCAL_SHIFTER,
    CHORUS,
    FLANGER,
    VIBRATO,
    MICRO_PITCH,
    EXCITER,
];

/// 按名字（大小写不敏感）查一个参数的归属。
#[must_use]
pub fn recognise(name: &str) -> Option<(&'static EffectGroup, &'static EffectParam)> {
    EFFECT_GROUPS.iter().find_map(|group| {
        group
            .params
            .iter()
            .find(|param| {
                param.name.eq_ignore_ascii_case(name)
                    || param
                        .aliases
                        .iter()
                        .any(|alias| alias.eq_ignore_ascii_case(name))
            })
            .map(|param| (group, param))
    })
}

/// 一台设备已存参数所代表的器件组里**尚未实例化**的全部参数
/// （T-FIX-2020453）：MCP insert 只写子集时事后 `setParam` 按名寻址
/// 找不到未写参数，只能删设备重建。补齐口径与 GUI 一键插入同为整组
/// 参数集，但取值用契约缺省（= 引擎对缺参数的回退值），补写本身不
/// 改变声音；GUI 的插入种子只在整台新装时播种，不在此覆写。
/// `extra_group` 是 `setParam` 点名的一个已知参数所属组：该组即使
/// 设备上尚无同组参数也整组补齐。已存名按规范名去重（别名算已存）。
#[must_use]
pub fn missing_group_params(
    existing_names: &[&str],
    extra_group: Option<&'static EffectGroup>,
) -> Vec<&'static EffectParam> {
    let mut groups: Vec<&'static EffectGroup> = Vec::new();
    let mut present: Vec<&'static str> = Vec::new();
    for name in existing_names {
        if let Some((group, param)) = recognise(name) {
            present.push(param.name);
            if !groups.iter().any(|known| known.id == group.id) {
                groups.push(group);
            }
        }
    }
    if let Some(group) = extra_group
        && !groups.iter().any(|known| known.id == group.id)
    {
        groups.push(group);
    }
    groups
        .into_iter()
        .flat_map(|group| group.params.iter())
        .filter(|param| !present.contains(&param.name))
        .collect()
}

/// 全部被认的拼写（规范名在前、别名紧随），用于公告与判据。
#[must_use]
pub fn recognised_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    for group in &EFFECT_GROUPS {
        for param in group.params {
            names.push(param.name);
            names.extend(param.aliases.iter().copied());
        }
    }
    names
}

/// 拼写"最近邻"的**编辑距离上限**（Levenshtein，⛔ 不是字符重合度）。
pub const TYPO_MAX_DISTANCE: usize = 2;

/// 一个与调用方拼写"够近"的已识别拼写（错字建议）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimilarSpelling {
    /// 引擎认的拼写（可能是别名，例如 `low_gain`）。
    pub spelling: &'static str,
    /// 该拼写所属参数的**规范名**（建议优先写它）。
    pub canonical: &'static str,
    /// 该拼写所属的效果器件分组 id（`eq` / `reverb` / …）。
    pub group: &'static str,
    /// 与调用方拼写的编辑距离（`1..=TYPO_MAX_DISTANCE`）。
    pub distance: usize,
}

impl SimilarSpelling {
    /// 进错误 `data.suggestions[]` 的 JSON 形态（`requested` 是调用方写的那个词）。
    #[must_use]
    pub fn to_value(self, requested: &str) -> Value {
        json!({
            "requested": requested,
            "spelling": self.spelling,
            "canonicalName": self.canonical,
            "effect": self.group,
            "distance": self.distance,
        })
    }
}

/// 与 `name` 的编辑距离 ≤ [`TYPO_MAX_DISTANCE`] 的全部已识别拼写（按距离、再按拼写排序）。
#[must_use]
pub fn similar_spellings(name: &str) -> Vec<SimilarSpelling> {
    if name.len() > 256 {
        return Vec::new();
    }
    let name_chars = name.chars().count();
    let mut found: Vec<SimilarSpelling> = Vec::new();
    for group in &EFFECT_GROUPS {
        for param in group.params {
            for spelling in std::iter::once(param.name).chain(param.aliases.iter().copied()) {
                if name_chars.abs_diff(spelling.chars().count()) > TYPO_MAX_DISTANCE {
                    continue;
                }
                let distance = edit_distance(name, spelling);
                if distance > 0 && distance <= TYPO_MAX_DISTANCE {
                    found.push(SimilarSpelling {
                        spelling,
                        canonical: param.name,
                        group: group.id,
                        distance,
                    });
                }
            }
        }
    }
    found.sort_unstable_by(|left, right| {
        left.distance
            .cmp(&right.distance)
            .then_with(|| left.spelling.cmp(right.spelling))
    });
    if found.is_empty() {
        // Fallback: match shared prefix/tokens (e.g. `reverb_mix` -> `reverb_wet`,
        // `compressor_ratio` -> `comp_ratio`) so parse-time rejections give useful hints.
        let lower = name.to_ascii_lowercase();
        let req_tokens: Vec<&str> = lower.split('_').filter(|t| t.len() >= 2).collect();
        if !req_tokens.is_empty() {
            for group in &EFFECT_GROUPS {
                for param in group.params {
                    let p_lower = param.name.to_ascii_lowercase();
                    let p_tokens: Vec<&str> = p_lower.split('_').filter(|t| t.len() >= 2).collect();
                    let shared = req_tokens
                        .iter()
                        .filter(|rt| {
                            p_tokens.iter().any(|pt| {
                                pt == *rt
                                    || (rt.len() >= 4 && pt.len() >= 3 && rt.starts_with(pt))
                                    || (pt.len() >= 4 && rt.len() >= 3 && pt.starts_with(*rt))
                            })
                        })
                        .count();
                    if shared > 0 {
                        found.push(SimilarSpelling {
                            spelling: param.name,
                            canonical: param.name,
                            group: group.id,
                            distance: edit_distance(name, param.name),
                        });
                    }
                }
            }
            found.sort_unstable_by(|left, right| {
                left.distance
                    .cmp(&right.distance)
                    .then_with(|| left.spelling.cmp(right.spelling))
            });
            found.truncate(5);
        }
    }
    found
}

/// 两个拼写的 **Levenshtein 编辑距离**（插入 / 删除 / 替换各记 1，⛔ 不算相邻换位）。
#[must_use]
pub fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().map(|c| c.to_ascii_lowercase()).collect();
    let right: Vec<char> = right.chars().map(|c| c.to_ascii_lowercase()).collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current: Vec<usize> = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            current[column + 1] = (previous[column + 1] + 1)
                .min(current[column] + 1)
                .min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// 一个参数在 `device.params.items` 里的 JSON Schema 分支。
fn param_schema(group: &'static EffectGroup, param: &'static EffectParam) -> Value {
    let mut names: Vec<&'static str> = vec![param.name];
    names.extend(param.aliases.iter().copied());
    let unit = if param.unit.is_empty() {
        "无量纲 / 开关".to_owned()
    } else {
        param.unit.to_owned()
    };
    json!({
        "type": "object",
        "title": format!("{} · {}", group.title, param.name),
        "description": format!(
            "{}（{}）。值域 {}..={} {}（MCP 写入越界会以 deviceParamOutOfRange 响亮拒绝；引擎内部数值另钳到端点）；缺省 {}。",
            param.doc, group.title, param.min, param.max, unit, param.default,
        ),
        "required": ["name", "value"],
        "properties": {
            "name": {
                "enum": names,
                "description": format!(
                    "引擎认的拼写（大小写不敏感）；规范名 `{}`{}",
                    param.name,
                    if param.aliases.is_empty() {
                        String::new()
                    } else {
                        format!("，别名 {}", param.aliases.join(" / "))
                    },
                ),
            },
            "value": {
                "type": "number",
                "minimum": param.min,
                "maximum": param.max,
                "default": param.default,
                "description": format!("{}；单位 {}", param.doc, unit),
            },
            "unit": {
                "type": ["string", "null"],
                "description": format!("可选；注记单位 \"{}\"（引擎不读）", param.unit),
            },
        },
        "additionalProperties": false,
    })
}

/// `device.params.items` 的 Schema：每个已识别参数一个分支。
#[must_use]
pub fn param_schema_branches() -> Value {
    Value::Array(
        EFFECT_GROUPS
            .iter()
            .flat_map(|group| {
                group
                    .params
                    .iter()
                    .map(move |param| param_schema(group, param))
            })
            .collect(),
    )
}

#[cfg(test)]
mod gate_group_tests {
    use super::*;

    fn gate_param(name: &str) -> &'static EffectParam {
        EFFECT_GROUPS
            .iter()
            .find(|group| group.id == "gate")
            .and_then(|group| group.params.iter().find(|param| param.name == name))
            .unwrap_or_else(|| panic!("gate group must expose {name}"))
    }

    /// 裁决 3608 F-02/O-01：侧链滤波、迟滞与 ratio 100 上限都要在 MCP GATE 组里。
    #[test]
    fn gate_group_exposes_sidechain_filters_and_full_ratio_range() {
        assert_eq!(gate_param("gate_hpf_hz").max, 2000.0);
        assert_eq!(gate_param("gate_lpf_hz").max, 20000.0);
        assert_eq!(gate_param("gate_hysteresis_db").default, 2.0);
        assert_eq!(gate_param("gate_ratio").max, 100.0);
        for (snake, dot) in [
            ("gate_hpf_hz", "gate.hpf_hz"),
            ("gate_lpf_hz", "gate.lpf_hz"),
            ("gate_hysteresis_db", "gate.hysteresis_db"),
        ] {
            assert!(gate_param(snake).aliases.contains(&dot));
        }
    }

    /// 裁决 4450 / 审计 359（T-FIX-2017160）：契约的 `min`/`max`/`default` 必须逐条等于
    /// DSP 的**唯一**事实源（`yeban_dsp::gate::spec`，经 `yeban_model` 转出），
    /// 不许契约与 `NoiseGateParams` 各写一份。
    #[test]
    fn gate_group_numbers_come_from_dsp_spec() {
        use yeban_model::effect_defaults::gate as spec;
        for (name, (min, max), default) in [
            (
                "gate_threshold_db",
                spec::THRESHOLD_DB,
                spec::THRESHOLD_DB_DEFAULT,
            ),
            ("gate_range_db", spec::RANGE_DB, spec::RANGE_DB_DEFAULT),
            ("gate_ratio", spec::RATIO, spec::RATIO_DEFAULT),
            ("gate_attack_s", spec::ATTACK_S, spec::ATTACK_S_DEFAULT),
            ("gate_hold_s", spec::HOLD_S, spec::HOLD_S_DEFAULT),
            ("gate_release_s", spec::RELEASE_S, spec::RELEASE_S_DEFAULT),
            (
                "gate_hysteresis_db",
                spec::HYSTERESIS_DB,
                spec::HYSTERESIS_DB_DEFAULT,
            ),
            ("gate_hpf_hz", spec::HPF_HZ, spec::HPF_HZ_DEFAULT),
            ("gate_lpf_hz", spec::LPF_HZ, spec::LPF_HZ_DEFAULT),
        ] {
            let param = gate_param(name);
            assert_eq!(param.min, f64::from(min), "{name}.min 与 DSP 定义域不一致");
            assert_eq!(param.max, f64::from(max), "{name}.max 与 DSP 定义域不一致");
            assert_eq!(
                param.default,
                f64::from(default),
                "{name}.default 与 DSP 缺省不一致"
            );
        }
    }

    /// T-FIX-2019751：六段 EQ 后两段、六条声场路由、并行压缩与动态 EQ 上行，
    /// 此前 `recognise()` 一律返回 None，MCP 根本写不进去。
    /// T-FIX-2019988：后两段与六条声场路由归 EQ 组（不再分裂在通道条组），
    /// 一键装 EQ 因此含全部 22 条 `eq_*`；并行压缩等仍归通道条组。
    #[test]
    fn eq_six_band_and_routing_names_are_recognised_in_eq_group() {
        for name in [
            "eq_mid3_gain",
            "eq_mid3_freq",
            "eq_mid3_q",
            "eq_mid4_gain",
            "eq_mid4_freq",
            "eq_mid4_q",
            "eq_low_ms",
            "eq_mid_ms",
            "eq_mid2_ms",
            "eq_mid3_ms",
            "eq_mid4_ms",
            "eq_high_ms",
            "comp_mix",
            "sidechain_hpf_hz",
            "deq_upward",
        ] {
            let hit = recognise(name);
            assert!(hit.is_some(), "{name} 必须被 recognise() 认出");
            let (group, param) = hit.expect("刚断言过");
            assert_eq!(param.name, name, "{name} 的规范名必须原样回指");
            let want_group = if name.starts_with("eq_") {
                "eq"
            } else {
                "channelStrip"
            };
            assert_eq!(group.id, want_group, "{name} 应归 {want_group} 组");
        }
        let eq = EFFECT_GROUPS
            .iter()
            .find(|group| group.id == "eq")
            .expect("eq 组必须存在");
        assert_eq!(eq.params.len(), 22, "EQ 组应含六段全部 22 条 eq_*");
        assert!(eq.params.iter().all(|param| param.name.starts_with("eq_")));
        for name in ["eq_mid3_gain", "eq_mid4_freq", "eq_low_ms"] {
            assert!(
                eq.params.iter().any(|param| param.name == name),
                "EQ 组缺 {name}，一键装 EQ 会缺段"
            );
        }
        // 短名别名同样要能写（与同组既有 mid/mid2 风格一致）。
        assert!(recognise("mid3_gain").is_some());
        assert!(recognise("mid4_q").is_some());
        assert!(recognise("compressor_mix").is_some());
        // T-FIX-2019995 F1 反向：运行时认的 comp_sc_hpf_hz 契约也必须认，
        // 且规范名回指 sidechain_hpf_hz。
        let (_, param) = recognise("comp_sc_hpf_hz").expect("comp_sc_hpf_hz 必须被认出");
        assert_eq!(param.name, "sidechain_hpf_hz");
    }

    /// T-FIX-2019995 F3/F4：多段压缩与齿音消除契约的每个参数，
    /// `min`/`max`/`default` 必须逐值等于 DSP `spec` 唯一事实源，
    /// 且齿音组必须含 `deesser_ratio`。任一侧漂移本判据立刻红。
    #[test]
    fn multiband_and_deesser_contract_matches_dsp_spec() {
        use yeban_model::effect_defaults::{deesser as de, multiband as mb};
        let expected: &[(&str, (f32, f32), f32)] = &[
            (
                "mb_low_xover_hz",
                mb::LOW_XOVER_HZ,
                mb::LOW_XOVER_HZ_DEFAULT,
            ),
            (
                "mb_high_xover_hz",
                mb::HIGH_XOVER_HZ,
                mb::HIGH_XOVER_HZ_DEFAULT,
            ),
            (
                "mb_low_thresh_db",
                mb::THRESHOLD_DB,
                mb::THRESHOLD_DB_DEFAULT,
            ),
            ("mb_low_ratio", mb::RATIO, mb::RATIO_DEFAULT),
            ("mb_low_makeup_db", mb::MAKEUP_DB, mb::MAKEUP_DB_DEFAULT),
            (
                "mb_mid_thresh_db",
                mb::THRESHOLD_DB,
                mb::THRESHOLD_DB_DEFAULT,
            ),
            ("mb_mid_ratio", mb::RATIO, mb::RATIO_DEFAULT),
            ("mb_mid_makeup_db", mb::MAKEUP_DB, mb::MAKEUP_DB_DEFAULT),
            (
                "mb_high_thresh_db",
                mb::THRESHOLD_DB,
                mb::THRESHOLD_DB_DEFAULT,
            ),
            ("mb_high_ratio", mb::RATIO, mb::RATIO_DEFAULT),
            ("mb_high_makeup_db", mb::MAKEUP_DB, mb::MAKEUP_DB_DEFAULT),
            ("mb_attack_ms", mb::ATTACK_MS, mb::ATTACK_MS_DEFAULT),
            ("mb_release_ms", mb::RELEASE_MS, mb::RELEASE_MS_DEFAULT),
            ("mb_mix", mb::MIX, mb::MIX_DEFAULT),
            ("mb_solo_band", mb::SOLO_BAND, mb::SOLO_BAND_DEFAULT),
            ("mb_sc_low_only", mb::SC_LOW_ONLY, mb::SC_LOW_ONLY_DEFAULT),
            (
                "mb_sc_band_mask",
                mb::SC_BAND_MASK,
                mb::SC_BAND_MASK_DEFAULT,
            ),
            (
                "mb_sc_band_lo_hz",
                mb::SC_BAND_LO_HZ,
                mb::SC_BAND_LO_HZ_DEFAULT,
            ),
            (
                "mb_sc_band_hi_hz",
                mb::SC_BAND_HI_HZ,
                mb::SC_BAND_HI_HZ_DEFAULT,
            ),
            ("mb_sc_duck_db", mb::SC_DUCK_DB, mb::SC_DUCK_DB_DEFAULT),
            ("deesser_freq_hz", de::FREQ_HZ, de::FREQ_HZ_DEFAULT),
            ("deesser_q", de::Q, de::Q_DEFAULT),
            (
                "deesser_threshold_db",
                de::THRESHOLD_DB,
                de::THRESHOLD_DB_DEFAULT,
            ),
            ("deesser_range_db", de::RANGE_DB, de::RANGE_DB_DEFAULT),
            ("deesser_ratio", de::RATIO, de::RATIO_DEFAULT),
            ("deesser_split_band", de::SPLIT_BAND, de::SPLIT_BAND_DEFAULT),
            ("deesser_listen", de::LISTEN, de::LISTEN_DEFAULT),
        ];
        for (name, (min, max), default) in expected {
            let (_, param) = recognise(name).unwrap_or_else(|| panic!("{name} 必须被认出"));
            assert_eq!(param.name, *name, "{name} 规范名必须原样回指");
            assert_eq!(param.min, f64::from(*min), "{name} min 与 DSP spec 漂移");
            assert_eq!(param.max, f64::from(*max), "{name} max 与 DSP spec 漂移");
            assert_eq!(
                param.default,
                f64::from(*default),
                "{name} default 与 DSP spec 漂移"
            );
        }
        // 两组参数数与期望表逐项对齐：契约增删参数而期望表未同步即红。
        for (id, count) in [("multibandComp", 20), ("deesser", 9)] {
            let group = EFFECT_GROUPS
                .iter()
                .find(|group| group.id == id)
                .unwrap_or_else(|| panic!("{id} 组必须存在"));
            assert_eq!(group.params.len(), count, "{id} 组参数数漂移");
        }
    }

    #[test]
    fn multiband_sidechain_low_only_param_is_recognised() {
        assert!(recognise("mb_sc_low_only").is_some());
        assert!(recognise("mb_sidechain_low_only").is_some());
    }

    // T-FIX-2019969（审计 R1821-1 F3/F4）：REVERB 契约必须补齐引擎九字段，
    // duck/gate_s 缺省 0，size doc 的旧反馈区间 0.72…0.985 必须订正。
    #[test]
    fn reverb_group_exposes_all_nine_engine_fields() {
        let group = EFFECT_GROUPS
            .iter()
            .find(|group| group.id == "reverb")
            .expect("reverb 组必须存在");
        let names: Vec<&str> = group.params.iter().map(|param| param.name).collect();
        assert_eq!(
            names,
            [
                "reverb_size",
                "reverb_kind",
                "reverb_shimmer",
                "reverb_decay_s",
                "reverb_damp",
                "reverb_wet",
                "reverb_predelay",
                "reverb_duck",
                "reverb_gate_s",
            ]
        );
        let duck = group
            .params
            .iter()
            .find(|param| param.name == "reverb_duck")
            .unwrap();
        assert_eq!((duck.min, duck.max, duck.default), (0.0, 1.0, 0.0));
        let gate = group
            .params
            .iter()
            .find(|param| param.name == "reverb_gate_s")
            .unwrap();
        assert_eq!((gate.min, gate.max, gate.default), (0.0, 2.0, 0.0));
        let (hit_group, hit) = recognise("reverb_gate").expect("reverb_gate 别名必须可识别");
        assert_eq!(hit_group.id, "reverb");
        assert_eq!(hit.name, "reverb_gate_s");
        let size = group
            .params
            .iter()
            .find(|param| param.name == "reverb_size")
            .unwrap();
        assert!(
            size.doc.contains("0.70…0.94"),
            "size doc 必须写 0.70…0.94: {}",
            size.doc
        );
        assert!(
            size.doc.contains("T60"),
            "size doc 必须说明 decay_s>0 由 T60 覆盖: {}",
            size.doc
        );
        assert!(
            !size.doc.contains("0.72…0.985"),
            "size doc 仍含过期区间: {}",
            size.doc
        );
    }
    #[test]
    fn modulation_groups_expose_six_engine_params_and_aliases() {
        for (id, prefix, delay_default) in [
            ("chorus", "chorus_", 15.0),
            ("flanger", "flanger_", 1.0),
            ("vibrato", "vibrato_", 3.0),
        ] {
            let group = EFFECT_GROUPS
                .iter()
                .find(|group| group.id == id)
                .unwrap_or_else(|| panic!("{id} 组必须存在"));
            assert_eq!(group.params.len(), 8, "{id} 组参数数漂移");
            let names: Vec<String> = group
                .params
                .iter()
                .map(|param| format!("{}{}", prefix, param.name.strip_prefix(prefix).unwrap()))
                .collect();
            assert_eq!(
                names,
                vec![
                    format!("{prefix}rate_hz"),
                    format!("{prefix}depth_ms"),
                    format!("{prefix}delay_ms"),
                    format!("{prefix}feedback"),
                    format!("{prefix}mix"),
                    format!("{prefix}stereo_phase"),
                    format!("{prefix}output_db"),
                    format!("{prefix}ceiling_db"),
                ]
            );
            let delay = group.params[2];
            assert_eq!(delay.default, delay_default);
            for suffix in ["delay_ms", "phase", "width", "output_db", "ceiling_db"] {
                assert!(
                    recognise(&format!("{prefix}{suffix}")).is_some(),
                    "{prefix}{suffix} 必须可识别"
                );
            }
        }
    }
}
