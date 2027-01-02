//! 零拷贝 SFZ v2 词法 / 结构解析器与 `#include` 沙箱。

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::curve::{Curve, CurvePoint};
use crate::effect::{Effect, EffectBuilder, EffectBus};
use crate::error::SfzError;
use crate::instrument::{
    ConsumedSet, FnvBuildHasher, Instrument, Region, RegionShift, ScopeMask,
    build_inherited_template, build_region, is_fast_patchable_region_opcode,
    patch_region_from_template,
};
use crate::midi::{MidiOpcode, MidiSection};

/// 单行最大字节数 (64 KiB)：一行 16 MiB 无换行是典型 DoS 手法。
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;
/// 单个 `<region>` 段最大数量 (65,536)。
pub const DEFAULT_MAX_REGIONS: usize = 65_536;
/// 单个作用域内的 opcode 上限 (4,096)。
pub const DEFAULT_MAX_OPCODES_PER_HEADER: usize = 4_096;
/// `#define` 变量最大数量 (4,096)。
pub const DEFAULT_MAX_DEFINES: usize = 4_096;
/// 单行宏替换次数上限 (64)：阻止 `#define` 文本炸弹。
pub const DEFAULT_MAX_MACRO_EXPANSIONS_PER_LINE: usize = 64;
/// 单个源文件最大字节数 (16 MiB)。
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
/// `#include` 展开链累计可读字节数 (64 MiB)。
pub const DEFAULT_MAX_INCLUDE_BYTES: usize = 64 * 1024 * 1024;
/// `#include` 最大嵌套深度 (16)。
pub const DEFAULT_MAX_INCLUDE_DEPTH: usize = 16;
/// `#include` 展开后最多几个源文件 (1,024)。
pub const DEFAULT_MAX_INCLUDE_FILES: usize = 1_024;
/// glob 最多匹配几个文件 (4,096)。
pub const DEFAULT_MAX_GLOB_MATCHES: usize = 4_096;
/// glob 目录遍历最大深度 (16)。
pub const DEFAULT_MAX_GLOB_DEPTH: usize = 16;
/// glob 目录遍历最多扫描多少个目录项 (65,536)。
pub const DEFAULT_MAX_GLOB_SCANNED: usize = 65_536;
/// 解析警告最多记录多少条 (256)：超过后静默截断，避免恶意输入撑爆内存。
pub const DEFAULT_MAX_WARNINGS: usize = 256;
/// 最大 `<curve>` 数量 (4096)：每个 `<curve>` 段都是独立作用域，不受
pub const DEFAULT_MAX_CURVES: usize = 4_096;
/// 最大 `<effect>` 数量 (4096)：与 [`DEFAULT_MAX_CURVES`] 同理 —— 每个 `<effect>` 段都是
pub const DEFAULT_MAX_EFFECTS: usize = 4_096;
/// 最大 `<midi>` 数量 (4096)：与 [`DEFAULT_MAX_CURVES`] 同理 —— 每个 `<midi>` 段都是独立
pub const DEFAULT_MAX_MIDI_SECTIONS: usize = 4_096;
/// 全文登记的 `<midi>` opcode **总数**上限 (4096)。
pub const DEFAULT_MAX_MIDI_OPCODES: usize = 4_096;

/// 解析器硬性上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseLimits {
    /// 单行最大字节数，见 [`DEFAULT_MAX_LINE_BYTES`]。
    pub max_line_bytes: usize,
    /// 最大 `<region>` 数量，见 [`DEFAULT_MAX_REGIONS`]。
    pub max_regions: usize,
    /// 最大 `<curve>` 数量，见 [`DEFAULT_MAX_CURVES`]。
    pub max_curves: usize,
    /// 最大 `<effect>` 数量，见 [`DEFAULT_MAX_EFFECTS`]。
    pub max_effects: usize,
    /// 最大 `<midi>` 数量，见 [`DEFAULT_MAX_MIDI_SECTIONS`]。
    pub max_midi_sections: usize,
    /// 全文登记的 `<midi>` opcode 总数，见 [`DEFAULT_MAX_MIDI_OPCODES`]。
    pub max_midi_opcodes: usize,
    /// 单作用域 opcode 上限，见 [`DEFAULT_MAX_OPCODES_PER_HEADER`] 的「两把尺子」表：
    pub max_opcodes_per_header: usize,
    /// 最大 `#define` 变量数，见 [`DEFAULT_MAX_DEFINES`]。
    pub max_defines: usize,
    /// 单行最大宏替换次数，见 [`DEFAULT_MAX_MACRO_EXPANSIONS_PER_LINE`]。
    pub max_macro_expansions_per_line: usize,
    /// 单文件最大字节数，见 [`DEFAULT_MAX_SOURCE_BYTES`]。
    pub max_source_bytes: usize,
    /// `#include` 展开链累计最大字节数，见 [`DEFAULT_MAX_INCLUDE_BYTES`]。
    pub max_include_bytes: usize,
    /// `#include` 最大嵌套深度，见 [`DEFAULT_MAX_INCLUDE_DEPTH`]。
    pub max_include_depth: usize,
    /// `#include` 展开后最大文件数，见 [`DEFAULT_MAX_INCLUDE_FILES`]。
    pub max_include_files: usize,
    /// glob 最大匹配数，见 [`DEFAULT_MAX_GLOB_MATCHES`]。
    pub max_glob_matches: usize,
    /// glob 最大遍历深度，见 [`DEFAULT_MAX_GLOB_DEPTH`]。
    pub max_glob_depth: usize,
    /// glob 最大扫描目录项数，见 [`DEFAULT_MAX_GLOB_SCANNED`]。
    pub max_glob_scanned: usize,
    /// 最大警告条数，见 [`DEFAULT_MAX_WARNINGS`]。
    pub max_warnings: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_regions: DEFAULT_MAX_REGIONS,
            max_curves: DEFAULT_MAX_CURVES,
            max_effects: DEFAULT_MAX_EFFECTS,
            max_midi_sections: DEFAULT_MAX_MIDI_SECTIONS,
            max_midi_opcodes: DEFAULT_MAX_MIDI_OPCODES,
            max_opcodes_per_header: DEFAULT_MAX_OPCODES_PER_HEADER,
            max_defines: DEFAULT_MAX_DEFINES,
            max_macro_expansions_per_line: DEFAULT_MAX_MACRO_EXPANSIONS_PER_LINE,
            max_source_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_include_bytes: DEFAULT_MAX_INCLUDE_BYTES,
            max_include_depth: DEFAULT_MAX_INCLUDE_DEPTH,
            max_include_files: DEFAULT_MAX_INCLUDE_FILES,
            max_glob_matches: DEFAULT_MAX_GLOB_MATCHES,
            max_glob_depth: DEFAULT_MAX_GLOB_DEPTH,
            max_glob_scanned: DEFAULT_MAX_GLOB_SCANNED,
            max_warnings: DEFAULT_MAX_WARNINGS,
        }
    }
}

impl ParseLimits {
    /// 无限制上限，**仅供测试**（故意让某条上限变红时用）。
    #[must_use]
    pub fn unlimited() -> Self {
        Self {
            max_line_bytes: usize::MAX,
            max_regions: usize::MAX,
            max_curves: usize::MAX,
            max_effects: usize::MAX,
            max_midi_sections: usize::MAX,
            max_midi_opcodes: usize::MAX,
            max_opcodes_per_header: usize::MAX,
            max_defines: usize::MAX,
            max_macro_expansions_per_line: usize::MAX,
            max_source_bytes: usize::MAX,
            max_include_bytes: usize::MAX,
            max_include_depth: usize::MAX,
            max_include_files: usize::MAX,
            max_glob_matches: usize::MAX,
            max_glob_depth: usize::MAX,
            max_glob_scanned: usize::MAX,
            max_warnings: usize::MAX,
        }
    }
}

/// 本解析器识别的 SFZ 段头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Header {
    /// `<control>`（SFZ v2）：文件级设置，本实现取 `default_path`、`set_ccN` 家族、
    Control,
    /// `<global>`（SFZ v2）：对所有 region 生效。
    Global,
    /// `<master>`（ARIA）：`global` 与 `group` 之间的中间层。
    Master,
    /// `<group>`（SFZ v1）：对组内 region 生效。
    Group,
    /// `<region>`（SFZ v1）：最基本的可播放单位。
    Region,
    /// `<curve>`（SFZ v2）：定义一条 MIDI CC 调制曲线。
    Curve,
    /// `<effect>`（SFZ v2）：定义一条效果器总线声明。
    Effect,
    /// `<midi>`（ARIA）：MIDI 预处理器声明。
    Midi,
}

impl Header {
    /// 从段头名（不含尖括号）解析；大小写不敏感。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("control") {
            Some(Self::Control)
        } else if name.eq_ignore_ascii_case("global") {
            Some(Self::Global)
        } else if name.eq_ignore_ascii_case("master") {
            Some(Self::Master)
        } else if name.eq_ignore_ascii_case("group") {
            Some(Self::Group)
        } else if name.eq_ignore_ascii_case("region") {
            Some(Self::Region)
        } else if name.eq_ignore_ascii_case("curve") {
            Some(Self::Curve)
        } else if name.eq_ignore_ascii_case("effect") {
            Some(Self::Effect)
        } else if name.eq_ignore_ascii_case("midi") {
            Some(Self::Midi)
        } else {
            None
        }
    }

    /// 段头的规范名（小写）。
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Global => "global",
            Self::Master => "master",
            Self::Group => "group",
            Self::Region => "region",
            Self::Curve => "curve",
            Self::Effect => "effect",
            Self::Midi => "midi",
        }
    }
}

/// 非致命的解析异常。**不**中断解析，只是告诉调用方「这段输入被降级处理了」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// 未知 / 未实现的段头被跳过（`<sample>` …）。
    IgnoredHeader {
        /// 1-based 行号（折算回原文件）。
        line: usize,
        /// 段头名（不含尖括号）。
        name: String,
    },
    /// 未定义的 `$VAR`：原样保留（多数播放器行为），但记录一条告警。
    UndefinedMacro {
        /// 1-based 行号。
        line: usize,
        /// 变量名（不含 `$`）。
        name: String,
    },
    /// `parse_text` 模式遇到 `#include`：纯文本解析器不做 I/O，因此忽略它。
    IncludeIgnored {
        /// 1-based 行号。
        line: usize,
    },
    /// `<region>` 段没有 `sample`（例如纯 keyswitch 映射）：该段被丢弃。
    RegionWithoutSample {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
    },
    /// 无法识别的 `#` 指令。
    UnknownDirective {
        /// 1-based 行号。
        line: usize,
        /// 指令名。
        text: String,
    },
    /// `#define` 语法错误（缺 `$NAME` 或缺取值）。
    MalformedDefine {
        /// 1-based 行号。
        line: usize,
    },
    /// `<control>set_ccN` 的取值无法按数值解读（字母、未展开的宏、空、全角数字），
    MalformedSetCc {
        /// 1-based 行号。
        line: usize,
        /// opcode 名（`set_ccN`）。
        opcode: String,
        /// 原始取值（超长时截断到 96 字节，与其它错误载荷同口径）。
        value: String,
    },
    /// 调制深度（`*_ccN` / `*_onccN` / `*_vel2*` / LFO 的 `*_depthccN` 等
    ClampedModulationDepth {
        /// 1-based 行号（归约该 region 的段头行，与调制量 `Err` 的行号口径一致）。
        line: usize,
        /// opcode 名（原文，如 `pan_oncc10`）。
        opcode: String,
        /// 换算后的原调制量（文本形式）。
        value: String,
        /// 钳位后的调制量（文本形式；即值域的某一端）。
        clamped: String,
    },
    /// 声像族**静态**值（`pan` / `position` / `width` 本体，⛔ 不含任何
    ClampedStaticValue {
        /// 1-based 行号（归约该 region 的段头行，与调制钳位告警同口径）。
        line: usize,
        /// opcode 名（原文：`pan` / `position` / `width` / `amplitude` / 作用域音量）。
        opcode: String,
        /// 原静态值（文本形式）。
        value: String,
        /// 钳位后的静态值（文本形式；即值域的某一端）。
        clamped: String,
    },
    /// ⭐ **发送量指向一条不存在的总线**：region 写了 `effectN`（> 0），
    EffectSendWithoutBus {
        /// 1-based 行号（首次写该发送量的 region 段头行）。
        line: usize,
        /// 总线号（`1..=4`，对应 `effect1..4`）。
        bus: u8,
    },
    /// ⭐ **不认识的 opcode 名**：该名字在作用域里出现，但装载器**没有
    UnknownOpcode {
        /// 1-based 行号（首次扫到该名字的 region 段头行；`<curve>` /
        line: usize,
        /// opcode 名（ASCII 归一化小写）。
        name: String,
    },
    /// ⭐ **拼写已登记、但本仓明确不实现**的 opcode：名字在
    UnsupportedOpcode {
        /// 1-based 行号（与 [`Self::UnknownOpcode`] 同一口径）。
        line: usize,
        /// opcode 名（ASCII 归一化小写）。
        name: String,
        /// 不支持的原因/所属子系统（固定文案，便于 UI 归类）。
        feature: &'static str,
    },
    /// 警告数达到 [`ParseLimits::max_warnings`] 后的**截断标记**。
    Truncated {
        /// 实际保留的**实质**告警条数。
        kept: usize,
        /// 被丢弃的**实质**告警条数（累计）。
        dropped: usize,
    },
    /// ⭐ `<effect>` 段声明了一条效果器，但本仓**没有对应的 DSP**（只登记、不处理）。
    EffectNotProcessed {
        /// 1-based 行号（`<effect>` 段头所在行）。
        line: usize,
        /// `bus` 的规范写法（`main` / `auxN` / `fxN` / `midi`）。
        bus: String,
        /// `type` 的原始取值；未给出为 `None`（规范 Type 栏是 N/A）。
        kind: Option<String>,
    },
    /// ⭐ **成对端点的反向区间**：`lokey > hikey`、`lovel > hivel`，
    EmptyRange {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// 1-based 序号，指向 [`Instrument::regions`]（只数**建成**的 region；
        region: usize,
        /// 空的维度与两个端点，文本形式（如 `key range: lokey=127 > hikey=36`）。
        detail: String,
    },
    /// ⭐ **空 loop 区间**（ISS-MYAOAVQA-92B84B）：`loop_start >= loop_end`
    /// 只让 loop 失效、region 按 one-shot 照常匹配发声，⛔ 不是
    /// [`Self::EmptyRange`] 的「永不匹配」，故单独成变体、单独措辞。
    EmptyLoopRange {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// 1-based 序号，指向 [`Instrument::regions`]。
        region: usize,
        /// 声明的 `loop_start`。
        loop_start: u32,
        /// 声明的 `loop_end`。
        loop_end: u32,
    },
    /// ⭐ **容错展开跳过的 `#include`**（ISS-MYAOAV2S-74832E）：目标缺失 /
    /// glob 无命中时该片段的 region 全部缺席，装载方必须把这条并入
    /// parser warnings 点名文件，⛔ 不得 success + 空 warnings 静默少片段。
    IncludeSkipped {
        /// 指令所在的 1-based 行号（相对包含它的文件）。
        line: usize,
        /// 请求的相对路径（glob 模式为模式本身）。
        path: String,
        /// 跳过原因。
        kind: IncludeIssueKind,
    },
    /// ⭐ **第二级滤波调制没有可作用的滤波器**（T-FIX-2003217）：region 写了
    ModulationWithoutSecondFilter {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// 首个无宿主的调制 opcode 名（原文）。
        opcode: String,
    },
    /// ⭐ **截止频率写成 0**（T-FIX-2020990）：`cutoff=0` / `cutoff2=0` 在
    /// 播放层被当作「无滤波器」整级旁通（`filter_cutoff_hz` 对 `<= 0`
    /// 返回 `None`），region 全频通过。此前装载零警告，作者写了滤波
    /// 意图却得到无滤波结果且无从得知；现逐 region 点名披露，行为不变。
    ZeroCutoffBypassesFilter {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// opcode 名（`cutoff` / `cutoff2`）。
        opcode: String,
    },
    /// ⭐ **滤波增益没有宿主**（ISS-MYC0TQPB-1F1171）：`fil_gain` / `fil2_gain`
    /// 按 SFZ 规范只被 `lsh` / `hsh` / `peq` 消费，且必须有正截止频率；
    /// 其他类型或旁通时非零增益不会影响输出，逐 region 响亮披露而非静默忽略。
    FilterGainIgnored {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// opcode 名（`fil_gain` / `fil2_gain`）。
        opcode: String,
        /// 被忽略的增益值（文本形式）。
        value: String,
        /// 配对类型 opcode（`fil_type` / `fil2_type`）。
        type_opcode: String,
        /// 生效的滤波器类型名（如 `lpf_2p`）。
        filter_type: String,
        /// 配对截止 opcode（`cutoff` / `cutoff2`）。
        cutoff_opcode: String,
        /// 该级滤波是否真的会运行（对应 cutoff 存在且 > 0）。
        active_cutoff: bool,
    },
}

