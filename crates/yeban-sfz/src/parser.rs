//! 零拷贝 SFZ v2 词法 / 结构解析器与 `#include` 沙箱。
//!
//! 规范来源 (Normative):
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` ROAD-M2-005（零拷贝解析器 + 预分配声部池）
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.2 ARCH-RT-001（RT 路径零分配）
//!
//! 格式事实来源 (Measured, 出处 URL 见 `docs/ledger/sfz-core-notes.md`):
//! - 段头集合与版本：<https://sfzformat.com/headers/>
//! - `#include` 引号语法、相对主 SFZ 路径、嵌套与递归禁令：<https://sfzformat.com/opcodes/include/>
//! - `#define $VAR value`：<https://sfzformat.com/opcodes/define/>
//! - `key` = `lokey` + `hikey` + `pitch_keycenter`，`key=c5` 等价 `key=72`：<https://sfzformat.com/opcodes/key/>
//!
//! # 设计约束
//!
//! 1. **单遍、可重入、无全局状态**：解析状态全部在 [`Parser`] 实例里，没有 `static mut` /
//!    `thread_local` / 全局缓存；同一个缓冲可以被任意多线程同时解析。
//! 2. **零拷贝**：无宏替换时 opcode 名与取值以 `Cow::Borrowed` 借用输入缓冲；
//!    只有真的发生 `$VAR` 文本替换时才产生拥有所有权的 `String`。
//! 3. **显式上限**：见 [`ParseLimits`]。超长行、超多 region、超多 opcode、深 / 多 `#include`、
//!    glob 遍历炸弹全部收敛成 [`SfzError`]，不会 OOM、不会 panic。
//! 4. **不可信输入边界**：解析路径上没有 `unwrap` / `expect` / 直接索引 panic。
//!
//! # `#include` 沙箱（安全红线）
//!
//! `#include` 的目标必须满足全部条件，否则返回 [`SfzError`]：
//! - 以双引号包围（规范要求）；
//! - **相对路径**：绝对路径（`/...`、`C:\...`）一律拒绝；先相对主 SFZ 所在目录
//!   解析，未命中时再回退到最近的祖先 `Programs/` 目录（两处都缺才 NotFound）；
//! - **不含 `..` 组件**；
//! - 规范化（`fs::canonicalize`）后仍位于基准目录之内 —— 这条同时挡住**符号链接逃逸**；
//! - 扩展名必须是 `.sfz` / `.sfzh` / `.txt`（`#205` 语料实测：2 675 条 include 里
//!   **150** 条指向 `.txt` 数据片段，例如 `salamander-grand` 与 `mtg-solo-sax`；
//!   `.txt` 只是**文本片段**，仍走同一套沙箱检查）；
//! - 递归展开时不得成环、不得超过深度 / 文件数上限。
//!
//! `#include` 是**文本粘贴**：它既可以独占一行，也可以出现在一行的中间（语料里有
//! `<group> #include "Data/vel_01.txt" lovel=1 hivel=26 #include "Data/region.txt"`
//! 这种写法，共 84 处），展开时在被引用点**原地**插入目标文件的文本。
//!
//! glob 形式（`*` / `?` / `**`）只从基准目录向下遍历，**不跟随符号链接**，并受
//! [`ParseLimits::max_glob_matches`] / [`ParseLimits::max_glob_scanned`] /
//! [`ParseLimits::max_glob_depth`] 三重上限约束。
//!
//! ## 两档错误口径
//!
//! - [`IncludeResolver::resolve`]：**严格**（既有口径）—— 缺失的 include 就是
//!   [`SfzError::IncludeNotFound`]；
//! - [`IncludeResolver::resolve_lossy`] / [`IncludeResolver::resolve_text_lossy`]：
//!   **容错**（装载真实乐器用）—— 文件不存在 / glob 无匹配**记进
//!   [`IncludeResolution::issues`] 并继续**（其余 include 与 inline `<region>` 照常），
//!   但**成环 / 超深度 / 超文件数仍然是错误**（⛔ 不无限递归、⛔ 不静默吞掉）。
//!
//! 为什么需要容错档：一个乐器常有几十条 include，其中一条指向作者私有目录时，
//! 整份乐器**不应该**因此完全不可加载 —— 缺失项必须是**可读的一条记录**，而不是
//! 把其余 region 一起丢掉。

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::curve::{Curve, CurvePoint};
use crate::effect::{Effect, EffectBuilder, EffectBus};
use crate::error::SfzError;
use crate::instrument::{Instrument, Region, RegionShift, build_region};
use crate::midi::{MidiOpcode, MidiSection};

// ---------------------------------------------------------------------------
// 显式上限 (DoS 防线) —— 数值本身也是「口径」，镜像到 docs/ledger/sfz-core-notes.md
// ---------------------------------------------------------------------------

/// 单行最大字节数 (64 KiB)：一行 16 MiB 无换行是典型 DoS 手法。
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;
/// 单个 `<region>` 段最大数量 (65,536)。
pub const DEFAULT_MAX_REGIONS: usize = 65_536;
/// 单个作用域内的 opcode 上限 (4,096)。
///
/// ⚠️ **同一个上限由两把尺子使用**（裁决 R47：只登记口径，**不**统一行为）：
///
/// | 段 | 被量的对象 | 为什么是它 |
/// | :-- | :-- | :-- |
/// | `<control>` / `<global>` / `<master>` / `<group>` / `<region>` | **不同 opcode 名**的数量（同一个名字重复写只算一个） | 继承链的存储是**按名字索引的表**（`BTreeMap`），代价随**不同名字数**增长；重复写同一个名字只覆盖同一个槽位 |
/// | `<curve>` / `<effect>` / `<midi>` | **每一次 opcode 出现**的次数（同名重复也各算一次） | 这三个定义段的存储是**序列**（点表 / 发送槽 / 原样条目），代价随**出现次数**增长 |
///
/// 因此「同一个名字重复 N 次」在继承链里合法，而在定义段里会被判超限 —— 这是**存储形态**
/// 的直接后果，不是随手写下的不一致。两把尺子各有判据守着，见
/// `the_per_header_opcode_cap_counts_names_in_scopes_but_occurrences_in_sections`。
pub const DEFAULT_MAX_OPCODES_PER_HEADER: usize = 4_096;
/// `#define` 变量最大数量 (4,096)。
pub const DEFAULT_MAX_DEFINES: usize = 4_096;
/// 单行宏替换次数上限 (64)：阻止 `#define` 文本炸弹。
pub const DEFAULT_MAX_MACRO_EXPANSIONS_PER_LINE: usize = 64;
/// 单个源文件最大字节数 (16 MiB)。
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
/// `#include` 展开链累计可读字节数 (64 MiB)。
///
/// 单文件上限只约束一份文件；`max_include_files` 又是 1 024 —— 两者相乘会让
/// 一条 include 链合法地读入 16 GiB。这里加一条**跨文件**总预算，读盘前按
/// `remaining + 1` 限长，超限立即响亮失败。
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
/// [`DEFAULT_MAX_OPCODES_PER_HEADER`] 的跨段约束，因此需要自己的显式上限。
///
/// **needs（集成者）**：本上限由本切片新增，`docs/ledger/sfz-core-notes.md` 第 4 节的
/// 上限表需要补一行（该文件由集成者独占；本工作线的可改写范围只有 `crates/yeban-sfz/**`）。
pub const DEFAULT_MAX_CURVES: usize = 4_096;
/// 最大 `<effect>` 数量 (4096)：与 [`DEFAULT_MAX_CURVES`] 同理 —— 每个 `<effect>` 段都是
/// 独立作用域，段内行数受 [`DEFAULT_MAX_OPCODES_PER_HEADER`] 约束，但**段数**不受它约束。
///
/// **needs（集成者）**：本上限由本切片新增，`docs/ledger/sfz-core-notes.md` 第 4 节的
/// 上限表需要补一行（该文件由集成者独占）。
pub const DEFAULT_MAX_EFFECTS: usize = 4_096;
/// 最大 `<midi>` 数量 (4096)：与 [`DEFAULT_MAX_CURVES`] 同理 —— 每个 `<midi>` 段都是独立
/// 作用域。
///
/// **needs（集成者）**：本上限由本切片新增，`docs/ledger/sfz-core-notes.md` 第 4 节的
/// 上限表需要补一行（该文件由集成者独占）。
pub const DEFAULT_MAX_MIDI_SECTIONS: usize = 4_096;
/// 全文登记的 `<midi>` opcode **总数**上限 (4096)。
///
/// 为什么 `<midi>` 需要一条**总**预算：[`DEFAULT_MAX_MIDI_SECTIONS`] 与
/// [`DEFAULT_MAX_OPCODES_PER_HEADER`] 相乘才是 `<midi>` 的内存上界（两个上限都是 4096
/// ⇒ 最坏 16.7M 条），而 `<curve>` / `<effect>` 的每段数据是定长的，不存在这个乘积。
/// 本上限把「原样登记的 opcode」总量钉在 4096 条，使内存上界与段数上限**解耦**。
///
/// **needs（集成者）**：同上，第 4 节的上限表需要补一行。
pub const DEFAULT_MAX_MIDI_OPCODES: usize = 4_096;

/// 解析器硬性上限。
///
/// 「上限值写进 notes」是任务要求：默认值镜像到 `docs/ledger/sfz-core-notes.md`，
/// 改动这里必须同步改 notes。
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
    /// 继承链作用域量**不同名字数**，定义段量**出现次数**。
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
    ///
    /// 生产代码不应使用：`usize::MAX` 意味着放弃 DoS 防线。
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

// ---------------------------------------------------------------------------
// 段头
// ---------------------------------------------------------------------------

/// 本解析器识别的 SFZ 段头。
///
/// 仍未建模的规范段头（`<sample>`）
/// 会被识别为「忽略」：产生 [`Warning::IgnoredHeader`] 并跳过其 opcode，
/// 而不是静默当作 region 处理。见 <https://sfzformat.com/headers/>。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Header {
    /// `<control>`（SFZ v2）：文件级设置，本实现取 `default_path`、`set_ccN` 家族、
    /// `label_ccN` 与 `note_offset` / `octave_offset`。
    Control,
    /// `<global>`（SFZ v2）：对所有 region 生效。
    Global,
    /// `<master>`（ARIA）：`global` 与 `group` 之间的中间层。
    ///
    /// 作用域链是 `region → group → master → global`。规范原文：
    /// "The master header is an extra level added inbetween group and global for the
    /// ARIA player. So, the global/group/region or global/master/group/region hierarchy…"
    /// <https://sfzformat.com/headers/>
    Master,
    /// `<group>`（SFZ v1）：对组内 region 生效。
    Group,
    /// `<region>`（SFZ v1）：最基本的可播放单位。
    Region,
    /// `<curve>`（SFZ v2）：定义一条 MIDI CC 调制曲线。
    ///
    /// 它是**定义段**，不属于 `region → group → master → global` 继承链：段内的 opcode
    /// 只进 [`crate::Curve`]（`curve_index` + `v000..v127`），绝不写进任何一个继承作用域，
    /// 也不会清空任何继承作用域。规范原文见 <https://sfzformat.com/headers/curve/>。
    Curve,
    /// `<effect>`（SFZ v2）：定义一条效果器总线声明。
    ///
    /// 与 [`Header::Curve`] 同为**定义段**：段内的 opcode 只进 [`crate::Effect`]
    /// （`bus` / `type` / `param_offset` / `dsp_order` / `effect1..4`），
    /// 既不写进继承链、也不清空继承链。规范原文见
    /// <https://sfzformat.com/headers/effect/>。
    Effect,
    /// `<midi>`（ARIA）：MIDI 预处理器声明。
    ///
    /// 与 [`Header::Curve`] / [`Header::Effect`] 同为**定义段**：段内的 opcode 只进
    /// [`crate::MidiSection`]，既不写进继承链、也不清空继承链。段内 opcode 的**语义**
    /// 本 crate 不解释（opcode 词汇跨播放器不一致），只原样登记。规范原文见
    /// <https://sfzformat.com/headers/midi/>。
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