impl core::fmt::Display for Warning {
    /// 逐变体渲染（**无通配符分支**：新增变体会让这里编译失败，充当穷举探针，见 R48）。
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::IgnoredHeader { line, name } => {
                write!(f, "line {line}: unknown header `<{name}>` ignored")
            }
            Self::UndefinedMacro { line, name } => {
                write!(f, "line {line}: undefined macro `${name}` kept verbatim")
            }
            Self::IncludeIgnored { line } => {
                write!(f, "line {line}: `#include` ignored in plain-text mode")
            }
            Self::RegionWithoutSample { line } => {
                write!(f, "line {line}: `<region>` without `sample` dropped")
            }
            Self::UnknownDirective { line, text } => {
                write!(f, "line {line}: unknown directive `#{text}`")
            }
            Self::MalformedDefine { line } => {
                write!(f, "line {line}: malformed `#define`")
            }
            Self::MalformedSetCc {
                line,
                opcode,
                value,
            } => write!(
                f,
                "line {line}: `{opcode}` value `{value}` is not an integer, declaration dropped"
            ),
            Self::ClampedModulationDepth {
                line,
                opcode,
                value,
                clamped,
            } => write!(
                f,
                "line {line}: `{opcode}` modulation depth {value} out of range, clamped to {clamped}"
            ),
            Self::ClampedStaticValue {
                line,
                opcode,
                value,
                clamped,
            } => write!(
                f,
                "line {line}: `{opcode}` value {value} out of range, clamped to {clamped}"
            ),
            Self::UnknownOpcode { line, name } => {
                write!(f, "line {line}: unknown opcode `{name}` ignored")
            }
            Self::UnsupportedOpcode {
                line,
                name,
                feature,
            } => write!(
                f,
                "line {line}: opcode `{name}` is recognized but not implemented ({feature}); ignored"
            ),
            Self::Truncated { kept, dropped } => write!(
                f,
                "warning list capped at {kept}: {dropped} warning(s) dropped"
            ),
            Self::EffectSendWithoutBus { line, bus } => write!(
                f,
                "line {line}: `effect{bus}` send declared but bus `fx{bus}` has no \
                 `<effect>` declaration — the send goes nowhere"
            ),
            Self::EffectNotProcessed { line, bus, kind } => match kind {
                Some(kind) => write!(
                    f,
                    "line {line}: `<effect>` bus `{bus}` type `{kind}` declared but not processed (no DSP in this build)"
                ),
                None => write!(
                    f,
                    "line {line}: `<effect>` bus `{bus}` declared but not processed (no DSP in this build)"
                ),
            },
            Self::EmptyRange {
                line,
                region,
                detail,
            } => write!(
                f,
                "line {line}: region {region} has empty {detail}; the region can never match"
            ),
            Self::EmptyLoopRange {
                line,
                region,
                loop_start,
                loop_end,
            } => write!(
                f,
                "line {line}: region {region} has empty loop range: \
                 loop_start={loop_start} >= loop_end={loop_end}; \
                 the loop is ignored and the region plays one-shot"
            ),
            Self::IncludeSkipped { line, path, kind } => write!(
                f,
                "line {line}: `#include \"{path}\"` {kind} (skipped; \
                 regions from it are missing)"
            ),
            Self::ModulationWithoutSecondFilter { line, opcode } => write!(
                f,
                "line {line}: `{opcode}` has no effect because `cutoff2` is absent — the second filter is bypassed"
            ),
            Self::ZeroCutoffBypassesFilter { line, opcode } => write!(
                f,
                "line {line}: `{opcode}=0` bypasses the filter entirely — the region passes full-range unfiltered; set a positive cutoff in Hz or remove the opcode"
            ),
            Self::FilterGainIgnored {
                line,
                opcode,
                value,
                type_opcode,
                filter_type,
                cutoff_opcode,
                active_cutoff,
            } => {
                if *active_cutoff {
                    write!(
                        f,
                        "line {line}: `{opcode}={value}` has no effect with `{type_opcode}={filter_type}` — filter gain only applies to lsh/hsh/peq"
                    )
                } else {
                    write!(
                        f,
                        "line {line}: `{opcode}={value}` has no effect because `{cutoff_opcode}` is absent or 0 (filter bypassed) — filter gain only applies to lsh/hsh/peq with an active cutoff"
                    )
                }
            }
        }
    }
}

/// 一段已展开的 SFZ 源文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfzSource {
    /// 展示用路径（相对基准目录，`/` 分隔）。
    pub path: String,
    /// 该片段的文本。
    pub text: String,
    /// 该片段第一行在原文件中的 1-based 行号（错误定位用）。
    pub first_line: usize,
}

/// 一条 `#include` 在**容错展开**（[`IncludeResolver::resolve_lossy`]）里被跳过的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncludeIssueKind {
    /// 目标文件不存在（或不可规范化）。
    NotFound,
    /// glob 形式没有匹配到任何文件。
    NoMatch,
}

impl core::fmt::Display for IncludeIssueKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotFound => write!(f, "does not exist"),
            Self::NoMatch => write!(f, "matched no file"),
        }
    }
}

/// 一条**被跳过的** `#include`（容错展开的记录）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeIssue {
    /// 指令所在的 1-based 行号（相对**包含它的那个文件**）。
    pub line: usize,
    /// 请求的相对路径（glob 模式对 [`IncludeIssueKind::NoMatch`]）。
    pub path: String,
    /// 跳过原因。
    pub kind: IncludeIssueKind,
    /// 已尝试过的**全部候选绝对路径**（入口目录、最近的 `Programs/` 目录）。
    pub tried: Vec<String>,
}

impl core::fmt::Display for IncludeIssue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "line {}: `#include \"{}\"` {} (skipped; tried {})",
            self.line,
            self.path,
            self.kind,
            if self.tried.is_empty() {
                "-".to_owned()
            } else {
                self.tried.join(", ")
            }
        )
    }
}

impl IncludeIssue {
    /// 转成 parser [`Warning`]：装载方把容错展开的跳过记录并入 warnings
    /// 的唯一入口（ISS-MYAOAV2S-74832E），保证缺失片段必被点名披露。
    #[must_use]
    pub fn to_warning(&self) -> Warning {
        Warning::IncludeSkipped {
            line: self.line,
            path: self.path.clone(),
            kind: self.kind,
        }
    }
}

/// `#include` 命中所用的基准目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncludeBase {
    /// 入口（顶层主 SFZ）所在目录 —— 规范口径，永远先试。
    EntryDirectory,
    /// 最近的祖先 `Programs/` 目录 —— 只在入口目录没命中时回退。
    ProgramsDirectory,
}

impl core::fmt::Display for IncludeBase {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::EntryDirectory => write!(f, "entry"),
            Self::ProgramsDirectory => write!(f, "Programs"),
        }
    }
}

/// 一条**成功命中**的 `#include`（含实际落盘路径与所用基准）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeHit {
    /// 包含该指令的文件（展示路径，相对入口目录或 `Programs/`）。
    pub from: String,
    /// 指令所在的 1-based 行号。
    pub line: usize,
    /// 请求的相对路径（glob 模式取实际匹配到的相对路径）。
    pub path: String,
    /// 实际命中的规范绝对路径。
    pub resolved: String,
    /// 命中所用的基准目录。
    pub base: IncludeBase,
}

impl core::fmt::Display for IncludeHit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "line {}: `#include \"{}\"` -> {} ({} base)",
            self.line, self.path, self.resolved, self.base
        )
    }
}

/// 一次容错展开的结果：已展开的片段 ＋ 被跳过的 include 记录 ＋ 实际命中记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeResolution {
    /// 按粘贴顺序排列的源片段（交给 [`parse_sources`]）。
    pub sources: Vec<SfzSource>,
    /// 被跳过的 include（空 = 全部目标都读到了）。
    pub issues: Vec<IncludeIssue>,
    /// 成功命中的 include（含实际路径与实际基准）。
    pub hits: Vec<IncludeHit>,
}

/// 一个 `opcode=value` 及其所在行号，提供类型化读取。
#[derive(Debug, Clone, PartialEq)]
pub struct OpcodeValue<'a> {
    /// opcode 名（如 `lokey`）。
    pub opcode: &'a str,
    /// 原始取值（已去引号、去首尾空白；已做宏替换）。
    pub value: Cow<'a, str>,
    /// 1-based 行号（已折算回原文件行号）。
    pub line: usize,
}

impl<'a> OpcodeValue<'a> {
    /// 构造一个类型化读取上下文。
    #[must_use]
    pub fn new(opcode: &'a str, value: Cow<'a, str>, line: usize) -> Self {
        Self {
            opcode,
            value,
            line,
        }
    }

    /// 作为字符串读取。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// 作为整数读取并做闭区间范围检查（范围取规范 `Range` 列）。
    pub fn as_int(&self, min: i64, max: i64) -> Result<i64, SfzError> {
        let parsed = parse_int(self.as_str()).ok_or_else(|| SfzError::InvalidInteger {
            line: self.line,
            opcode: self.opcode.to_string(),
            value: self.value.to_string(),
        })?;
        if parsed < min || parsed > max {
            return Err(SfzError::IntegerOutOfRange {
                line: self.line,
                opcode: self.opcode.to_string(),
                value: parsed,
                min,
                max,
            });
        }
        Ok(parsed)
    }

    /// 作为有限浮点数读取：语法错误 → [`SfzError::InvalidFloat`]，
    pub fn as_f32(&self) -> Result<f32, SfzError> {
        match self.as_str().trim().parse::<f32>() {
            Err(_) => Err(SfzError::InvalidFloat {
                line: self.line,
                opcode: self.opcode.to_string(),
                value: self.value.to_string(),
            }),
            Ok(value) if !value.is_finite() => Err(SfzError::NonFiniteFloat {
                line: self.line,
                opcode: self.opcode.to_string(),
                value: self.value.to_string(),
            }),
            Ok(value) => Ok(value),
        }
    }

    /// 作为音名（`C4` / `c#4` / `Db4`，IPN 记法 `C4 = 60`）或 MIDI 号读取。
    pub fn as_note(&self, min: i32, max: i32) -> Result<i32, SfzError> {
        let parsed = parse_note(self.as_str()).ok_or_else(|| SfzError::InvalidNote {
            line: self.line,
            opcode: self.opcode.to_string(),
            value: self.value.to_string(),
        })?;
        if parsed < min || parsed > max {
            return Err(SfzError::IntegerOutOfRange {
                line: self.line,
                opcode: self.opcode.to_string(),
                value: i64::from(parsed),
                min: i64::from(min),
                max: i64::from(max),
            });
        }
        Ok(parsed)
    }

    /// 作为枚举（字符串白名单）读取；大小写不敏感。
    pub fn as_option<T: Copy>(
        &self,
        options: &[(&str, T)],
        allowed: &'static str,
    ) -> Result<T, SfzError> {
        let needle = self.as_str();
        options
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(needle))
            .map(|(_, value)| *value)
            .ok_or_else(|| SfzError::InvalidOption {
                line: self.line,
                opcode: self.opcode.to_string(),
                value: self.value.to_string(),
                allowed,
            })
    }
}

/// 解析十进制整数（允许前导 `+` / `-`）。溢出返回 `None`，不 panic。
#[must_use]
pub fn parse_int(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<i64>().ok()
}

/// 解析浮点数并拒绝 `NaN` / `±Inf`（它们无法确定性序列化）。
#[must_use]
pub fn parse_f32(raw: &str) -> Option<f32> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    match text.parse::<f32>() {
        Ok(value) if value.is_finite() => Some(value),
        _ => None,
    }
}

/// 解析音名或 MIDI 号。
#[must_use]
pub fn parse_note(raw: &str) -> Option<i32> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with(|c: char| c == '-' || c == '+' || c.is_ascii_digit()) {
        return text.parse::<i32>().ok();
    }

    let bytes = text.as_bytes();
    let base = match bytes[0].to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };

    let mut i = 1usize;
    let mut semitone = base;
    if let Some(&accidental) = bytes.get(i) {
        match accidental.to_ascii_lowercase() {
            b'#' | b's' => {
                semitone += 1;
                i += 1;
            }
            b'b' | b'f' => {
                semitone -= 1;
                i += 1;
            }
            _ => {}
        }
    }

    let octave: i32 = if i >= bytes.len() {
        4
    } else {
        text.get(i..)?.trim().parse::<i32>().ok()?
    };
    Some((octave + 1) * 12 + semitone)
}

/// 去掉整行注释（`//`），但**不**删除双引号内的 `//`（保护 `#include "a//b.sfz"`）。
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    if !bytes.contains(&b'/') {
        return line;
    }
    let mut in_quotes = false;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b'/' if !in_quotes && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

/// 去掉取值两端成对的单层双引号（`sample="x.wav"`）。
fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

/// 判断一行是否 `#` 指令。
fn is_directive(line: &str) -> bool {
    line.starts_with('#')
}

/// 把一个 `#define` / `#include` 行拆成 `(指令名, 参数原文)`。
fn split_directive(line: &str) -> (&str, &str) {
    let body = line.trim_start_matches('#').trim_start();
    match body.find(char::is_whitespace) {
        Some(index) => (&body[..index], body[index..].trim_start()),
        None => (body, ""),
    }
}

/// 找到「下一个 opcode 名」的起点：空白之后紧跟标识符再跟 `=`，
fn opcode_boundary(value: &str) -> usize {
    let bytes = value.as_bytes();
    // 剩余文本不含 `=` 时不可能再出现下一个 `opcode=`（单 opcode 行或行末 opcode 快路径）。
    if !bytes.contains(&b'=') {
        return bytes.len();
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if !b.is_ascii_whitespace() {
            // 先判定当前位置是否紧跟 `ident=`，避免对每个字符前缀调用 `is_complete_scalar` 的整数/浮点解析。
            if i > 0
                && (b.is_ascii_alphabetic() || b == b'_' || b == b'$')
                && value.is_char_boundary(i)
                && ident_equals_at(value, i).is_some()
                && is_complete_scalar(&value[..i])
            {
                return i;
            }
            i += 1;
            continue;
        }
        let mut k = i + 1;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k >= bytes.len() {
            return i;
        }
        if ident_equals_at(value, k).is_some() {
            return i;
        }
        i = k;
    }
    bytes.len()
}

/// `text[at..]` 如果是 `标识符=`，返回标识符结束位置。
fn ident_equals_at(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if at >= bytes.len()
        || !(bytes[at].is_ascii_alphabetic() || bytes[at] == b'_' || bytes[at] == b'$')
    {
        return None;
    }
    let mut k = at;
    while k < bytes.len()
        && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_' || bytes[k] == b'$')
    {
        k += 1;
    }
    if k > at && bytes.get(k) == Some(&b'=') {
        Some(k)
    } else {
        None
    }
}

/// 前缀是否已经是一个**完整的标量**（整数 / 小数 / 音名）。
fn is_complete_scalar(prefix: &str) -> bool {
    let text = prefix.trim_end();
    if text.is_empty() {
        return false;
    }
    if parse_int(text).is_some() || parse_f32(text).is_some() {
        return true;
    }
    let bytes = text.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let mut k = 1;
    while k < bytes.len() && matches!(bytes[k], b'#' | b'b' | b'f' | b's') {
        k += 1;
    }
    let mut digits = 0;
    if k < bytes.len() && bytes[k] == b'-' {
        k += 1;
    }
    while k < bytes.len() && bytes[k].is_ascii_digit() {
        k += 1;
        digits += 1;
    }
    k == bytes.len() && digits > 0 && parse_note(text).is_some_and(|n| (0..=127).contains(&n))
}

/// SFZ opcode 名大小写不敏感；仅含 ASCII 大写时分配小写副本，全小写热路径零分配。
fn normalize_opcode_name<'a>(name: Cow<'a, str>) -> Cow<'a, str> {
    if name.as_bytes().iter().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        name
    }
}

/// 一个 `opcode=value` 迭代器（零分配）。
struct OpcodeIter<'a, 'w> {
    rest: &'a str,
    line_no: usize,
    warnings: &'w mut Vec<Warning>,
}

impl<'a, 'w> Iterator for OpcodeIter<'a, 'w> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let text = self.rest.trim_start();
            if text.is_empty() {
                self.rest = "";
                return None;
            }
            let name_end = text
                .find(|c: char| c == '=' || c.is_whitespace())
                .unwrap_or(text.len());
            if text.as_bytes().get(name_end) != Some(&b'=') {
                // ISS-MYC3LUSD-F9AAA7: warn on bare tokens lacking '=' instead of dropping silently.
                let bare = &text[..name_end];
                if !bare.is_empty() {
                    let preview = if bare.len() > 64 {
                        let mut end = 64;
                        while !bare.is_char_boundary(end) {
                            end -= 1;
                        }
                        &bare[..end]
                    } else {
                        bare
                    };
                    self.warnings.push(Warning::UnknownOpcode {
                        line: self.line_no,
                        name: format!("{preview} (missing '=')"),
                    });
                }
                self.rest = &text[name_end..];
                continue;
            }
            let name = text[..name_end].trim();
            let after_eq = &text[name_end + 1..];
            let end = opcode_boundary(after_eq);
            let value = unquote(&after_eq[..end]);
            self.rest = &after_eq[end..];
            if name.is_empty() {
                continue;
            }
            return Some((name, value));
        }
    }
}

/// 宏表：`$VAR` 名（不含 `$`）到替换文本。
type MacroTable<'a> = BTreeMap<&'a str, Cow<'a, str>>;

/// 单遍、**非递归**的 `$VAR` 文本替换。
fn expand_macros<'a, 'm>(
    line: &'a str,
    line_no: usize,
    limits: ParseLimits,
    mut lookup: impl FnMut(&str) -> Option<&'m str>,
    mut on_undefined: impl FnMut(&'a str),
) -> Result<Cow<'a, str>, SfzError> {
    let bytes = line.as_bytes();
    if !bytes.contains(&b'$') {
        return Ok(Cow::Borrowed(line));
    }
    let mut output: Option<String> = None;
    let mut last = 0usize;
    let mut substitutions = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'$' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        if j == i + 1 {
            i += 1;
            continue;
        }
        let name = &line[i + 1..j];
        match lookup(name) {
            Some(replacement) => {
                substitutions += 1;
                if substitutions > limits.max_macro_expansions_per_line {
                    return Err(SfzError::MacroExpansionExceeded {
                        line: line_no,
                        name: name.to_string(),
                        limit: limits.max_macro_expansions_per_line,
                    });
                }
                let buffer = output.get_or_insert_with(|| String::with_capacity(line.len()));
                buffer.push_str(&line[last..i]);
                buffer.push_str(replacement);
                last = j;
            }
            None => on_undefined(name),
        }
        i = j;
    }

    match output {
        None => Ok(Cow::Borrowed(line)),
        Some(mut buffer) => {
            buffer.push_str(&line[last..]);
            if buffer.len() > limits.max_line_bytes {
                return Err(SfzError::MacroExpansionTooLong {
                    line: line_no,
                    limit: limits.max_line_bytes,
                });
            }
            Ok(Cow::Owned(buffer))
        }
    }
}

const OPCODE_MAP_SMALL_CAP: usize = 64;

enum OpcodeMapRepr<'a> {
    Small(Vec<(Cow<'a, str>, Cow<'a, str>)>),
    Large(BTreeMap<Cow<'a, str>, Cow<'a, str>>),
}

/// 段头作用域内的有序 opcode 表（≤ 64 项时复用已排序 `Vec` 避免每 `<region>` 堆分配，超过自动升格 `BTreeMap`）。
pub(crate) struct OpcodeMap<'a> {
    repr: OpcodeMapRepr<'a>,
}

pub(crate) enum OpcodeMapIter<'m, 'a> {
    Small(std::slice::Iter<'m, (Cow<'a, str>, Cow<'a, str>)>),
    Large(std::collections::btree_map::Iter<'m, Cow<'a, str>, Cow<'a, str>>),
}

impl<'m, 'a> Iterator for OpcodeMapIter<'m, 'a> {
    type Item = (&'m Cow<'a, str>, &'m Cow<'a, str>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(iter) => iter.next().map(|(k, v)| (k, v)),
            Self::Large(iter) => iter.next(),
        }
    }
}

pub(crate) enum OpcodePrefixIter<'m, 'a> {
    Small {
        iter: std::slice::Iter<'m, (Cow<'a, str>, Cow<'a, str>)>,
        prefix: &'m str,
    },
    Large {
        iter: std::collections::btree_map::Range<'m, Cow<'a, str>, Cow<'a, str>>,
        prefix: &'m str,
    },
    Empty,
}

impl<'m, 'a> Iterator for OpcodePrefixIter<'m, 'a> {
    type Item = (&'m Cow<'a, str>, &'m Cow<'a, str>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small { iter, prefix } => {
                let (k, v) = iter.next()?;
                if k.as_ref().starts_with(*prefix) {
                    Some((k, v))
                } else {
                    *self = Self::Empty;
                    None
                }
            }
            Self::Large { iter, prefix } => {
                let (k, v) = iter.next()?;
                if k.as_ref().starts_with(*prefix) {
                    Some((k, v))
                } else {
                    *self = Self::Empty;
                    None
                }
            }
            Self::Empty => None,
        }
    }
}

impl<'a> OpcodeMap<'a> {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            repr: OpcodeMapRepr::Small(Vec::new()),
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        match &mut self.repr {
            OpcodeMapRepr::Small(vec) => vec.clear(),
            OpcodeMapRepr::Large(map) => map.clear(),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        match &self.repr {
            OpcodeMapRepr::Small(vec) => vec.is_empty(),
            OpcodeMapRepr::Large(map) => map.is_empty(),
        }
    }

    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<&Cow<'a, str>> {
        match &self.repr {
            OpcodeMapRepr::Small(vec) => vec
                .binary_search_by(|(k, _)| k.as_ref().cmp(key))
                .ok()
                .map(|idx| &vec[idx].1),
            OpcodeMapRepr::Large(map) => map.get(key),
        }
    }

    #[inline]
    pub(crate) fn insert_with_limit(
        &mut self,
        key: Cow<'a, str>,
        value: Cow<'a, str>,
        limit: usize,
    ) -> Result<(), ()> {
        match &mut self.repr {
            OpcodeMapRepr::Small(vec) => {
                match vec.binary_search_by(|(k, _)| k.as_ref().cmp(key.as_ref())) {
                    Ok(idx) => {
                        vec[idx].1 = value;
                        Ok(())
                    }
                    Err(idx) => {
                        if vec.len() >= limit {
                            return Err(());
                        }
                        if vec.len() < OPCODE_MAP_SMALL_CAP {
                            vec.insert(idx, (key, value));
                            Ok(())
                        } else {
                            let mut map: BTreeMap<Cow<'a, str>, Cow<'a, str>> =
                                vec.drain(..).collect();
                            map.insert(key, value);
                            self.repr = OpcodeMapRepr::Large(map);
                            Ok(())
                        }
                    }
                }
            }
            OpcodeMapRepr::Large(map) => {
                if !map.contains_key(key.as_ref()) && map.len() >= limit {
                    return Err(());
                }
                map.insert(key, value);
                Ok(())
            }
        }
    }

    #[inline]
    pub(crate) fn iter(&self) -> OpcodeMapIter<'_, 'a> {
        match &self.repr {
            OpcodeMapRepr::Small(vec) => OpcodeMapIter::Small(vec.iter()),
            OpcodeMapRepr::Large(map) => OpcodeMapIter::Large(map.iter()),
        }
    }

    #[inline]
    pub(crate) fn keys(&self) -> impl Iterator<Item = &Cow<'a, str>> {
        self.iter().map(|(k, _)| k)
    }

    #[inline]
    pub(crate) fn has_prefix(&self, prefix: &str) -> bool {
        match &self.repr {
            OpcodeMapRepr::Small(vec) => {
                let start = vec.partition_point(|(k, _)| k.as_ref() < prefix);
                vec.get(start)
                    .is_some_and(|(k, _)| k.as_ref().starts_with(prefix))
            }
            OpcodeMapRepr::Large(map) => {
                use std::ops::Bound;
                map.range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
                    .next()
                    .is_some_and(|(k, _)| k.as_ref().starts_with(prefix))
            }
        }
    }

    #[inline]
    pub(crate) fn prefix_range<'m>(&'m self, prefix: &'m str) -> OpcodePrefixIter<'m, 'a> {
        match &self.repr {
            OpcodeMapRepr::Small(vec) => {
                if vec.is_empty() {
                    return OpcodePrefixIter::Empty;
                }
                let start = vec.partition_point(|(k, _)| k.as_ref() < prefix);
                if start >= vec.len() || !vec[start].0.as_ref().starts_with(prefix) {
                    return OpcodePrefixIter::Empty;
                }
                OpcodePrefixIter::Small {
                    iter: vec[start..].iter(),
                    prefix,
                }
            }
            OpcodeMapRepr::Large(map) => {
                if map.is_empty() {
                    return OpcodePrefixIter::Empty;
                }
                use std::ops::Bound;
                OpcodePrefixIter::Large {
                    iter: map.range::<str, _>((Bound::Included(prefix), Bound::Unbounded)),
                    prefix,
                }
            }
        }
    }
}

/// 钳位告警的**去重键**：`(变体判别, opcode, 原值, 钳位值)`。
fn clamp_note_key(warning: &Warning) -> Option<(u8, &str, &str, &str)> {
    match warning {
        Warning::ClampedModulationDepth {
            opcode,
            value,
            clamped,
            ..
        } => Some((0, opcode, value, clamped)),
        Warning::ClampedStaticValue {
            opcode,
            value,
            clamped,
            ..
        } => Some((1, opcode, value, clamped)),
        _ => None,
    }
}