// ---------------------------------------------------------------------------
// 警告（拥有所有权：警告条数被上限约束，且可能来自宏替换产生的临时缓冲）
// ---------------------------------------------------------------------------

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
    /// 或是越过 `0..=127` 的小数：**该条声明被丢弃**，文件继续解析。
    ///
    /// 规范表格把它记作 Type = integer、Range = `0 to 127`
    /// （<https://sfzformat.com/opcodes/set_ccN/>）；但硬 `Err` 会让登记乐器整份
    /// 无法加载，所以这里沿用「丢弃 + 告警」的既有口径
    /// （同 [`Warning::RegionWithoutSample`]）。注意 `0..=127` 内的小数
    /// （登记语料里 42 处 `set_ccN=63.5`）**不**落本告警：2026-11-18 修订后它按
    /// `round` 取整为种子。取舍与读数见 [`crate::control`] 的模块文档。
    ///
    /// **整数但越界**（不在 `0..=127`）不走本告警，而是明确
    /// [`SfzError::IntegerOutOfRange`]。
    MalformedSetCc {
        /// 1-based 行号。
        line: usize,
        /// opcode 名（`set_ccN`）。
        opcode: String,
        /// 原始取值（超长时截断到 96 字节，与其它错误载荷同口径）。
        value: String,
    },
    /// 调制深度（`*_ccN` / `*_onccN` / `*_vel2*` / LFO 的 `*_depthccN` 等
    /// **调制量**的取值）越过该参数自身的值域：已**钳位到值域边界**、文件
    /// 继续装载（Wang 2026-11-18 裁决：调制量越界钳位 ＋ 响亮告警，不再整份
    /// 拒绝 —— 登记语料里 4 款 Karoryfer 乐器因 `pan_oncc10=200` 整份不可
    /// 加载，是本变体的直接动因）。
    ///
    /// ⚠ 分工：**只有调制量**走本变体；静态参数值本身越界（如 `amp_veltrack`
    /// 写出域外）维持现行明确 `Err`，⛔ 不经本变体放宽；非数值 / 非有限的
    /// 畸形取值维持现行 `InvalidFloat` / `NonFiniteFloat`。
    ///
    /// ⭐ **追加修订段（Wang 2026-11-18 后续裁决）—— 被修订的是上面「静态
    /// 参数值本身越界维持现行明确 `Err`」那一支里的声像族部分**（⛔ 原文
    /// 一字未删）：`pan` / `position` / `width` 三个**静态**声像值越界不再
    /// 维持旧口径（`pan` 原样透传、`position` / `width` 未建模而忽略），
    /// 改走同族新变体 [`Warning::ClampedStaticValue`]（装载期钳位 ＋ 告警、
    /// 不拒载）；声像族**之外**的静态值（如 `amp_veltrack`）逐字维持
    /// 明确 `Err`，本段不放宽任何其它静态参数。
    ///
    /// 载荷里的两个数是**换算后**的调制量（`s` / `ms` / `%` 后缀已折算）
    /// 与其钳位值，以文本形式保存（与 [`Warning::MalformedSetCc`] 的
    /// `value` 同款，保 `Warning: Eq`）。同一声明经作用域继承被多个 region
    /// 重读时，只记**最终生效**的那一次（归约口径见
    /// [`crate::instrument`] 的调制读取实现）；跨 region 的相同
    /// (opcode, 原值, 钳位值) 再按第一次出现去重（见
    /// [`Parser::finalize_region`]），⛔ 不逐 region 刷满告警表。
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
    /// `*_ccN` / `*_onccN` 调制形）越过规范值域 `-100..=100`：已在**装载期
    /// 钳位到值域边界**、文件继续装载（Wang 2026-11-18 裁决，与调制深度
    /// 钳位同一条规矩：越界钳位 ＋ 响亮告警、不拒载 —— sfizz 同档处理，
    /// ARIA 求值期饱和等价；旧口径是 `pan` 原样透传、求值期才钳位，
    /// `position` / `width` 则未建模而被忽略）。
    ///
    /// ⚠ 分工：**声像族三个静态 opcode（`pan` / `position` / `width`）与
    /// `amplitude`** 走本变体；其它静态参数值越界维持现行明确 `Err`
    /// （如 `amp_veltrack=101` 仍
    /// [`SfzError::FloatOutOfRange`]，⛔ 不经本变体放宽）；声像族三个参数
    /// 的调制深度走 [`Warning::ClampedModulationDepth`]；非数值 / 非有限的
    /// 畸形取值维持现行 `InvalidFloat` / `NonFiniteFloat`。
    ///
    /// ⚠ **追加修订段（声像族建模补全片）—— 被修订的是本段旧文里
    /// 「`position` / `width` 尚无存储与求值语义」那一支**（⛔ 旧口径
    /// 见 git 历史）：两参数现已建模（`Region::position` /
    /// `Region::width` ＋ 调制目标 ＋ 引擎立体声级），本变体对三者的
    /// 口径**统一**为「装载期钳位 ＋ 告警、钳位值即落值」；不可解析 /
    /// 非有限的写法改走 `as_f32` 的明确 `Err`（与 `pan` 一致，
    /// 「默认不能静默」）。
    ///
    /// 去重口径与 [`Warning::ClampedModulationDepth`] 相同：同一声明经
    /// 作用域继承被多个 region 重读时，跨 region 按 (opcode, 原值,
    /// 钳位值) 只记第一次出现（见 [`Parser::finalize_region`]）。
    ClampedStaticValue {
        /// 1-based 行号（归约该 region 的段头行，与调制钳位告警同口径）。
        line: usize,
        /// opcode 名（原文：`pan` / `position` / `width` / `amplitude`）。
        opcode: String,
        /// 原静态值（文本形式）。
        value: String,
        /// 钳位后的静态值（文本形式；即值域的某一端）。
        clamped: String,
    },
    /// ⭐ **发送量指向一条不存在的总线**：region 写了 `effectN`（> 0），
    /// 但整份文件没有任何 `bus=fxN` 的 `<effect>` 声明 ⇒ 这条发送**永远到不了
    /// 任何器件**（干声照常响，用户听不出差别，只有告警能告诉他）。
    ///
    /// * 按**总线号去重**：同一份文件里缺 `fx2` 只报一条（`line` 取首次
    ///   引用它的 region 段头行），⛔ 不逐 region 刷满；
    /// * `bus=fxN` **声明了但类型不支持**（如 `chorus`）走既有的
    ///   [`Self::EffectNotProcessed`]，⛔ 不重复报本变体。
    EffectSendWithoutBus {
        /// 1-based 行号（首次写该发送量的 region 段头行）。
        line: usize,
        /// 总线号（`1..=4`，对应 `effect1..4`）。
        bus: u8,
    },
    /// ⭐ **不认识的 opcode 名**：该名字在作用域里出现，但装载器**没有
    /// 任何一处读它**（Wang 2026-11-18 开发规则「默认不能静默」的首个
    /// 适用面 —— 旧行为是静默忽略）。
    ///
    /// * 判定走**消费登记**：归约每条 region 时，`Scopes::get` 查过的
    ///   名字与各家族遍历认领过的名字都登记在案；作用域表里没被登记的
    ///   名字即本变体（登记跨 region 累积，见 [`Parser::finalize_region`]
    ///   与 [`Parser::finish`] 的扫尾）。`<curve>` / `<effect>` 段里不被
    ///   认领的名字在插入点直接发本变体；`<control>` 段在文件尾扫尾；
    /// * **按名去重**：同一份乐器里同一个不认识的名字只记一条，条数以
    ///   不同名字数为界，⛔ 不逐 region 刷满告警表；
    /// * 名字**被认得但取值畸形**不走本变体（那是明确 `Err` 或既有降级
    ///   告警的领地）；本变体只管「根本没人读」；
    /// * 无 `sample` 被整体丢弃的 region **不扫**（其丢弃已由
    ///   `RegionWithoutSample` 告警，其 region 表内名字不逐名报；
    ///   group / master / global / control 表的名字在文件尾扫尾仍会被扫到）。
    UnknownOpcode {
        /// 1-based 行号（首次扫到该名字的 region 段头行；`<curve>` /
        /// `<effect>` 插入点为该段段头行；文件尾扫尾为最后一条 region
        /// 的段头行）。
        line: usize,
        /// opcode 名（原文，大小写敏感）。
        name: String,
    },
    /// ⭐ **拼写已登记、但本仓明确不实现**的 opcode：名字在
    /// `unsupported_opcode_reason` 的登记表里，装载器**故意不消费**它。
    ///
    /// 与 [`Self::UnknownOpcode`] 的分工：
    /// * `UnknownOpcode` ＝ 根本不是本仓认识的规范/扩展拼写；
    /// * `UnsupportedOpcode` ＝ 已查过规范页、确认存在，但本仓没有对应子系统
    ///   （或跨播放器语义未定），因此**响亮地**登记为“明确不支持”，⛔ 不静默吞。
    ///
    /// 当前登记：`bend_smooth`（SFZ v2 弯音平滑，需要逐声部弯音惯性状态）；
    /// **未实现的 `varNN_*` 目标**（`cutoff` / `pitch` / `volume` 已由
    /// T-FIX-2012515 消费，其余目标名仍走本变体，⛔ 不静默）。
    UnsupportedOpcode {
        /// 1-based 行号（与 [`Self::UnknownOpcode`] 同一口径）。
        line: usize,
        /// opcode 名（原文，大小写敏感）。
        name: String,
        /// 不支持的原因/所属子系统（固定文案，便于 UI 归类）。
        feature: &'static str,
    },
    /// 警告数达到 [`ParseLimits::max_warnings`] 后的**截断标记**。
    ///
    /// 裁决 R46：截断是**真实发生**的事实，因此它必须出现在公开输出里 ——
    /// 本变体由 [`Parser::warn`] 在上限**首次**被撞破时压入，之后每丢弃一条就把
    /// `dropped` 加一（标记本身只有一条，且**不**计入上限）。
    ///
    /// 载荷的两个数都是**实质**告警的条数（不含本标记自身）：
    /// - `kept`：实际保留的告警条数（在 `max_warnings > 0` 时等于上限）；
    /// - `dropped`：被丢弃的告警条数（累计）。
    Truncated {
        /// 实际保留的**实质**告警条数。
        kept: usize,
        /// 被丢弃的**实质**告警条数（累计）。
        dropped: usize,
    },
    /// ⭐ `<effect>` 段声明了一条效果器，但本仓**没有对应的 DSP**（只登记、不处理）。
    ///
    /// 这是"静默降级"的反面：规范原文（<https://sfzformat.com/headers/effect/>）
    /// "The specifics of what can be used under this header differ widely between
    /// SFZ players." ⇒ 不实现具体效果器是**合规的裁决**，但**不得静默** ——
    /// 用户必须能从装载报告里读到"这个 patch 声明了 N 个效果器，本机不处理"，
    /// 才能判断"听起来干"是缺件而不是自己写错了 patch。
    ///
    /// 与 [`Warning::IgnoredHeader`] 的分工：`<effect>` 段**是**被登记下来的
    /// （`Instrument::effects()` 能读到 `bus` / `type` / `dsp_order`），只是没有
    /// 消费 DSP；因此不是"忽略段头"，而是"登记但未处理"。
    EffectNotProcessed {
        /// 1-based 行号（`<effect>` 段头所在行）。
        line: usize,
        /// `bus` 的规范写法（`main` / `auxN` / `fxN` / `midi`）。
        bus: String,
        /// `type` 的原始取值；未给出为 `None`（规范 Type 栏是 N/A）。
        kind: Option<String>,
    },
    /// ⭐ **成对端点的反向区间**：`lokey > hikey`、`lovel > hivel`，
    /// 或半开随机区间 `lorand >= hirand`。装载**不拒载**，但区间为空、
    /// region 永远不会被该维度的匹配选中；本告警点名 region 序号与段头
    /// 行号（ISS-MX3393QV-EAABC0）。
    ///
    /// `lokey == hikey` / `lovel == hivel` 是**单点闭区间**，合法且不告警；
    /// `lorand == hirand` 因 `[lorand, hirand)` 上界开，是空区间，告警。
    /// 三个端点各自的取值域仍由读取层负责（越界 / 非有限是明确 `Err`），
    /// 本变体只补成对端点的交叉事实。
    EmptyRange {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// 1-based 序号，指向 [`Instrument::regions`]（只数**建成**的 region；
        /// 无 `sample` 被丢弃的段不占号）。
        region: usize,
        /// 空的维度与两个端点，文本形式（如 `key range: lokey=127 > hikey=36`）。
        detail: String,
    },
    /// ⭐ **第二级滤波调制没有可作用的滤波器**（T-FIX-2003217）：region 写了
    /// `cutoff2_ccN` / `cutoff2_curveccN` / `resonance2_ccN` 一类调制，却没有
    /// 静态 `cutoff2` ⇒ 第二级按既有语义 **bypass**，这些调制没有任何作用。
    ///
    /// 本条不是"未知 opcode"，而是**已知调制无处施加**：必须响亮登记，
    /// ⛔ 不能让作者以为第二级被调制了。每个 region 只报第一条这样的
    /// opcode（按作用域归约后的首个调制目标），避免同一 region 刷屏。
    ModulationWithoutSecondFilter {
        /// 1-based 行号（`<region>` 段头所在行）。
        line: usize,
        /// 首个无宿主的调制 opcode 名（原文）。
        opcode: String,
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
            Self::ModulationWithoutSecondFilter { line, opcode } => write!(
                f,
                "line {line}: `{opcode}` has no effect because `cutoff2` is absent — the second filter is bypassed"
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// 源文件
// ---------------------------------------------------------------------------

/// 一段已展开的 SFZ 源文本。
///
/// [`IncludeResolver`] 会把 `#include` 在**出现位置**原地展开成片段序列，因此
/// `<region>` 可以跨片段延续（与「被包含文件在该点被粘贴进来」的规范语义一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfzSource {
    /// 展示用路径（相对基准目录，`/` 分隔）。
    pub path: String,
    /// 该片段的文本。
    pub text: String,
    /// 该片段第一行在原文件中的 1-based 行号（错误定位用）。
    ///
    /// 本字段是 `pub`，因此它是调用方数据：本 crate **不**校验它的域（`0` 与
    /// `usize::MAX` 都是类型合法取值），但保证越界取值既不 panic 也不回绕 ——
    /// 行号按饱和加法计算，因此「片段最后一行在 `usize` 里不可表示」时，
    /// 该片段所有行的行号都读作 `usize::MAX`（实测：`first_line = usize::MAX`
    /// 加两行以上文本曾让 debug 构建 panic）。`first_line + 行偏移` 可表示的
    /// 输入逐位不变。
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
///
/// 「记一条、继续」的载体：装载器把它逐条交出，⛔ 不静默。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeIssue {
    /// 指令所在的 1-based 行号（相对**包含它的那个文件**）。
    pub line: usize,
    /// 请求的相对路径（glob 模式对 [`IncludeIssueKind::NoMatch`]）。
    pub path: String,
    /// 跳过原因。
    pub kind: IncludeIssueKind,
    /// 已尝试过的**全部候选绝对路径**（入口目录、最近的 `Programs/` 目录）。
    ///
    /// 两处都缺时必须能一眼看出找了哪些地方，⛔ 不是只回一个相对字符串。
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
///
/// 装载报告据此写明“实际命中路径”；只有回退到 `Programs/` 的命中才需要醒目展示，
/// 但所有命中都保留结构化记录，便于复核。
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

// ---------------------------------------------------------------------------
// 值类型读取
// ---------------------------------------------------------------------------

/// 一个 `opcode=value` 及其所在行号，提供类型化读取。
///
/// 解析器不猜类型：由调用方按 opcode 语义选择 `as_*`，失败一律返回 [`SfzError`]。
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
    /// `NaN` / `±Inf` → [`SfzError::NonFiniteFloat`]。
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
///
/// 记法依据 sfzformat 的 `key` 页：`key=c5` 与 `key=72` 等价，因此 `C4 = 60`
/// （IPN / 科学音高记法，中央 C 为 C4）。大小写不敏感；升号接受 `#` / `s`，
/// 降号接受 `b` / `f`；省略八度时按八度 4 处理。
///
/// 注意：AKAI / 部分老音色库使用 `C3 = 60`（Yamaha 记法），本实现**不**采用。
/// 该歧义已于 2026-11-17 裁决关闭（`docs/ledger/sfz-core-notes.md` 第 14 节）：
/// 内部唯一标准仍是 IPN，**不**改本函数的默认解析；文件可用 `<control>` 的
/// `note_offset` / `octave_offset` 自我声明移位，外部记法的装载侧适配另行处理。
#[must_use]
pub fn parse_note(raw: &str) -> Option<i32> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // 纯数字（含负数，`key=-1` 是规范里的「不被音符触发」哨兵）。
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

// ---------------------------------------------------------------------------
// 词法工具
// ---------------------------------------------------------------------------

/// 去掉整行注释（`//`），但**不**删除双引号内的 `//`（保护 `#include "a//b.sfz"`）。
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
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
/// **或**紧贴着上一个取值之后就是 `标识符=`（见 [`is_complete_scalar`]）。
///
/// 这条规则让 `sample=My Drums/kick.wav key=36` 切成两个 opcode，
/// 同时保留取值里的空格（文件名含空格）。
///
/// ## 为什么还需要「没有空白也算边界」
///
/// 库里的 `Discord GM/Drums/001-Standard Kit.sfz:1405` 是这么写的：
///
/// ```text
/// <region> sample=... kick.wav hikey=72offset=320
/// ```
///
/// `hikey=72` 与 `offset=320` **中间没有空格**。按"必须有空白"切，取值成了
/// `72offset=320`，`as_note` 拒收 ⇒ **整个程序** `sfzParseFailed` ⇒ 这条轨在
/// 成品里是数字静音（不是"少一个音"，是整条轨没了）。而 `=` 本身就是 SFZ 的
/// 分割符，粘连写法在其它采样器里是合法的。
///
/// 加这条边界必须**不误伤文件名**（`sample=foo bar=1.wav` 是合法文件名）：
/// 所以只在「已经读到的前缀是一个**完整的标量**」时才认边界 —— `72` / `-1` / `0.5`
/// / `C#4` 这类，而 `foo` / `My Drums/kick` 不算。
fn opcode_boundary(value: &str) -> usize {
    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i].is_ascii_whitespace() {
            // 粘连写法：`72offset=320`。⚠ 先确认 `i` 落在字符边界上 —— 取值里可以有
            // 多字节字符（`sample=é.wav`），按字节下标切片会 panic。
            if i > 0
                && value.is_char_boundary(i)
                && is_complete_scalar(&value[..i])
                && ident_equals_at(value, i).is_some()
            {
                return i;
            }
            i += 1;
            continue;
        }
        let mut k = i;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k >= bytes.len() {
            return i;
        }
        if ident_equals_at(value, k).is_some() {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

/// `text[at..]` 如果是 `标识符=`，返回标识符结束位置。
///
/// ⚠ 标识符**不能**以数字开头：否则 `hikey=72offset=320` 会在 `7` 之后就断开
/// （`2offset` 被当成标识符）⇒ 取值变 `7`、尾随 `2offset=320` 变成未知 opcode。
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
///
/// 只用来判定"能不能在这里断开"，不参与取值解析 —— 判错的代价是多切一刀，
/// 所以宁可窄：只认这三种写法。
fn is_complete_scalar(prefix: &str) -> bool {
    let text = prefix.trim_end();
    if text.is_empty() {
        return false;
    }
    if parse_int(text).is_some() || parse_f32(text).is_some() {
        return true;
    }
    // 音名：字母 + 可选升降号 + 可选八度数字（`C#4` / `Db4` / `c5`）。不接受 `-1`
    // 之外的负数八度记法（`C-1` 由 `parse_note` 处理，这里给 `parse_note` 留一致口径）。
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

/// 一个 `opcode=value` 迭代器（零分配）。
///
/// 找不到 `=` 的裸词会被跳过；空名会被跳过。取值到行尾或到下一个 opcode 名为止。
struct OpcodeIter<'a> {
    rest: &'a str,
}

impl<'a> Iterator for OpcodeIter<'a> {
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
///
/// 只做一层替换：替换进去的文本不会再被展开，因此 `#define $A $A` 之类的输入
/// 不会指数爆炸。链式宏请在 `#define` 处按定义顺序展开（本实现在定义时展开一层）。
/// 未定义的 `$VAR` 原样保留并触发一次回调。
fn expand_macros<'a>(
    line: &'a str,
    line_no: usize,
    limits: ParseLimits,
    mut lookup: impl FnMut(&str) -> Option<String>,
    mut on_undefined: impl FnMut(&'a str),
) -> Result<Cow<'a, str>, SfzError> {
    let bytes = line.as_bytes();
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
                buffer.push_str(&replacement);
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

// ---------------------------------------------------------------------------
// 解析器
// ---------------------------------------------------------------------------

/// 段头作用域内的 opcode 表。
///
/// key / value 都用 `Cow`：无宏替换时全部是 `Borrowed`（零拷贝），
/// 宏替换后那一行降级为 `Owned`。
pub(crate) type OpcodeMap<'a> = BTreeMap<Cow<'a, str>, Cow<'a, str>>;

/// 钳位告警的**去重键**：`(变体判别, opcode, 原值, 钳位值)`。
///
/// 两个钳位变体（调制深度 [`Warning::ClampedModulationDepth`] 与声像族
/// 静态值 [`Warning::ClampedStaticValue`]）共用同一条去重口径（见
/// [`Parser::finalize_region`]）；变体判别入键 ⇒ 两个变体之间不互相吞掉
/// （同一 (opcode, 原值, 钳位值) 在两边各记一条）。非钳位告警 ⇒ `None`
/// （不去重，逐条进报告）。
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
    /// 「`BTreeMap` 后者覆盖」口径一致）。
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
    /// [`ParseLimits::max_midi_opcodes`]）。
    midi_opcode_total: usize,
    /// 当前 `<region>` 段头所在行（归约时用于错误定位）。
    region_line: usize,
    /// `<control>` 段声明的 `label_ccN`（乐器级，见 [`Instrument::cc_labels`]）。
    ///
    /// 与 `control` 表的区别：`control` 会被新的 `<control>` 段**清空**
    /// （ARIA 的 `default_path` 重置语义），而标签是声明式元数据，按「后者覆盖前者」
    /// 累积，不被段头重置。
    ///
    /// **条目数上界**：只有写在 `<control>` 段里的名字才可能进这里，而每个新名字都要
    /// 经过 `control` 表的 [`ParseLimits::max_opcodes_per_header`] 检查（超限即整段
    /// `Err`）。因此本表的长度与 `control` 表同级，不需要第二条上限。
    control_cc_labels: BTreeMap<u16, Cow<'a, str>>,
    /// `<control>` 段声明的 `set_ccN` 初值（乐器级，见 [`Instrument::cc_defaults`]）。
    ///
    /// 与 `control` 表的区别同 `control_cc_labels`：不被新 `<control>` 段重置
    /// （口径与理由见 [`crate::control`]）。
    control_cc_defaults: BTreeMap<u16, u8>,
    /// ⭐ `<control>` 段声明的 `set_hdccN` / `set_realccN` 初值（ARIA 浮点 0..=1，
    /// 已在解析期 `round(v × 127)` 换算到 7 位域）。**单独收**是为了让 `set_ccN`
    /// 在 `finish()` 里无条件赢（SFZ v2 精确整数声明 > ARIA 扩展换算值），
    /// ⛔ 不靠"文件里谁写在后面"决定优先级。
    control_cc_hd_defaults: BTreeMap<u16, u8>,
    /// `<control>` 段声明的 `note_offset`（半音，SFZ v2）。
    ///
    /// 与 `control_cc_defaults` 的区别：它与 `default_path` 同为**当前段的位置语义**
    /// —— 新的 `<control>` 段在 `switch_scope` 里连同 `control` 表一并重置为 0，
    /// 只作用于其后归约的 region。插入期已用 `as_int` 校验（非法/越界是明确 `Err`）。
    control_note_offset: i32,
    /// `<control>` 段声明的 `octave_offset`（八度，SFZ v2）。口径同 `control_note_offset`。
    control_octave_offset: i32,
    /// ⭐ **外部移位**（半音）：解析**入参**（见
    /// [`parse_text_with_external_shift`]），⛔ 不是文件内容 —— 它是装载侧
    /// 记法适配（自动检测 (b) / 手动覆盖 (c)）的施加通道，在归约侧与文件
    /// 自带 (a) 相加（合成公式见 `docs/ledger/sfz-core-notes.md` §14.4）。
    /// 缺省 0 ⇒ 解析结果与未实现本入参之前逐位相同。
    external_shift: i32,
    warnings: Vec<Warning>,
    /// ⭐ 已消费 opcode 名登记（未知 opcode 告警的依据，见
    /// [`Warning::UnknownOpcode`]）：归约侧经 `Scopes` 写入，跨 region
    /// 累积、解析全程不清空。
    consumed_opcodes: RefCell<BTreeSet<String>>,
    /// 已发过 [`Warning::UnknownOpcode`] / [`Warning::UnsupportedOpcode`] 的名字
    /// （按名去重；两种“被忽略”告警共用这张表）。
    noted_unknown_opcodes: BTreeSet<String>,
    warnings_truncated: bool,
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
            // 规范要求显式段头；没有段头的裸 opcode 按 `<global>` 处理（宽松但无损）。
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
            consumed_opcodes: RefCell::new(BTreeSet::new()),
            noted_unknown_opcodes: BTreeSet::new(),
            warnings_truncated: false,
        }
    }

    fn warn(&mut self, warning: Warning) {
        if self.warnings.len() < self.limits.max_warnings {
            self.warnings.push(warning);
        } else if self.warnings_truncated {
            // 截断标记已经在表尾：后续每一次丢弃只把累计数加一（标记**不**重复压入）。
            if let Some(Warning::Truncated { dropped, .. }) = self.warnings.last_mut() {
                *dropped += 1;
            }
        } else {
            // 上限首次被撞破：记下截断事实 + 一条带载荷的标记。标记**不**计入上限，
            // 因此 `max_warnings = n` 时 `warnings()` 最多是 n 条实质告警 + 1 条标记。
            self.warnings_truncated = true;
            let kept = self.warnings.len();
            self.warnings.push(Warning::Truncated { kept, dropped: 1 });
        }
    }

    fn map_for(&mut self, scope: Scope) -> Option<(&mut OpcodeMap<'a>, &'static str)> {
        match scope {
            Scope::Control => Some((&mut self.control, "control")),
            Scope::Global => Some((&mut self.global, "global")),
            Scope::Master => Some((&mut self.master, "master")),
            Scope::Group => Some((&mut self.group, "group")),
            Scope::Region => Some((&mut self.region, "region")),
            Scope::Curve | Scope::Effect | Scope::Midi | Scope::Ignored => None,
        }
    }

    fn insert_opcode(
        &mut self,
        name: Cow<'a, str>,
        value: Cow<'a, str>,
        line: usize,
    ) -> Result<(), SfzError> {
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
        // `<control>` 是**文件级**作用域，不属于 `region → group → master → global`
        // 继承链（本 crate 此前只用它读 `default_path`）。`label_ccN` 也在这里声明：
        // 登记语料里它的 1672 处出现全部落在 `<control>` 段。因此在写进控制表之前
        // 先抄一份到乐器级的 CC 标签表（见 [`Instrument::cc_labels`]）。
        if scope == Scope::Control
            && let Some(index) = crate::label::cc_label_index(name.as_ref(), line)?
        {
            self.note_consumed_opcode(name.as_ref());
            self.control_cc_labels.insert(index, value.clone());
        }
        // 同一个 `<control>` 段里的 `set_ccN` 是**初值**声明（见 [`crate::control`]）：
        // 与标签同样抄一份到乐器级，不随段头清空。整数越界是明确 `Err`；
        // 非整数取值只丢弃该条并告警，**不**中断解析（否则登记语料里那 10 个乐器会整份失效）。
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
            // ⭐ `set_hdccN` / `set_realccN`（ARIA 浮点初值，本片）：与 `set_ccN` 分开收，
            // 在 `finish()` 合并时让精确整数声明赢。取值越界 ⇒ 丢弃 + 告警（同 `set_ccN`
            // 的 `UnrepresentableValue` 口径，⛔ 不中断整份乐器解析）。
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
            // `note_offset` / `octave_offset`（SFZ v2，<control> 的文件级移位声明）：
            // 插入期校验并存进解析器字段，归约时合成半音移位传给 `build_region`。
            // 与 `set_ccN` 不同，这里非法/越界是明确 `Err` 而不是丢弃 + 告警：
            // 移位是整份乐器的音高坐标，静默丢弃会让全部 region 错位一个八度
            // 却不留任何痕迹（与本 crate 类型化读取的响亮口径一致）。
            // 取值在到达这里之前已过宏展开（`#define` 可用于这两个 opcode 的值），
            // 而移位本身只作用于 region 的音高字段，⛔ 不回头改写宏定义。
            match name.as_ref() {
                "note_offset" => {
                    self.note_consumed_opcode("note_offset");
                    self.control_note_offset = OpcodeValue::new("note_offset", value.clone(), line)
                        .as_int(-127, 127)? as i32;
                }
                "octave_offset" => {
                    self.note_consumed_opcode("octave_offset");
                    self.control_octave_offset =
                        OpcodeValue::new("octave_offset", value.clone(), line).as_int(-10, 10)?
                            as i32;
                }
                _ => {}
            }
        }
        let Some((map, scope_name)) = self.map_for(scope) else {
            return Ok(());
        };
        if !map.contains_key(name.as_ref()) && map.len() >= limit {
            return Err(SfzError::TooManyOpcodes {
                scope: scope_name,
                limit,
            });
        }
        map.insert(name, value);
        Ok(())
    }

    /// 把 `<curve>` 段里的一个 opcode 写进当前曲线。
    ///
    /// 只认 `curve_index` 与 `v000..v127`（名字大小写敏感，与其它 opcode 的读取口径一致）；
    /// 其余 opcode 与全文件口径一致地被忽略（未知 opcode 不报错）。
    ///
    /// [`ParseLimits::max_opcodes_per_header`] 在这里按**行数**计（不是「不同名字数」，
    /// 因为曲线不进 `BTreeMap`）：合法曲线最多 129 个 opcode，所以这个更严的口径
    /// 不会误伤真实文件，却仍然挡住「无限 opcode 行」的 DoS。
    ///
    /// 错误定位用**段头行**（与 [`build_region`] 用 `<region>` 段头行的口径一致）。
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
                // 规范原文："These cannot be overwritten. Use `curve_index` numbers of 7
                // and above for custom curves." ⇒ 明确 Err，不静默丢弃也不静默覆盖内建曲线。
                return Err(SfzError::ReservedCurveIndex { line, index });
            }
            self.curve_index = Some(index);
            return Ok(());
        }
        let Some(digits) = text
            .strip_prefix('v')
            .filter(|digits| digits.len() == 3 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        else {
            // 不是 `vNNN`（例如 `v5` / `v0000` / 任何未知 opcode）：记一条
            // 按名去重的未知 opcode 告警（「默认不能静默」），⛔ 不再静默吞。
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
            // 同一段里重复给出同一个点：后者胜（与 `BTreeMap` 作用域的覆盖口径一致）。
            Some(existing) => existing.value = value,
            None => self.curve_points.push(CurvePoint { at, value }),
        }
        Ok(())
    }

    /// 把 `<effect>` 段里的一个 opcode 写进当前效果器声明。
    ///
    /// 认规范表格里的 `bus` / `type` / `param_offset` / `dsp_order` / `effect1`..=`effect4`，
    /// 以及本片建模的 `param1`..=`param4`（名字大小写敏感，与其它 opcode 的读取口径一致）；
    /// 其余 opcode 与全文件口径一致地被忽略（未知 opcode 不报错）。
    ///
    /// [`ParseLimits::max_opcodes_per_header`] 与 `<curve>` 同口径按**行数**计
    /// （效果器声明不进 `BTreeMap`）。错误定位用**段头行**。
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
                // 规范未给范围（<https://sfzformat.com/opcodes/param_offset/>）；
                // 「非负整数」的口径与 `offset` / `loop_start` 一致。
                let parsed =
                    OpcodeValue::new("param_offset", value, line).as_int(0, i64::from(u32::MAX))?;
                self.effect.set_param_offset(parsed);
            }
            "dsp_order" => {
                // 规范范围 `0 to 14`：越界是明确 Err，不静默钳位。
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
                    // 非规范 opcode（例如 Rapture 的厂商私有 opcode）：记一条
                    // 按名去重的未知 opcode 告警（「默认不能静默」）。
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
    ///
    /// 规则（规范出处 <https://sfzformat.com/headers/effect/>）：
    /// - **空段**（没有任何规范 opcode）不产生效果器、也不报错：没有数据可丢；
    /// - 段数超过 [`ParseLimits::max_effects`] ⇒ [`SfzError::TooManyEffects`]。
    ///
    /// 与 `<curve>` 不同，`<effect>` 段没有「重复定义」这一说：同一条总线上可以串多级效果
    /// （`dsp_order` 就是排序用的），因此**不**做去重。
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
        // ⭐ 告警口径（`ADR-0077` D3，2026-11-19 修订）：
        // `fx1..fx4` ＋ `type` 含 `reverb` ⇒ 引擎已接线（Freeverb 总线）⇒ 不再告警；
        // 其余（`main`/`aux*`/`midi`、非 reverb 的 `type`）⇒ 仍然**响亮告警**（⛔ 不静默）。
        let supported = matches!(effect.bus(), EffectBus::Fx(1..=4))
            && effect
                .type_name()
                .is_some_and(|name| name.to_ascii_lowercase().contains("reverb"));
        if supported {
            return Ok(());
        }
        // ⭐ 告警里的 `bus` 必须**如实**：未认识的写法（如 `fx5`）会被
        // `EffectBus::from_value` 归约成 `main`，若照归约值写就会把
        // "作者写了 fx5" 静默改写成 "main"（判据
        // `effect_sends::an_out_of_range_fx_bus_still_warns_with_its_own_name`）。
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
    ///
    /// 本 crate 不解释 `<midi>` 的 opcode 语义（见 [`crate::midi`] 的模块文档），因此这里
    /// 不做任何类型化读取、不做范围检查、不做去重：名字与取值按 `Cow` 原样保存
    /// （无宏替换时是借用的，零拷贝）。`line` 是**该 opcode 自己的行号**。
    ///
    /// DoS 防线两条（都返回明确 `Err`，不静默截断）：
    /// - 单段条目数超过 [`ParseLimits::max_opcodes_per_header`] ⇒
    ///   [`SfzError::TooManyOpcodes`]（`scope` 为 `"midi"`，与 `<curve>` / `<effect>` 同口径）；
    /// - 全文累计条目数超过 [`ParseLimits::max_midi_opcodes`] ⇒
    ///   [`SfzError::TooManyMidiOpcodes`]。
    ///
    /// 单段计数器就是 `midi_opcodes.len()`（原样登记**不**归并同名 opcode，所以条目数
    /// 与「不同名字数」在这里是同一个数）。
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
    ///
    /// 规则：
    /// - **空段也登记**：与 `<curve>` / `<effect>` 不同，`<midi>` 段本身就是声明
    ///   （规范把 `<effect>bus=midi` 说成它的替代写法），所以没有 opcode 的段仍然产生条目；
    /// - 段数超过 [`ParseLimits::max_midi_sections`] ⇒ [`SfzError::TooManyMidiSections`]；
    /// - 段**不去重**：同一条总线上可以有多段声明（与 `<effect>` 同口径）。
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
    /// 记下「这个名字本装载器认得」（消费登记，见
    /// [`Warning::UnknownOpcode`]）；解析器插入点（`<control>` 特殊名）
    /// 与归约侧的 `Scopes` 共用同一张登记表。
    fn note_consumed_opcode(&self, name: &str) {
        crate::instrument::note_consumed_name(&self.consumed_opcodes, name);
    }

    /// 登记一条“被忽略”的 opcode 告警：已查规范页、明确不实现的拼写走
    /// [`Warning::UnsupportedOpcode`]，其余走 [`Warning::UnknownOpcode`]。
    ///
    /// 两种告警共用同一张按名去重表（同一文件里同一个名字只报一条）。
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
    ///
    /// * `varNN_*`：ARIA 变量调制族。**已实现** `varNN_cutoff` / `varNN_pitch`
    ///   / `varNN_tune` / `varNN_volume` ＋ `varNN_mod` ＋ `varNN_onccX` /
    ///   `varNN_curveccX`（T-FIX-2012515，解析层消费）；**其余目标名**仍在
    ///   本表登记为明确不支持，⛔ 不把名字当噪声静默丢掉。
    /// * `bend_smooth`：SFZ v2 弯音平滑（毫秒），需要逐声部弯音惯性状态；
    ///   当前弯音按块直接求值，没有平滑状态。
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
        None
    }

    /// ⭐ 扫作用域表里**没人读过**的 opcode 名，逐名发
    /// [`Warning::UnknownOpcode`]（按名去重）。`include_control` 只在
    /// 文件尾扫尾时为真（`<control>` 是文件级作用域，逐 region 扫没有
    /// 意义）；`<midi>` 段按名逐字保存、本就不经消费登记，⛔ 不扫
    /// （那是「按设计原样暴露」，不是丢弃）。
    fn scan_unknown_opcodes(&mut self, line: usize, include_control: bool) {
        let unknown: Vec<String> = {
            let consumed = self.consumed_opcodes.borrow();
            let mut maps: Vec<&OpcodeMap<'a>> =
                vec![&self.region, &self.group, &self.master, &self.global];
            if include_control {
                maps.push(&self.control);
            }
            let mut found: Vec<String> = Vec::new();
            for map in maps {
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
        for name in unknown {
            self.warn_ignored_opcode(line, &name);
        }
    }

    /// 成对端点反向 ⇒ 空区间告警（ISS-MX3393QV-EAABC0）。
    ///
    /// * `lokey` / `hikey`、`lovel` / `hivel` 是闭区间：`lo > hi` 为空；
    ///   `lo == hi` 是合法的单点区间。
    /// * `lorand` / `hirand` 是半开区间 `[lo, hi)`：`lo >= hi` 为空。
    ///
    /// 逐 region 点名（含 `<global>` 继承后的每个 region）：同一反向声明
    /// 若被多个 region 继承，它们各自都是空区间，不能只报一次而让其余
    /// region 无声。每条 region 内按 key、velocity、random 的固定顺序报。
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
        // `<control>` 的移位声明（插入期已校验）：合成半音移位，随 `default_path`
        // 同一条位置语义通道传给归约 —— 在本 region 归约时有效的那一份。
        // ⭐ 文件自带 (a) 与解析入参的外部移位在此相加成施加用的总移位；
        // (a) 单独一份传给归约，逐 region 记进 `Region::declared_note_shift`。
        let declared_shift = self.control_note_offset + self.control_octave_offset * 12;
        // 归约期的非致命降级（调制深度钳位与声像族静态值钳位）随归约结果
        // 带回，再逐条过 [`Parser::warn`] —— 上限与截断标记只有一条通道
        // （⛔ 不绕过它直填）。
        // ⚠ 钳位告警按 (变体, opcode, 原值, 钳位值) **去重**：同一条
        // `<global>` 声明会被每个 region 经作用域继承重读一次（Karoryfer
        // 实测上千条 region），逐条记会顶满告警上限、挤掉别的不同告警
        // —— 同一事实在一份装载报告里只记第一次出现的那条（行号即其
        // region 段头行）。
        let (built, region_warnings) = build_region(
            &self.region,
            &self.group,
            &self.master,
            &self.global,
            &self.consumed_opcodes,
            default_path,
            RegionShift {
                applied: declared_shift + self.external_shift,
                declared: declared_shift,
            },
            line,
        )?;
        for warning in region_warnings {
            if let Some(key) = clamp_note_key(&warning) {
                let already_noted = self
                    .warnings
                    .iter()
                    .any(|existing| clamp_note_key(existing) == Some(key));
                if already_noted {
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
        // ⭐ 未知 opcode 扫尾：本条 region 归约后，四个作用域表里还没被
        // 消费登记的名字就是没人读的（持久作用域里的名字在后续 region
        // 仍有被登记的机会，但告警按名去重、只记首次扫到）。必须在
        // 清空 region 表之前扫。⛔ 只对**建成**的 region 扫：无 `sample`
        // 的段整体丢弃（已有 `RegionWithoutSample` 响亮告警），其表内
        // 名字根本没进入归约，逐名再报会把「认得但没轮到读」的名字
        // （如 `key`）误报成未知；持久作用域的名字在文件尾扫尾仍会被扫到。
        if built_region {
            self.scan_unknown_opcodes(line, false);
        }
        self.region.clear();
        Ok(())
    }

    /// 结束当前 `<curve>`：归约成 [`Curve`] 并压栈。
    ///
    /// 规则（规范出处 <https://sfzformat.com/headers/curve/>）：
    /// - 规范缺省 `v000=0` / `v127=1` 在没被显式给出时补上，因此每条曲线都覆盖 `0..=127`
    ///   （`Curve::value_at` 永远不需要外推）；
    /// - **空段**（既无 `curve_index` 也无任何点）不产生曲线、也不报错：没有数据可丢；
    /// - 有数据却没有 `curve_index` ⇒ [`SfzError::CurveWithoutIndex`]（明确 Err，不静默丢弃）；
    /// - 同一个 `curve_index` 定义两次 ⇒ [`SfzError::DuplicateCurveIndex`]（含义歧义，不猜）；
    /// - 曲线条数超过 [`ParseLimits::max_curves`] ⇒ [`SfzError::TooManyCurves`]。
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
        for (index, raw_line) in text.split_inclusive('\n').enumerate() {
            // `first_line` 是公开结构体 [`SfzSource`] 的 `pub` 字段，因此它是**调用方数据**：
            // `usize::MAX` 是一个类型合法、域非法的取值。普通的 `+` 会在这条输入上
            // panic（debug）或回绕（release）—— 实测：`parse_sources` 传
            // `first_line = usize::MAX` 与两行以上文本时，debug 下在本行抛
            // `attempt to add with overflow`。饱和加法与本 crate 对「字段是 `pub`」的
            // 其余算术同一条口径（`LoopWindow::len` / `SampleSpan::len` /
            // `Region::bend_cents`）：不回绕、不 panic。合法输入（`first_line + index`
            // 可表示）逐位不变。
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

            // ---- `#` 指令（在 Ignored 作用域里也必须生效） ----
            if is_directive(line) {
                let (directive, argument) = split_directive(line);
                if directive.eq_ignore_ascii_case("define") {
                    self.handle_define(argument, line_no)?;
                } else if directive.eq_ignore_ascii_case("include") {
                    if include_is_unresolved {
                        // 纯文本模式不做 I/O：明确告警，绝不静默半解析。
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

            // ---- 宏替换（对整行做：`$VAR` 也可能出现在 opcode 名里） ----
            let expanded = {
                let macros = &self.macros;
                let mut undefined: Vec<&'a str> = Vec::new();
                let result = expand_macros(
                    line,
                    line_no,
                    limits,
                    |name| macros.get(name).map(|value| value.as_ref().to_string()),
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

            // 借用路径保持零拷贝；只有发生宏替换时才走拥有路径。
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
    ///
    /// `convert` 负责把借用自本行的切片变成作用域表要求的 `Cow<'a, str>`：
    /// 借用路径直接 `Cow::Borrowed`（零拷贝），拥有路径分配一个 `String`。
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

        for (name, value) in (OpcodeIter { rest }) {
            self.insert_opcode(convert(name), convert(value), line_no)?;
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
            |needle| macros.get(needle).map(|value| value.as_ref().to_string()),
            |_| {},
        )?;
        self.macros.insert(name, expanded);
        Ok(())
    }

    /// 切换当前作用域。`name` 可能来自宏替换后的临时缓冲，因此只读不存。
    fn switch_scope(&mut self, name: &str, line_no: usize) -> Result<(), SfzError> {
        // 关键顺序：**先**离开 region 作用域（归约尚未完成的 `<region>`），再切换。
        // 否则后续的 `<group>` / `<global>` / `<control>` 会清空继承表，
        // 让尚未归约的 region 要么丢掉继承值、要么被整段丢弃（回归判据：
        // `region_inherits_group_values_even_when_a_later_group_header_intervenes`）。
        self.finalize_region()?;
        // `<curve>` 是定义段：先归约上一条曲线，再开新段。它**不**动继承表。
        self.finalize_curve()?;
        // `<effect>` 同为定义段：口径与 `<curve>` 一致。
        self.finalize_effect()?;
        // `<midi>` 同为定义段：口径与 `<curve>` / `<effect>` 一致（区别是空段也登记）。
        self.finalize_midi()?;
        match Header::from_name(name) {
            Some(Header::Control) => {
                // ARIA 语义：新的 `<control>` 会重置 `default_path`。
                self.control.clear();
                // `note_offset` / `octave_offset` 与 `default_path` 同为当前段的
                // 位置语义（只作用于其后归约的 region），随段头一并重置。
                self.control_note_offset = 0;
                self.control_octave_offset = 0;
                self.scope = Scope::Control;
            }
            Some(Header::Global) => {
                self.global.clear();
                self.master.clear();
                self.group.clear();
                self.scope = Scope::Global;
            }
            Some(Header::Master) => {
                // 工程裁决（见 notes「需要人类裁决」）：新 `<master>` 同时清空 `<group>`，
                // 与上面新 `<global>` 清空 `<master>`+`<group>` 的做法一致。
                // 理由：`<master>` 是 `global` 与 `group` 之间的层，若不清空，上一个
                // master 段的 group 取值会泄漏到下一个 master 段（规范未明文规定，
                // 但泄漏会让 `sw_last` 之类的分组映射串味）。
                self.master.clear();
                self.group.clear();
                self.scope = Scope::Master;
            }
            Some(Header::Group) => {
                self.group.clear();
                self.scope = Scope::Group;
            }
            Some(Header::Region) => {
                if self.regions.len() >= self.limits.max_regions {
                    return Err(SfzError::TooManyRegions {
                        limit: self.limits.max_regions,
                    });
                }
                self.region.clear();
                self.region_line = line_no;
                self.scope = Scope::Region;
            }
            Some(Header::Curve) => {
                // 定义段：只重置曲线寄存器，**不**动 `global` / `master` / `group`。
                self.curve_line = line_no;
                self.curve_index = None;
                self.curve_points.clear();
                self.curve_opcodes = 0;
                self.scope = Scope::Curve;
            }
            Some(Header::Effect) => {
                // 定义段：只重置效果器寄存器，**不**动 `global` / `master` / `group`
                // （与 `<curve>` 同一条口径）。
                self.effect_line = line_no;
                self.effect = EffectBuilder::new();
                self.effect_opcodes = 0;
                self.scope = Scope::Effect;
            }
            Some(Header::Midi) => {
                // 定义段：只重置 MIDI 声明寄存器，**不**动 `global` / `master` / `group`
                // （与 `<curve>` / `<effect>` 同一条口径）。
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
        // ⭐ 文件尾扫尾：从未被任何 region 归约扫到的残表（`<control>`
        // 全表、没有 region 跟随的 `<group>` / `<master>` / `<global>`
        // 残表）在这里补扫未知 opcode（行号取最后一条 region 的段头
        // 行，与归约期扫尾同一口径的近似）。必须在任何字段被部分移动
        // 之前跑。
        let tail_line = self.region_line;
        self.scan_unknown_opcodes(tail_line, true);
        // ⭐ 孤儿发送（`effectN` 指向没声明的 `fxN`）：按总线号去重、只报一次。
        // 声明了但不支持的总线已有 `EffectNotProcessed`，这里不重复。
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
        for (line, bus) in orphans {
            self.warn(Warning::EffectSendWithoutBus { line, bus });
        }
        // ⭐ `set_ccN`（SFZ v2 精确整数）赢过 `set_hdccN` / `set_realccN`（ARIA 换算值）：
        // `or_insert` 只填整数表没声明过的 CC —— 优先级与文件里的书写顺序**无关**。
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
///
/// 只接受整整一位数字（`param0` / `param5` / `param10` / `param` 都不是本片支持的 opcode）。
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
///
/// 只接受整整一位数字（`effect0` / `effect5` / `effect10` / `effect` 都不是规范 opcode）。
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
/// [`Warning::IncludeIgnored`]）。
///
/// 纯函数：无 I/O、无全局状态、可重入，也是 fuzz 目标的主入口。
/// 等价于 [`parse_text_with_external_shift`] 传外部移位 0。
pub fn parse_text<'a>(text: &'a str, limits: &ParseLimits) -> Result<Instrument<'a>, SfzError> {
    parse_text_with_external_shift(text, limits, 0)
}

/// 与 [`parse_text`] 相同，但带一个**外部移位**（半音）入参。
///
/// ## 口径（`docs/ledger/sfz-core-notes.md` §14.4）
///
/// * 外部移位是**装载侧适配**的施加通道（自动检测 (b) / 手动覆盖 (c) 的结论），
///   ⛔ 不是文件内容、⛔ 不改写任何源文本；
/// * 它在归约侧与文件自带 (a)（`<control>` 的 `note_offset` / `octave_offset`）
///   **相加**成总移位，再经阶段 1 的同一组 `shifted_*` 助手施加 ⇒ 「只移写出的
///   值、缺省不移、哨兵不移」的口径对外部移位一字不变；
/// * `external_shift == 0` 时结果与 [`parse_text`] 逐位相同；
/// * 每条 region 的 [`Region::declared_note_shift`](crate::instrument::Region::declared_note_shift)
///   只记 (a)，⛔ 不含本入参 —— 「文件说了什么」与「装载侧加了什么」分得开。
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
///
/// 片段按粘贴顺序遍历，解析状态跨片段延续，因此 `<region>` 可以跨 `#include` 边界。
/// 等价于 [`parse_sources_with_external_shift`] 传外部移位 0。
pub fn parse_sources<'a>(
    sources: &'a [SfzSource],
    limits: &ParseLimits,
) -> Result<Instrument<'a>, SfzError> {
    parse_sources_with_external_shift(sources, limits, 0)
}

/// 与 [`parse_sources`] 相同，但带一个**外部移位**（半音）入参
/// （口径同 [`parse_text_with_external_shift`]）。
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

// ---------------------------------------------------------------------------
// #include 沙箱与 glob 展开
// ---------------------------------------------------------------------------

/// 从入口目录向上找最近的、目录名恰为 `Programs` 的祖先（大小写不敏感）。
///
/// 库布局是 `<instrument>/Programs/...`；入口可能在 `Programs/default/` 或
/// `Programs/mappings/` 这类子目录里，而 include 按乐器库的 `Programs/` 为基准书写。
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
///
/// 见模块头部的安全规则。`new` 会把入口目录规范化（解析符号链接），后续每次
/// include 都会把候选路径规范化并断言仍在沙箱根内（`Programs/` 回退时为该目录），
/// 因此符号链接无法逃逸。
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
    ///
    /// 沙箱根取最近的祖先 `Programs/`（有回退时），否则就是 `base_dir`；
    /// 详见 [`Self::sandbox_dir`]。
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
    /// 否则与 [`Self::base_dir`] 相同。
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
    ///
    /// 返回值交给 [`parse_sources`] 得到 [`Instrument`]：
    ///
    /// ```no_run
    /// use yeban_sfz::{IncludeResolver, ParseLimits, parse_sources};
    ///
    /// let limits = ParseLimits::default();
    /// let resolver = IncludeResolver::new("/path/to/instrument", limits)?;
    /// let sources = resolver.resolve("instrument.sfz")?;
    /// let instrument = parse_sources(&sources, &limits)?;
    /// assert!(instrument.len() >= 1);
    /// # Ok::<(), yeban_sfz::SfzError>(())
    /// ```
    pub fn resolve(&self, entry: &str) -> Result<Vec<SfzSource>, SfzError> {
        Ok(self.resolve_inner(entry, None, false)?.sources)
    }

    /// **容错**展开（与 [`Self::resolve`] 同一套沙箱与递归保护）：
    ///
    /// * 目标不存在 ⇒ 记一条 [`IncludeIssue`]（[`IncludeIssueKind::NotFound`]）并**继续**；
    /// * glob 无匹配 ⇒ 记一条 [`IncludeIssueKind::NoMatch`] 并**继续**；
    /// * **成环 / 超深度 / 超文件数 / 非 UTF-8 / 超长行 / 沙箱逃逸 ⇒ 仍然是错误**
    ///   （这些是结构性问题，继续展开只会读到半份乐器或无限递归）。
    ///
    /// # Errors
    ///
    /// 同 [`Self::resolve`]（但 [`SfzError::IncludeNotFound`] /
    /// [`SfzError::IncludeNoMatch`] 被降级为 [`IncludeResolution::issues`]）。
    pub fn resolve_lossy(&self, entry: &str) -> Result<IncludeResolution, SfzError> {
        self.resolve_inner(entry, None, true)
    }

    /// 与 [`Self::resolve_lossy`] 相同，但根文件文本由**调用方**提供（已读盘）。
    ///
    /// 为什么有它：装载器（[`crate::parser::parse_sources`] 的调用方）通常已经为了
    /// 字节数 / UTF-8 校验读过根文件；这里复用那份 `text`，⛔ 不读第二遍。
    ///
    /// # Errors
    ///
    /// 同 [`Self::resolve_lossy`]；另外根文本超过
    /// [`ParseLimits::max_source_bytes`] 时是 [`SfzError::SourceTooLarge`]。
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
                // 根文件与 `expand_file` 同一条预算口径：文件数**含入口本身**。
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
        // Windows 盘符绝对路径（`C:\...`）。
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
    ///
    /// 只有 `NotFound` 会继续试下一个候选；非文件 / 逃逸 / 其他 IO 错误立即上报。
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
    /// ⛔ 不把宿主机的绝对路径当成源文件身份。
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
        // 只读到「本文件上限」或「剩余总预算」中较小的那个 + 1 字节：
        // 这样既不会先把 16 GiB 读进内存再拒绝，也能区分是哪条预算命中。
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
    /// 还是夹在一行中间）在出现位置展开成片段序列。
    ///
    /// 片段切分点 = include 指令的**前**与**后**（`SfzSource` 的 `first_line` 因此
    /// 指向该片段在原文件里的真实行号）。展开是递归的：被包含文件的文本再来一遍。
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
            // 注释之外的全部文本（`#include "a//b.sfz"` 的 `//` 被引号保护）。
            let stripped = strip_comment(raw_line);
            let trimmed = stripped.trim();
            if is_directive(trimmed) {
                let (directive, argument) = split_directive(trimmed);
                if directive.eq_ignore_ascii_case("define") {
                    // resolver 自己也要一份宏表：include 路径里可以出现 `$VAR`。
                    // 文本里那行 `#define` **保留**（解析器会再处理一次，语义相同）。
                    handle_resolver_define(argument, line_no, limits, state)?;
                }
            }

            // 一行里可能有**多个** include（语料里有 `#include … #include …`）。
            let mut cursor = 0usize;
            while let Some(token_start) = find_include_directive(stripped, cursor) {
                let argument = &stripped[token_start + INCLUDE_DIRECTIVE.len()..];
                let (raw_path, consumed) = parse_include_target(argument, line_no)?;
                let after = token_start + INCLUDE_DIRECTIVE.len() + consumed;

                // include 之前的文本先落成片段（保证粘贴顺序）。
                // ⚠ 纯空白片段**不落**：它不含任何 opcode，却会让 `SfzSource`
                // 序列（以及它的规范化摘要）随"include 所在行的空白"抖动。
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
                    // 容错档：缺失只记一条，其余文本／include 照常。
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
        // include 路径里的宏：单遍展开；未定义则原样保留（通常随后变成 NotFound）。
        let macros = &state.macros;
        let expanded = expand_macros(
            raw_path,
            line,
            self.limits,
            |name| macros.get(name).cloned(),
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
        // 确定性顺序：绝不依赖文件系统枚举顺序。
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
///
/// 返回 `#` 的字节下标。边界规则：`#` 必须在行首或空白之后，且 `include` 之后必须是
/// 空白或 `"`（⛔ 不把 `#included` 当成指令）。
fn find_include_directive(line: &str, from: usize) -> Option<usize> {
    let bytes = line.as_bytes();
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
/// `(路径原文, 从参数区起点到闭合引号的字节数)`。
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
    // 前导空白 + 开引号 + 路径 + 闭引号。
    Ok((raw_path, leading + 1 + end + 1))
}

/// 把一段扫描结果落成 [`SfzSource`]；**纯空白片段直接丢弃**。
///
/// 为什么：`#include` 独占一行时，它的前后都会切出"只有换行/空格"的片段；这些片段
/// 对解析没有任何作用，但会让 `SfzSource` 的条数与文本随空白抖动（`#205` 的
/// 规范化摘要判据正是钉这个序列的）。非空白片段逐字保留（注释行也算非空白）。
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
        |needle| macros.get(needle).cloned(),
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
            // `**` 匹配零层或多层目录。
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
///
/// ⚠ `.txt` 不是随手放宽：真实语料（`#205` 实测，26 个完整乐器）有 150 条 include
/// 指向 `.txt` 数据片段（`salamander-grand` 的 `Data/*.txt`、`mtg-solo-sax` 的
/// `Data/*.txt`、`ixox-flute` 的 `Data/*.txt`）。它们与 `.sfz` 走同一套沙箱检查，
/// 只是内容更像"片段"而不是"完整乐器"。
fn has_include_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("sfz")
            || ext.eq_ignore_ascii_case("sfzh")
            || ext.eq_ignore_ascii_case("txt")
    })
}

/// 单段 glob 匹配：`*` 匹配任意（含空）字符序列，`?` 匹配一个字符。
///
/// 迭代实现（无递归），因此 `*****` 这类输入不会栈溢出。
///
/// 零堆分配：直接在 `Chars` 迭代器上跑经典的"星号回溯"算法 —— `Chars` 是 `Clone`
/// 的（一次指针 + 长度拷贝），回溯锚点就是一次迭代器快照，不需要先把
/// `pattern` / `name` 收进 `Vec<char>`。
///
/// 语义与原实现完全一致：`?` 匹配**一个 Unicode 标量**。注意不能把 `char` 比较
/// 简单换成字节比较：按字节比时 `?` 会收窄成"一个字节"，对非 ASCII 文件名
/// （`entries()` 用 `to_str()`，中文文件名可直达此处；`#include` 的 pattern 段
/// 也是用户手写文本，同样可以是非 ASCII）会产生分歧
/// （如 `glob_match("?.sfz", "鼓.sfz")` 原语义为 true，字节版为 false）。
fn glob_match(pattern: &str, name: &str) -> bool {
    use std::iter::Peekable;
    use std::str::Chars;

    let mut p: Peekable<Chars<'_>> = pattern.chars().peekable();
    let mut n: Peekable<Chars<'_>> = name.chars().peekable();
    // 回溯锚点：见到 `*` 时 pattern / name 迭代器的快照（只保留最后一个 `*`，
    // 与原实现的 `star: Option<usize>` 一致）。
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
                // 回溯：让 `*` 多吞掉 name 的一个字符，pattern 回到 `*` 之后。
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
mod tests {
    use super::*;

    #[test]
    fn parses_note_names_per_ipn() {
        assert_eq!(parse_note("C4"), Some(60));
        assert_eq!(parse_note("c5"), Some(72));
        assert_eq!(parse_note("c-1"), Some(0));
        assert_eq!(parse_note("C#4"), Some(61));
        assert_eq!(parse_note("Db4"), Some(61));
        assert_eq!(parse_note("cs4"), Some(61));
        assert_eq!(parse_note("Bb4"), Some(70));
        assert_eq!(parse_note("-1"), Some(-1));
        assert_eq!(parse_note("127"), Some(127));
        assert_eq!(parse_note(""), None);
        assert_eq!(parse_note("H4"), None);
        assert_eq!(parse_note("C99999999999"), None);
    }

    #[test]
    fn strips_comments_outside_quotes() {
        assert_eq!(strip_comment("tune=-1200 // comment"), "tune=-1200 ");
        assert_eq!(
            strip_comment("#include \"a//b.sfz\""),
            "#include \"a//b.sfz\""
        );
    }

    #[test]
    fn splits_multiple_opcodes_preserving_spaced_values() {
        let line = "sample=My Drums/kick 01.wav key=36 // c";
        let pairs: Vec<(&str, &str)> = (OpcodeIter {
            rest: strip_comment(line),
        })
        .collect();
        assert_eq!(
            pairs,
            vec![("sample", "My Drums/kick 01.wav"), ("key", "36")]
        );
    }

    /// `Discord GM/Drums/001-Standard Kit.sfz:1405` 的写法：`hikey=72offset=320`。
    /// 改前 ⇒ 取值 `72offset=320` ⇒ `as_note` 拒收 ⇒ 整条轨静音。
    #[test]
    fn splits_a_glued_opcode_after_a_complete_scalar() {
        let line = "sample=kick.wav hikey=72offset=320 pitch_keycenter=60";
        let pairs: Vec<(&str, &str)> = (OpcodeIter {
            rest: strip_comment(line),
        })
        .collect();
        assert_eq!(
            pairs,
            vec![
                ("sample", "kick.wav"),
                ("hikey", "72"),
                ("offset", "320"),
                ("pitch_keycenter", "60"),
            ]
        );
    }

    /// 同一规则对音名、负数、小数都成立（判据是"前缀已是完整标量"，不是"前缀是整数"）。
    #[test]
    fn glued_boundaries_cover_notes_negatives_and_decimals() {
        for (line, want) in [
            (
                "lokey=C#4hikey=Db5",
                vec![("lokey", "C#4"), ("hikey", "Db5")],
            ),
            (
                "tune=-1200volume=-6",
                vec![("tune", "-1200"), ("volume", "-6")],
            ),
            (
                "ampeg_attack=0.5hikey=c5",
                vec![("ampeg_attack", "0.5"), ("hikey", "c5")],
            ),
        ] {
            let pairs: Vec<(&str, &str)> = (OpcodeIter {
                rest: strip_comment(line),
            })
            .collect();
            assert_eq!(pairs, want, "line = {line}");
        }
    }

    /// ⛔ 反例：粘连处不是标量时**不能**切（否则文件名会被切开）。
    ///
    /// `kick2offset=3.wav` 与 `Cello Section/arco=off.wav` 里都有 `名字=` 形态，
    /// 但断点之前的 `kick2offset` / `Cello` 不是完整标量 ⇒ 整个取值保持原样。
    #[test]
    fn a_glued_value_that_is_not_a_scalar_is_kept_whole() {
        for (line, whole) in [
            ("sample=kick2offset=3.wav key=36", "kick2offset=3.wav"),
            (
                "sample=Cello_Section/arco=off.wav key=36",
                "Cello_Section/arco=off.wav",
            ),
        ] {
            let pairs: Vec<(&str, &str)> = (OpcodeIter {
                rest: strip_comment(line),
            })
            .collect();
            assert_eq!(
                pairs,
                vec![("sample", whole), ("key", "36")],
                "line = {line}"
            );
        }
    }

    #[test]
    fn glob_matcher_handles_edges() {
        assert!(glob_match("*.sfz", "kick.sfz"));
        assert!(!glob_match("*.sfz", "kick.wav"));
        assert!(glob_match("k?ck.sfz", "kick.sfz"));
        assert!(glob_match("**", "anything"));
        assert!(glob_match("*", ""));
    }

    #[test]
    fn macro_expansion_is_single_pass_and_capped() {
        let limits = ParseLimits::default();
        let mut table: MacroTable<'_> = MacroTable::new();
        table.insert("A", Cow::Borrowed("36"));
        let expanded = expand_macros(
            "key=$A",
            1,
            limits,
            |name| table.get(name).map(|v| v.as_ref().to_string()),
            |_| {},
        )
        .expect("expansion succeeds");
        assert_eq!(expanded, "key=36");

        let capped = ParseLimits {
            max_macro_expansions_per_line: 1,
            ..ParseLimits::default()
        };
        let error = expand_macros(
            "$A$A",
            7,
            capped,
            |name| table.get(name).map(|v| v.as_ref().to_string()),
            |_| {},
        )
        .expect_err("second substitution must hit the cap");
        assert!(matches!(
            error,
            SfzError::MacroExpansionExceeded { line: 7, .. }
        ));
    }

    #[test]
    fn oversized_line_is_rejected() {
        let limits = ParseLimits {
            max_line_bytes: 8,
            ..ParseLimits::default()
        };
        let error = parse_text("<region>sample=a.wav", &limits).expect_err("line too long");
        assert!(matches!(error, SfzError::LineTooLong { limit: 8, .. }));
    }

    #[test]
    fn absolute_and_escaping_includes_are_rejected() {
        let dir = std::env::temp_dir();
        let resolver = IncludeResolver::new(&dir, ParseLimits::default()).expect("base dir");
        for bad in ["/etc/passwd.sfz", "../../etc/passwd.sfz", "C:\\x.sfz"] {
            let error = resolver.resolve(bad).expect_err("must be rejected");
            assert!(
                matches!(
                    error,
                    SfzError::IncludeAbsolutePath { .. } | SfzError::IncludeEscape { .. }
                ),
                "unexpected verdict for {bad}: {error:?}"
            );
        }
    }

    #[test]
    fn include_chain_total_bytes_are_bounded() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("sfz-include-budget-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let root = "#include \"child.sfz\"\n<region>sample=a.wav\n";
        let child = "<region>sample=b.wav\n";
        fs::write(dir.join("root.sfz"), root).expect("root");
        fs::write(dir.join("child.sfz"), child).expect("child");
        let limits = ParseLimits {
            max_include_bytes: root.len() + child.len() - 1,
            ..ParseLimits::default()
        };
        let resolver = IncludeResolver::new(&dir, limits).expect("base dir");
        let error = resolver
            .resolve("root.sfz")
            .expect_err("the chain must exceed the total byte budget");
        assert!(
            matches!(error, SfzError::IncludeBytesExceeded { limit } if limit == limits.max_include_bytes),
            "unexpected verdict: {error:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------------------
    // 配额边界：行字节、宏替换次数、警告条数（都是**闭**上界）
    // ------------------------------------------------------------------

    #[test]
    fn the_line_byte_cap_boundary_is_exact() {
        // `max_line_bytes` 是闭上界，且长度含行尾换行（`split_inclusive` 的切片口径）：
        // 恰好等长放行，多 1 字节才 `Err`。
        let source = "<region>sample=a.wav\n";
        let exact = ParseLimits {
            max_line_bytes: source.len(),
            ..ParseLimits::default()
        };
        parse_text(source, &exact).expect("a line of exactly the cap is accepted");
        let one_less = ParseLimits {
            max_line_bytes: source.len() - 1,
            ..ParseLimits::default()
        };
        let error = parse_text(source, &one_less).expect_err("one byte past the cap");
        assert!(
            matches!(
                error,
                SfzError::LineTooLong { len, limit, .. }
                    if len == source.len() && limit == source.len() - 1
            ),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn the_macro_expansion_cap_boundary_is_exact() {
        // 每行替换次数同样是闭上界：`n` 次放行，第 `n + 1` 次才 `Err`。
        let mut table: MacroTable<'_> = MacroTable::new();
        table.insert("A", Cow::Borrowed("36"));
        let two = ParseLimits {
            max_macro_expansions_per_line: 2,
            ..ParseLimits::default()
        };
        let expanded = expand_macros(
            "$A$A",
            1,
            two,
            |name| table.get(name).map(|v| v.as_ref().to_string()),
            |_| {},
        )
        .expect("exactly the cap fits");
        assert_eq!(expanded, "3636");
        let error = expand_macros(
            "$A$A$A",
            1,
            two,
            |name| table.get(name).map(|v| v.as_ref().to_string()),
            |_| {},
        )
        .expect_err("one substitution past the cap");
        assert!(
            matches!(error, SfzError::MacroExpansionExceeded { limit: 2, .. }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn the_warning_cap_boundary_is_exact() {
        // 警告条数上限是闭上界（`n` 条实质告警全留，第 `n + 1` 条起被丢弃），
        // 且上限只对**实质**告警计数：截断标记另占一格（裁决 R46）。
        let limits = ParseLimits {
            max_warnings: 2,
            ..ParseLimits::default()
        };
        let instrument = parse_text("<x1>\n<x2>\n<x3>\n<region>sample=a.wav", &limits)
            .expect("unknown headers only warn");
        assert_eq!(
            instrument.warnings().len(),
            3,
            "two real warnings + one marker"
        );
        assert_eq!(
            instrument.warnings()[2],
            Warning::Truncated {
                kept: 2,
                dropped: 1
            }
        );
    }

    #[test]
    fn the_default_warning_cap_is_the_registered_number() {
        // 缺省上限是 DoS 防线的一部分：这里钉的是**字面**读数 256，而不是
        // `DEFAULT_MAX_WARNINGS` —— 用常量自比会让判据在常量被改时恒真，
        // 而「常量被改成 257」正是要防的那类改动。
        let mut text = String::new();
        for index in 0..512 {
            text.push_str(&format!("<x{index}>\n"));
        }
        let instrument = parse_text(&text, &ParseLimits::default()).expect("warns, never fails");
        // 字面读数：256 条**实质**告警 + 1 条截断标记（标记不计入上限，R46）。
        assert_eq!(
            instrument.warnings().len(),
            257,
            "the registered default warning cap plus the truncation marker"
        );
        assert_eq!(
            instrument.warnings().last(),
            Some(&Warning::Truncated {
                kept: 256,
                dropped: 512 - 256,
            })
        );
    }

    // ------------------------------------------------------------------
    // 第七批：此前「测试 0 引用」的诊断臂、公开自由函数与 `unlimited()` 配额
    // ------------------------------------------------------------------

    #[test]
    fn an_empty_header_name_is_reported_with_its_line() {
        // `<>` 是「有尖括号但没名字」：明确 `Err`，不是静默忽略。
        let error = parse_text("<>\n", &Default::default()).expect_err("empty header name");
        assert!(
            matches!(error, SfzError::EmptyHeaderName { line: 1 }),
            "unexpected verdict: {error:?}"
        );
        assert_eq!(error.to_string(), "line 1: empty header name");
    }

    #[test]
    fn an_unterminated_header_is_reported_verbatim() {
        // `<region` 没有闭合尖括号：错误载荷必须带**原文**（`truncate_for_error` 的口径）。
        let error = parse_text("<region\n", &Default::default()).expect_err("unterminated header");
        assert!(
            matches!(&error, SfzError::UnterminatedHeader { line: 1, .. }),
            "unexpected verdict: {error:?}"
        );
        assert_eq!(
            error.to_string(),
            "line 1: unterminated header in `<region`"
        );
    }

    #[test]
    fn a_macro_expansion_that_grows_the_line_is_reported() {
        // 宏展开把行撑过 `max_line_bytes` ⇒ 独立的 `MacroExpansionTooLong`
        // （与「原始行太长」的 `LineTooLong` 是**两个**不同的诊断）。
        let limits = ParseLimits {
            max_line_bytes: 23,
            ..ParseLimits::default()
        };
        let error = parse_text("#define $A 1234567890\n$A$A$A$A\n", &limits)
            .expect_err("the expansion exceeds the line cap");
        assert!(
            matches!(
                error,
                SfzError::MacroExpansionTooLong { line: 2, limit: 23 }
            ),
            "unexpected verdict: {error:?}"
        );
        // 原始行本身不长：换成 `LineTooLong` 会让这条判据变红。
        assert_eq!(
            error.to_string(),
            "line 2: macro expansion grew the line beyond 23 bytes"
        );
    }

    #[test]
    fn the_macro_expansion_length_cap_boundary_is_exact() {
        // 展开后的长度上限与原始行共用 `max_line_bytes`，且是**闭**上界：恰好 33 字节放行，
        // 44 字节才 `Err`。
        //
        // ⚠️ 两把尺子：`LineTooLong` 量的是 `split_inclusive('\n')` 的切片（**含**行尾换行），
        // 而这里量的是 `expand_macros` 拼出来的缓冲（**不含**换行 —— `run()` 传进去的行
        // 已经没有换行）。所以 `$A` = `12345678901`（11 字节）× 3 份 = 33 字节，
        // 而 `#define` 行按另一把尺子量是 23 字节。
        let limits = ParseLimits {
            max_line_bytes: 33,
            ..ParseLimits::default()
        };
        parse_text("#define $A 12345678901\n$A$A$A\n", &limits)
            .expect("an expansion of exactly the cap is accepted");
        let error = parse_text("#define $A 12345678901\n$A$A$A$A\n", &limits)
            .expect_err("one substitution past the cap");
        assert!(
            matches!(
                error,
                SfzError::MacroExpansionTooLong { line: 2, limit: 33 }
            ),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn parse_f32_rejects_non_finite_and_blank_input() {
        // 公开自由函数：空白 ⇒ `None`；非有限 ⇒ `None`（`is_finite` 是这条契约的全部）。
        assert_eq!(parse_f32(""), None);
        assert_eq!(parse_f32("   "), None);
        assert_eq!(parse_f32("1.5"), Some(1.5));
        assert_eq!(parse_f32("  -2 "), Some(-2.0));
        assert_eq!(parse_f32("inf"), None);
        assert_eq!(parse_f32("NaN"), None);
        assert_eq!(parse_f32("nope"), None);
    }

    #[test]
    fn parse_int_trims_and_rejects_junk() {
        assert_eq!(parse_int(""), None);
        assert_eq!(parse_int("7 7"), None, "an interior space is not a number");
        assert_eq!(parse_int(" 7"), Some(7));
        assert_eq!(
            parse_int("  7 "),
            Some(7),
            "leading and trailing space is trimmed"
        );
        assert_eq!(parse_int("-7"), Some(-7));
        assert_eq!(parse_int("7.0"), None);
    }

    #[test]
    fn the_unlimited_quota_set_lifts_every_limit() {
        // `unlimited()` 是给「已由调用方自己兜住上限」的场景用的公开入口：
        // 16 个字段必须是**逐字段**的全域，任何一个留下小值都会在那里变红。
        let unlimited = ParseLimits::unlimited();
        assert_eq!(unlimited.max_line_bytes, usize::MAX);
        assert_eq!(unlimited.max_regions, usize::MAX);
        assert_eq!(unlimited.max_curves, usize::MAX);
        assert_eq!(unlimited.max_effects, usize::MAX);
        assert_eq!(unlimited.max_midi_sections, usize::MAX);
        assert_eq!(unlimited.max_midi_opcodes, usize::MAX);
        assert_eq!(unlimited.max_opcodes_per_header, usize::MAX);
        assert_eq!(unlimited.max_defines, usize::MAX);
        assert_eq!(unlimited.max_macro_expansions_per_line, usize::MAX);
        assert_eq!(unlimited.max_source_bytes, usize::MAX);
        assert_eq!(unlimited.max_include_depth, usize::MAX);
        assert_eq!(unlimited.max_include_files, usize::MAX);
        assert_eq!(unlimited.max_glob_matches, usize::MAX);
        assert_eq!(unlimited.max_glob_depth, usize::MAX);
        assert_eq!(unlimited.max_glob_scanned, usize::MAX);
        assert_eq!(unlimited.max_warnings, usize::MAX);
        // 行为读数：默认配额会截断的警告条数，在 `unlimited()` 下全留。
        let mut text = String::new();
        for index in 0..300 {
            text.push_str(&format!("<x{index}>\n"));
        }
        let instrument = parse_text(&text, &unlimited).expect("unlimited accepts it");
        assert_eq!(instrument.warnings().len(), 300);
        // 并且 1 个 region 在 `unlimited()` 下必须放行（`max_regions` 留在小值会变红）。
        parse_text("<region>sample=a.wav", &unlimited).expect("one region fits");
    }

    // ------------------------------------------------------------------
    // 第八批：`max_opcodes_per_header` 的两把尺子、`max_regions` 的量法、
    //         10 个解析侧限额字段的「单独收回 ⇒ 自己的检查报错」
    // ------------------------------------------------------------------

    #[test]
    fn the_per_header_opcode_cap_counts_names_in_scopes_but_occurrences_in_sections() {
        // ⚠️ **同一个限额，两把尺子**：
        // - 继承链作用域（control / global / master / group / region）数**不同的名字**：
        //   `insert_opcode` 先 `!map.contains_key(name)` 再 `map.len() >= limit`，
        //   所以同一个名字重复写多少次都只占 1 个份额；
        // - 定义段（`<curve>` / `<effect>` / `<midi>`）数**每一次出现**：
        //   `curve_opcodes` / `effect_opcodes` 是先自增再比较，`<midi>` 直接数条目。
        let limits = ParseLimits {
            max_opcodes_per_header: 2,
            ..ParseLimits::default()
        };
        // 名字尺子：同一个名字重复 3 次 ⇒ 只占 1 个份额 ⇒ 放行。
        parse_text("<region>sample=a.wav a=1 a=2 a=3", &limits)
            .expect("three repeats of one name count once");
        // 名字尺子：第 3 个**不同**名字就 Err。
        let distinct = parse_text("<region>sample=a.wav a=1 b=2 c=3", &limits)
            .expect_err("three distinct names exceed the cap");
        assert!(
            matches!(
                distinct,
                SfzError::TooManyOpcodes {
                    scope: "region",
                    limit: 2
                }
            ),
            "unexpected verdict: {distinct:?}"
        );
        // 出现次数尺子：`<curve>` 的两条放行……
        parse_text("<curve>curve_index=7 v000=0", &limits).expect("two curve opcodes fit");
        // ……同一个点重复出现也**各算一条** ⇒ 第 3 条就 Err。
        let curve = parse_text("<curve>curve_index=7\nv000=0\nv000=0", &limits)
            .expect_err("every occurrence counts in <curve>");
        assert!(
            matches!(
                curve,
                SfzError::TooManyOpcodes {
                    scope: "curve",
                    limit: 2
                }
            ),
            "unexpected verdict: {curve:?}"
        );
        // `<effect>` 同理（重复的 `bus` 也计数）。
        let effect = parse_text("<effect>bus=main\nbus=main\nbus=main", &limits)
            .expect_err("every occurrence counts in <effect>");
        assert!(
            matches!(
                effect,
                SfzError::TooManyOpcodes {
                    scope: "effect",
                    limit: 2
                }
            ),
            "unexpected verdict: {effect:?}"
        );
    }

    #[test]
    fn the_region_cap_counts_built_regions_not_headers() {
        // `max_regions` 在**段头切换**时按 `self.regions.len()` 检查，而 `regions` 只收
        // **建成**的 region ⇒ 没有 `sample` 的段（丢弃 + `RegionWithoutSample` 警告）
        // 不占配额。这与「数段头」是两种口径。
        let limits = ParseLimits {
            max_regions: 1,
            ..ParseLimits::default()
        };
        let accepted = parse_text(
            "<region>key=1\n<region>key=2\n<region>sample=a.wav",
            &limits,
        )
        .expect("discarded regions do not consume the cap");
        assert_eq!(accepted.len(), 1);
        assert_eq!(
            accepted.warnings().len(),
            2,
            "both header-only regions warn"
        );
        let error = parse_text("<region>sample=a.wav\n<region>sample=b.wav", &limits)
            .expect_err("two built regions exceed the cap");
        assert!(
            matches!(error, SfzError::TooManyRegions { limit: 1 }),
            "unexpected verdict: {error:?}"
        );
    }

    #[test]
    fn every_parser_side_quota_field_is_wired_to_a_reachable_check() {
        // `unlimited()` 把 16 个字段都设成全域。逐字段把它**单独**收回一个小值，
        // 那个字段自己的检查点必须报错 —— 否则该字段就是死字段（配上全域也看不出来）。
        // 同一输入在 `unlimited()` 下必须放行（对照）。
        let full = ParseLimits::unlimited();

        let line = "<region>sample=a.wav\n";
        parse_text(line, &full).expect("unlimited accepts this line");
        let error = parse_text(
            line,
            &ParseLimits {
                max_line_bytes: 10,
                ..full
            },
        )
        .expect_err("line cap");
        assert!(
            matches!(error, SfzError::LineTooLong { limit: 10, .. }),
            "{error:?}"
        );

        let regions = "<region>sample=a.wav\n<region>sample=b.wav\n";
        parse_text(regions, &full).expect("unlimited accepts two regions");
        let error = parse_text(
            regions,
            &ParseLimits {
                max_regions: 1,
                ..full
            },
        )
        .expect_err("region cap");
        assert!(
            matches!(error, SfzError::TooManyRegions { limit: 1 }),
            "{error:?}"
        );

        let opcodes = "<region>sample=a.wav volume=-1\n";
        parse_text(opcodes, &full).expect("unlimited accepts two opcode names");
        let error = parse_text(
            opcodes,
            &ParseLimits {
                max_opcodes_per_header: 1,
                ..full
            },
        )
        .expect_err("opcode cap");
        assert!(
            matches!(error, SfzError::TooManyOpcodes { limit: 1, .. }),
            "{error:?}"
        );

        let defines = "#define $A 1\n#define $B 2\n";
        parse_text(defines, &full).expect("unlimited accepts two defines");
        let error = parse_text(
            defines,
            &ParseLimits {
                max_defines: 1,
                ..full
            },
        )
        .expect_err("define cap");
        assert!(
            matches!(error, SfzError::TooManyDefines { limit: 1 }),
            "{error:?}"
        );

        let macros = "#define $A 1\n$A$A\n";
        parse_text(macros, &full).expect("unlimited accepts two substitutions");
        let error = parse_text(
            macros,
            &ParseLimits {
                max_macro_expansions_per_line: 1,
                ..full
            },
        )
        .expect_err("substitution cap");
        assert!(
            matches!(error, SfzError::MacroExpansionExceeded { limit: 1, .. }),
            "{error:?}"
        );

        // `max_warnings` 的后果不是 `Err`，而是**保留条数**。
        let warnings = "<x1>\n<x2>\n<region>sample=a.wav";
        assert_eq!(
            parse_text(warnings, &full)
                .expect("unlimited keeps both warnings")
                .warnings()
                .len(),
            2
        );
        assert_eq!(
            parse_text(
                warnings,
                &ParseLimits {
                    max_warnings: 1,
                    ..full
                }
            )
            .expect("still parses")
            .warnings()
            .len(),
            2,
            "one real warning plus the truncation marker (R46)"
        );

        let curves =
            "<curve>curve_index=7 v000=0\n<curve>curve_index=8 v000=0\n<region>sample=a.wav";
        parse_text(curves, &full).expect("unlimited accepts two curves");
        let error = parse_text(
            curves,
            &ParseLimits {
                max_curves: 1,
                ..full
            },
        )
        .expect_err("curve cap");
        assert!(
            matches!(error, SfzError::TooManyCurves { limit: 1 }),
            "{error:?}"
        );

        let effects = "<effect>bus=main\n<effect>bus=main\n<region>sample=a.wav";
        parse_text(effects, &full).expect("unlimited accepts two effects");
        let error = parse_text(
            effects,
            &ParseLimits {
                max_effects: 1,
                ..full
            },
        )
        .expect_err("effect cap");
        assert!(
            matches!(error, SfzError::TooManyEffects { limit: 1 }),
            "{error:?}"
        );

        let midi = "<midi>cc1=1\n<midi>cc2=2";
        parse_text(midi, &full).expect("unlimited accepts two <midi> sections");
        let error = parse_text(
            midi,
            &ParseLimits {
                max_midi_sections: 1,
                ..full
            },
        )
        .expect_err("midi section cap");
        assert!(
            matches!(error, SfzError::TooManyMidiSections { limit: 1 }),
            "{error:?}"
        );
        let error = parse_text(
            midi,
            &ParseLimits {
                max_midi_opcodes: 1,
                ..full
            },
        )
        .expect_err("midi opcode budget");
        assert!(
            matches!(error, SfzError::TooManyMidiOpcodes { limit: 1 }),
            "{error:?}"
        );
    }

    // ------------------------------------------------------------------
    // 第十批（R46）：`Warning` 的 `Display` 黄金表 + 截断标记的载荷语义
    // ------------------------------------------------------------------

    /// `Warning` 黄金表的唯一来源：每个变体一条 `(告警值, 期望 Display 文案)`。
    ///
    /// R48：这张表**必须**与 `warning_arm` 的臂编号一一对应
    /// （由 `the_warning_golden_table_covers_every_arm_number` 守住）。
    fn warning_display_cases() -> [(Warning, &'static str); 16] {
        [
            (
                Warning::IgnoredHeader {
                    line: 7,
                    name: "sample".to_string(),
                },
                "line 7: unknown header `<sample>` ignored",
            ),
            (
                Warning::UndefinedMacro {
                    line: 8,
                    name: "NOPE".to_string(),
                },
                "line 8: undefined macro `$NOPE` kept verbatim",
            ),
            (
                Warning::IncludeIgnored { line: 9 },
                "line 9: `#include` ignored in plain-text mode",
            ),
            (
                Warning::RegionWithoutSample { line: 10 },
                "line 10: `<region>` without `sample` dropped",
            ),
            (
                Warning::UnknownDirective {
                    line: 11,
                    text: "bogus".to_string(),
                },
                "line 11: unknown directive `#bogus`",
            ),
            (
                Warning::MalformedDefine { line: 12 },
                "line 12: malformed `#define`",
            ),
            (
                Warning::MalformedSetCc {
                    line: 13,
                    opcode: "set_cc7".to_string(),
                    value: "abc".to_string(),
                },
                "line 13: `set_cc7` value `abc` is not an integer, declaration dropped",
            ),
            (
                Warning::Truncated {
                    kept: 256,
                    dropped: 3,
                },
                "warning list capped at 256: 3 warning(s) dropped",
            ),
            (
                Warning::ClampedModulationDepth {
                    line: 14,
                    opcode: "pan_oncc10".to_string(),
                    value: "200".to_string(),
                    clamped: "100".to_string(),
                },
                "line 14: `pan_oncc10` modulation depth 200 out of range, clamped to 100",
            ),
            (
                Warning::ClampedStaticValue {
                    line: 15,
                    opcode: "pan".to_string(),
                    value: "200".to_string(),
                    clamped: "100".to_string(),
                },
                "line 15: `pan` value 200 out of range, clamped to 100",
            ),
            (
                Warning::UnknownOpcode {
                    line: 16,
                    name: "frobnicate".to_string(),
                },
                "line 16: unknown opcode `frobnicate` ignored",
            ),
            (
                Warning::EffectNotProcessed {
                    line: 17,
                    bus: "aux2".to_string(),
                    kind: Some("reverb".to_string()),
                },
                "line 17: `<effect>` bus `aux2` type `reverb` declared but not processed (no DSP in this build)",
            ),
            (
                Warning::EffectSendWithoutBus { line: 18, bus: 2 },
                "line 18: `effect2` send declared but bus `fx2` has no `<effect>` declaration — the send goes nowhere",
            ),
            (
                Warning::EmptyRange {
                    line: 19,
                    region: 2,
                    detail: "velocity range: lovel=96 > hivel=64".to_string(),
                },
                "line 19: region 2 has empty velocity range: lovel=96 > hivel=64; the region can never match",
            ),
            (
                Warning::ModulationWithoutSecondFilter {
                    line: 20,
                    opcode: "cutoff2_cc112".to_string(),
                },
                "line 20: `cutoff2_cc112` has no effect because `cutoff2` is absent — the second filter is bypassed",
            ),
            (
                Warning::UnsupportedOpcode {
                    line: 21,
                    name: "var01_cutoff".to_string(),
                    feature: "ARIA varNN_* variable modulation",
                },
                "line 21: opcode `var01_cutoff` is recognized but not implemented (ARIA varNN_* variable modulation); ignored",
            ),
        ]
    }

    #[test]
    fn aria_var_is_consumed_and_bend_smooth_remains_unsupported() {
        // T-FIX-2012515：`varNN_*` 三个目标已实现 ⇒ 这里**不再**登记 unsupported；
        // `bend_smooth` 仍不在本单范围，必须继续逐名响亮登记。
        let text = "<region>sample=a.wav var01_cutoff=4800 var01_mod=mult var01_oncc1=1 \
                    var02_cutoff=9000 var02_mod=add var02_oncc1=1 bend_smooth=40";
        let instrument = parse_text(text, &ParseLimits::default()).expect("parse");
        assert_eq!(
            instrument.regions()[0].var_mods.len(),
            2,
            "两条 varNN 必须被消费成区域变量"
        );
        let warnings = instrument.warnings();
        let unsupported: std::collections::BTreeSet<&str> = warnings
            .iter()
            .filter_map(|warning| match warning {
                Warning::UnsupportedOpcode { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            unsupported,
            ["bend_smooth"].into_iter().collect(),
            "`bend_smooth` 必须仍逐名登记，varNN 不得再登记"
        );
        assert_eq!(warnings.len(), 1, "本夹具只应剩 `bend_smooth` 一条警告");
        assert!(
            warnings
                .iter()
                .all(|warning| !matches!(warning, Warning::UnknownOpcode { .. })),
            "已查规范页的拼写不得再落 generic UnknownOpcode: {warnings:?}"
        );
    }

    #[test]
    fn bare_pitch_is_a_tune_alias_and_is_consumed() {
        let instrument =
            parse_text("<region>sample=a.wav pitch=-1200", &ParseLimits::default()).expect("parse");
        assert_eq!(instrument.regions()[0].tune, -1200);
        assert!(
            instrument.warnings().is_empty(),
            "{:?}",
            instrument.warnings()
        );

        // 主名在场时主名胜，但别名拼写仍必须算“已消费”（⛔ 不许报未知）。
        let instrument = parse_text(
            "<region>sample=a.wav tune=50 pitch=-1200",
            &ParseLimits::default(),
        )
        .expect("parse");
        assert_eq!(instrument.regions()[0].tune, 50);
        assert!(
            instrument.warnings().is_empty(),
            "{:?}",
            instrument.warnings()
        );
    }

    #[test]
    fn every_warning_display_arm_is_pinned() {
        // R46：`Warning` 此前**没有** `Display`（`Debug` 是唯一渲染通道），现在逐臂钉住文案。
        // 新增变体会让 `impl Display for Warning` 的**无通配符** match 编译失败。
        let cases = warning_display_cases();
        assert_eq!(cases.len(), 16, "one case per variant");
        for (warning, expected) in cases {
            assert_eq!(format!("{warning}"), expected, "Display for {warning:?}");
        }
    }

    /// R48／R51 穷举探针：返回**臂编号**（`0..N`），**无通配符分支**。
    ///
    /// ⚠️ 本 `match` 必须保持**无通配符**：加一个 `_` 就会让 R48 失效
    ///（第十批 L6 实测「给探针加通配符 ⇒ 所有判据仍全绿」，见裁决 R51）。
    /// 新增变体时这里会**编译失败**（`error[E0004]`）；`impl Display for Warning`
    /// 的 `match` 是第二道同类保险。
    fn warning_arm(warning: &Warning) -> u8 {
        match warning {
            Warning::IgnoredHeader { .. } => 0,
            Warning::UndefinedMacro { .. } => 1,
            Warning::IncludeIgnored { .. } => 2,
            Warning::RegionWithoutSample { .. } => 3,
            Warning::UnknownDirective { .. } => 4,
            Warning::MalformedDefine { .. } => 5,
            Warning::MalformedSetCc { .. } => 6,
            Warning::Truncated { .. } => 7,
            Warning::ClampedModulationDepth { .. } => 8,
            Warning::ClampedStaticValue { .. } => 9,
            Warning::UnknownOpcode { .. } => 10,
            Warning::EffectNotProcessed { .. } => 11,
            Warning::EffectSendWithoutBus { .. } => 12,
            Warning::EmptyRange { .. } => 13,
            Warning::ModulationWithoutSecondFilter { .. } => 14,
            Warning::UnsupportedOpcode { .. } => 15,
        }
    }

    #[test]
    fn the_warning_golden_table_covers_every_arm_number() {
        // 表缺一臂 ⇒ 序列变短 ⇒ 红；表里出现重复臂 ⇒ 序列有重复 ⇒ 红。
        let cases = warning_display_cases();
        let arms: Vec<u8> = cases.iter().map(|(w, _)| warning_arm(w)).collect();
        assert_eq!(arms, (0..cases.len() as u8).collect::<Vec<u8>>());
        // ⭐ R183 判据内红臂（⚠️ R160：本表是**定长数组** ⇒ 只能**替换**，⛔ 不能增删）。
        // **内部**把一个位置换成**下一个**位置的值 ⇒ 臂序列出现重复/缺号 ⇒ 必须拒绝。
        let mut holed = cases.clone();
        holed[1] = cases[2].clone();
        let holed_arms: Vec<u8> = holed.iter().map(|(w, _)| warning_arm(w)).collect();
        assert_ne!(
            holed_arms,
            (0..holed_arms.len() as u8).collect::<Vec<u8>>(),
            "red arm: an interior duplicated arm must be rejected"
        );
        // 绿对照：**同值替换**（`cases[3]` 换成它自己）⇒ 序列不变 ⇒ 比较仍然接受
        // （证明上面的红不是"随便改一处就红"）。
        let mut same = cases.clone();
        same[3] = cases[3].clone();
        let same_arms: Vec<u8> = same.iter().map(|(w, _)| warning_arm(w)).collect();
        assert_eq!(
            same_arms,
            (0..same_arms.len() as u8).collect::<Vec<u8>>(),
            "green arm: a same-value replacement must still be accepted"
        );
    }

    #[test]
    fn a_full_warning_list_gets_exactly_one_marker_with_accurate_counts() {
        // R46：撞破上限时**必须**收到一条带载荷的 `Warning::Truncated`，而且**只有一条**；
        // `kept` 是保留的**实质**告警数，`dropped` 随每次丢弃累计。
        let limits = ParseLimits {
            max_warnings: 1,
            ..ParseLimits::default()
        };
        let instrument = parse_text("<x1>\n<x2>\n<x3>\n<x4>\n<region>sample=a.wav", &limits)
            .expect("warning-only input");
        let warnings = instrument.warnings();
        assert_eq!(warnings.len(), 2, "one real warning + one marker");
        assert_eq!(
            warnings[0],
            Warning::IgnoredHeader {
                line: 1,
                name: "x1".to_string()
            }
        );
        assert_eq!(
            warnings[1],
            Warning::Truncated {
                kept: 1,
                dropped: 3
            }
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| matches!(warning, Warning::Truncated { .. }))
                .count(),
            1,
            "the marker must not be duplicated"
        );
        assert_eq!(
            warnings[1].to_string(),
            "warning list capped at 1: 3 warning(s) dropped"
        );
    }

    #[test]
    fn the_truncation_marker_is_absent_until_the_cap_is_hit() {
        let fits = ParseLimits {
            max_warnings: 4,
            ..ParseLimits::default()
        };
        let instrument = parse_text("<x1>\n<x2>\n<x3>\n<region>sample=a.wav", &fits)
            .expect("warning-only input");
        assert_eq!(instrument.warnings().len(), 3);
        assert!(
            instrument
                .warnings()
                .iter()
                .all(|warning| !matches!(warning, Warning::Truncated { .. })),
            "no marker while the list still fits"
        );
        // 上限为 0：第一条实质告警就被丢弃 ⇒ 表里**只有**标记。
        let zero = ParseLimits {
            max_warnings: 0,
            ..ParseLimits::default()
        };
        let instrument =
            parse_text("<x1>\n<region>sample=a.wav", &zero).expect("warning-only input");
        assert_eq!(
            instrument.warnings().to_vec(),
            vec![Warning::Truncated {
                kept: 0,
                dropped: 1
            }]
        );
    }

    #[test]
    fn warning_equality_discriminates_different_values() {
        // R58：`assert_eq!(instrument.warnings().to_vec(), vec![...])` 依赖 `Warning` 的 `==`；
        // 削弱它会让那批判据一起变空。这里在**同一个 `==`** 上给反向断言。
        // ⚠️ **自反性（两侧都是字面量、构造上相等 ⇒ 恒真）**：⛔ 不是证据。
        // 本条判据的牙全在下面的 `assert_ne!`（同一变体、不同载荷 ⇒ R69 的真探针）。
        assert_eq!(
            Warning::Truncated {
                kept: 1,
                dropped: 1
            },
            Warning::Truncated {
                kept: 1,
                dropped: 1
            }
        );
        assert_ne!(
            Warning::Truncated {
                kept: 1,
                dropped: 1
            },
            Warning::Truncated {
                kept: 1,
                dropped: 2
            },
            "the payload participates in equality"
        );
        // ⚠️ **判别式探针（假探针）**：`==` 先比变体判别式，所以这一条只证明「不同变体不等」，
        // **不**证明载荷参与比较（R58 的 `assert_ne!(Ok(()), Err(_))` 同形）。保留它，
        // 但**不能**把它算作载荷有牙的证据。
        assert_ne!(
            Warning::IncludeIgnored { line: 1 },
            Warning::RegionWithoutSample { line: 1 },
            "different variants differ (discriminant probe, not a payload probe)"
        );
        // ✅ 真探针（**同一变体、不同载荷**）—— 载荷参与比较的**唯一**证据：
        assert_ne!(
            Warning::IncludeIgnored { line: 1 },
            Warning::IncludeIgnored { line: 2 },
            "the line participates in equality"
        );
        assert_ne!(
            Warning::MalformedSetCc {
                line: 1,
                opcode: String::from("set_cc7"),
                value: String::from("1")
            },
            Warning::MalformedSetCc {
                line: 1,
                opcode: String::from("set_cc7"),
                value: String::from("2")
            },
            "the value payload participates in equality"
        );
        assert_ne!(
            Warning::IgnoredHeader {
                line: 1,
                name: String::from("sample")
            },
            Warning::IgnoredHeader {
                line: 1,
                name: String::from("other")
            },
            "the name payload participates in equality"
        );
    }

    #[test]
    fn the_truncation_counter_accumulates_across_many_drops() {
        // `dropped` 是**累计**数：上限 1 ＋ 10 条告警 ⇒ 1 条实质 ＋ 标记 `{ kept: 1, dropped: 9 }`；
        // 而且标记**恒为一条**（不随每次丢弃增长）。
        let limits = ParseLimits {
            max_warnings: 1,
            ..ParseLimits::default()
        };
        let mut text = String::new();
        for index in 0..10 {
            text.push_str(&format!("<x{index}>\n"));
        }
        text.push_str("<region>sample=a.wav\n");
        let instrument = parse_text(&text, &limits).expect("warning-only input");
        let warnings = instrument.warnings();
        assert_eq!(warnings.len(), 2, "one real warning + one marker");
        assert_eq!(
            warnings[1],
            Warning::Truncated {
                kept: 1,
                dropped: 9
            }
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| matches!(warning, Warning::Truncated { .. }))
                .count(),
            1,
            "the marker never grows into several entries"
        );

        // 恰好 n 条**不**出现标记（边界在「第 n + 1 条」上）。
        let exact = ParseLimits {
            max_warnings: 2,
            ..ParseLimits::default()
        };
        let instrument =
            parse_text("<x1>\n<x2>\n<region>sample=a.wav\n", &exact).expect("warning-only input");
        assert_eq!(instrument.warnings().len(), 2);
        assert!(
            instrument
                .warnings()
                .iter()
                .all(|warning| !matches!(warning, Warning::Truncated { .. }))
        );
    }

    #[test]
    fn every_parser_side_quota_at_zero_fires_its_own_check() {
        // 第十一批的延伸：把每个限额**调到极小（0）**，逐字段钉住可观测后果。
        // 0 是最极端的一侧（「关闭这一面的全部输入」），与第八批的「小值」层互补。
        let error = parse_text(
            "<region>sample=a.wav",
            &ParseLimits {
                max_line_bytes: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("line cap 0");
        assert!(
            matches!(error, SfzError::LineTooLong { limit: 0, .. }),
            "{error:?}"
        );

        let error = parse_text(
            "<region>sample=a.wav",
            &ParseLimits {
                max_regions: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("region cap 0");
        assert!(
            matches!(error, SfzError::TooManyRegions { limit: 0 }),
            "{error:?}"
        );

        let error = parse_text(
            "<region>sample=a.wav",
            &ParseLimits {
                max_opcodes_per_header: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("opcode cap 0");
        assert!(
            matches!(error, SfzError::TooManyOpcodes { limit: 0, .. }),
            "{error:?}"
        );

        let error = parse_text(
            "#define $A 1",
            &ParseLimits {
                max_defines: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("define cap 0");
        assert!(
            matches!(error, SfzError::TooManyDefines { limit: 0 }),
            "{error:?}"
        );

        let error = parse_text(
            "#define $A 1\n$A",
            &ParseLimits {
                max_macro_expansions_per_line: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("substitution cap 0");
        assert!(
            matches!(error, SfzError::MacroExpansionExceeded { limit: 0, .. }),
            "{error:?}"
        );

        let error = parse_text(
            "<curve>curve_index=7 v000=0",
            &ParseLimits {
                max_curves: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("curve cap 0");
        assert!(
            matches!(error, SfzError::TooManyCurves { limit: 0 }),
            "{error:?}"
        );

        let error = parse_text(
            "<effect>bus=main",
            &ParseLimits {
                max_effects: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("effect cap 0");
        assert!(
            matches!(error, SfzError::TooManyEffects { limit: 0 }),
            "{error:?}"
        );

        let error = parse_text(
            "<midi>",
            &ParseLimits {
                max_midi_sections: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("midi section cap 0");
        assert!(
            matches!(error, SfzError::TooManyMidiSections { limit: 0 }),
            "{error:?}"
        );

        let error = parse_text(
            "<midi>cc1=1",
            &ParseLimits {
                max_midi_opcodes: 0,
                ..ParseLimits::default()
            },
        )
        .expect_err("midi opcode budget 0");
        assert!(
            matches!(error, SfzError::TooManyMidiOpcodes { limit: 0 }),
            "{error:?}"
        );

        // `max_warnings = 0`：不是 `Err`，而是「一条实质告警都不留 + 标记」。
        let instrument = parse_text(
            "<x1>\n<region>sample=a.wav",
            &ParseLimits {
                max_warnings: 0,
                ..ParseLimits::default()
            },
        )
        .expect("warnings never fail the parse");
        assert_eq!(
            instrument.warnings().to_vec(),
            vec![Warning::Truncated {
                kept: 0,
                dropped: 1
            }]
        );
    }

    #[test]
    fn the_truncation_display_renders_the_payload_ends() {
        // R48 的约束：`warning_display_cases()` 是**每臂一行**（臂编号断言要求序列恰为
        // `0..N`），所以同一条 `Truncated` 的**边界文案**只能放在另一条判据里 ——
        // 否则表里出现重复臂编号，`the_warning_golden_table_covers_every_arm_number`
        // 会（正确地）变红。
        //
        // R60（跨平台）：取值刻意**避开** `usize::MAX`（宽度随平台变），
        // 用 32 位也放得下的字面量，因此期望文案与平台无关。
        assert_eq!(
            Warning::Truncated {
                kept: 0,
                dropped: 0
            }
            .to_string(),
            "warning list capped at 0: 0 warning(s) dropped"
        );
        assert_eq!(
            Warning::Truncated {
                kept: 1,
                dropped: 9
            }
            .to_string(),
            "warning list capped at 1: 9 warning(s) dropped"
        );
        assert_eq!(
            Warning::Truncated {
                kept: 1_000_000_000,
                dropped: 4_294_967_295
            }
            .to_string(),
            "warning list capped at 1000000000: 4294967295 warning(s) dropped"
        );
    }

    #[test]
    fn the_warning_display_renders_degenerate_payloads() {
        // R72 的延伸：黄金表**每臂一行**（臂编号断言要求），所以「同一臂的**退化载荷**」
        // 的渲染必须另立判据 —— 与 `Truncated` 的边界文案同一条纪律。
        // 前两条**可达**（直接用 `parse_text` 产出 ⇒ 同时证明可达性）：
        let instrument = parse_text("#\n<region>sample=a.wav\n", &ParseLimits::default())
            .expect("warnings only");
        assert_eq!(
            instrument.warnings()[0].to_string(),
            "line 1: unknown directive `#`"
        );
        let instrument = parse_text(
            "<control>set_cc7=\n<region>sample=a.wav\n",
            &ParseLimits::default(),
        )
        .expect("warnings only");
        assert_eq!(
            instrument.warnings()[0].to_string(),
            "line 1: `set_cc7` value `` is not an integer, declaration dropped"
        );
        // 后两条**不可达**，只能手工构造（原因逐条登记在下面）：
        assert_eq!(
            Warning::IgnoredHeader {
                line: 1,
                name: String::new()
            }
            .to_string(),
            "line 1: unknown header `<>` ignored"
        );
        assert_eq!(
            Warning::UndefinedMacro {
                line: 2,
                name: String::new()
            }
            .to_string(),
            "line 2: undefined macro `$` kept verbatim"
        );
        // ⭐ 登记：空段头名走的是**硬错误**，不是 `IgnoredHeader` ⇒ 上面那一条不可达。
        let error = parse_text("<>\n<region>sample=a.wav\n", &ParseLimits::default())
            .expect_err("an empty header name is a hard error");
        assert!(
            matches!(error, SfzError::EmptyHeaderName { line: 1 }),
            "{error:?}"
        );
    }

    #[test]
    fn every_parser_side_quota_is_exact_at_its_limit() {
        // 中间值：**恰好等于限额 ⇒ 通过**，**限额 + 1 ⇒ 报错**（与两端互补）。
        // `"<region>sample=a\n"` 是 17 字节（含换行；`split_inclusive` 的切片把换行算在内）。
        let limits = ParseLimits {
            max_line_bytes: 17,
            ..ParseLimits::default()
        };
        assert!(
            parse_text("<region>sample=a\n", &limits).is_ok(),
            "17 bytes == limit"
        );
        let error = parse_text("<region>sample=ab\n", &limits).expect_err("18 bytes");
        assert!(
            matches!(error, SfzError::LineTooLong { limit: 17, .. }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_regions: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<region>sample=a.wav\n", &limits).is_ok());
        let error = parse_text("<region>sample=a.wav\n<region>sample=b.wav\n", &limits)
            .expect_err("two regions");
        assert!(
            matches!(error, SfzError::TooManyRegions { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_opcodes_per_header: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<region>sample=a.wav\n", &limits).is_ok());
        let error =
            parse_text("<region>sample=a.wav volume=-1\n", &limits).expect_err("two opcodes");
        assert!(
            matches!(error, SfzError::TooManyOpcodes { limit: 1, .. }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_defines: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("#define $A 1\n", &limits).is_ok());
        let error = parse_text("#define $A 1\n#define $B 2\n", &limits).expect_err("two defines");
        assert!(
            matches!(error, SfzError::TooManyDefines { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_macro_expansions_per_line: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("#define $A 1\n$A\n", &limits).is_ok());
        let error = parse_text("#define $A 1\n$A$A\n", &limits).expect_err("two substitutions");
        assert!(
            matches!(error, SfzError::MacroExpansionExceeded { limit: 1, .. }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_curves: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<curve>curve_index=7 v000=0\n", &limits).is_ok());
        let error = parse_text(
            "<curve>curve_index=7 v000=0\n<curve>curve_index=8 v000=0\n",
            &limits,
        )
        .expect_err("two curves");
        assert!(
            matches!(error, SfzError::TooManyCurves { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_effects: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<effect>bus=main\n", &limits).is_ok());
        let error =
            parse_text("<effect>bus=main\n<effect>bus=main\n", &limits).expect_err("two effects");
        assert!(
            matches!(error, SfzError::TooManyEffects { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_midi_sections: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<midi>\n", &limits).is_ok());
        let error = parse_text("<midi>\n<midi>\n", &limits).expect_err("two midi sections");
        assert!(
            matches!(error, SfzError::TooManyMidiSections { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_midi_opcodes: 1,
            ..ParseLimits::default()
        };
        assert!(parse_text("<midi>cc1=1\n", &limits).is_ok());
        let error = parse_text("<midi>cc1=1 cc2=2\n", &limits).expect_err("two midi opcodes");
        assert!(
            matches!(error, SfzError::TooManyMidiOpcodes { limit: 1 }),
            "{error:?}"
        );

        let limits = ParseLimits {
            max_warnings: 1,
            ..ParseLimits::default()
        };
        let instrument = parse_text("<x1>\n<region>sample=a.wav\n", &limits).expect("one warning");
        assert_eq!(
            instrument.warnings().len(),
            1,
            "exactly at the limit ⇒ no marker"
        );
        let instrument =
            parse_text("<x1>\n<x2>\n<region>sample=a.wav\n", &limits).expect("two warnings");
        assert_eq!(
            instrument.warnings().to_vec(),
            vec![
                Warning::IgnoredHeader {
                    line: 1,
                    name: String::from("x1")
                },
                Warning::Truncated {
                    kept: 1,
                    dropped: 1
                }
            ]
        );
    }

    #[test]
    fn the_default_limits_are_pinned_by_literals() {
        // R86／R78①：`ParseLimits::default()` 的 16 个值此前只有**行为层**覆盖（第八批），
        // 没有判据把它们逐个钉成**字面量**。这里给字面表（⛔ 不用常量自比）。
        let limits = ParseLimits::default();
        assert_eq!(limits.max_line_bytes, 65_536, "max_line_bytes");
        assert_eq!(limits.max_regions, 65_536, "max_regions");
        assert_eq!(
            limits.max_opcodes_per_header, 4_096,
            "max_opcodes_per_header"
        );
        assert_eq!(limits.max_defines, 4_096, "max_defines");
        assert_eq!(
            limits.max_macro_expansions_per_line, 64,
            "max_macro_expansions_per_line"
        );
        assert_eq!(limits.max_source_bytes, 16_777_216, "max_source_bytes");
        assert_eq!(limits.max_include_bytes, 67_108_864, "max_include_bytes");
        assert_eq!(limits.max_include_depth, 16, "max_include_depth");
        assert_eq!(limits.max_include_files, 1_024, "max_include_files");
        assert_eq!(limits.max_glob_matches, 4_096, "max_glob_matches");
        assert_eq!(limits.max_glob_depth, 16, "max_glob_depth");
        assert_eq!(limits.max_glob_scanned, 65_536, "max_glob_scanned");
        assert_eq!(limits.max_warnings, 256, "max_warnings");
        assert_eq!(limits.max_curves, 4_096, "max_curves");
        assert_eq!(limits.max_effects, 4_096, "max_effects");
        assert_eq!(limits.max_midi_sections, 4_096, "max_midi_sections");
        assert_eq!(limits.max_midi_opcodes, 4_096, "max_midi_opcodes");
        // ⭐ **R86 的第二个合法状态**：`unlimited()` 与 `default()` 必须**不同**
        // （同类型、不同载荷 ⇒ R69 的真探针），否则"测试专用无限制状态"就与缺省混同。
        assert_ne!(
            limits,
            ParseLimits::unlimited(),
            "default and unlimited differ"
        );
        assert!(ParseLimits::unlimited().max_regions > limits.max_regions);
    }

    #[test]
    fn the_error_payload_truncation_boundary_is_exact() {
        // R72 的延伸：`truncate_for_error` 有 **7 处产线调用**、此前 **0 条判据**
        // （黄金表用的是 1 字节载荷 "s"，永远走不到截断分支）。
        // 边界：`<= 96` 字节原样；`> 96` 截到 96 字节 + `…`；多字节字符跨在 96 上时
        // **回退到字符边界**（宁可少留几个字节，也不切出半个 UTF-8 字符）。
        let exact = "a".repeat(96);
        assert_eq!(
            truncate_for_error(&exact),
            exact,
            "exactly 96 bytes is verbatim"
        );

        let over = "a".repeat(97);
        let truncated = truncate_for_error(&over);
        assert_eq!(truncated, format!("{}…", "a".repeat(96)));
        assert_eq!(truncated.len(), 96 + "…".len());
        assert_eq!(truncated.chars().filter(|c| *c == '…').count(), 1);

        // 多字节边界：95 个 ASCII + 1 个 3 字节字符（共 98 字节）⇒ 96 落在该字符中间
        // ⇒ 回退到 95 ⇒ 保留 95 字节 + `…`（比上限少 1 字节，但仍是合法 UTF-8）。
        let straddling = format!("{}{}", "a".repeat(95), "€");
        let truncated = truncate_for_error(&straddling);
        assert_eq!(truncated, format!("{}…", "a".repeat(95)));
        assert_eq!(truncated.len(), 95 + "…".len());
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());

        // **可达性**：超长 `set_ccN` 取值的告警文本里真的出现这个省略号。
        let long_value = "1".repeat(200);
        let text = format!("<control>set_cc7={long_value}\n<region>sample=a.wav\n");
        let instrument = parse_text(&text, &ParseLimits::default()).expect("warnings only");
        let rendered = instrument.warnings()[0].to_string();
        assert!(
            rendered.contains(&format!("`{}…`", "1".repeat(96))),
            "{rendered}"
        );
    }
    /// T-FIX-2006227：`param1`..`param4` 在 `<effect>` 段里被建模，不再当未知 opcode 静默忽略。
    #[test]
    fn effect_paramn_opcodes_are_modeled() {
        let instrument = parse_text(
            "<effect> bus=fx1 type=reverb param1=0.8 param2=0.3 param3=0.1 param4=0.6\n\
             <region> sample=a.wav",
            &ParseLimits::default(),
        )
        .expect("paramN 必须被建模，不是拒载");
        let effect = instrument.effects().first().expect("一条效果声明");
        assert_eq!(effect.param(1), Some(0.8));
        assert_eq!(effect.param(2), Some(0.3));
        assert_eq!(effect.param(3), Some(0.1));
        assert_eq!(effect.param(4), Some(0.6));
    }
}