struct Parser<'a> {
    limits: ParseLimits,
    macros: MacroTable<'a>,
    control: OpcodeMap<'a>,
    global: OpcodeMap<'a>,
    master: OpcodeMap<'a>,
    group: OpcodeMap<'a>,
    region: OpcodeMap<'a>,
    /// 当前 opcode 应该写进哪个作用域。
    scope: Scope,
    regions: Vec<Region<'a>>,
    /// 已归约的 `<curve>` 段（保持文件出现顺序，确定性）。
    curves: Vec<Curve>,
    /// 当前 `<curve>` 段头所在行（归约时用于错误定位）。
    curve_line: usize,
    /// 当前 `<curve>` 的 `curve_index`（同一段里重复给出时后者胜，与其它 opcode 的
    curve_index: Option<u8>,
    /// 当前 `<curve>` 的点（同一段里重复给出同一个 `vNNN` 时后者胜）。
    curve_points: Vec<CurvePoint>,
    /// 当前 `<curve>` 段里已消费的 opcode 数（DoS 上限，见 [`ParseLimits::max_opcodes_per_header`]）。
    curve_opcodes: usize,
    /// 已归约的 `<effect>` 段（保持文件出现顺序，确定性）。
    effects: Vec<Effect<'a>>,
    /// 当前 `<effect>` 段头所在行（归约时用于错误定位）。
    effect_line: usize,
    /// 当前 `<effect>` 段累积到的规范 opcode。
    effect: EffectBuilder<'a>,
    /// 当前 `<effect>` 段里已消费的 opcode 数（DoS 上限，与 `<curve>` 同口径）。
    effect_opcodes: usize,
    /// 已归约的 `<midi>` 段（保持文件出现顺序，确定性；不去重、空段也登记）。
    midi_sections: Vec<MidiSection<'a>>,
    /// 当前 `<midi>` 段头所在行（归约时用于错误定位）。
    midi_line: usize,
    /// 当前 `<midi>` 段原样登记的 opcode。
    midi_opcodes: Vec<MidiOpcode<'a>>,
    /// 全文已登记的 `<midi>` opcode 总数（含当前段；DoS 上限，见
    midi_opcode_total: usize,
    /// 当前 `<region>` 段头所在行（归约时用于错误定位）。
    region_line: usize,
    /// `<control>` 段声明的 `label_ccN`（乐器级，见 [`Instrument::cc_labels`]）。
    control_cc_labels: BTreeMap<u16, Cow<'a, str>>,
    /// `<control>` 段声明的 `set_ccN` 初值（乐器级，见 [`Instrument::cc_defaults`]）。
    control_cc_defaults: BTreeMap<u16, u8>,
    /// ⭐ `<control>` 段声明的 `set_hdccN` / `set_realccN` 初值（ARIA 浮点 0..=1，
    control_cc_hd_defaults: BTreeMap<u16, u8>,
    /// `<control>` 段声明的 `note_offset`（半音，SFZ v2）。
    control_note_offset: i32,
    /// `<control>` 段声明的 `octave_offset`（八度，SFZ v2）。口径同 `control_note_offset`。
    control_octave_offset: i32,
    /// ⭐ **外部移位**（半音）：解析**入参**（见
    external_shift: i32,
    warnings: Vec<Warning>,
    /// ⭐ 已消费 opcode 名登记（未知 opcode 告警的依据，见
    consumed_opcodes: RefCell<ConsumedSet>,
    /// 已发过 [`Warning::UnknownOpcode`] / [`Warning::UnsupportedOpcode`] 的名字
    noted_unknown_opcodes: HashSet<String, FnvBuildHasher>,
    /// 已发过钳位告警的去重键 `(变体判别, opcode, 原值, 钳位值)`，将 O(W²) 扫描降为 O(1)。
    noted_clamp_warnings: HashSet<(u8, String, String, String), FnvBuildHasher>,
    warnings_truncated: bool,
    group_unknown_dirty: bool,
    master_unknown_dirty: bool,
    global_unknown_dirty: bool,
    global_mask: ScopeMask,
    master_mask: ScopeMask,
    group_mask: ScopeMask,
    region_mask: ScopeMask,
    /// `<group>/<master>/<global>` 预构建模板缓存，供同组多个 `<region>` O(|region|) 增量复用。
    inherited_template: InheritedTemplateState<'a>,
}

enum InheritedTemplateState<'a> {
    Unbuilt,
    Ready(Box<Region<'a>>),
    Bypass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Control,
    Global,
    Master,
    Group,
    Region,
    /// `<curve>`：opcode 进 [`Parser::curve_points`] / `curve_index`，不进继承链。
    Curve,
    /// `<effect>`：opcode 进 [`Parser::effect`]，不进继承链（同为定义段）。
    Effect,
    /// `<midi>`：opcode **原样**进 [`Parser::midi_opcodes`]，不进继承链（同为定义段）。
    Midi,
    /// 空行 / 注释 / 未知段头之后：丢弃 opcode，但 `#define` 仍然生效。
    Ignored,
}

impl<'a> Parser<'a> {
    fn new(limits: ParseLimits) -> Self {
        Self {
            limits,
            macros: MacroTable::new(),
            control: OpcodeMap::new(),
            global: OpcodeMap::new(),
            master: OpcodeMap::new(),
            group: OpcodeMap::new(),
            region: OpcodeMap::new(),
            scope: Scope::Global,
            regions: Vec::new(),
            curves: Vec::new(),
            curve_line: 1,
            curve_index: None,
            curve_points: Vec::new(),
            curve_opcodes: 0,
            effects: Vec::new(),
            effect_line: 1,
            effect: EffectBuilder::new(),
            effect_opcodes: 0,
            midi_sections: Vec::new(),
            midi_line: 1,
            midi_opcodes: Vec::new(),
            midi_opcode_total: 0,
            region_line: 1,
            control_cc_labels: BTreeMap::new(),
            control_cc_defaults: BTreeMap::new(),
            control_cc_hd_defaults: BTreeMap::new(),
            control_note_offset: 0,
            control_octave_offset: 0,
            external_shift: 0,
            warnings: Vec::new(),
            consumed_opcodes: RefCell::new(ConsumedSet::default()),
            noted_unknown_opcodes: HashSet::default(),
            noted_clamp_warnings: HashSet::default(),
            warnings_truncated: false,
            group_unknown_dirty: false,
            master_unknown_dirty: false,
            global_unknown_dirty: false,
            global_mask: ScopeMask::EMPTY,
            master_mask: ScopeMask::EMPTY,
            group_mask: ScopeMask::EMPTY,
            region_mask: ScopeMask::EMPTY,
            inherited_template: InheritedTemplateState::Unbuilt,
        }
    }

    fn warn(&mut self, warning: Warning) {
        if self.warnings.len() < self.limits.max_warnings {
            self.warnings.push(warning);
        } else if self.warnings_truncated {
            if let Some(Warning::Truncated { dropped, .. }) = self.warnings.last_mut() {
                *dropped += 1;
            }
        } else {
            self.warnings_truncated = true;
            let kept = self.warnings.len();
            self.warnings.push(Warning::Truncated { kept, dropped: 1 });
        }
    }

    fn insert_opcode(
        &mut self,
        name: Cow<'a, str>,
        value: Cow<'a, str>,
        line: usize,
    ) -> Result<(), SfzError> {
        let name = normalize_opcode_name(name);
        if self.scope == Scope::Curve {
            return self.insert_curve_opcode(name, value);
        }
        if self.scope == Scope::Effect {
            return self.insert_effect_opcode(name, value);
        }
        if self.scope == Scope::Midi {
            return self.insert_midi_opcode(name, value, line);
        }
        let limit = self.limits.max_opcodes_per_header;
        let scope = self.scope;
        if scope == Scope::Control
            && let Some(index) = crate::label::cc_label_index(name.as_ref(), line)?
        {
            self.note_consumed_opcode(name.as_ref());
            self.control_cc_labels.insert(index, value.clone());
        }
        if scope == Scope::Control {
            match crate::control::set_cc_declaration(name.as_ref(), value.as_ref(), line)? {
                crate::control::SetCcOutcome::Value { cc, initial } => {
                    self.note_consumed_opcode(name.as_ref());
                    self.control_cc_defaults.insert(cc, initial);
                }
                crate::control::SetCcOutcome::UnrepresentableValue => {
                    self.note_consumed_opcode(name.as_ref());
                    self.warn(Warning::MalformedSetCc {
                        line,
                        opcode: name.to_string(),
                        value: truncate_for_error(value.as_ref()),
                    });
                }
                crate::control::SetCcOutcome::NotThisOpcode => {}
            }
            match crate::control::set_hdcc_declaration(name.as_ref(), value.as_ref(), line)? {
                crate::control::SetHdccOutcome::Value { cc, initial } => {
                    self.note_consumed_opcode(name.as_ref());
                    self.control_cc_hd_defaults.insert(cc, initial);
                }
                crate::control::SetHdccOutcome::UnrepresentableValue => {
                    self.note_consumed_opcode(name.as_ref());
                    self.warn(Warning::MalformedSetCc {
                        line,
                        opcode: name.to_string(),
                        value: truncate_for_error(value.as_ref()),
                    });
                }
                crate::control::SetHdccOutcome::NotThisOpcode => {}
            }
            match name.as_ref() {
                "note_offset" => {
                    self.note_consumed_opcode("note_offset");
                    self.control_note_offset = OpcodeValue::new("note_offset", value.clone(), line)
                        .as_int(-127, 127)? as i32;
                    self.inherited_template = InheritedTemplateState::Unbuilt;
                }
                "octave_offset" => {
                    self.note_consumed_opcode("octave_offset");
                    self.control_octave_offset =
                        OpcodeValue::new("octave_offset", value.clone(), line).as_int(-10, 10)?
                            as i32;
                    self.inherited_template = InheritedTemplateState::Unbuilt;
                }
                "default_path" => {
                    self.inherited_template = InheritedTemplateState::Unbuilt;
                }
                _ => {}
            }
        }
        if matches!(scope, Scope::Global | Scope::Master | Scope::Group) {
            self.inherited_template = InheritedTemplateState::Unbuilt;
        }
        let (map, scope_name, mask, dirty_flag) = match scope {
            Scope::Control => (&mut self.control, "control", None, None),
            Scope::Global => (
                &mut self.global,
                "global",
                Some(&mut self.global_mask),
                Some(&mut self.global_unknown_dirty),
            ),
            Scope::Master => (
                &mut self.master,
                "master",
                Some(&mut self.master_mask),
                Some(&mut self.master_unknown_dirty),
            ),
            Scope::Group => (
                &mut self.group,
                "group",
                Some(&mut self.group_mask),
                Some(&mut self.group_unknown_dirty),
            ),
            Scope::Region => (
                &mut self.region,
                "region",
                Some(&mut self.region_mask),
                None,
            ),
            Scope::Curve | Scope::Effect | Scope::Midi | Scope::Ignored => return Ok(()),
        };
        if let Some(m) = mask {
            m.insert(name.as_ref());
        }
        if map.insert_with_limit(name, value, limit).is_err() {
            return Err(SfzError::TooManyOpcodes {
                scope: scope_name,
                limit,
            });
        }
        if let Some(dirty) = dirty_flag {
            *dirty = true;
        }
        Ok(())
    }

    /// 把 `<curve>` 段里的一个 opcode 写进当前曲线。
    fn insert_curve_opcode(
        &mut self,
        name: Cow<'a, str>,
        value: Cow<'a, str>,
    ) -> Result<(), SfzError> {
        let limit = self.limits.max_opcodes_per_header;
        self.curve_opcodes += 1;
        if self.curve_opcodes > limit {
            return Err(SfzError::TooManyOpcodes {
                scope: "curve",
                limit,
            });
        }
        let text: &str = name.as_ref();
        let line = self.curve_line;
        if text == "curve_index" {
            let parsed = OpcodeValue::new("curve_index", value, line)
                .as_int(0, i64::from(crate::curve::MAX_CURVE_INDEX))?;
            let index = parsed as u8;
            if index <= crate::curve::MAX_BUILT_IN_CURVE_INDEX {
                return Err(SfzError::ReservedCurveIndex { line, index });
            }
            self.curve_index = Some(index);
            return Ok(());
        }
        let Some(digits) = text
            .strip_prefix('v')
            .filter(|digits| digits.len() == 3 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        else {
            self.warn_ignored_opcode(line, text);
            return Ok(());
        };
        let at = digits
            .bytes()
            .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'));
        if at > 127 {
            return Err(SfzError::IntegerOutOfRange {
                line,
                opcode: text.to_string(),
                value: i64::from(at),
                min: 0,
                max: 127,
            });
        }
        let at = at as u8;
        let value = OpcodeValue::new(text, value, line).as_f32()?;
        match self.curve_points.iter_mut().find(|point| point.at == at) {
            Some(existing) => existing.value = value,
            None => self.curve_points.push(CurvePoint { at, value }),
        }
        Ok(())
    }

    /// 把 `<effect>` 段里的一个 opcode 写进当前效果器声明。
    fn insert_effect_opcode(
        &mut self,
        name: Cow<'a, str>,
        value: Cow<'a, str>,
    ) -> Result<(), SfzError> {
        let limit = self.limits.max_opcodes_per_header;
        self.effect_opcodes += 1;
        if self.effect_opcodes > limit {
            return Err(SfzError::TooManyOpcodes {
                scope: "effect",
                limit,
            });
        }
        let text: &str = name.as_ref();
        let line = self.effect_line;
        match text {
            "bus" => self.effect.set_bus(value.as_ref()),
            "type" => self.effect.set_type(value),
            "param_offset" => {
                let parsed =
                    OpcodeValue::new("param_offset", value, line).as_int(0, i64::from(u32::MAX))?;
                self.effect.set_param_offset(parsed);
            }
            "dsp_order" => {
                let parsed = OpcodeValue::new("dsp_order", value, line)
                    .as_int(0, i64::from(crate::effect::MAX_DSP_ORDER))?;
                self.effect.set_dsp_order(parsed as u8);
            }
            _ => {
                if let Some(number) = param_number(text) {
                    let parsed = OpcodeValue::new(text, value, line).as_f32()?;
                    self.effect.set_param(number, parsed);
                    return Ok(());
                }
                let Some(index) = send_index(text) else {
                    self.warn_ignored_opcode(line, text);
                    return Ok(());
                };
                let parsed = OpcodeValue::new(text, value, line).as_f32()?;
                self.effect.set_send(index, parsed);
            }
        }
        Ok(())
    }

    /// 结束当前 `<effect>`：归约成 [`Effect`] 并压栈。
    /// 判据 SFX-3 / SFX-11（ADR-0077）：不支持的 `type`（现支持集为
    /// reverb/chorus/delay，SFX-3 原例 chorus 已落地）旁路并响亮告警
    /// `EffectNotProcessed`，⛔ 静默；告警用原始 `bus=` 文本（`bus_raw`），
    /// 不把 `fx5` 之类未认识值静默改写成 `main`。
    fn finalize_effect(&mut self) -> Result<(), SfzError> {
        if self.scope != Scope::Effect {
            return Ok(());
        }
        self.effect_opcodes = 0;
        let builder = core::mem::replace(&mut self.effect, EffectBuilder::new());
        if !builder.has_data() {
            return Ok(());
        }
        if self.effects.len() >= self.limits.max_effects {
            return Err(SfzError::TooManyEffects {
                limit: self.limits.max_effects,
            });
        }
        self.effects.push(builder.build());
        let effect = self.effects.last().expect("刚才 push 过");
        let supported = matches!(effect.bus(), EffectBus::Fx(1..=4))
            && effect.type_name().is_some_and(|name| {
                let lower = name.to_ascii_lowercase();
                lower.contains("reverb") || lower.contains("chorus") || lower.contains("delay")
            });
        if supported {
            return Ok(());
        }
        let bus = effect.bus_raw().map_or_else(
            || match effect.bus() {
                EffectBus::Main => "main".to_string(),
                EffectBus::Aux(number) => format!("aux{number}"),
                EffectBus::Fx(number) => format!("fx{number}"),
                EffectBus::Midi => "midi".to_string(),
            },
            str::to_string,
        );
        let kind = effect.type_name().map(str::to_string);
        self.warn(Warning::EffectNotProcessed {
            line: self.effect_line,
            bus,
            kind,
        });
        Ok(())
    }

    /// 把 `<midi>` 段里的一个 opcode **原样**登记进当前段。
    fn insert_midi_opcode(
        &mut self,
        name: Cow<'a, str>,
        value: Cow<'a, str>,
        line: usize,
    ) -> Result<(), SfzError> {
        let limit = self.limits.max_opcodes_per_header;
        if self.midi_opcodes.len() >= limit {
            return Err(SfzError::TooManyOpcodes {
                scope: "midi",
                limit,
            });
        }
        let total = self.limits.max_midi_opcodes;
        if self.midi_opcode_total >= total {
            return Err(SfzError::TooManyMidiOpcodes { limit: total });
        }
        self.midi_opcode_total += 1;
        self.midi_opcodes.push(MidiOpcode::new(name, value, line));
        Ok(())
    }

    /// 结束当前 `<midi>`：把原样登记的 opcode 冻结成 [`MidiSection`] 并压栈。
    fn finalize_midi(&mut self) -> Result<(), SfzError> {
        if self.scope != Scope::Midi {
            return Ok(());
        }
        let line = self.midi_line;
        let opcodes = core::mem::take(&mut self.midi_opcodes);
        if self.midi_sections.len() >= self.limits.max_midi_sections {
            return Err(SfzError::TooManyMidiSections {
                limit: self.limits.max_midi_sections,
            });
        }
        self.midi_sections.push(MidiSection::new(line, opcodes));
        Ok(())
    }

    /// 结束当前 `<region>`：归约成 [`Region`] 并压栈。
    fn note_consumed_opcode(&self, name: &str) {
        crate::instrument::note_consumed_name(&self.consumed_opcodes, name);
    }

    /// 登记一条“被忽略”的 opcode 告警：已查规范页、明确不实现的拼写走
    fn warn_ignored_opcode(&mut self, line: usize, name: &str) {
        if !self.noted_unknown_opcodes.insert(name.to_string()) {
            return;
        }
        let name = name.to_string();
        let warning = match Self::unsupported_opcode_reason(&name) {
            Some(feature) => Warning::UnsupportedOpcode {
                line,
                name,
                feature,
            },
            None => Warning::UnknownOpcode { line, name },
        };
        self.warn(warning);
    }

    /// 已查规范页、但本仓明确不实现的 ARIA/扩展 opcode 登记表。
    fn unsupported_opcode_reason(name: &str) -> Option<&'static str> {
        if let Some(rest) = name.strip_prefix("var") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 4
                && bytes[0].is_ascii_digit()
                && bytes[1].is_ascii_digit()
                && bytes[2] == b'_'
                && bytes[3..]
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                return Some("ARIA varNN_* target not implemented (only cutoff/pitch/volume)");
            }
        }
        if name == "bend_smooth" {
            return Some("ARIA pitch-bend smoothing");
        }
        if name.contains("_smoothcc") || name.contains("_stepcc") {
            return Some("SFZ v2/ARIA CC smoothing/stepping");
        }
        if let Some(rest) = name.strip_prefix("lfo") {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0
                && rest.as_bytes().get(digits) == Some(&b'_')
                && rest[digits + 1..].starts_with("pan")
            {
                return Some("SFZ v2 generic LFO pan modulation");
            }
        }
        if let Some(rest) = name.strip_prefix("eq")
            && rest.contains("_bw_oncc")
        {
            return Some("SFZ v2 EQ bandwidth CC modulation");
        }
        if name.starts_with("ampeg_") && name.ends_with("_shape") {
            return Some("SFZ v2 ampeg envelope curve shape");
        }
        None
    }

    /// ⭐ 扫作用域表里**没人读过**的 opcode 名，逐名发
    fn scan_unknown_opcodes(&mut self, line: usize, include_control: bool) {
        let scan_group = self.group_unknown_dirty;
        let scan_master = self.master_unknown_dirty;
        let scan_global = self.global_unknown_dirty;
        let unknown: Vec<String> = {
            let consumed = self.consumed_opcodes.borrow();
            let mut found: Vec<String> = Vec::new();
            let maps: [Option<&OpcodeMap<'a>>; 5] = [
                Some(&self.region),
                scan_group.then_some(&self.group),
                scan_master.then_some(&self.master),
                scan_global.then_some(&self.global),
                include_control.then_some(&self.control),
            ];
            for map in maps.into_iter().flatten() {
                for name in map.keys() {
                    let name: &str = name.as_ref();
                    if !consumed.contains(name)
                        && !self.noted_unknown_opcodes.contains(name)
                        && !found.iter().any(|n| n == name)
                    {
                        found.push(name.to_string());
                    }
                }
            }
            found
        };
        self.group_unknown_dirty = false;
        self.master_unknown_dirty = false;
        self.global_unknown_dirty = false;
        for name in unknown {
            self.warn_ignored_opcode(line, &name);
        }
    }

    /// 成对端点反向 ⇒ 空区间告警（ISS-MX3393QV-EAABC0）。
    fn empty_range_warnings(
        region: &Region<'_>,
        line: usize,
        region_number: usize,
    ) -> Vec<Warning> {
        let mut warnings = Vec::new();
        if region.lokey > region.hikey {
            warnings.push(Warning::EmptyRange {
                line,
                region: region_number,
                detail: format!("key range: lokey={} > hikey={}", region.lokey, region.hikey),
            });
        }
        if region.lovel > region.hivel {
            warnings.push(Warning::EmptyRange {
                line,
                region: region_number,
                detail: format!(
                    "velocity range: lovel={} > hivel={}",
                    region.lovel, region.hivel
                ),
            });
        }
        // ISS-MYBYSEZ9-1C5E28: warn on inverted channel or keyswitch ranges.
        if region.lochan > region.hichan {
            warnings.push(Warning::EmptyRange {
                line,
                region: region_number,
                detail: format!(
                    "channel range: lochan={} > hichan={}",
                    region.lochan, region.hichan
                ),
            });
        }
        if region.sw_lokey > region.sw_hikey {
            warnings.push(Warning::EmptyRange {
                line,
                region: region_number,
                detail: format!(
                    "keyswitch range: sw_lokey={} > sw_hikey={}",
                    region.sw_lokey, region.sw_hikey
                ),
            });
        }
        if region.lorand >= region.hirand {
            warnings.push(Warning::EmptyRange {
                line,
                region: region_number,
                detail: format!(
                    "random range: lorand={} >= hirand={}",
                    region.lorand, region.hirand
                ),
            });
        }
        if region.loop_end > 0 && region.loop_start >= region.loop_end {
            warnings.push(Warning::EmptyLoopRange {
                line,
                region: region_number,
                loop_start: region.loop_start,
                loop_end: region.loop_end,
            });
        }
        for gate in &region.cc_gates {
            if gate.lo > gate.hi {
                warnings.push(Warning::EmptyRange {
                    line,
                    region: region_number,
                    detail: format!(
                        "cc{} range: locc{}={} > hicc{}={}",
                        gate.cc, gate.cc, gate.lo, gate.cc, gate.hi
                    ),
                });
            }
        }
        // ISS-MYBYSEZ9-1C5E28: warn on inverted crossfade ranges (which silently evaluate to gain 1.0).
        for xf in &region.crossfades {
            if xf.range.low > xf.range.high {
                warnings.push(Warning::EmptyRange {
                    line,
                    region: region_number,
                    detail: format!(
                        "crossfade range: low={} > high={}",
                        xf.range.low, xf.range.high
                    ),
                });
            }
        }
        warnings
    }

    fn finalize_region(&mut self) -> Result<(), SfzError> {
        if self.scope != Scope::Region {
            return Ok(());
        }
        let line = self.region_line;
        let default_path = self.control.get("default_path").cloned();
        if default_path.is_some() {
            self.note_consumed_opcode("default_path");
        }
        let declared_shift = self.control_note_offset + self.control_octave_offset * 12;
        let shift = RegionShift {
            applied: declared_shift + self.external_shift,
            declared: declared_shift,
        };
        let fast_region = self
            .region
            .keys()
            .all(|k| is_fast_patchable_region_opcode(k.as_ref()));
        let has_non_empty_sample = fast_region
            && [
                (&self.region, self.region_mask),
                (&self.group, self.group_mask),
                (&self.master, self.master_mask),
                (&self.global, self.global_mask),
            ]
            .into_iter()
            .find_map(|(map, mask)| {
                (mask.may_contain_exact("sample") && !map.is_empty())
                    .then(|| map.get("sample"))
                    .flatten()
            })
            .is_some_and(|v| !v.is_empty());

        let mut used_fast_path = false;
        let (built, region_warnings) = if has_non_empty_sample {
            if matches!(self.inherited_template, InheritedTemplateState::Unbuilt) {
                self.inherited_template = match build_inherited_template(
                    &self.group,
                    &self.master,
                    &self.global,
                    self.group_mask,
                    self.master_mask,
                    self.global_mask,
                    &self.consumed_opcodes,
                    default_path.clone(),
                    shift,
                    line,
                ) {
                    Some(template) => InheritedTemplateState::Ready(template),
                    None => InheritedTemplateState::Bypass,
                };
            }
            if let InheritedTemplateState::Ready(ref template) = self.inherited_template {
                match patch_region_from_template(
                    template,
                    &self.region,
                    &self.group,
                    &self.master,
                    &self.global,
                    self.region_mask,
                    self.group_mask,
                    self.master_mask,
                    self.global_mask,
                    &self.consumed_opcodes,
                    shift,
                    line,
                ) {
                    Ok(res) => {
                        used_fast_path = true;
                        res
                    }
                    Err(_) => build_region(
                        &self.region,
                        &self.group,
                        &self.master,
                        &self.global,
                        self.region_mask,
                        self.group_mask,
                        self.master_mask,
                        self.global_mask,
                        &self.consumed_opcodes,
                        default_path,
                        shift,
                        line,
                    )?,
                }
            } else {
                build_region(
                    &self.region,
                    &self.group,
                    &self.master,
                    &self.global,
                    self.region_mask,
                    self.group_mask,
                    self.master_mask,
                    self.global_mask,
                    &self.consumed_opcodes,
                    default_path,
                    shift,
                    line,
                )?
            }
        } else {
            build_region(
                &self.region,
                &self.group,
                &self.master,
                &self.global,
                self.region_mask,
                self.group_mask,
                self.master_mask,
                self.global_mask,
                &self.consumed_opcodes,
                default_path,
                shift,
                line,
            )?
        };
        for warning in region_warnings {
            if let Some((tag, op, val, clamped)) = clamp_note_key(&warning) {
                let key = (tag, op.to_owned(), val.to_owned(), clamped.to_owned());
                if !self.noted_clamp_warnings.insert(key) {
                    continue;
                }
            }
            self.warn(warning);
        }
        let region_number = self.regions.len() + 1;
        let empty_warnings = built
            .as_ref()
            .map(|region| Self::empty_range_warnings(region, line, region_number))
            .unwrap_or_default();
        let built_region = built.is_some();
        match built {
            Some(region) => {
                self.regions.push(region);
                for warning in empty_warnings {
                    self.warn(warning);
                }
            }
            None => self.warn(Warning::RegionWithoutSample { line }),
        }
        if !built_region
            || !used_fast_path
            || self.group_unknown_dirty
            || self.master_unknown_dirty
            || self.global_unknown_dirty
        {
            self.scan_unknown_opcodes(line, false);
        }
        self.region.clear();
        self.region_mask = ScopeMask::EMPTY;
        Ok(())
    }

    /// 结束当前 `<curve>`：归约成 [`Curve`] 并压栈。
    fn finalize_curve(&mut self) -> Result<(), SfzError> {
        if self.scope != Scope::Curve {
            return Ok(());
        }
        let line = self.curve_line;
        let index = self.curve_index.take();
        let mut points = core::mem::take(&mut self.curve_points);
        self.curve_opcodes = 0;
        if index.is_none() && points.is_empty() {
            return Ok(());
        }
        let Some(index) = index else {
            return Err(SfzError::CurveWithoutIndex { line });
        };
        if self.curves.iter().any(|curve| curve.index() == index) {
            return Err(SfzError::DuplicateCurveIndex { line, index });
        }
        if self.curves.len() >= self.limits.max_curves {
            return Err(SfzError::TooManyCurves {
                limit: self.limits.max_curves,
            });
        }
        if !points.iter().any(|point| point.at == 0) {
            points.push(CurvePoint { at: 0, value: 0.0 });
        }
        if !points.iter().any(|point| point.at == 127) {
            points.push(CurvePoint {
                at: 127,
                value: 1.0,
            });
        }
        points.sort_by_key(|point| point.at);
        self.curves.push(Curve::from_points(index, points));
        Ok(())
    }

    fn run(
        &mut self,
        text: &'a str,
        first_line: usize,
        include_is_unresolved: bool,
    ) -> Result<(), SfzError> {
        let limits = self.limits;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
        for (index, raw_line) in text.split_inclusive('\n').enumerate() {
            let line_no = first_line.saturating_add(index);
            if raw_line.len() > limits.max_line_bytes {
                return Err(SfzError::LineTooLong {
                    line: line_no,
                    len: raw_line.len(),
                    limit: limits.max_line_bytes,
                });
            }
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            if is_directive(line) {
                let (directive, argument) = split_directive(line);
                if directive.eq_ignore_ascii_case("define") {
                    self.handle_define(argument, line_no)?;
                } else if directive.eq_ignore_ascii_case("include") {
                    if include_is_unresolved {
                        self.warn(Warning::IncludeIgnored { line: line_no });
                    }
                } else {
                    self.warn(Warning::UnknownDirective {
                        line: line_no,
                        text: directive.to_string(),
                    });
                }
                continue;
            }

            let expanded = if !line.as_bytes().contains(&b'$') {
                Cow::Borrowed(line)
            } else {
                let macros = &self.macros;
                let mut undefined: Vec<&'a str> = Vec::new();
                let result = expand_macros(
                    line,
                    line_no,
                    limits,
                    |name| macros.get(name).map(Cow::as_ref),
                    |name| undefined.push(name),
                );
                for name in undefined {
                    self.warn(Warning::UndefinedMacro {
                        line: line_no,
                        name: name.to_string(),
                    });
                }
                result?
            };

            match expanded {
                Cow::Borrowed(borrowed) => {
                    self.process_line(borrowed, line_no, Cow::Borrowed)?;
                }
                Cow::Owned(owned) => {
                    self.process_line(&owned, line_no, |slice| Cow::Owned(slice.to_string()))?;
                }
            }
        }
        Ok(())
    }

    /// 处理一行（可能以段头开头）：切换作用域并写入所有 `opcode=value`。
    fn process_line<'b>(
        &mut self,
        line: &'b str,
        line_no: usize,
        convert: impl Fn(&'b str) -> Cow<'a, str>,
    ) -> Result<(), SfzError> {
        let mut rest = line.trim_start();
        if let Some(after_bracket) = rest.strip_prefix('<') {
            let Some(close) = after_bracket.find('>') else {
                return Err(SfzError::UnterminatedHeader {
                    line: line_no,
                    text: truncate_for_error(rest),
                });
            };
            let name = after_bracket[..close].trim();
            if name.is_empty() {
                return Err(SfzError::EmptyHeaderName { line: line_no });
            }
            rest = &after_bracket[close + 1..];
            self.switch_scope(name, line_no)?;
        }

        let mut bare_warnings = Vec::new();
        for (name, value) in (OpcodeIter {
            rest,
            line_no,
            warnings: &mut bare_warnings,
        }) {
            self.insert_opcode(convert(name), convert(value), line_no)?;
        }
        for warning in bare_warnings {
            self.warn(warning);
        }
        Ok(())
    }

    /// 处理 `#define $NAME value`（取值在定义时展开一层）。
    fn handle_define(&mut self, argument: &'a str, line_no: usize) -> Result<(), SfzError> {
        let Some(rest) = argument.trim_start().strip_prefix('$') else {
            self.warn(Warning::MalformedDefine { line: line_no });
            return Ok(());
        };
        let name_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        let value_text = rest[name_end..].trim();
        if name.is_empty() || value_text.is_empty() {
            self.warn(Warning::MalformedDefine { line: line_no });
            return Ok(());
        }
        if !self.macros.contains_key(name) && self.macros.len() >= self.limits.max_defines {
            return Err(SfzError::TooManyDefines {
                limit: self.limits.max_defines,
            });
        }
        let limits = self.limits;
        let macros = &self.macros;
        let expanded = expand_macros(
            value_text,
            line_no,
            limits,
            |needle| macros.get(needle).map(Cow::as_ref),
            |_| {},
        )?;
        self.macros.insert(name, expanded);
        Ok(())
    }

    /// 切换当前作用域。`name` 可能来自宏替换后的临时缓冲，因此只读不存。
    fn switch_scope(&mut self, name: &str, line_no: usize) -> Result<(), SfzError> {
        self.finalize_region()?;
        self.finalize_curve()?;
        self.finalize_effect()?;
        self.finalize_midi()?;
        match Header::from_name(name) {
            Some(Header::Control) => {
                self.control.clear();
                self.control_note_offset = 0;
                self.control_octave_offset = 0;
                self.inherited_template = InheritedTemplateState::Unbuilt;
                self.scope = Scope::Control;
            }
            Some(Header::Global) => {
                self.global.clear();
                self.master.clear();
                self.group.clear();
                self.global_mask = ScopeMask::EMPTY;
                self.master_mask = ScopeMask::EMPTY;
                self.group_mask = ScopeMask::EMPTY;
                self.inherited_template = InheritedTemplateState::Unbuilt;
                self.scope = Scope::Global;
            }
            Some(Header::Master) => {
                self.master.clear();
                self.group.clear();
                self.master_mask = ScopeMask::EMPTY;
                self.group_mask = ScopeMask::EMPTY;
                self.inherited_template = InheritedTemplateState::Unbuilt;
                self.scope = Scope::Master;
            }
            Some(Header::Group) => {
                self.group.clear();
                self.group_mask = ScopeMask::EMPTY;
                self.inherited_template = InheritedTemplateState::Unbuilt;
                self.scope = Scope::Group;
            }
            Some(Header::Region) => {
                if self.regions.len() >= self.limits.max_regions {
                    return Err(SfzError::TooManyRegions {
                        limit: self.limits.max_regions,
                    });
                }
                self.region.clear();
                self.region_mask = ScopeMask::EMPTY;
                self.region_line = line_no;
                self.scope = Scope::Region;
            }
            Some(Header::Curve) => {
                self.curve_line = line_no;
                self.curve_index = None;
                self.curve_points.clear();
                self.curve_opcodes = 0;
                self.scope = Scope::Curve;
            }
            Some(Header::Effect) => {
                self.effect_line = line_no;
                self.effect = EffectBuilder::new();
                self.effect_opcodes = 0;
                self.scope = Scope::Effect;
            }
            Some(Header::Midi) => {
                self.midi_line = line_no;
                self.midi_opcodes.clear();
                self.scope = Scope::Midi;
            }
            None => {
                self.warn(Warning::IgnoredHeader {
                    line: line_no,
                    name: name.to_string(),
                });
                self.scope = Scope::Ignored;
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Instrument<'a> {
        let tail_line = self.region_line;
        self.scan_unknown_opcodes(tail_line, true);
        let declared: [bool; 4] = {
            let mut flags = [false; 4];
            for effect in &self.effects {
                let EffectBus::Fx(number) = effect.bus() else {
                    continue;
                };
                let index = usize::from(number).saturating_sub(1);
                if index < flags.len() {
                    flags[index] = true;
                }
            }
            flags
        };
        let mut orphans: Vec<(usize, u8)> = Vec::new();
        {
            let mut reported = [false; 4];
            for region in &self.regions {
                for (index, send) in region.effect_sends.iter().enumerate() {
                    if *send > 0.0 && !declared[index] && !reported[index] {
                        reported[index] = true;
                        orphans.push((region.source_line, index as u8 + 1));
                    }
                }
            }
        }
        // 判据 SFX-12（ADR-0077 D11）：写了发送量但没有那条总线 ⇒
        // 按总线号去重响亮告警，行号取首次引用它的 region。
        for (line, bus) in orphans {
            self.warn(Warning::EffectSendWithoutBus { line, bus });
        }
        // ISS-MYBWMZS3-6596E2: warn on undefined *_curvecc<N> references and out-of-range curve values.
        let mut curve_warnings: Vec<Warning> = Vec::new();
        for curve in &self.curves {
            for point in curve.points() {
                if !point.value.is_finite() || !(-1.0..=1.0).contains(&point.value) {
                    curve_warnings.push(Warning::ClampedStaticValue {
                        line: tail_line.max(1),
                        opcode: format!("curve{}:v{}", curve.index(), point.at),
                        value: format!("{}", point.value),
                        clamped: "[-1.0, 1.0]".to_owned(),
                    });
                }
            }
        }
        for warning in curve_warnings {
            self.warn(warning);
        }
        let mut reported_curves = [false; 256];
        let mut missing_curves: Vec<(usize, u8)> = Vec::new();
        for region in &self.regions {
            for item in region.cc_modulations() {
                let curve_idx = item.curve;
                if crate::curve::Curve::built_in(curve_idx).is_none()
                    && !self.curves.iter().any(|c| c.index() == curve_idx)
                    && !reported_curves[usize::from(curve_idx)]
                {
                    reported_curves[usize::from(curve_idx)] = true;
                    missing_curves.push((region.source_line, curve_idx));
                }
            }
        }
        for (line, curve_idx) in missing_curves {
            self.warn(Warning::UnknownOpcode {
                line,
                name: format!("curve_index={curve_idx} (undefined)"),
            });
        }
        let mut cc_defaults = self.control_cc_defaults;
        for (cc, initial) in self.control_cc_hd_defaults {
            cc_defaults.entry(cc).or_insert(initial);
        }
        Instrument::new(
            self.regions,
            self.curves,
            self.effects,
            self.midi_sections,
            self.control_cc_labels,
            cc_defaults,
            self.warnings,
        )
    }
}

/// 识别 `param1`..=`param4`，返回 1-based 参数编号；其它名字返回 `None`。
fn param_number(name: &str) -> Option<u8> {
    let digits = name.strip_prefix("param")?;
    let [digit] = digits.as_bytes() else {
        return None;
    };
    match *digit {
        b'1'..=b'4' => Some(*digit - b'0'),
        _ => None,
    }
}

/// 识别 `effect1`..=`effect4`，返回 0-based 发送量下标；其它名字返回 `None`。
fn send_index(name: &str) -> Option<usize> {
    let digits = name.strip_prefix("effect")?;
    let [digit] = digits.as_bytes() else {
        return None;
    };
    match *digit {
        b'1'..=b'4' => Some(usize::from(*digit - b'1')),
        _ => None,
    }
}

fn truncate_for_error(text: &str) -> String {
    const MAX: usize = 96;
    if text.len() <= MAX {
        return text.to_string();
    }
    let mut end = MAX;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// 把一段文本解析成 [`Instrument`]（**不**解析 `#include`，遇到时产生
pub fn parse_text<'a>(text: &'a str, limits: &ParseLimits) -> Result<Instrument<'a>, SfzError> {
    parse_text_with_external_shift(text, limits, 0)
}

/// 与 [`parse_text`] 相同，但带一个**外部移位**（半音）入参。
pub fn parse_text_with_external_shift<'a>(
    text: &'a str,
    limits: &ParseLimits,
    external_shift: i32,
) -> Result<Instrument<'a>, SfzError> {
    let mut parser = Parser::new(*limits);
    parser.external_shift = external_shift;
    parser.run(text, 1, true)?;
    parser.finalize_region()?;
    parser.finalize_curve()?;
    parser.finalize_effect()?;
    parser.finalize_midi()?;
    Ok(parser.finish())
}

/// 把 [`IncludeResolver`] 展开好的片段序列解析成 [`Instrument`]。
pub fn parse_sources<'a>(
    sources: &'a [SfzSource],
    limits: &ParseLimits,
) -> Result<Instrument<'a>, SfzError> {
    parse_sources_with_external_shift(sources, limits, 0)
}

/// 与 [`parse_sources`] 相同，但带一个**外部移位**（半音）入参
pub fn parse_sources_with_external_shift<'a>(
    sources: &'a [SfzSource],
    limits: &ParseLimits,
    external_shift: i32,
) -> Result<Instrument<'a>, SfzError> {
    let mut parser = Parser::new(*limits);
    parser.external_shift = external_shift;
    for source in sources {
        parser.run(&source.text, source.first_line, false)?;
    }
    parser.finalize_region()?;
    parser.finalize_curve()?;
    parser.finalize_effect()?;
    parser.finalize_midi()?;
    Ok(parser.finish())
}

/// 从入口目录向上找最近的、目录名恰为 `Programs` 的祖先（大小写不敏感）。
fn nearest_programs_root(base: &Path) -> Option<PathBuf> {
    let mut cursor = Some(base);
    while let Some(dir) = cursor {
        if dir
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("Programs"))
        {
            return Some(dir.to_path_buf());
        }
        cursor = dir.parent();
    }
    None
}

/// 在**基准目录沙箱**内展开 `#include`。
#[derive(Debug, Clone)]
pub struct IncludeResolver {
    /// 入口（顶层主 SFZ）所在目录；第一个候选永远从这里拼。
    base: PathBuf,
    /// 最近的祖先目录名恰为 `Programs`（大小写不敏感）；没有 ⇒ 不回退。
    programs: Option<PathBuf>,
    /// 沙箱根：有 `Programs/` 回退时是它，否则就是 `base`。
    sandbox: PathBuf,
    limits: ParseLimits,
}

impl IncludeResolver {
    /// 以 `base_dir` 为**第一候选**构造解析器。`base_dir` 必须存在且是目录。
    pub fn new(base_dir: impl AsRef<Path>, limits: ParseLimits) -> Result<Self, SfzError> {
        let requested = base_dir.as_ref();
        let base = fs::canonicalize(requested).map_err(|error| SfzError::Io {
            path: requested.display().to_string(),
            detail: error.to_string(),
        })?;
        if !base.is_dir() {
            return Err(SfzError::Io {
                path: base.display().to_string(),
                detail: "include base is not a directory".to_string(),
            });
        }
        let programs = nearest_programs_root(&base).filter(|root| root != &base);
        let sandbox = programs.clone().unwrap_or_else(|| base.clone());
        Ok(Self {
            base,
            programs,
            sandbox,
            limits,
        })
    }

    /// 沙箱基准目录的规范绝对路径。
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base
    }

    /// 实际允许访问的沙箱根：有 `Programs/` 回退时是本乐器库的 `Programs/`，
    #[must_use]
    pub fn sandbox_dir(&self) -> &Path {
        &self.sandbox
    }

    /// 最近的 `Programs/` 回退目录（没有 ⇒ `None`）。
    #[must_use]
    pub fn programs_dir(&self) -> Option<&Path> {
        self.programs.as_deref()
    }

    /// 从 `entry`（相对基准目录）开始，按粘贴顺序展开全部 `#include`。
    pub fn resolve(&self, entry: &str) -> Result<Vec<SfzSource>, SfzError> {
        Ok(self.resolve_inner(entry, None, false)?.sources)
    }

    /// **容错**展开（与 [`Self::resolve`] 同一套沙箱与递归保护）：
    pub fn resolve_lossy(&self, entry: &str) -> Result<IncludeResolution, SfzError> {
        self.resolve_inner(entry, None, true)
    }

    /// 与 [`Self::resolve_lossy`] 相同，但根文件文本由**调用方**提供（已读盘）。
    pub fn resolve_text_lossy(
        &self,
        entry: &str,
        text: &str,
    ) -> Result<IncludeResolution, SfzError> {
        self.resolve_inner(entry, Some(text), true)
    }

    /// [`Self::resolve`] / [`Self::resolve_lossy`] / [`Self::resolve_text_lossy`] 的共同实现。
    fn resolve_inner(
        &self,
        entry: &str,
        provided: Option<&str>,
        lossy: bool,
    ) -> Result<IncludeResolution, SfzError> {
        let mut state = ResolveState {
            sources: Vec::new(),
            macros: BTreeMap::new(),
            stack: Vec::new(),
            files: 0,
            bytes: 0,
            issues: Vec::new(),
            hits: Vec::new(),
            lossy,
        };
        let relative = self.check_relative(entry, 0)?;
        let canonical = self.canonical_entry(&relative, 0)?;
        match provided {
            Some(text) => {
                if text.len() > self.limits.max_source_bytes {
                    return Err(SfzError::SourceTooLarge {
                        path: relative,
                        len: text.len(),
                        limit: self.limits.max_source_bytes,
                    });
                }
                state.files = 1;
                if state.files > self.limits.max_include_files {
                    return Err(SfzError::IncludeCountExceeded {
                        limit: self.limits.max_include_files,
                    });
                }
                if text.len() > self.limits.max_include_bytes {
                    return Err(SfzError::IncludeBytesExceeded {
                        limit: self.limits.max_include_bytes,
                    });
                }
                state.bytes = text.len();
                state.stack.push(canonical);
                let result = self.scan_and_expand(text, &relative, 0, &mut state);
                state.stack.pop();
                result?;
            }
            None => self.expand_file(&canonical, &relative, 0, &mut state)?,
        }
        Ok(IncludeResolution {
            sources: state.sources,
            issues: state.issues,
            hits: state.hits,
        })
    }

    /// 词法检查：拒绝绝对路径、`..`、NUL、非法扩展名。
    fn check_relative(&self, raw: &str, line: usize) -> Result<String, SfzError> {
        if raw.is_empty() {
            return Err(SfzError::IncludeEmptyPath { line });
        }
        if raw.contains('\0') {
            return Err(SfzError::IncludeInvalidPath {
                line,
                path: truncate_for_error(raw),
            });
        }
        let bytes = raw.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return Err(SfzError::IncludeAbsolutePath {
                line,
                path: truncate_for_error(raw),
            });
        }
        let normalized = raw.replace('\\', "/");
        if normalized.starts_with('/') {
            return Err(SfzError::IncludeAbsolutePath {
                line,
                path: truncate_for_error(raw),
            });
        }
        for component in normalized.split('/') {
            if component == ".." {
                return Err(SfzError::IncludeEscape {
                    line,
                    path: truncate_for_error(raw),
                });
            }
        }
        if !has_include_extension(&normalized) {
            return Err(SfzError::IncludeUnsupportedExtension {
                line,
                path: truncate_for_error(raw),
            });
        }
        Ok(normalized)
    }

    /// 入口文件自身：只允许在**入口目录**里找（入口不是被 include 的路径，不回退）。
    fn canonical_entry(&self, relative: &str, line: usize) -> Result<PathBuf, SfzError> {
        self.canonical_at(&self.base, relative, line)
    }

    /// 把某个基准目录下的相对路径规范化，并断言仍在沙箱根内。
    fn canonical_at(&self, root: &Path, relative: &str, line: usize) -> Result<PathBuf, SfzError> {
        let candidate = root.join(relative);
        let canonical = fs::canonicalize(&candidate).map_err(|_| SfzError::IncludeNotFound {
            line,
            path: relative.to_string(),
        })?;
        if !canonical.starts_with(&self.sandbox) {
            return Err(SfzError::IncludeEscape {
                line,
                path: relative.to_string(),
            });
        }
        if !canonical.is_file() {
            return Err(SfzError::IncludeNotAFile {
                line,
                path: relative.to_string(),
            });
        }
        Ok(canonical)
    }

    /// 依次尝试的基准：入口目录 → 最近的 `Programs/` 目录（若不同）。
    fn candidate_roots(&self) -> Vec<(IncludeBase, &Path)> {
        let mut roots = vec![(IncludeBase::EntryDirectory, self.base.as_path())];
        if let Some(programs) = self.programs.as_deref() {
            roots.push((IncludeBase::ProgramsDirectory, programs));
        }
        roots
    }

    /// 两个候选的**绝对路径**（用于 NotFound 的响亮报告）。
    fn candidate_paths(&self, relative: &str) -> Vec<String> {
        self.candidate_roots()
            .into_iter()
            .map(|(_, root)| root.join(relative).display().to_string())
            .collect()
    }

    /// 按“入口目录优先、Programs/ 回退”的顺序解析一条 `#include`。
    fn resolve_include_candidate(
        &self,
        relative: &str,
        line: usize,
    ) -> Result<(PathBuf, IncludeBase), SfzError> {
        for (base, root) in self.candidate_roots() {
            match self.canonical_at(root, relative, line) {
                Ok(canonical) => return Ok((canonical, base)),
                Err(SfzError::IncludeNotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Err(SfzError::IncludeNotFound {
            line,
            path: relative.to_string(),
        })
    }

    /// 命中的展示路径：入口目录命中保持原相对路径；`Programs/` 回退加前缀，
    fn hit_display(&self, base: IncludeBase, relative: &str) -> String {
        match base {
            IncludeBase::EntryDirectory => relative.to_string(),
            IncludeBase::ProgramsDirectory => format!("Programs/{relative}"),
        }
    }

    /// 读取并扫描一个文件；`#include` 在原地递归展开。
    fn expand_file(
        &self,
        canonical: &Path,
        display: &str,
        depth: usize,
        state: &mut ResolveState,
    ) -> Result<(), SfzError> {
        if depth >= self.limits.max_include_depth {
            return Err(SfzError::IncludeDepthExceeded {
                limit: self.limits.max_include_depth,
            });
        }
        if state.stack.iter().any(|item| item == canonical) {
            return Err(SfzError::IncludeCycle {
                path: display.to_string(),
            });
        }
        state.files += 1;
        if state.files > self.limits.max_include_files {
            return Err(SfzError::IncludeCountExceeded {
                limit: self.limits.max_include_files,
            });
        }

        let metadata = fs::metadata(canonical).map_err(|error| SfzError::Io {
            path: display.to_string(),
            detail: error.to_string(),
        })?;
        let file_len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        if file_len > self.limits.max_source_bytes {
            return Err(SfzError::SourceTooLarge {
                path: display.to_string(),
                len: file_len,
                limit: self.limits.max_source_bytes,
            });
        }
        let remaining = self.limits.max_include_bytes.saturating_sub(state.bytes);
        if file_len > remaining {
            return Err(SfzError::IncludeBytesExceeded {
                limit: self.limits.max_include_bytes,
            });
        }
        let read_cap = remaining.min(self.limits.max_source_bytes);
        let take_limit = u64::try_from(read_cap)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut file = fs::File::open(canonical).map_err(|error| SfzError::Io {
            path: display.to_string(),
            detail: error.to_string(),
        })?;
        let mut bytes = Vec::new();
        std::io::Read::take(&mut file, take_limit)
            .read_to_end(&mut bytes)
            .map_err(|error| SfzError::Io {
                path: display.to_string(),
                detail: error.to_string(),
            })?;
        if bytes.len() > self.limits.max_source_bytes {
            return Err(SfzError::SourceTooLarge {
                path: display.to_string(),
                len: bytes.len(),
                limit: self.limits.max_source_bytes,
            });
        }
        if bytes.len() > remaining {
            return Err(SfzError::IncludeBytesExceeded {
                limit: self.limits.max_include_bytes,
            });
        }
        state.bytes = state.bytes.saturating_add(bytes.len());
        let text = String::from_utf8(bytes).map_err(|_| SfzError::NotUtf8 {
            path: display.to_string(),
        })?;

        state.stack.push(canonical.to_path_buf());
        let result = self.scan_and_expand(&text, display, depth, state);
        state.stack.pop();
        result
    }

    /// 扫描一个文件的文本：处理 `#define`，并把**每一个** `#include`（无论独占一行
    fn scan_and_expand(
        &self,
        text: &str,
        display: &str,
        depth: usize,
        state: &mut ResolveState,
    ) -> Result<(), SfzError> {
        let limits = self.limits;
        let mut segment_start = 0usize;
        let mut segment_first_line = 1usize;
        let mut offset = 0usize;

        for (index, raw_line) in text.split_inclusive('\n').enumerate() {
            let line_no = index + 1;
            if raw_line.len() > limits.max_line_bytes {
                return Err(SfzError::LineTooLong {
                    line: line_no,
                    len: raw_line.len(),
                    limit: limits.max_line_bytes,
                });
            }
            let stripped = strip_comment(raw_line);
            let trimmed = stripped.trim();
            if is_directive(trimmed) {
                let (directive, argument) = split_directive(trimmed);
                if directive.eq_ignore_ascii_case("define") {
                    handle_resolver_define(argument, line_no, limits, state)?;
                }
            }

            let mut cursor = 0usize;
            while let Some(token_start) = find_include_directive(stripped, cursor) {
                let argument = &stripped[token_start + INCLUDE_DIRECTIVE.len()..];
                let (raw_path, consumed) = parse_include_target(argument, line_no)?;
                let after = token_start + INCLUDE_DIRECTIVE.len() + consumed;

                let before = offset + token_start;
                if before > segment_start {
                    push_segment(
                        state,
                        display,
                        &text[segment_start..before],
                        segment_first_line,
                    );
                }

                match self.expand_include_path(raw_path, display, line_no, depth, state) {
                    Ok(()) => {}
                    Err(SfzError::IncludeNotFound { line, path }) if state.lossy => {
                        state.issues.push(IncludeIssue {
                            line,
                            tried: self.candidate_paths(&path),
                            path,
                            kind: IncludeIssueKind::NotFound,
                        });
                    }
                    Err(SfzError::IncludeNoMatch { line, pattern }) if state.lossy => {
                        state.issues.push(IncludeIssue {
                            line,
                            tried: self.candidate_paths(&pattern),
                            path: pattern,
                            kind: IncludeIssueKind::NoMatch,
                        });
                    }
                    Err(error) => return Err(error),
                }

                segment_start = offset + after;
                segment_first_line = line_no;
                cursor = after;
            }
            offset += raw_line.len();
        }

        if offset > segment_start {
            push_segment(
                state,
                display,
                &text[segment_start..offset],
                segment_first_line,
            );
        }
        Ok(())
    }

    /// 展开一个**已经解析出路径**的 `#include`：宏展开 → 沙箱 → glob / 单文件递归。
    fn expand_include_path(
        &self,
        raw_path: &str,
        from: &str,
        line: usize,
        depth: usize,
        state: &mut ResolveState,
    ) -> Result<(), SfzError> {
        let macros = &state.macros;
        let expanded = expand_macros(
            raw_path,
            line,
            self.limits,
            |name| macros.get(name).map(String::as_str),
            |_| {},
        )?;
        let relative = self.check_relative(expanded.as_ref(), line)?;

        if relative.contains('*') || relative.contains('?') {
            for (base, root) in self.candidate_roots() {
                let matches = self.expand_glob_in(root, &relative, line)?;
                if matches.is_empty() {
                    continue;
                }
                for matched in matches {
                    let canonical = self.canonical_at(root, &matched, line)?;
                    state.hits.push(IncludeHit {
                        from: from.to_string(),
                        line,
                        path: matched.clone(),
                        resolved: canonical.display().to_string(),
                        base,
                    });
                    let display = self.hit_display(base, &matched);
                    self.expand_file(&canonical, &display, depth + 1, state)?;
                }
                return Ok(());
            }
            return Err(SfzError::IncludeNoMatch {
                line,
                pattern: relative,
            });
        }

        let (canonical, base) = self.resolve_include_candidate(&relative, line)?;
        state.hits.push(IncludeHit {
            from: from.to_string(),
            line,
            path: relative.clone(),
            resolved: canonical.display().to_string(),
            base,
        });
        let display = self.hit_display(base, &relative);
        self.expand_file(&canonical, &display, depth + 1, state)?;
        Ok(())
    }

    /// 从指定基准目录向下匹配 glob（`*` / `?` / `**`），不跟随符号链接。
    fn expand_glob_in(
        &self,
        root: &Path,
        pattern: &str,
        line: usize,
    ) -> Result<Vec<String>, SfzError> {
        let segments: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
        let mut walker = GlobWalker {
            resolver: self,
            pattern,
            line,
            matches: Vec::new(),
            scanned: 0,
        };
        walker.walk(root, "", &segments, 0)?;
        let mut matches = walker.matches;
        matches.sort();
        matches.dedup();
        Ok(matches)
    }
}

struct ResolveState {
    sources: Vec<SfzSource>,
    macros: BTreeMap<String, String>,
    stack: Vec<PathBuf>,
    files: usize,
    /// 已读入的源文件累计字节数（含调用方提供的根文本）。
    bytes: usize,
    /// 容错档下被跳过的 include（严格档下永远为空）。
    issues: Vec<IncludeIssue>,
    /// 成功命中的 include（实际路径与实际基准）。
    hits: Vec<IncludeHit>,
    /// `true` ⇒ 缺失的 include 只记不报（见 [`IncludeResolver::resolve_lossy`]）。
    lossy: bool,
}

/// `#include` 指令字面量（长度即扫描步长；大小写不敏感比较）。
const INCLUDE_DIRECTIVE: &str = "#include";

/// 在**已去注释**的一行里找下一个 `#include`（大小写不敏感，跳过双引号内的文本）。
fn find_include_directive(line: &str, from: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    if from >= bytes.len() || !bytes[from..].contains(&b'#') {
        return None;
    }
    let mut i = from;
    let mut in_quotes = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b'#' if !in_quotes => {
                let end = i + INCLUDE_DIRECTIVE.len();
                let starts_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
                let ends_ok = bytes
                    .get(end)
                    .is_none_or(|byte| byte.is_ascii_whitespace() || *byte == b'"');
                if starts_ok
                    && ends_ok
                    && bytes[i..]
                        .get(..INCLUDE_DIRECTIVE.len())
                        .is_some_and(|token| {
                            token.eq_ignore_ascii_case(INCLUDE_DIRECTIVE.as_bytes())
                        })
                {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 从一个指令的**参数区**（`#include` 之后）解析出 `"路径"`，返回
fn parse_include_target(argument: &str, line: usize) -> Result<(&str, usize), SfzError> {
    let trimmed = argument.trim_start();
    let leading = argument.len() - trimmed.len();
    let Some(after_quote) = trimmed.strip_prefix('"') else {
        return Err(SfzError::IncludeNotQuoted {
            line,
            text: truncate_for_error(trimmed),
        });
    };
    let Some(end) = after_quote.find('"') else {
        return Err(SfzError::IncludeUnterminated { line });
    };
    let raw_path = &after_quote[..end];
    if raw_path.is_empty() {
        return Err(SfzError::IncludeEmptyPath { line });
    }
    Ok((raw_path, leading + 1 + end + 1))
}

/// 把一段扫描结果落成 [`SfzSource`]；**纯空白片段直接丢弃**。
fn push_segment(state: &mut ResolveState, display: &str, text: &str, first_line: usize) {
    if text.trim().is_empty() {
        return;
    }
    state.sources.push(SfzSource {
        path: display.to_string(),
        text: text.to_string(),
        first_line,
    });
}

/// resolver 侧的 `#define`（宏表拥有所有权，避免自引用借用）。
fn handle_resolver_define(
    argument: &str,
    line: usize,
    limits: ParseLimits,
    state: &mut ResolveState,
) -> Result<(), SfzError> {
    let Some(rest) = argument.trim_start().strip_prefix('$') else {
        return Ok(());
    };
    let name_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let name = &rest[..name_end];
    let value_text = rest[name_end..].trim();
    if name.is_empty() || value_text.is_empty() {
        return Ok(());
    }
    if !state.macros.contains_key(name) && state.macros.len() >= limits.max_defines {
        return Err(SfzError::TooManyDefines {
            limit: limits.max_defines,
        });
    }
    let macros = &state.macros;
    let expanded = expand_macros(
        value_text,
        line,
        limits,
        |needle| macros.get(needle).map(String::as_str),
        |_| {},
    )?;
    state.macros.insert(name.to_string(), expanded.into_owned());
    Ok(())
}

/// glob 遍历器：把「上限检查 + 确定性排序」集中在一处。
struct GlobWalker<'r> {
    resolver: &'r IncludeResolver,
    pattern: &'r str,
    line: usize,
    matches: Vec<String>,
    scanned: usize,
}

impl GlobWalker<'_> {
    fn walk(
        &mut self,
        dir: &Path,
        prefix: &str,
        segments: &[&str],
        depth: usize,
    ) -> Result<(), SfzError> {
        if depth > self.resolver.limits.max_glob_depth {
            return Ok(());
        }
        let Some((segment, rest)) = segments.split_first() else {
            return Ok(());
        };

        if *segment == "**" {
            self.walk(dir, prefix, rest, depth)?;
            for name in self.entries(dir)? {
                let child = dir.join(&name);
                if child.is_dir() && !is_symlink(&child) {
                    let child_prefix = join_prefix(prefix, &name);
                    self.walk(&child, &child_prefix, segments, depth + 1)?;
                }
            }
            return Ok(());
        }

        let is_last = rest.is_empty();
        if segment.contains('*') || segment.contains('?') {
            for name in self.entries(dir)? {
                if !glob_match(segment, &name) {
                    continue;
                }
                let child = dir.join(&name);
                let child_prefix = join_prefix(prefix, &name);
                if is_last {
                    if child.is_file() && has_include_extension(&name) {
                        self.push(child_prefix)?;
                    }
                } else if child.is_dir() && !is_symlink(&child) {
                    self.walk(&child, &child_prefix, rest, depth + 1)?;
                }
            }
        } else {
            let child = dir.join(segment);
            let child_prefix = join_prefix(prefix, segment);
            if is_last {
                if child.is_file() && has_include_extension(segment) {
                    self.push(child_prefix)?;
                }
            } else if child.is_dir() && !is_symlink(&child) {
                self.walk(&child, &child_prefix, rest, depth + 1)?;
            }
        }
        Ok(())
    }

    /// 列出一个目录下的可见项（跳过点开头），并计入扫描配额。
    fn entries(&mut self, dir: &Path) -> Result<Vec<String>, SfzError> {
        let mut names: Vec<String> = Vec::new();
        let entries = fs::read_dir(dir).map_err(|error| SfzError::Io {
            path: dir.display().to_string(),
            detail: error.to_string(),
        })?;
        for entry in entries {
            self.scanned += 1;
            if self.scanned > self.resolver.limits.max_glob_scanned {
                return Err(SfzError::GlobScanExceeded {
                    pattern: self.pattern.to_string(),
                    limit: self.resolver.limits.max_glob_scanned,
                });
            }
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            names.push(name.to_string());
        }
        names.sort();
        Ok(names)
    }

    fn push(&mut self, candidate: String) -> Result<(), SfzError> {
        if self.matches.len() >= self.resolver.limits.max_glob_matches {
            return Err(SfzError::GlobMatchesExceeded {
                pattern: self.pattern.to_string(),
                limit: self.resolver.limits.max_glob_matches,
            });
        }
        let _ = self.line;
        self.matches.push(candidate);
        Ok(())
    }
}

fn join_prefix(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// `#include` 允许的目标扩展名：`.sfz` / `.sfzh` / `.txt`（大小写不敏感）。
fn has_include_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("sfz")
            || ext.eq_ignore_ascii_case("sfzh")
            || ext.eq_ignore_ascii_case("txt")
    })
}

/// 单段 glob 匹配：`*` 匹配任意（含空）字符序列，`?` 匹配一个字符。
fn glob_match(pattern: &str, name: &str) -> bool {
    use std::iter::Peekable;
    use std::str::Chars;

    let mut p: Peekable<Chars<'_>> = pattern.chars().peekable();
    let mut n: Peekable<Chars<'_>> = name.chars().peekable();
    let mut star_p: Option<Peekable<Chars<'_>>> = None;
    let mut star_n: Option<Peekable<Chars<'_>>> = None;

    while n.peek().is_some() {
        match (p.peek(), n.peek()) {
            (Some('?'), Some(_)) => {
                p.next();
                n.next();
            }
            (Some(a), Some(b)) if a == b => {
                p.next();
                n.next();
            }
            (Some('*'), _) => {
                star_p = Some(p.clone());
                star_n = Some(n.clone());
                p.next(); // 跳过 `*`
            }
            _ if star_p.is_some() => {
                let mut sn = star_n.clone().expect("star_n follows star_p");
                sn.next();
                star_n = Some(sn.clone());
                let mut sp = star_p.clone().expect("star_p is some");
                sp.next(); // 跳过 `*`
                p = sp;
                n = sn;
            }
            _ => return false,
        }
    }
    while p.peek() == Some(&'*') {
        p.next();
    }
    p.peek().is_none()
}

#[cfg(test)]
mod bom_and_volume_clamp_tests {
    use super::*;

    #[test]
    fn utf8_bom_sfz_parses_region_and_clamps_volume_with_warning() {
        let text = "\u{FEFF}<region> sample=kick.wav volume=999\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("BOM SFZ must parse");
        assert_eq!(inst.regions().len(), 1);
        assert_eq!(inst.regions()[0].volume, 24.0);
        assert!(
            inst.warnings().iter().any(|w| matches!(
                w,
                crate::Warning::ClampedStaticValue { opcode, .. } if opcode == "volume"
            )),
            "volume=999 must emit ClampedStaticValue warning: {:?}",
            inst.warnings()
        );
    }

    #[test]
    fn inverted_channel_and_keyswitch_ranges_warn() {
        let text = "<region> sample=foo.wav lochan=5 hichan=2 sw_lokey=60 sw_hikey=48\n";
        let inst = parse_text(text, &ParseLimits::default()).expect("parse SFZ");
        let details: Vec<String> = inst.warnings().iter().map(|w| format!("{w:?}")).collect();
        assert!(
            details.iter().any(|d| d.contains("lochan=5 > hichan=2")),
            "missing lochan>hichan warning: {details:?}"
        );
        assert!(
            details
                .iter()
                .any(|d| d.contains("sw_lokey=60 > sw_hikey=48")),
            "missing sw_lokey>sw_hikey warning: {details:?}"
        );
    }
}

#[cfg(test)]
mod generic_lfo_bound_tests {
    use super::*;

    fn parse(opcodes: &str) -> Result<Instrument<'_>, SfzError> {
        // Leak-free helper: the caller passes a &'static str literal.
        parse_text(opcodes, &ParseLimits::default())
    }

    #[test]
    fn out_of_range_static_opcodes_are_rejected_loudly() {
        // T-FIX-2021038 / ISS-MYBSCLVE-9250E4: generic lfoN_* statics,
        // amp_random<0, bend sign inversion and count=0 used to load
        // silently with warnings=[] (inert modulation / unbounded gain /
        // silent reinterpretation). Same discipline as v1 LFO opcodes:
        // loud FloatOutOfRange / IntegerOutOfRange naming the range.
        for bad in [
            "<region> sample=a.wav lfo1_freq=-1\n",
            "<region> sample=a.wav lfo1_freq=999\n",
            "<region> sample=a.wav lfo2_delay=-1\n",
            "<region> sample=a.wav lfo2_delay=101\n",
            "<region> sample=a.wav lfo1_fade=-0.5\n",
            "<region> sample=a.wav lfo1_fade=101\n",
            "<region> sample=a.wav lfo1_pitch=99999\n",
            "<region> sample=a.wav lfo1_pitch=-99999\n",
            "<region> sample=a.wav lfo1_cutoff=99999\n",
            "<region> sample=a.wav lfo1_cutoff=-99999\n",
            "<region> sample=a.wav lfo1_volume=999\n",
            "<region> sample=a.wav lfo1_volume=-999\n",
            "<region> sample=a.wav lfo1_resonance=999\n",
            "<region> sample=a.wav lfo1_resonance=-999\n",
            "<region> sample=a.wav lfo1_phase=2\n",
            "<region> sample=a.wav bend_up=-200\n",
            "<region> sample=a.wav bend_down=200\n",
            "<region> sample=a.wav count=0\n",
            "<region> sample=a.wav lfo1_count=0\n",
        ] {
            let err = parse(bad).expect_err("out-of-range opcode must be rejected");
            assert!(
                matches!(
                    err,
                    SfzError::FloatOutOfRange { .. } | SfzError::IntegerOutOfRange { .. }
                ),
                "{bad:?} must fail with a range error, got {err:?}"
            );
        }
    }

    #[test]
    fn generic_lfo_oncc_deltas_clamp_with_warning() {
        let inst = parse("<region> sample=a.wav lfo1_volume_oncc1=999 lfo1_freq_oncc2=-999\n")
            .expect("oncc deltas clamp like v1 depthcc/freqcc");
        let lfo = &inst.regions()[0].lfos[0];
        assert_eq!(lfo.volume_oncc[0].delta, 48.0);
        assert_eq!(lfo.freq_oncc[0].delta, -200.0);
        assert_eq!(
            inst.warnings()
                .iter()
                .filter(|w| matches!(w, Warning::ClampedModulationDepth { .. }))
                .count(),
            2,
            "each clamped oncc delta must warn: {:?}",
            inst.warnings()
        );
    }

    #[test]
    fn negative_amp_random_clamps_to_zero_with_warning() {
        // Real corpus files carry amp_random=-6 (documented tolerance in
        // docs/ledger/sfz-random-start-notes.md D2b), so the lower bound
        // clamps with a ClampedStaticValue warning instead of rejecting
        // the whole instrument; >24 stays loud as before.
        let inst = parse("<region> sample=a.wav amp_random=-6\n")
            .expect("negative amp_random clamps, not rejects");
        assert_eq!(inst.regions()[0].amp_random, 0.0);
        assert!(
            inst.warnings().iter().any(|w| matches!(
                w,
                Warning::ClampedStaticValue { opcode, .. } if opcode == "amp_random"
            )),
            "amp_random=-6 must warn: {:?}",
            inst.warnings()
        );
        assert!(parse("<region> sample=a.wav amp_random=25\n").is_err());
    }

    #[test]
    fn boundary_values_still_parse_without_warnings() {
        let inst = parse(
            "<region> sample=a.wav lfo1_freq=20 lfo1_delay=100 lfo1_fade=100 \
             lfo1_pitch=9600 lfo1_cutoff=-24000 lfo1_volume=48 lfo1_resonance=-40 \
             lfo1_phase=1 lfo1_count=1 amp_random=0 bend_up=0 bend_down=0 count=1\n",
        )
        .expect("boundary values are in range");
        assert_eq!(inst.regions().len(), 1);
        assert!(
            inst.warnings().is_empty(),
            "in-range values must not warn: {:?}",
            inst.warnings()
        );
    }
}
