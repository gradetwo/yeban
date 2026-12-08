//! 离线母带渲染调度器 [ROAD-M4-004] [ROAD-M4-005] [ARCH-DET-002]。
//!
//! ## 这一层做什么
//!
//! 把 `yeban_model::RoutingGraph` 编译成一份**分层执行计划**, 然后逐块渲染:
//!
//! 1. **按拓扑层级并行**: 同一层内的节点互不依赖, 用 Rayon 的工作窃取池并行渲染
//!    ([ROAD-M4-004] "基于 RoutingGraph 的无环有向图拓扑排序, 按音轨依赖层级生成
//!    并行工作单元");
//! 2. **汇聚确定性串行归约**: 每个总线节点的入边贡献**先按
//!    `(source_node EntityId, edge_id)` 字典序排成固定顺序**, 再单线程串行累加
//!    ([ARCH-DET-002])。归约核在 [`crate::sum`], 顺序推导也在那里 —— 这一层不
//!    自己实现求和;
//! 3. **PDC 相位对齐**: 每条边的补偿延迟来自 [`crate::pdc`] 的关键路径分析, 在
//!    进入总线求和前插入延迟线 ([ARCH-PDC-001])。
//!
//! ## 为什么归档顺序与线程数无关
//!
//! 每个节点缓冲写在自己的槽位里, 槽位索引由"层号 + EntityId 字典序"唯一决定
//! (因此每层在槽数组里是**连续区间**, `par_iter_mut` 才能给出互不重叠的可变借用)。
//! 线程只决定"谁先算完", 而 **bus 的求和顺序在读的是预先排好的 `incoming` 列表**,
//! 与完成时刻无关。所以:
//!
//! ```text
//! 同一输入 + 任意线程数 (1 / 2 / 4 / 8)  =>  输出缓冲逐位相同
//! ```
//!
//! 这正是 `tests::output_is_bit_identical_across_thread_counts` 钉住的判据。
//! 把它改坏的办法只有一种 —— 让归约按"完成顺序"进行 (例如把 `par_iter` 的结果
//! 边收集边累加)。那种改法会让该判据变红; 注入记录见
//! `docs/ledger/render-master-notes.md` §6。
//!
//! ## 样本源是注入的, 不是内建的
//!
//! 本 crate **不依赖 `yeban-engine`** (避免与实时引擎线争同一个 crate)。渲染器只
//! 认识 [`AudioSource`] 这个 trait; 测试用合成信号源, 产品侧由 engine 线提供实现。
//! 代价与待办见 notes 的 `needs`。
//!
//! ## 边界（这次没有证明什么）
//!
//! - 所有节点缓冲声道数一致 (`RenderOptions::channels`); 单声道源需要自己复制到
//!   各声道。真正的 per-node 声道布局不在本切片内。
//! - 只渲染**能到达 Master** 的子图; 悬挂节点被剪掉 (这也会让"不需要的源"不必注册)。
//! - 侧链 (`RoutingKind::Sidechain`) **不是音频边**: 它是"键输入"的数据形态, 而本切片
//!   还没有任何检波器/键输入消费面 ([`crate::inserts`] 的压缩器检波器只读**自己**的
//!   输入)。因此侧链边**不进**可达性、PDC、分层或入边归约 —— 它对目的节点的可闻输出
//!   贡献**恰好 0**（任务单 `#337`；修前它被当成普通音频边求和, 平行时 +6.0206 dB）。
//!   侧链边在路由图里仍然**合法**, 保留为"声明了、但尚未求值"的键输入。
//! - 渲染失败时并行收集的是"某一个"错误, 不承诺是哪一个 (成功路径的确定性不受影响)。
//! - **插入链** (`crate::inserts`) 给**每个**节点挂 —— 包括**主总线**（任务单 `#173`
//!   起; 此前主总线刻意是 `None`）, 且只支持立体声
//!   (`channels != 2` + 非空链 ⇒ [`RenderError::UnsupportedInsertChannels`])。
//!   紧接在**求和之后**处理（源节点是"声源之后"）; 顺序差异见该模块头 §2。
//!   ⚠ 实时引擎的**主总线**插入是"下混成单声道 → 链 → 复制两路"（裁决 (甲)）,
//!   离线是真立体声 ⇒ 两边的**宽度/尾巴形状**有差异（与 `#155`/`#158` 同族）。
//! - **输出级**（[`OutputStage`]，任务单 `#296` / B2）：插入链**之后**、母线求和**之前**
//!   的一级。`#296` 让**总线节点**有推子（`TrackVolume`）、**主总线**有声相；B2 再把
//!   **总线**的静态声相 / `TrackPan` 自动化 / `mute` / `solo` 接到同一级（`mute`/`solo`
//!   由调用方折算进静态 `gain`，输出级只乘 0/1 与推子）。主总线的 `TrackPan` 自动化
//!   仍由调用方在执行之后乘（主总线是终端节点）；主总线的**推子**不在这一级 ——
//!   它走下面的输入级。其它节点是恒等输出级 ⇒
//!   `render_node` 的最后一级一个样本都不碰（零默认回归）。
//! - **输入级**（[`InputStage`]，母带链序修复）：输入端求和**之后**、插入链**之前**
//!   的一级增益。主总线推子（静态值 + `TrackVolume` 自动化）挂在这里 ⇒ 主总线
//!   插入链（含限幅器）在推子**之后**处理，限幅器是母带链最后一环。此前推子只能
//!   在 `execute` 之后由调用方乘（限幅器在前、推子在后 ⇒ 推过 0 dB 必削波）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;
use sha2::{Digest, Sha256};
use yeban_model::{EntityId, RoutingEdge, RoutingGraph, RoutingKind, TrackV3};

use crate::automation::{
    AUTOMATION_BLOCK_SIZE, DeviceParamAutomation, SendGainAutomation, TrackGainAutomation,
    TrackPanAutomation, centered_pan_gains,
};
use crate::inserts::{InsertChain, InsertRuntime};
use crate::pdc::{self, DelayLine, PdcError};
use crate::sum;

/// [ARCH-DET-001] 规定的统一处理块大小: **128 采样点**。
///
/// 规范把"固定统一处理块大小 (128 采样点)"列为 L1 位级一致的**前提条件**之一,
/// 而不仅仅是性能选择: 块大小变了, 参数平滑与延迟线的时间量化就变了。
pub const L1_BLOCK_SIZE: usize = 128;

/// 缺省工作线程数：可用并行度（Nightfall v1，Wang 2026-11-01 定：离线渲染缺省改多线程）。
/// 显式 `threads` 仍优先；取不到并行度时退回 1 线程。
fn default_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// 按线程数缓存 Rayon 线程池，避免每次 `RenderPlan::execute` 反复拉起/销毁 OS 线程。
/// 构建线程池期间不持锁，防止并发或嵌套调用互相阻塞。
fn cached_thread_pool(thread_count: usize) -> Result<Arc<rayon::ThreadPool>, RenderError> {
    static POOL_CACHE: OnceLock<Mutex<BTreeMap<usize, Arc<rayon::ThreadPool>>>> = OnceLock::new();
    let cache = POOL_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pool) = guard.get(&thread_count) {
            return Ok(Arc::clone(pool));
        }
    }
    let built = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(thread_count)
            .build()
            .map_err(|error| RenderError::ThreadPool(error.to_string()))?,
    );
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = guard.entry(thread_count).or_insert(built);
    Ok(Arc::clone(entry))
}

/// 渲染选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderOptions {
    /// 处理块大小 (帧)。默认 [`L1_BLOCK_SIZE`]。
    pub block_size: usize,
    /// 工作线程数。`None` = 缺省多线程（可用并行度，与 Rayon 不设 `num_threads`
    /// 时的缺省一致）。
    pub threads: Option<usize>,
    /// 确定性随机种子 ([ARCH-DET-001] "固定种子 PRNG")。渲染器自身不使用熵源;
    /// 它把种子透传给样本源 (抖动/噪声必须由它派生)。
    pub seed: u64,
    /// 声道数。
    pub channels: usize,
    /// 总帧数（**输出**帧数：从 [`Self::start_frame`] 起要渲染的帧数）。
    pub frames: u64,
    /// ⭐ 第五份报告 B-1：渲染起点（绝对帧）。`0` = 从头渲染（旧行为
    /// 逐位不变）；大于 0 时 `execute` 先把每个音源 `seek_to` 到该帧，
    /// 再从该帧起按块渲染，输出缓冲只按 [`Self::frames`] 分配 ——
    /// **真区间渲染**，不再先渲全程再切。
    ///
    /// 跨起点音符语义（诚实登记）：跨过起点的音符由**内置引擎音源**
    /// 预滚追补（从该音符起点内部渲染到区间起点、丢弃输出），声部
    /// 状态与全程渲染在起点处一致 ⇒ 区间产物与全程同段一致；起点前
    /// **已结束**音符的释放尾、效果尾音不带入，图内延迟线与平滑器
    /// 在区间起点按复位状态起步，宿主插件音源仍是冷启动（其内部
    /// 状态无预滚通路）。自动化按绝对帧读曲线，读数位置正确。
    pub start_frame: u64,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
}

impl Default for RenderOptions {
    /// L1 契约要求的默认配置: 128 帧块、无额外熵源。
    fn default() -> Self {
        Self {
            block_size: L1_BLOCK_SIZE,
            threads: None,
            seed: 0,
            channels: 2,
            frames: 0,
            start_frame: 0,
            sample_rate: 48_000,
        }
    }
}

impl RenderOptions {
    /// 按 [ARCH-DET-001] 的 L1 条件构造: 固定 128 帧块 + 调用方给定的固定种子。
    #[must_use]
    pub const fn l1(frames: u64, channels: usize, sample_rate: u32, seed: u64) -> Self {
        Self {
            block_size: L1_BLOCK_SIZE,
            threads: None,
            seed,
            channels,
            frames,
            start_frame: 0,
            sample_rate,
        }
    }

    /// 只用指定的线程数跑 (判据用: 1/2/4/8 线程必须逐位相同)。
    #[must_use]
    pub const fn with_threads(mut self, threads: usize) -> Self {
        self.threads = Some(threads);
        self
    }
}

/// 传给样本源的一块上下文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockContext {
    /// 块序号 (从 0 开始)。
    pub block_index: u64,
    /// 本块第一帧在整条时间轴上的位置。
    pub first_frame: u64,
    /// 本块的帧数 (最后一块可能不足 `block_size`)。
    pub frames: usize,
    /// 声道数。
    pub channels: usize,
    /// 采样率。
    pub sample_rate: u32,
    /// 工程级确定性种子。
    pub seed: u64,
}

impl BlockContext {
    /// 本块需要写入的交错样本个数 (`frames * channels`)。
    #[must_use]
    pub const fn width(&self) -> usize {
        self.frames * self.channels
    }
}

/// "每轨道样本源"的注入抽象。
///
/// 实现必须做到: 对同一 `(context, 调用序列)` 给出**逐位相同**的输出 —— 否则
/// L1 bit-exact 在源这一层就已经破了, 渲染器再怎么确定也救不回来。
///
/// ## 为什么同时要求 `Send + Sync`
///
/// 层内并行时, 每个任务既要写自己的节点, 又要**只读**地看已完成节点的缓冲。
/// 而"已完成节点"的只读视图里包含源对象, 所以 `&[NodeState]` 要被判为 `Send`,
/// 就必须 `NodeState: Sync`, 也就必须 `dyn AudioSource: Sync`。
///
/// 这条约束顺带禁止了源内部使用 `Rc`/`RefCell`/`Cell` 这类内部可变性 —— 对确定性
/// 渲染而言这是**有益**的约束: 内部可变性会让"同一输入两次渲染结果不同"变得可能。
pub trait AudioSource: Send + Sync {
    /// 把本块的 `context.width()` 个交错样本写进 `out`。
    ///
    /// `out` 的长度保证等于 `context.width()`, 且调用前已被清零。
    ///
    /// # Errors
    ///
    /// 源自身失败时返回 [`RenderError::Source`]。
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError>;

    /// ⭐ 第五份报告 B-1：把播放头定位到绝对帧 `frame`（区间渲染的入口）。
    ///
    /// 定位后 `render_block` 的块必须从 `frame` 起连续升序（与各源的
    /// 推进契约同一条）。跨过 `frame` 的音符如何处置由各源如实声明：
    /// 内置引擎音源**预滚追补**（见 `EngineTrackSource::seek_to`），
    /// 宿主插件音源冷启动（不追补），绝对寻址的片段源恒出区间内的
    /// 部分。⛔ 不许假装追补却按错误状态渲染。
    ///
    /// 缺省实现**响亮拒绝**（返回 `Err(消息)`，由 `execute` 包成
    /// [`RenderError::Source`] 并点名节点）：一个假装定位成功却按错误
    /// 位置渲染的源会产出不可复现的母带，⛔ 不许静默。无位置状态
    /// （按 `context.first_frame` 绝对寻址）的源应显式覆写为 `Ok(())`。
    ///
    /// # Errors
    ///
    /// 本源不支持定位时返回人话消息。
    fn seek_to(&mut self, frame: u64) -> Result<(), String> {
        let _ = frame;
        Err("该音源未实现定位（seek_to），不能从非 0 帧起渲染".to_owned())
    }

    /// ⭐ 逐件＋侧链期 4：把 lane 级键路由装进本源（只有逐件分组源
    /// [`crate::engine_source::LaneSplitSource`] 接受）。
    ///
    /// 返回 `true` = 已接受并将在渲染时求值；缺省 `false` = 本源不接受
    /// ⇒ [`RenderPlan::execute`] 响亮失败（⛔ 不静默丢弃已求值的路由：
    /// 收据已经把这条边算作已求值，源不兑现就是假收据）。
    ///
    /// ⚠ **包装型源的转发纪律**（2026-11-19 落点修复）：探针 / 复合 /
    /// 自动化门 / 效果器包装等一切"包住另一个源"的类型，必须把本调用
    /// 转发给内层源，与 `seek_to` 同一条纪律。漏转发时缺省 `false`
    /// 会把**本可落点**的路由误判成无落点 ⇒ 整次渲染假失败（出厂
    /// 侧链预置 trap/phonk 经 MCP 端到端渲染正是这样被拒的：
    /// 最内层明明是分组源，隔着三层包装够不着）。
    fn attach_lane_keys(&mut self, routes: &[LaneKeyRoute]) -> bool {
        let _ = routes;
        false
    }
}

/// ⭐ 一条 **lane 级**侧链键路由（逐件＋侧链期 4）：同一条轨内，
/// `source_group` 组的**链前**信号（设计 §6 R4 定案的抽头点）喂
/// `dest_group` 组链里压缩器的检波器。组下标 = 该轨 `lane_chains` 序。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneKeyRoute {
    /// 声明这条路由的侧链边身份。
    pub edge_id: EntityId,
    /// 源 lane 组下标（键信号 = 该组链前渲染）。
    pub source_group: usize,
    /// 目的 lane 组下标（该组链以键模式处理）。
    pub dest_group: usize,
    /// 键增益（线性；边 `gain_db` 的线性值，`None` ⇒ 1.0）。
    pub key_gain: f32,
}

/// ⭐ 一条轨的逐件 lane 布局快照（逐件＋侧链期 4）：调用方从工程投影
/// （[`crate::automation::lane_key_layouts`]），`attach_lane_key_routes`
/// 消费。`armed_groups[i]` = 第 i 组的链投影含启用压缩器 —— 与
/// [`crate::engine_source::LaneSplitSource`] 构造组运行态的同一份投影
/// （`InsertChain::compresses_statically`），⛔ 不是第二套判定；
/// lane 器件不可自动化（期 3 既定边界）⇒ 静态判定即运行事实。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneKeyLayout {
    /// 每组的键集合（组序 = 工程 `lane_chains` 序）。
    pub groups: Vec<Vec<u8>>,
    /// 每组是否武装（与 `groups` 同长）。
    pub armed_groups: Vec<bool>,
}

/// 一条**确定输出 0** 的音轨源（`clips` 为空且没绑采样器）。
///
/// ## 它为什么必须存在（⛔ 不能让源表里少一条）
///
/// [`RenderPlan::execute`] 把"没有源、也没有入边"的节点判成
/// [`RenderError::MissingSource`]。这条检查不是可以绕的仪式：它把"该响却没响"
/// （采样器读不到样本、插件装载失败）从"静音"里区分出来。**空轨**是唯一一种
/// 确定形状的例外 —— 既没有片段摆放可以触发声音，也没有采样器可以读不到样本，
/// 于是它的正确读数就是 0，而不是一个待诊断的失败。
///
/// 因此空轨不能从源表里**删掉**，只能声明成"确定输出 0"：这就是本类型。
///
/// ## 内存口径（这是它存在的第二个理由）
///
/// 真实的一条轨源（引擎 / SFZ）每条约 32 MiB（见 `EngineTrackSource` 的槽位说明），
/// 而本类型是 **0 字节**。79 轨工程里 71 条空轨，光这一项就从 2.3 GB 降到 ~0。
///
/// ## 为什么 `render_block` 什么都不写
///
/// `render_node` 在调用源之前已经把 `buffer` 清零（[`AudioSource::render_block`] 的
/// `out` 契约），所以"不写"就是"输出静音"。⛔ 不做 `fill(0.0)`：那是每块一次白花的
/// memset。
#[derive(Debug, Clone, Copy, Default)]
pub struct SilentSource;

impl AudioSource for SilentSource {
    fn render_block(
        &mut self,
        _context: BlockContext,
        _out: &mut [f32],
    ) -> Result<(), RenderError> {
        Ok(())
    }

    /// 静音没有位置状态 ⇒ 定位恒成功（输出仍是静音）。
    fn seek_to(&mut self, _frame: u64) -> Result<(), String> {
        Ok(())
    }
}

/// 渲染失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// 路由图自洽性校验失败 (`RoutingGraph::validate`)。
    InvalidGraph(String),
    /// Master 节点不在路由图里。
    MasterNotInGraph(EntityId),
    /// PDC 分析失败 (有环 / 端点缺失)。
    Pdc(String),
    /// 声道数为 0。
    ZeroChannels,
    /// 块大小为 0。
    ZeroBlockSize,
    /// 总帧数为 0。
    ZeroFrames,
    /// 尺寸的乘法**溢出 `usize`** —— `what` 是被算溢出的那个乘积。
    ///
    /// [`RenderPlan::compile`] 要算两个乘积: `block_size × channels`（一个节点的交错缓冲
    /// 长度）与 `frames × channels`（整条母带的采样总数）。两者都用 `checked_mul`。
    ///
    /// # 为什么必须由编译期挡（实测）
    ///
    /// 修复前 `block_size = usize::MAX`、`channels = 2` 会在 debug 下**直接 panic**
    /// （`attempt to multiply with overflow`）, 在 release 下回绕成一个小缓冲、随后在
    /// `buffer[..width]` 上越界。判据是
    /// `tests::an_extreme_block_size_is_rejected_instead_of_overflowing`。
    ///
    /// 这是一条**算术可表示性**检查, 不是内存检查: "这台机器装不下"不是本层能回答的问题,
    /// 本层只回答"这个乘积在 `usize` 里存不存在"。
    SizeOverflow {
        /// 溢出的那个乘积（如 `"block_size * channels"`）。
        what: &'static str,
    },
    /// 某条源节点没有注册样本源。
    MissingSource(EntityId),
    /// 给一个不在（剪枝后的）渲染计划里的节点注册了样本源。
    UnknownNode(EntityId),
    /// 线程池构建失败。
    ThreadPool(String),
    /// 样本源自己报的错。
    Source {
        /// 出错的节点。
        node: EntityId,
        /// 源给的说明。
        message: String,
    },
    /// 调用方在渲染过程中置了取消令牌；输出是不完整的，⛔ 不得落盘。
    Cancelled,
    /// 有插入链要处理, 但渲染声道数不是 2（本切片的混响/卷积只接立体声）。
    ///
    /// EQ 本身逐声道线性、任意声道数都能算, 但 Freeverb 与卷积混响的器件入口是
    /// **立体声块**（L/R 两条独立状态）。在没有裁决"单声道插入点"之前不猜:
    /// 任何非立体声 + 非空插入链的组合在这里**如实失败**, 而不是静默跳过。
    UnsupportedInsertChannels(usize),
}

impl core::fmt::Display for RenderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidGraph(message) => write!(f, "路由图非法: {message}"),
            Self::MasterNotInGraph(master) => write!(f, "Master 节点不在路由图里: {master}"),
            Self::Pdc(message) => write!(f, "PDC 分析失败: {message}"),
            Self::ZeroChannels => f.write_str("声道数为 0"),
            Self::ZeroBlockSize => f.write_str("块大小为 0"),
            Self::ZeroFrames => f.write_str("总帧数为 0"),
            Self::SizeOverflow { what } => write!(f, "{what} 溢出 usize"),
            Self::MissingSource(node) => write!(f, "节点 {node} 没有注册样本源"),
            Self::UnknownNode(node) => {
                write!(f, "节点 {node} 不在渲染计划里（未知或被剪枝）")
            }
            Self::ThreadPool(message) => write!(f, "线程池构建失败: {message}"),
            Self::Source { node, message } => write!(f, "样本源 {node} 失败: {message}"),
            Self::Cancelled => f.write_str("渲染已取消"),
            Self::UnsupportedInsertChannels(channels) => write!(
                f,
                "有插入链要处理, 但声道数是 {channels}（本切片只支持立体声）"
            ),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<PdcError> for RenderError {
    fn from(error: PdcError) -> Self {
        Self::Pdc(error.to_string())
    }
}

/// 某个总线节点的一条入边在**固定归约顺序**里的位置。
///
/// 用具名结构而不是 `(EntityId, EntityId, u32)` 元组: 后者会触发
/// `clippy::type_complexity`（`midi.rs` 的 `track_chunks` 已经因为这个红过一次）,
/// 而且 `entry.0 / .1 / .2` 在调用点读不出含义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusInput {
    /// 上游（源）节点身份 —— 归约顺序的**第一排序键**。
    pub source_node: EntityId,
    /// 边身份 —— 第二排序键（保证键唯一）。
    pub edge_id: EntityId,
    /// 该边的 PDC 补偿延迟（帧）。
    pub delay_frames: u32,
}

/// 一个节点的插入链**动态级读数**（任务单 `#303`；只读）。
///
/// 全部字段读自 `yeban_dsp::ChannelStrip` 自己的计数器（见
/// [`RenderPlan::insert_meter_readings`]）—— 判据里的"GR 读数"就是这里出来的数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertMeterReading {
    /// 节点身份。
    pub node: EntityId,
    /// 通道条处理过的帧数（0 = 本题没有通道条）。
    pub strip_frames: u64,
    /// 被压缩过的帧数（压缩器每帧一次 `process_gain`）。
    pub gain_reductions: u64,
    /// 全程最大增益衰减（dB，`≥ 0`；0 = 从未压过）。
    pub max_reduction_db: f32,
    /// 读完那一刻的增益衰减（dB，`≥ 0`）。
    pub current_reduction_db: f32,
    /// 检波器看到的输入电平（dBFS，**声相之前**；见 `inserts` 模块头 §1.1）。
    pub detector_level_db: f32,
}

/// 一条入边在固定归约顺序里的位置。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Contribution {
    /// 上游节点槽位。
    source_slot: usize,
    /// 上游节点身份 (判据要断言顺序, 因此留痕)。
    source_node: EntityId,
    /// 边身份 (顺序键的第二段)。
    edge_id: EntityId,
    /// 线性增益 (`gain_db` 转线性, `None` 即 1.0)。
    gain: f32,
    /// PDC 补偿延迟 (帧)。
    delay_frames: u32,
}

/// 一个节点的运行时状态。
struct NodeState {
    node: EntityId,
    /// 交错样本缓冲, 长度恒为 `block_size * channels`。
    buffer: Vec<f32>,
    /// 仅源节点有值。
    source: Option<Box<dyn AudioSource>>,
    /// 入边贡献, **已按 `(source_node, edge_id)` 字典序排好**。
    incoming: Vec<Contribution>,
    /// 与 `incoming` 一一对应的发送增益自动化（任务单 `#256`）。
    ///
    /// `None` = 这条边没有可求值的 `SendGain` 泳道 ⇒ 走原来的静态
    /// [`sum::accumulate_into`]（逐位不变）；`Some` 且恒等 ⇒ 同样走静态路径；
    /// `Some` 且非恒等 ⇒ 每块求值一次 + 逐样本平滑后累加。
    send_automations: Vec<Option<SendGainAutomation>>,
    /// 本节点的**设备参数**自动化（任务单 `#266`；`#267` 起接通道条整组字段；
    /// `#293` 起接 Freeverb / 卷积标量字段）。
    ///
    /// 与发送/声相不同，它们不乘样本：每 128 帧块起点求值一次，把该字段的
    /// **原生绝对值**（`_db` / `_hz` / 秒 / 开关 `0.0`·`1.0`）交给插入链运行态对应
    /// 器件的 `set_params`（重算系数）。空表 ⇒ 插入链的调用形状与接线前**逐位相同**。
    device_param_automations: Vec<DeviceParamAutomation>,
    /// 与 `incoming` 一一对应的延迟线 (零延迟时走旁路, 不使用 `scratch`)。
    delay_lines: Vec<DelayLine>,
    /// 延迟路径用的中转缓冲。
    scratch: Vec<f32>,
    /// 本节点的**输入级**（母带链序修复）：求和之后、插入链之前的一级增益。
    ///
    /// 默认恒等。生产调用方只给**主总线**挂非恒等值（主推子 + 其
    /// `TrackVolume` 自动化），让限幅器成为母带链最后一环；其余节点的
    /// 推子各有既有落点（源侧 / 输出级），⛔ 不搬家。
    input: InputStage,
    /// 本节点的插入链运行态 (通道条 → Freeverb → 卷积)。
    ///
    /// `None` 表示"本节点没有可执行器件" ⇒ `render_node` 整段跳过 ⇒ 逐位不退化。
    /// ⚠ 主总线**也**挂链（`#173`；旧注释写"主总线恒为 `None`"已陈）。
    /// 有**非恒等**设备参数泳道的轨，对应器件在编译期被强制实例化
    /// （`#266` 通道条 / `#293` Freeverb 与卷积）⇒ 有器件可改。
    inserts: Option<InsertRuntime>,
    /// 手动相位对齐第一层：输出级之后的逐轨延时线（立体声交错，与 PDC 的
    /// 边延迟线同一形态）。`None` = 有效延时 0 ⇒ 不分配、不拷贝、不碰样本。
    ///
    /// 有效延时已在编译期做过最小值平移（负延时 = 相对提前），这里只剩
    /// ≥ 0 的延时。
    phase_delay: Option<DelayLine>,
    /// 手动相位对齐第一层：极性反转（延时之后乘 −1；与延时无关，可单用）。
    phase_invert: bool,
    /// 键抽头缓冲：仅当本节点是某条**已求值**侧链边的源时，`render_node`
    /// 在插入链之后把本块样本拷到这里（抽头点：链后、声相前）。
    ///
    /// ⚠ **推子前后取决于节点种类**（实测，不是"文档说推子前就推子前"）：
    /// 有音源的轨，推子是在**源侧**乘进样本的（采样器轨走引擎的
    /// `NoteSchedule::track_gain`、其它源走 `TrackSource` 的左右增益），因此抽头
    /// 是**推子后**；总线节点的推子在 [`OutputStage`]（抽头之后）才是推子前。
    /// 想让"键"不受推子影响，请用边的 `gain_db` 补（`attach_key_armed_nodes` 的
    /// 键增益，`#346`）。
    /// 长度恒为 `block_size * channels`，只在挂接时分配；平时为空。
    key_buffer: Vec<f32>,
    /// 本节点若是某条已求值侧链边的目的，其源节点的槽位；否则 `None`。
    key_input: Option<usize>,
    /// 本节点是否被某条已求值侧链边抽头（`key_buffer` 是否有效）。
    key_tap: bool,
    /// 已求值侧链边的**键增益**（线性；边 `gain_db` 的线性值，`None` ⇒ 1.0）。
    ///
    /// 乘在**读键**这一侧（目的节点），不乘节目、不乘抽头缓冲：同一条源可以喂多个
    /// 目的而各带各的增益。默认 1.0 ⇒ 没有侧链时限幅为恒等，产物逐位不变。
    key_gain: f32,
    /// 本节点的**输出级**（任务单 `#296`）：插入链之后、母线求和之前。
    output: OutputStage,
}

/// 声相曲线（`pan → (左, 右)`）的持有者。
///
/// [`TrackPanAutomation::apply_pan_block`] 要逐帧把位置换成左右增益；曲线由调用方
/// 提供（CLI 走 `PanLaw`，MCP 走自己的等功率函数），本层⛔ 不复制曲线。用 `Arc`
/// 而不是 `Box` 是为了让 [`OutputStage`] 仍可 `Clone`（`Box<dyn Fn>` 不可 `Clone`）。
#[derive(Clone)]
struct PanCurve(std::sync::Arc<dyn Fn(f32) -> (f32, f32) + Send + Sync>);

impl Debug for PanCurve {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PanCurve(..)")
    }
}

impl PanCurve {
    fn gains(&self, pan: f32) -> (f32, f32) {
        (self.0)(pan)
    }
}

/// 节点的**输入级**：输入端求和之后、插入链之前的一级增益
/// （静态推子 + 可选 [`TrackGainAutomation`]；没有声相 —— 声相在
/// [`OutputStage`]）。
///
/// ## 为什么存在（母带链序修复）
///
/// 通道条的物理顺序是「求和 → 推子 → 插入链」。此前主总线的推子在计划里
/// **没有落点**：两个离线装配面（MCP `build` 第 9 步、app `render_core`
/// 3b 步）只能在 `execute` **之后**对整段输出再乘一次 ⇒ 主总线插入链里的
/// **限幅器跑在推子之前**，推子推过 0 dB 就把限幅器钉住的输出整体抬过
/// 0 dBFS（实测：+2 dB ⇒ 36 598 个削波样本；+4 dB ⇒ 88 346 个）。本级把
/// 主推子搬回链内：求和 → **推子（本级）** → 插入链（…… → 限幅器 ——
/// 母带链最后一环）。两个装配面经 [`RenderPlan::attach_input_stage`] 挂它，
/// ⛔ 不再在执行后乘主推子。
///
/// ## 恒等快路径（与 [`OutputStage`] 同一条纪律）
///
/// 增益 `1.0` 且自动化恒等（或未挂）⇒ [`Self::apply_gain`] 一个样本都不碰：
/// 主推子 = 0 dB 的工程与接线前**逐位相同**。非恒等时走
/// [`TrackGainAutomation::apply_gain_block`] —— 它恒等时退化为纯静态缩放、
/// 非恒等时内部按 [`AUTOMATION_BLOCK_SIZE`] 以**绝对帧**分块，与 `execute`
/// 的 L1 块边界对齐 ⇒ 自动化产物与旧「执行后整段乘一次」逐位相同
/// （变的只是乘法与插入链的相对顺序，正是本级要修的那件事）。
#[derive(Clone, Debug)]
pub struct InputStage {
    /// 静态线性推子增益。
    gain: f32,
    /// 本节点的 `TrackVolume` 自动化（`None` = 没有可求值泳道）。
    gain_automation: Option<TrackGainAutomation>,
}

impl Default for InputStage {
    /// 与 [`InputStage::new`] 相同：恒等（`gain = 1.0`、无自动化）。
    fn default() -> Self {
        Self::new()
    }
}

impl InputStage {
    /// 恒等输入级（`gain = 1.0`、无自动化）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gain: 1.0,
            gain_automation: None,
        }
    }

    /// 设静态推子（线性增益；非有限值退回恒等，与 [`OutputStage::with_gain`] 同口径）。
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = if gain.is_finite() { gain } else { 1.0 };
        self
    }

    /// 挂上该节点的 `TrackVolume` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    /// [`TrackGainAutomation`]；本层⛔ 不复制）。
    #[must_use]
    pub fn with_gain_automation(mut self, automation: TrackGainAutomation) -> Self {
        self.gain_automation = Some(automation);
        self
    }

    /// 恒等 ⇒ [`Self::apply_gain`] 一个样本都不碰。
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.gain == 1.0
            && self
                .gain_automation
                .as_ref()
                .is_none_or(TrackGainAutomation::is_identity)
    }

    /// 在**插入链之前**应用这一级：静态推子 × 可选 R55 自动化
    /// （与 [`OutputStage::apply`] 的增益半边同一套语义，⛔ 不复制平滑实现）。
    fn apply_gain(&mut self, out: &mut [f32], first_frame: u64, frames: usize, channels: usize) {
        if channels == 0 || frames == 0 || self.is_identity() {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        match self.gain_automation.as_mut() {
            Some(automation) => {
                automation.apply_gain_block(out, first_frame, frames, channels, self.gain);
            }
            None => {
                if self.gain != 1.0 {
                    let slice = &mut out[..frames * channels];
                    if self.gain.is_finite()
                        && self.gain >= 0.0
                        && slice.iter().all(|&s| s.to_bits() == 0)
                    {
                        return;
                    }
                    for sample in slice {
                        *sample *= self.gain;
                    }
                }
            }
        }
    }
}

/// 节点的**输出级**：通道条的最后一级（源 → 插入 → 推子 → 声相 → 母线）。
///
/// ## 本单开的格子（`#296` ＋ B2）
///
/// - **推子**（静态 `gain` ＋ 可选 [`TrackGainAutomation`]）：只对**总线节点**启用
///   （`render_node` 的 `incoming` 非空、且不是主总线）。源节点的音量**仍在源侧**
///   （引擎的 `track_gain` / 音频片段的 `combined_gain_db` / MCP 的 `TrackSource`），
///   ⛔ 本层不搬家 —— 因此普通轨的 `TrackVolume` 行为与 `#296` 之前逐位相同。
///   B2 起调用方把总线的 `mute` / `solo`（含 `solo_safe`）折进这个静态 `gain`
///   （静音 ⇒ `0.0`），因此它们是**整条总线**的 0/1 门，而不是只染自有源；
/// - **声相**（静态 `(pan_left, pan_right)` ＋ 可选 [`TrackPanAutomation`]）：
///   `#296` 只对**主总线**启用；B2 起**总线节点**也启用（静态与泳道同一处落点）。
///   非恒等泳道时调用方把静态声相关掉（`pan = 0`），由本层逐块乘绝对左右增益。
///
/// ## 恒等快路径
///
/// `gain == 1.0`、没有非恒等的推子自动化、`(left, right) == (1.0, 1.0)`、没有非恒等
/// 的声相自动化 ⇒ [`Self::apply`] 在第一条判据就返回：**一个样本都不读不写**。没有
/// 输出级的工程（含默认夹具）因此与接线前逐位相同。
#[derive(Clone, Debug)]
pub struct OutputStage {
    /// 静态线性推子增益。
    gain: f32,
    /// 本节点的 `TrackVolume` 自动化（总线轨；`None` = 没有可求值泳道）。
    gain_automation: Option<TrackGainAutomation>,
    /// 左声道声相增益。
    pan_left: f32,
    /// 右声道声相增益。
    pan_right: f32,
    /// 本节点的 `TrackPan` 自动化（总线轨；`None` = 没有可求值泳道）。
    pan_automation: Option<TrackPanAutomation>,
    /// 声相曲线（与 `pan_automation` 同时存在；`None` 表示没有泳道）。
    pan_curve: Option<PanCurve>,
}

impl Default for OutputStage {
    /// 与 [`OutputStage::new`] 相同：恒等（`gain = 1.0`、`pan = (1, 1)`）。
    fn default() -> Self {
        Self::new()
    }
}

impl OutputStage {
    /// 恒等输出级（`gain = 1.0`、无声相、无自动化）。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gain: 1.0,
            gain_automation: None,
            pan_left: 1.0,
            pan_right: 1.0,
            pan_automation: None,
            pan_curve: None,
        }
    }

    /// 设静态推子（线性增益；非有限值退回恒等）。
    #[must_use]
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = if gain.is_finite() { gain } else { 1.0 };
        self
    }

    /// 挂上该节点的 `TrackVolume` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    /// [`TrackGainAutomation`]；本层⛔ 不复制）。
    #[must_use]
    pub fn with_gain_automation(mut self, automation: TrackGainAutomation) -> Self {
        self.gain_automation = Some(automation);
        self
    }

    /// 设静态声相：**位置**经调用方给的既有等功率曲线，并由
    /// [`centered_pan_gains`] 统一中心规则（`pan == 0` ⇒ `(1.0, 1.0)`，⛔ 不是
    /// `pan_gains(0)` 的 0.707）。
    #[must_use]
    pub fn with_pan<F>(mut self, pan: f32, curve: F) -> Self
    where
        F: Fn(f32) -> (f32, f32),
    {
        let (left, right) = centered_pan_gains(pan, curve);
        self.pan_left = left;
        self.pan_right = right;
        self
    }

    /// 挂上该节点的 `TrackPan` 自动化（求值 / 5 ms 平滑 / 恒等判定都在
    /// [`TrackPanAutomation`]；本层⛔ 不复制曲线与插值）。
    ///
    /// 调用方前置条件：非恒等时静态声相已被关掉（`with_pan(0.0, ..)`），否则同一
    /// 位置会乘两次。恒等泳道**不要**挂（挂了也只是走恒等快路，但会多一次判定）。
    #[must_use]
    pub fn with_pan_automation<F>(mut self, automation: TrackPanAutomation, curve: F) -> Self
    where
        F: Fn(f32) -> (f32, f32) + Send + Sync + 'static,
    {
        self.pan_automation = Some(automation);
        self.pan_curve = Some(PanCurve(std::sync::Arc::new(curve)));
        self
    }

    /// 恒等 ⇒ [`Self::apply`] 一个样本都不碰。
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.gain == 1.0
            && self.pan_left == 1.0
            && self.pan_right == 1.0
            && self
                .gain_automation
                .as_ref()
                .is_none_or(TrackGainAutomation::is_identity)
            && self
                .pan_automation
                .as_ref()
                .is_none_or(TrackPanAutomation::is_identity)
    }

    /// 在**插入链之后**应用这一级：先推子（含可选 R55 自动化），后声相（静态或
    /// `TrackPan` 自动化 —— 二者在非恒等时互斥，调用方负责关静态那一半）。
    fn apply(&mut self, out: &mut [f32], first_frame: u64, frames: usize, channels: usize) {
        if channels == 0 || frames == 0 || self.is_identity() {
            return;
        }
        let frames = frames.min(out.len() / channels);
        if frames == 0 {
            return;
        }
        match self.gain_automation.as_mut() {
            Some(automation) => {
                automation.apply_gain_block(out, first_frame, frames, channels, self.gain);
            }
            None => {
                if self.gain != 1.0 {
                    for sample in &mut out[..frames * channels] {
                        *sample *= self.gain;
                    }
                }
            }
        }
        if self.pan_left != 1.0 || self.pan_right != 1.0 {
            for frame in 0..frames {
                let base = frame * channels;
                out[base] *= self.pan_left;
                if channels > 1 {
                    out[base + 1] *= self.pan_right;
                }
                for channel in 2..channels {
                    out[base + channel] = 0.0;
                }
            }
        }
        // 非恒等 `TrackPan` 泳道：静态声相已被调用方关掉 ⇒ 这里乘的是**绝对**左右
        // 增益（与 `#257` 的源侧门同一条纪律，⛔ 不乘第二次）。
        if let Some(automation) = self.pan_automation.as_mut()
            && let Some(curve) = self.pan_curve.as_ref()
        {
            automation.apply_pan_block(out, first_frame, frames, channels, |pan| curve.gains(pan));
        }
    }
}

/// 一条侧链边的声明：`(边身份, 源节点, 目的节点, 边的 gain_db, 源 lane 键, 目的 lane 键)`。
/// 独立别名只为把六元组收成一个名字（三处直接拼六元组会触
/// `clippy::type_complexity`）；语义与 `RenderPlan::sidechain_edges` 的注释一致。
type SidechainEdgeDecl = (
    EntityId,
    EntityId,
    EntityId,
    Option<f32>,
    Option<u8>,
    Option<u8>,
);

/// 编译后的执行计划。
pub struct RenderPlan {
    /// 全部保留节点, 按 `(层号, EntityId)` 排列 —— 因此每层是连续区间。
    states: Vec<NodeState>,
    /// 每层的槽位区间 `(start, end)`。
    layers: Vec<(usize, usize)>,
    /// Master 槽位。
    master_slot: usize,
    /// 最长延迟关键路径 (帧) [ARCH-PDC-001]。
    longest_path_frames: u32,
    /// 选项。
    options: RenderOptions,
    /// 槽位 -> 节点身份 (供 `bus_reduction_order` 使用)。
    slot_of: BTreeMap<EntityId, usize>,
    /// 侧链边声明（编译期从图里抽出，边身份升序）：
    /// `(边身份, 源节点, 目的节点, 边的 gain_db, 源 lane 键, 目的 lane 键)`。
    /// 只存声明，不存求值状态；求值状态在 `key_routes` 与 `lane_key_routes`。
    sidechain_edges: Vec<SidechainEdgeDecl>,
    /// 已求值的键路由：目的槽位 -> （源槽位，边身份）。v1 单键：每目的至多一条。
    key_routes: BTreeMap<usize, (usize, EntityId)>,
    /// 已求值的 **lane 级**键路由（逐件＋侧链期 4）：节点 -> 该轨内的
    /// 路由表。由 [`Self::attach_lane_key_routes`] 按调用方给的布局解析；
    /// `execute` 装源后把路由交給该节点的源（源不接受 ⇒ 响亮失败）。
    lane_key_routes: BTreeMap<EntityId, Vec<LaneKeyRoute>>,
    /// 同层键的层内渲染序：层号 -> 该层全部槽位的渲染顺序（拓扑序，源在目的之前）。
    ///
    /// 只为「有已求值同层键边」的层登记；不在表里的层在 `execute` 里走并行
    /// 渲染（原路，逐位不变）。由 `attach_key_armed_nodes` 在求值后按
    /// `key_routes` 重算。
    layer_key_orders: BTreeMap<usize, Vec<usize>>,
}

impl Debug for RenderPlan {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RenderPlan")
            .field("nodes", &self.states.len())
            .field("layers", &self.layers.len())
            .field("longest_path_frames", &self.longest_path_frames)
            .field("options", &self.options)
            .finish()
    }
}

/// 渲染产物。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOutput {
    /// 交错 (interleaved) 母带样本。
    pub samples: Vec<f32>,
    /// 总帧数。
    pub frames: u64,
    /// 声道数。
    pub channels: usize,
    /// 处理块数。
    pub blocks: u64,
    /// 最长延迟关键路径 (帧)。
    pub longest_path_frames: u32,
    /// 输出缓冲的 SHA-256 位级摘要 (MUST-GATE-002 的 L1 判据载体)。
    pub digest: [u8; 32],
}

impl RenderOutput {
    /// 逐位哈希: 对每个 `f32` 取 IEEE-754 位型的小端字节流做 SHA-256。
    ///
    /// 用位型而不是数值: `+0.0` 与 `-0.0`、`NaN` 的载荷都是"位级一致"的一部分。
    #[must_use]
    pub fn digest_of(samples: &[f32]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        for sample in samples {
            hasher.update(sample.to_bits().to_le_bytes());
        }
        let output = hasher.finalize();
        let mut digest = [0u8; 32];
        // 逐字节拷贝而不是 `copy_from_slice(&output)`: 只依赖 `Array` 的 `Deref<[u8]>`
        // 带来的 `.iter()`, 不依赖版本的 `From`/`AsRef` 具体实现。
        for (slot, byte) in digest.iter_mut().zip(output.iter()) {
            *slot = *byte;
        }
        digest
    }
}

/// 从模型层的设备链累加每个轨道自身引入的处理延迟（帧）[ARCH-PDC-001]。
///
/// 语义与规范一致:
///
/// - 只有**未旁通**的设备计入 (`bypassed == true` 的插件不产生延迟);
/// - `latency_samples` 是**必需字段**（ADR-0001 D43 之后不再有"取 0 表示未上报"这个区分：
///   缺字段会直接报错）。因此 `0` 的含义就是**真的零延迟**，本函数把它
///   当 0 参与求和 —— 这是**保守**的: 少补只会少对齐, 不会造成相位错误; 而凭空发明一个
///   延迟才是错的。插件与用户器件的延迟由设备作者显式声明
///   (见 `DeviceDefinition::latency_samples` 的文档)，声明仍是那一类器件的唯一事实源。
/// - 多个设备串接时延迟相加, 用 `saturating_add` 以免病态输入溢出。
///
/// 在声明求和之外，本函数还加三项**离线推导**（ADR-0078）：内置限制器的
/// 前瞻、磁带饱和的过采样往返（＋ wow/flutter 调制名义值）、软削波的过采样
/// 级联往返。三者的共同点是「延迟由参数与采样率决定、且只在离线补偿面入账」：
/// 声明字段被实时计划共用，而实时池也执行磁带（只是实时计划不补），软削波
/// 只在离线链执行；写进声明会让实时计划去补实时路径并不补的延迟，且离线
/// 推导会与声明重复相加 ⇒ 一律在本累加处推导，⛔ 不回写模型。
/// `sample_rate` 必须是**本次渲染的采样率**（调制名义值按它换算），与调用方
/// 传给 `RenderOptions` 的值一致。
///
/// 用法:
///
/// ```text
/// let latencies = yeban_render::render::track_latencies(&project.tracks, 48_000);
/// let plan = RenderPlan::compile_with_latencies(
///     &project.routing_graph, project.master_bus_track_id, options, &latencies)?;
/// ```
#[must_use]
pub fn track_latencies(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
) -> BTreeMap<EntityId, u32> {
    tracks
        .iter()
        .map(|(id, track)| {
            let declared = track
                .devices
                .iter()
                .filter(|device| !device.bypassed)
                .fold(0u32, |accumulated, device| {
                    accumulated.saturating_add(device.latency_samples)
                });
            // 内置限制器的前瞻延迟**不由模型声明**：`latency_samples` 是给插件用的
            // 字段，而限制器的延迟是它自己的参数（`limiter_lookahead`，单位帧）。
            // 这里把那一份加进来 —— 判决点只有 `limiter_source_slot` 一处，与
            // "器件真的会被建出来"同一条规则（旁通/非来源设备都不计）。
            //
            // ⚠ 不加这一段，一条带限制器的轨会比别的轨**早**一个前瞻长度到达求和点，
            // 听感是这一轨整体前移（0.7–4 ms），叠加时会梳状滤波。
            //
            // 磁带与软削波的过采样往返同理（ADR-0078）：离线链真执行、真延迟，
            // 不入账则整轨晚到（出厂鼓预置 47–147 帧）。推导函数与运行态的
            // 建成判定同构，见 `inserts::{tape,clipper}_latency_frames`。
            let total = declared
                .saturating_add(crate::inserts::limiter_latency_frames(track))
                .saturating_add(crate::inserts::tape_latency_frames(track, sample_rate))
                .saturating_add(crate::inserts::clipper_latency_frames(track));
            (*id, total)
        })
        .collect()
}

/// 手动相位对齐第一层：每轨的用户延时与极性反转（**原始值**，未做最小值平移）。
///
/// `delay_samples` 是 `TrackV3::delay_samples` 的原值（`None` = 0，范围
/// ±`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`）；`invert_polarity` 是
/// `TrackV3::invert_polarity`（`None` = 不反转）。
///
/// 恒等轨（延时 0 且不反转）**不进表** —— 调用方把缺表项当恒等，逐位不退化。
///
/// 最小值平移（负延时 = 相对提前）**不在这里做**：它要对**计划里的节点**
/// 取最小值，而本函数只看工程轨表。`RenderPlan::compile_*_and_phase`
/// 在编译期对计划节点取 `min(0, 全部延时)`，每轨有效延时 =
/// `delay_samples − min`（最早那轨为 0，其余按差值延迟），整曲只整体
/// 后移 `|min|`。设计见 `.work/DESIGN.md`（手动层 §1）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseAlign {
    /// 用户延时（采样，±4800；原始值）。
    pub delay_samples: i32,
    /// 极性反转。
    pub invert_polarity: bool,
}

/// 从工程轨表投影每轨的手动相位对齐参数（恒等轨不进表）。
#[must_use]
pub fn project_phase_align(tracks: &BTreeMap<EntityId, TrackV3>) -> BTreeMap<EntityId, PhaseAlign> {
    tracks
        .iter()
        .filter_map(|(id, track)| {
            let delay = track.delay_samples.unwrap_or(0);
            let invert = track.invert_polarity.unwrap_or(false);
            if delay == 0 && !invert {
                None
            } else {
                Some((
                    *id,
                    PhaseAlign {
                        delay_samples: delay,
                        invert_polarity: invert,
                    },
                ))
            }
        })
        .collect()
}

/// 把 `gain_db` 转成线性增益。
////// 走 `libm::powf` 而不是 `f32::powf`: [ARCH-DET-001] 要求"统一启用纯 Rust `libm`
/// 数学库", 平台的 `powf` 在不同 libm 实现下可能差 LSB。
#[must_use]
pub fn db_to_linear(gain_db: f32) -> f32 {
    if !gain_db.is_finite() {
        return 1.0;
    }
    if gain_db == 0.0 {
        return 1.0;
    }
    libm::powf(10.0, gain_db / 20.0)
}

impl RenderPlan {
    /// 编译 `graph` 到 `master` 的执行计划。
    ///
    /// # Errors
    ///
    /// - [`RenderError::InvalidGraph`] 路由图不自洽;
    /// - [`RenderError::MasterNotInGraph`] `master` 不在节点表里;
    /// - [`RenderError::Pdc`] 图有环或端点缺失;
    /// - [`RenderError::ZeroChannels`] / [`RenderError::ZeroBlockSize`] /
    ///   [`RenderError::ZeroFrames`] 选项非法。
    pub fn compile(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies(graph, master, options, &BTreeMap::new())
    }

    /// 与 [`Self::compile`] 相同, 但显式注入每个节点**自身**引入的处理延迟（帧）,
    /// 即 [ARCH-PDC-001] 的 `DeviceDefinition::latency_samples`。
    ///
    /// # 延迟从哪里来
    ///
    /// `yeban_model::DeviceDefinition::latency_samples` 是延迟的唯一事实源
    /// ([ARCH-PDC-001]), [`track_latencies`] 把它从 `TrackV3` 的设备链累加成
    /// "节点 → 延迟" 映射。这个参数保留为**显式输入**, 因为它同时是:
    ///
    /// - **上层推导的注入点**（用 [`track_latencies`] 从工程算出来就是最常见的用法）;
    /// - **覆盖/替身入口**（测试用固定延迟; 将来引入外部沙盒插件时, 其真实延迟可能
    ///   来自运行时握手而不是工程文档）。
    ///
    /// [`Self::compile`] 等价于传一张空表 —— 那表示"所有节点都是零延迟", 于是
    /// `L_max = 0`、没有任何补偿延迟。**这是刻意的保守默认**: 没有延迟信息时不做对齐,
    /// 而不是猜一个值。
    ///
    /// # Errors
    ///
    /// 与 [`Self::compile`] 相同。
    pub fn compile_with_latencies(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies_and_inserts(
            graph,
            master,
            options,
            latencies,
            &BTreeMap::new(),
        )
    }

    /// 与 [`Self::compile_with_latencies`] 相同, 但给每条轨挂上**插入链**。
    ///
    /// # 插入点
    ///
    /// 链接在 `render_node` 的**求和之后**（源节点则是"声源渲染之后"）：这样
    /// `SendToAux` 送进 Aux 返回轨的信号也会被该 Aux 轨自己的 EQ / 混响 / 卷积处理。
    /// ⭐ **主总线也挂链**（任务单 `#173`）：它和别的总线走**同一条**路径 ——
    /// 全部入边求和之后 → EQ → 混响 → 卷积。实时引擎在 `#173` 同时补上了主总线的
    /// 插入（`rt.rs` 的 3a⁗⁗），因此"导出与监听"在这件事上**不再**分叉；
    /// 剩下的差异只是形状（实时单声道插入 vs 离线立体声），见
    /// [`crate::inserts`] 模块头 §1／§2。
    ///
    /// `inserts` 由 [`crate::inserts::project_inserts`] 从 `TrackV3.devices` 投影得到。
    /// 空表等价于 [`Self::compile_with_latencies`]（逐位不退化）。
    ///
    /// # Errors
    ///
    /// 与 [`Self::compile`] 相同, 外加 [`RenderError::UnsupportedInsertChannels`]:
    /// 有非空插入链且 `options.channels != 2` 时如实失败（本切片只接立体声器件）。
    pub fn compile_with_latencies_and_inserts(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
        inserts: &BTreeMap<EntityId, InsertChain>,
    ) -> Result<Self, RenderError> {
        Self::compile_with_latencies_and_inserts_and_phase(
            graph,
            master,
            options,
            latencies,
            inserts,
            &BTreeMap::new(),
        )
    }

    /// 与 [`Self::compile_with_latencies_and_inserts`] 相同, 但给每条轨挂上
    /// 手动相位对齐第一层（每轨延时＋极性反转）。
    ///
    /// # 插入点
    ///
    /// 在 `render_node` 的**最后一级**（插入链＋输出级之后、下游读节点
    /// buffer 之前）：延时与反转作用于本轨的**最终**输出（源＋入边＋插入＋
    /// 推子/声相），下游节点读到的就是对齐后的信号。
    ///
    /// # 负延时 = 相对提前（最小值平移）
    ///
    /// 延迟线只能延时、不能提前；负值不是"钳到 0"（那样半个量程是谎言），
    /// 而是对**计划里的全部节点**取 `min(0, 全部延时)`，每轨有效延时 =
    /// `delay_samples − min`（最早那轨为 0，其余按差值延迟），整曲只整体
    /// 后移 `|min|`。`phase` 里缺项的节点当延时 0、不反转。
    ///
    /// `phase` 由 [`project_phase_align`] 从 `TrackV3.delay_samples` /
    /// `TrackV3.invert_polarity` 投影得到（恒等轨不进表）。空表等价于
    /// [`Self::compile_with_latencies_and_inserts`]（逐位不退化）。
    ///
    /// # Errors
    ///
    /// 与 [`Self::compile_with_latencies_and_inserts`] 相同。
    pub fn compile_with_latencies_and_inserts_and_phase(
        graph: &RoutingGraph,
        master: EntityId,
        options: RenderOptions,
        latencies: &BTreeMap<EntityId, u32>,
        inserts: &BTreeMap<EntityId, InsertChain>,
        phase: &BTreeMap<EntityId, PhaseAlign>,
    ) -> Result<Self, RenderError> {
        if options.channels == 0 {
            return Err(RenderError::ZeroChannels);
        }
        if options.block_size == 0 {
            return Err(RenderError::ZeroBlockSize);
        }
        if options.frames == 0 {
            return Err(RenderError::ZeroFrames);
        }
        // 两个尺寸乘积的**可表示性**在编译期定下, `execute` 里的同款乘法因此不再需要
        // 检查 (它用的是同一对因子)。`frames` 先 `try_from` 再乘: 在 32 位宿主上
        // `frames as usize` 本身会截断, 截断后乘积仍然"不溢出" —— 那会静默把母带长度
        // 改掉。`try_from` 把这一格也变成显式的 `Err`。
        let block_width = some_or_return!(
            options.block_size.checked_mul(options.channels),
            Err(RenderError::SizeOverflow {
                what: "block_size * channels",
            })
        );
        let total_width = usize::try_from(options.frames)
            .ok()
            .and_then(|frames| frames.checked_mul(options.channels));
        if total_width.is_none() {
            return Err(RenderError::SizeOverflow {
                what: "frames * channels",
            });
        }
        graph
            .validate()
            .map_err(|error| RenderError::InvalidGraph(error.to_string()))?;
        if !graph.nodes.contains(&master) {
            return Err(RenderError::MasterNotInGraph(master));
        }

        // ---- 1. 只保留能到达 Master 的子图 (悬挂节点被剪掉) ----
        //
        // ⭐ 任务单 `#337`：可达性只沿**音频边**传播。侧链边不搬音频 ⇒ 一条只以侧链边
        // 连到 master 路径上的源**不**因为那条边被保留（否则它会出现在 `nodes()` /
        // `sourceNodes` 里，却没有任何可闻去向）。
        let mut predecessors: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for edge in graph.edges.values() {
            if edge.kind == RoutingKind::Sidechain {
                continue;
            }
            predecessors
                .entry(edge.destination_node)
                .or_default()
                .push(edge.source_node);
        }
        let mut keep: std::collections::BTreeSet<EntityId> = std::collections::BTreeSet::new();
        let mut frontier = vec![master];
        while let Some(node) = frontier.pop() {
            // 平铺而不是嵌套 `if`: `clippy::collapsible_if` 属于 `clippy::all`,
            // 而工作区 lints 把它设为 deny。
            if !keep.insert(node) {
                continue;
            }
            if let Some(parents) = predecessors.get(&node) {
                frontier.extend(parents.iter().copied());
            }
        }
        // 插入链只在立体声下接（混响/卷积的器件入口是 L/R 两条独立状态）。
        // ⭐ 任务单 `#173`：主总线的链也算"要处理"（此前它被 `*node != master`
        // 排除在外 ⇒ 单声道导出里主总线器件被静默忽略）。
        if options.channels != 2
            && keep
                .iter()
                .any(|node| inserts.get(node).is_some_and(|chain| !chain.is_empty()))
        {
            return Err(RenderError::UnsupportedInsertChannels(options.channels));
        }
        // ⭐ 任务单 `#337`：**音频子图 = 非侧链边**。侧链边从这里开始就出局 ⇒ 它既不进
        // PDC 延迟分配（侧链源的高延迟不许拖慢真正的音频支路）、也不进分层/入边归约。
        // 这是"侧链贡献恰好 0"的唯一落点：`render_node` 对 `incoming` 的每一条无条件
        // 累加，因此**不在 `incoming` 里**就是**不可闻**的硬保证。
        let edges: Vec<&RoutingEdge> = graph
            .edges
            .values()
            .filter(|edge| {
                edge.kind != RoutingKind::Sidechain
                    && keep.contains(&edge.source_node)
                    && keep.contains(&edge.destination_node)
            })
            .collect();

        // 侧链声明（`#337` 的另一半：边本身不搬音频，但声明要留给键挂接）。
        // `BTreeMap` 值迭代 = 边身份升序 ⇒ 挂接时"第一条生效"即按此顺序。
        //
        // ⭐ T-FIX-2006279（审计 431 F-02）：**只有音轨能当键源**。辅助返回轨
        // 可由 `BusToMaster` 边的源端识别，主总线由 `master` 参数给出；来自
        // 这两类总线的侧链边在此不求值，并**响亮告警**（⛔ 不静默吞掉）。
        // 模型 `Op::ConnectRouting` 已在落盘前拒绝这种边，UI 候选面也不给选，
        // 这里是第三道闸：经手改工程 / 旧工程绕过前两层时仍不会悄悄求值。
        let bus_key_sources: BTreeSet<EntityId> = graph
            .edges
            .values()
            .filter(|edge| edge.kind == RoutingKind::BusToMaster)
            .map(|edge| edge.source_node)
            .collect();
        let sidechain_edges: Vec<SidechainEdgeDecl> = graph
            .edges
            .values()
            .filter(|edge| edge.kind == RoutingKind::Sidechain)
            .filter(|edge| {
                let is_bus = edge.source_node == master
                    || bus_key_sources.contains(&edge.source_node);
                if is_bus {
                    eprintln!(
                        "[yeban-render] WARN: sidechain edge {} ignored: key source {} is a bus, not a track",
                        edge.id, edge.source_node
                    );
                }
                !is_bus
            })
            .map(|edge| {
                (
                    edge.id,
                    edge.source_node,
                    edge.destination_node,
                    edge.gain_db,
                    edge.source_lane,
                    edge.dest_lane,
                )
            })
            .collect();

        // ---- 2. PDC 关键路径分析 (与实时引擎共用的算法) ----
        let pdc_graph = pdc::Graph {
            nodes: keep.iter().copied().collect(),
            edges: edges
                .iter()
                .map(|edge| (edge.source_node, edge.destination_node))
                .collect(),
            latencies: latencies
                .iter()
                .filter(|(node, _)| keep.contains(node))
                .map(|(node, &frames)| (*node, frames))
                .collect(),
        };
        let pdc_plan = pdc::plan(&pdc_graph, master)?;

        // ---- 3. 分层: level(n) = 无入边 ? 0 : max(level(src)) + 1 ----
        let mut level: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut incoming_nodes: BTreeMap<EntityId, Vec<&RoutingEdge>> = BTreeMap::new();
        for &edge in &edges {
            incoming_nodes
                .entry(edge.destination_node)
                .or_default()
                .push(edge);
        }
        for &node in &pdc_plan.topological_order {
            let node_level = incoming_nodes
                .get(&node)
                .map(|list| {
                    list.iter()
                        .map(|edge| level.get(&edge.source_node).copied().unwrap_or(0) + 1)
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            level.insert(node, node_level);
        }

        // ---- 4. 排槽位: (层号, EntityId) 升序 => 每层是连续区间 ----
        let mut ordered: Vec<EntityId> = keep.iter().copied().collect();
        ordered.sort_by_key(|node| (level.get(node).copied().unwrap_or(0), *node));
        let slot_of: BTreeMap<EntityId, usize> = ordered
            .iter()
            .enumerate()
            .map(|(slot, &node)| (node, slot))
            .collect();
        let layer_count = ordered
            .iter()
            .map(|node| level.get(node).copied().unwrap_or(0))
            .max()
            .map_or(0, |max| max as usize + 1);
        let layers: Vec<(usize, usize)> = (0..layer_count)
            .map(|wanted| {
                let range: Vec<usize> = ordered
                    .iter()
                    .enumerate()
                    .filter(|(_, node)| level.get(node).copied().unwrap_or(0) as usize == wanted)
                    .map(|(slot, _)| slot)
                    .collect();
                match (range.first(), range.last()) {
                    (Some(&start), Some(&end)) => (start, end + 1),
                    _ => (0, 0),
                }
            })
            .collect();

        // ---- 5. 每个节点的入边贡献, 按 (source_node, edge_id) 字典序固定 ----
        // `block_width` 已在上面用 `checked_mul` 校验过, 这里直接复用那个值 ——
        // 不再做第二遍可能溢出的乘法。
        // ---- 手动相位对齐第一层：最小值平移（负延时 = 相对提前） ----
        //
        // 对**计划里的全部节点**取最小值；缺表项的节点当延时 0。`min(0, …)` 保证
        // 平移量 ≤ 0，有效延时 = 原值 − min ≥ 0（延迟线只能延时）。
        let min_delay = ordered
            .iter()
            .map(|node| phase.get(node).map_or(0, |align| align.delay_samples))
            .min()
            .unwrap_or(0)
            .min(0);
        let mut states: Vec<NodeState> = ordered
            .iter()
            .map(|&node| {
                // ⭐ 任务单 `#173`：主总线**同样挂链** —— 它在 `render_node` 里
                // 走"求和之后 → 插入"这条与其它总线**完全相同**的路径
                // （此前这里刻意写 `None`，见 `crate::inserts` 模块头 §1）。
                let inserts = inserts
                    .get(&node)
                    .filter(|chain| !chain.is_empty())
                    .map(|chain| {
                        InsertRuntime::new(chain, options.sample_rate, options.block_size)
                    });
                // 主总线恒等：它是混音本身，不是可对齐的轨。恒等的是**有效**值 ——
                // 只把原值归零不够（有效 = 原值 − min，0 − (−240) 仍是 240，整路
                // 母带会被拖后 |min|；R4 实测：A −240 / B 0 时母带第 0 帧变 0）。
                // min 本身仍按全部节点算（master 缺表项当 0，不影响 min ≤ 0）。
                // 实时侧同规则（arming 跳 master，见 R6）。
                let align = phase.get(&node).copied().unwrap_or_default();
                let effective_delay = if node == master {
                    0
                } else {
                    align.delay_samples.saturating_sub(min_delay)
                };
                let phase_invert = node != master && align.invert_polarity;
                NodeState {
                    node,
                    buffer: vec![0.0; block_width],
                    source: None,
                    incoming: Vec::new(),
                    send_automations: Vec::new(),
                    device_param_automations: Vec::new(),
                    delay_lines: Vec::new(),
                    scratch: vec![0.0; block_width],
                    // 默认恒等：没有调用方挂主推子时，`render_node` 在插入链
                    // 之前一个样本都不碰（零音频回归）。
                    input: InputStage::new(),
                    inserts,
                    phase_delay: if effective_delay > 0 {
                        Some(DelayLine::new(effective_delay as usize, options.channels))
                    } else {
                        None
                    },
                    phase_invert,
                    key_buffer: Vec::new(),
                    key_input: None,
                    key_tap: false,
                    key_gain: 1.0,
                    // 默认恒等：没有调用方挂总线推子 / 主总线声相时，`render_node`
                    // 的最后一级一个样本都不碰（零音频回归）。
                    output: OutputStage::new(),
                }
            })
            .collect();
        for (slot, &node) in ordered.iter().enumerate() {
            let list = some_or_continue!(incoming_nodes.get(&node));
            // `fixed_order` 断言键唯一 —— 边身份唯一, 因此这个复合键一定唯一。
            let contributions = sum::fixed_order(list.iter().map(|edge| {
                (
                    (edge.source_node, edge.id),
                    Contribution {
                        source_slot: slot_of[&edge.source_node],
                        source_node: edge.source_node,
                        edge_id: edge.id,
                        gain: edge.gain_db.map_or(1.0, db_to_linear),
                        delay_frames: pdc_plan
                            .delay_of(edge.source_node, edge.destination_node)
                            .unwrap_or(0),
                    },
                )
            }));
            states[slot].delay_lines = contributions
                .iter()
                .map(|contribution| {
                    DelayLine::new(contribution.delay_frames as usize, options.channels)
                })
                .collect();
            states[slot].send_automations = vec![None; contributions.len()];
            states[slot].incoming = contributions;
        }

        Ok(Self {
            states,
            layers,
            master_slot: slot_of[&master],
            longest_path_frames: pdc_plan.longest_path,
            options,
            slot_of,
            sidechain_edges,
            key_routes: BTreeMap::new(),
            lane_key_routes: BTreeMap::new(),
            layer_key_orders: BTreeMap::new(),
        })
    }

    /// 渲染选项。
    #[must_use]
    pub const fn options(&self) -> RenderOptions {
        self.options
    }

    /// 最长延迟关键路径 `L_max` (帧) [ARCH-PDC-001]。
    #[must_use]
    pub const fn longest_path_frames(&self) -> u32 {
        self.longest_path_frames
    }

    /// 挂接侧链键路由（v1 单键；单调：已挂接的目的不再改写，可重复调用）。
    ///
    /// 对每条编译期抽出的侧链声明（边身份升序），取**第一条**满足以下全部
    /// 的边求值，其余登记未求值：
    /// - 目的节点已武装（在 `armed` 里：静态压缩器启用，或非恒等压缩器泳道）；
    /// - 源节点在保留子图里（有槽位）；
    /// - 源的层号**不大于**目的的层号（逆层边落选）；同层边还须不在声明环上
    ///   （见下）。
    ///
    /// 同层求值（逐件＋侧链线期 1）：同层节点在 `execute` 里原本并行渲染、
    /// 彼此读不到对方本块的抽头，旧规则因此要求源层严格更小。同层边求值后，
    /// 该层改走**串行**渲染并按已求值同层边拓扑排序（源在目的之前，见
    /// `layer_key_orders`），键缓冲在本块内即刻可用。**成环的同层边一律不
    /// 求值**：环检测看全部同层声明边（两端都在保留子图里），落在有向环上
    /// 的边（含自边）整组落选、计未求值，其余边不受影响；渲染不因此报错。
    ///
    /// 求值后：目的的 `key_input` 指向源槽位、源的 `key_tap` 置真并按块宽分配
    /// 抽头缓冲、`key_routes` 登记该边。未武装的目的、源不在子图、层序不满足
    /// 或成环的边一律不求值（收据里仍计未求值）。
    ///
    /// 调用纪律：构造期调用（允许分配），渲染执行前完成；执行中不调用。
    pub fn attach_key_armed_nodes(&mut self, armed: &BTreeSet<EntityId>) {
        // 槽位 -> 层号（`layers` 是每层的连续槽位区间）。
        let mut level_of_slot = vec![0u32; self.states.len()];
        for (level, &(start, end)) in self.layers.iter().enumerate() {
            level_of_slot[start..end].fill(level as u32);
        }
        // 先克隆声明表：下面既读声明又写状态，借用上分不开。
        let declarations = self.sidechain_edges.clone();
        // 成环的同层声明边整组落选（环外边不受影响）。
        let cycle_edges = same_layer_cycle_edge_ids(&declarations, &self.slot_of, &level_of_slot);
        let block_width = self.options.block_size * self.options.channels;
        for (edge_id, source_node, dest_node, key_gain_db, source_lane, dest_lane) in declarations {
            // lane 级边（任一端带 lane 键）不走节点级挂接：由
            // `attach_lane_key_routes` 按布局解析；在这里当节点边求值
            // 会把整轨信号当键、与 lane 求值双重计数。
            if source_lane.is_some() || dest_lane.is_some() {
                continue;
            }
            let &dest_slot = some_or_continue!(self.slot_of.get(&dest_node));
            if !armed.contains(&dest_node) {
                continue;
            }
            if self.key_routes.contains_key(&dest_slot) {
                continue;
            }
            let &source_slot = some_or_continue!(self.slot_of.get(&source_node));
            if level_of_slot[source_slot] > level_of_slot[dest_slot] {
                continue;
            }
            if level_of_slot[source_slot] == level_of_slot[dest_slot]
                && cycle_edges.contains(&edge_id)
            {
                continue;
            }
            self.states[dest_slot].key_input = Some(source_slot);
            self.states[dest_slot].key_gain = key_gain_db.map_or(1.0, db_to_linear);
            self.states[source_slot].key_tap = true;
            if self.states[source_slot].key_buffer.is_empty() {
                self.states[source_slot].key_buffer = vec![0.0; block_width];
            }
            self.key_routes.insert(dest_slot, (source_slot, edge_id));
        }
        self.refresh_layer_key_orders();
    }

    /// 按当前 `key_routes` 重算同层键的层内渲染序（`attach_key_armed_nodes` 末尾调用）。
    ///
    /// 约束只有已求值的同层键边（源在目的之前）；无环已由挂接时的环检测
    /// 保证 ⇒ Kahn 拓扑排必覆盖全层。就绪集合取槽位升序 ⇒ 顺序确定。
    fn refresh_layer_key_orders(&mut self) {
        let mut orders: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (layer, &(start, end)) in self.layers.iter().enumerate() {
            let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            let mut indegree: BTreeMap<usize, usize> = (start..end).map(|slot| (slot, 0)).collect();
            for (&dest_slot, &(source_slot, _)) in &self.key_routes {
                if (start..end).contains(&source_slot) && (start..end).contains(&dest_slot) {
                    adjacency.entry(source_slot).or_default().push(dest_slot);
                    *indegree.get_mut(&dest_slot).expect("层内槽位必在入度表里") += 1;
                }
            }
            if adjacency.is_empty() {
                continue;
            }
            let mut ready: BTreeSet<usize> = indegree
                .iter()
                .filter(|&(_, &degree)| degree == 0)
                .map(|(&slot, _)| slot)
                .collect();
            let mut order = Vec::with_capacity(end - start);
            while let Some(&slot) = ready.iter().next() {
                ready.remove(&slot);
                order.push(slot);
                if let Some(dests) = adjacency.get(&slot) {
                    for &dest in dests {
                        let degree = indegree.get_mut(&dest).expect("层内槽位必在入度表里");
                        *degree -= 1;
                        if *degree == 0 {
                            ready.insert(dest);
                        }
                    }
                }
            }
            debug_assert_eq!(order.len(), end - start, "同层键边无环 ⇒ 拓扑序覆盖全层");
            orders.insert(layer, order);
        }
        self.layer_key_orders = orders;
    }

    /// ⭐ 逐件＋侧链期 4：解析 **lane 级**侧链边（任一端带 lane 键的声明）。
    ///
    /// `layouts` = 调用方从工程投影的逐轨 lane 布局（见 [`LaneKeyLayout`]）。
    /// 求值条件（全满足才求值，缺一即落选、收据计未求值、渲染不报错）：
    ///
    /// 1. 源与目的必须是**同一节点**（同轨 lane→lane；跨轨 lane 边本期
    ///    不求值 —— 跨轨抽头要把分组源的组信号引出节点边界，是下一期
    ///    的规格，见期 4 回执缺口）；
    /// 2. **两端都**带 lane 键（只带一端的混合边本期不求值：节点级信号
    ///    与 lane 组信号之间没有已定义的抽头/落点）；
    /// 3. 两端的键都属于该轨某个 lane 组（落在余量里的键没有链、
    ///    没有抽头点 ⇒ 不求值）；
    /// 4. 目的组武装（其链投影含启用压缩器，布局的 `armed_groups`)；
    /// 5. 同一目的组至多一条（边身份升序第一条合格边生效，与节点级
    ///    单键口径一致）。
    ///
    /// 调用纪律：构造期调用（允许分配），`execute` 之前完成；可与
    /// [`Self::attach_key_armed_nodes`] 任意先后（两者消费不相交的声明子集）。
    pub fn attach_lane_key_routes(&mut self, layouts: &BTreeMap<EntityId, LaneKeyLayout>) {
        for (edge_id, source_node, dest_node, key_gain_db, source_lane, dest_lane) in
            self.sidechain_edges.clone()
        {
            let (Some(source_key), Some(dest_key)) = (source_lane, dest_lane) else {
                continue;
            };
            if source_node != dest_node {
                continue;
            }
            let layout = some_or_continue!(layouts.get(&dest_node));
            if !self.slot_of.contains_key(&dest_node) {
                continue;
            }
            let group_of = |key: u8| layout.groups.iter().position(|keys| keys.contains(&key));
            let (Some(source_group), Some(dest_group)) = (group_of(source_key), group_of(dest_key))
            else {
                continue;
            };
            if !layout
                .armed_groups
                .get(dest_group)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let routes = self.lane_key_routes.entry(dest_node).or_default();
            if routes.iter().any(|route| route.dest_group == dest_group) {
                continue;
            }
            routes.push(LaneKeyRoute {
                edge_id,
                source_group,
                dest_group,
                key_gain: key_gain_db.map_or(1.0, db_to_linear),
            });
        }
    }

    /// 已求值的 **lane 级**键路由边身份（节点序、节点内解析序）。
    #[must_use]
    pub fn lane_key_evaluated_edge_ids(&self) -> Vec<EntityId> {
        self.lane_key_routes
            .values()
            .flat_map(|routes| routes.iter().map(|route| route.edge_id))
            .collect()
    }

    /// 已求值的键路由边身份（节点级按目的槽位序，lane 级附于其后）。
    /// 收据的"未求值"计数 = 声明条数 − 本表长度。
    #[must_use]
    pub fn key_evaluated_edge_ids(&self) -> Vec<EntityId> {
        let mut ids: Vec<EntityId> = self
            .key_routes
            .values()
            .map(|&(_, edge_id)| edge_id)
            .collect();
        ids.extend(self.lane_key_evaluated_edge_ids());
        ids
    }

    /// 保留下来的节点身份 (按 `(层号, EntityId)` 排列)。
    #[must_use]
    pub fn nodes(&self) -> Vec<EntityId> {
        self.states.iter().map(|state| state.node).collect()
    }

    /// 每个节点所属的层号。
    #[must_use]
    pub fn node_levels(&self) -> BTreeMap<EntityId, usize> {
        let mut out = BTreeMap::new();
        for (wanted, &(start, end)) in self.layers.iter().enumerate() {
            for state in &self.states[start..end] {
                out.insert(state.node, wanted);
            }
        }
        out
    }

    /// 每个**有通道条运行态**的节点的动态级读数（任务单 `#303`；只读，⛔ 不改音频）。
    ///
    /// 读的是器件自己的计数器（`ChannelStrip::gain_reduction_count` 等），因此这些数
    /// 与判据里的"GR 读数"是**同一个**来源，⛔ 不是第二套测量。返回顺序 = 节点槽位序
    /// （`(层号, EntityId)`），输出稳定。
    ///
    /// ⚠ `execute` **之前**调用得到全零（器件还没有推进）；一次 `execute` 之后读到的
    /// 是**本次**渲染的累计值（`execute` 开头会 `reset` 器件状态）。
    #[must_use]
    pub fn insert_meter_readings(&self) -> Vec<InsertMeterReading> {
        self.states
            .iter()
            .filter_map(|state| {
                let meter = state.inserts.as_ref()?.strip_meter()?;
                Some(InsertMeterReading {
                    node: state.node,
                    strip_frames: meter.strip_frames,
                    gain_reductions: meter.gain_reductions,
                    max_reduction_db: meter.max_reduction_db,
                    current_reduction_db: meter.current_reduction_db,
                    detector_level_db: meter.detector_level_db,
                })
            })
            .collect()
    }

    /// 某个总线节点的**归约顺序**（[`BusInput`] 列表, 按 `(source_node, edge_id)`
    /// 字典序), 以及每条入边的补偿延迟。
    ///
    /// 这是 [ARCH-DET-002] 的可断言形式: 判据直接比较 `source_node` 序列是否等于
    /// EntityId 字典序, 而不是"看起来对"。
    #[must_use]
    pub fn bus_reduction_order(&self, bus: EntityId) -> Option<Vec<BusInput>> {
        let slot = *self.slot_of.get(&bus)?;
        Some(
            self.states[slot]
                .incoming
                .iter()
                .map(|contribution| BusInput {
                    source_node: contribution.source_node,
                    edge_id: contribution.edge_id,
                    delay_frames: contribution.delay_frames,
                })
                .collect(),
        )
    }

    /// 把一条**发送边**的自动化接到计划上（任务单 `#256`）。
    ///
    /// 只接受**保留子图里真的有这条贡献**的边：悬挂/被剪枝的边返回 `false`（调用方
    /// 据此把该泳道继续登记为不支持，而不是谎称应用了）。挂上之后，`execute` 在
    /// [`render_node`] 的入边归约里对这条边乘“静态边增益 × R55 比率”。
    ///
    /// 恒等泳道也可以挂（`is_identity` 为真 ⇒ 仍走原来的静态累加，逐字节不变）；
    /// 是否挂上不影响“没有泳道”的工程。
    pub fn attach_send_automation(&mut self, automation: SendGainAutomation) -> bool {
        let edge_id = automation.edge_id();
        for state in &mut self.states {
            if let Some(index) = state
                .incoming
                .iter()
                .position(|contribution| contribution.edge_id == edge_id)
            {
                state.send_automations[index] = Some(automation);
                return true;
            }
        }
        false
    }

    /// 给一个节点挂**输出级**（任务单 `#296`：总线推子 / 主总线声相）。
    ///
    /// 落点是 `render_node` 的**插入链之后**。恒等输出级可以挂（一个样本都不碰）；
    /// 返回 `false` = 该节点不在保留子图（被剪枝或未知）⇒ 调用方据此如实登记，
    /// 而不是谎称"推子已应用"。
    pub fn attach_output_stage(&mut self, node: EntityId, stage: OutputStage) -> bool {
        let slot = some_or_return!(self.slot_of.get(&node).copied(), false);
        self.states[slot].output = stage;
        true
    }

    /// 给一个节点挂**输入级**（母带链序修复：主总线推子）。
    ///
    /// 落点是 `render_node` 的**输入端求和之后、插入链之前**。恒等输入级可以
    /// 挂（一个样本都不碰）；返回 `false` = 该节点不在保留子图（被剪枝或
    /// 未知）⇒ 调用方据此如实登记，而不是谎称"推子已应用"。
    pub fn attach_input_stage(&mut self, node: EntityId, stage: InputStage) -> bool {
        let slot = some_or_return!(self.slot_of.get(&node).copied(), false);
        self.states[slot].input = stage;
        true
    }

    /// 保留子图里全部**音频入边**身份（按 `(层号, EntityId)` 与归约顺序）。
    ///
    /// ⭐ 任务单 `#337`：`Sidechain` 边**不在**这张表里 —— 它不搬音频，本切片也没有
    /// 键输入消费面。读数层因此可以拿它数"真的进了求和的边"：侧链边的计数恒为 0。
    ///
    /// 读数层用它判定一条 `SendGain` 泳道的落点是否真的会进这次渲染 ——
    /// 与 [`Self::nodes`] 是同一份剪枝事实，⛔ 不复制图算法。
    #[must_use]
    pub fn edge_ids(&self) -> Vec<EntityId> {
        self.states
            .iter()
            .flat_map(|state| {
                state
                    .incoming
                    .iter()
                    .map(|contribution| contribution.edge_id)
            })
            .collect()
    }

    /// 把一条**设备参数**自动化接到计划上（任务单 `#266`）。
    ///
    /// 落点是该节点的插入链运行态（通道条 / Freeverb / 卷积标量）。恒等泳道可以挂
    /// （`value_at_block` 返回 `None`，一个参数都不改）；非恒等泳道要求该节点**已经有**
    /// 插入链运行态（调用方必须先用
    /// [`crate::inserts::project_inserts_with_forced_instances`] 按族强制实例化，见
    /// `crate::inserts` 模块头 §3.1 与本单 `#293` 的 `reverb_wet: 0` 缝），否则返回
    /// `false` —— 调用方据此如实登记，而不是谎称应用了。
    pub fn attach_device_param_automation(&mut self, automation: DeviceParamAutomation) -> bool {
        let track_id = automation.track_id();
        let slot = some_or_return!(self.slot_of.get(&track_id).copied(), false);
        let state = &mut self.states[slot];
        if !automation.is_identity() && state.inserts.is_none() {
            return false;
        }
        state.device_param_automations.push(automation);
        true
    }

    /// 执行渲染。
    ///
    /// `sources` 为计划里**每一条需要发声的节点**提供实现。⭐ 任务单 `#240`
    /// （Logic Pro 的通道条语义）：**有入边的节点同样可以注册自己的源** ——
    /// 源输出与全部入边在节点的**输入端按单位权重线性相加**，再进插入链。
    /// 只有"既没有入边、也没有源"的节点会被拒绝
    /// ([`RenderError::MissingSource`])。
    ///
    /// # 可重复执行 (复位契约)
    ///
    /// 本方法在**每一次**执行开始时复位全部跨执行存活的可变状态 (源槽与各条 PDC 延迟线),
    /// 因此**同一个 [`RenderPlan`] 连续执行多次与每次全新编译再执行逐位等价**。
    /// 入参 `sources` 是"**这一次**用哪些源": 上一次装载的对象一律不再沿用, 本次没给的
    /// 源节点报 [`RenderError::MissingSource`]。
    ///
    /// 没有这一段复位时, 第二次执行的前 `delay_frames` 帧会读到上一次留在延迟线环里的
    /// 尾部样本 (旧数据被重放), 且本次缺失的源会静默沿用上一次的对象。判据是
    /// `tests::a_second_execution_matches_a_fresh_plan` 与
    /// `tests::a_second_execution_does_not_reuse_sources_from_the_first`。
    ///
    /// 源表被拒绝时, 计划里**一个源都没装载** (先整表校验、再装载)。
    ///
    /// # Errors
    ///
    /// 见 [`RenderError`]。
    pub fn execute(
        &mut self,
        sources: BTreeMap<EntityId, Box<dyn AudioSource>>,
    ) -> Result<RenderOutput, RenderError> {
        self.execute_with_progress(sources, None)
    }

    /// 与 [`Self::execute`] 相同，但每完成一块（单线程）或一批（并行）后调用
    /// `progress(processed_frames, total_frames)` 上报已处理量。
    ///
    /// 契约：`progress` 为 `Some` 时先报一次 `(0, total)`，随后每块/每批报一次，
    /// 末次恰为 `(total, total)`（`total > 0` 时）；`processed` 单调不减且恒
    /// `<= total`。`None` 时行为与 [`Self::execute`] 逐位相同。
    pub fn execute_with_progress(
        &mut self,
        sources: BTreeMap<EntityId, Box<dyn AudioSource>>,
        progress: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
    ) -> Result<RenderOutput, RenderError> {
        let channels = self.options.channels;
        let block_size = self.options.block_size;
        let total_frames = self.options.frames;

        // ---- 0. 复位上一次执行留下的可变状态 ----
        //
        // 这一段必须发生在**任何装载之前**, 否则"同一个计划执行两次"与"全新编译再
        // 执行"就不等价: 延迟线的环形缓冲里还留着上一次的尾部样本, 源槽里还留着上一次
        // 的对象。`NodeState::buffer` / `NodeState::scratch` **不需要**复位 ——
        // `render_node` 在读取之前会写满 `buffer[..width]`, 而 `DelayLine::process`
        // 会写满 `scratch[..width]` (见各自文档), 因此每一块读到的都是本块刚写进去的值。
        for state in &mut self.states {
            state.source = None;
            for line in &mut state.delay_lines {
                line.reset();
            }
            // 手动相位对齐的延迟线同样是**跨执行存活**的时间状态 ⇒ 与 PDC 线
            // 同一条复位规则，否则同一个计划执行两次的第二遍会带着第一遍的尾巴。
            if let Some(line) = &mut state.phase_delay {
                line.reset();
            }
            // 发送增益自动化的 5 ms 平滑器也是**跨执行存活**的时间状态 ⇒ 一起复位
            // （回到“tick 0 的曲线值”，与全新构造逐位一致）。
            for automation in state.send_automations.iter_mut().flatten() {
                automation.reset_for_execution();
            }
            // 设备参数自动化的读数（任务单 `#266`）也是跨执行存活的；器件状态在
            // `inserts.reset()` 里复位（`set_params` 不清状态，`reset` 才清）。
            for automation in &mut state.device_param_automations {
                automation.reset_for_execution();
            }
            // 插入器件（EQ 的双二阶状态、混响的梳状/全通线、卷积的分块尾）也是
            // **跨执行存活**的时间状态 ⇒ 必须一起复位，否则第二次执行的尾巴会
            // 带着上一次的残留。
            if let Some(inserts) = &mut state.inserts {
                inserts.reset();
            }
            // 输出级的推子自动化（任务单 `#296`）同样是跨执行存活的时间状态。
            if let Some(automation) = state.output.gain_automation.as_mut() {
                automation.reset_for_execution();
            }
            // B2：输出级的声相自动化同样要复位（平滑器回到 tick 0 的曲线值）。
            if let Some(automation) = state.output.pan_automation.as_mut() {
                automation.reset_for_execution();
            }
        }

        // ---- 1. 先校验整张源表, 再装载 ----
        //
        // 分两遍是刻意的: 校验失败时计划必须留在**定义明确**的状态 (一个源都没装载),
        // 而不是"装到一半就返回"。旧实现在同一个循环里边查边装, 于是被拒的源表会在
        // `states` 里留下排在它前面的那几个源, 下一次执行就把它们当成"调用方给的源"。
        //
        // ⭐ 任务单 `#240`: 这里**不再**拒绝"给有入边的节点注册源"。Logic Pro 的通道条
        // 只有一种形状 —— 输入端求和 → 插入链 → 输出, 软件音源的输出就接在输入端
        // ⇒ "总线既有自己的音源、又接别处的发送"是常态, 两路相加。`render_node` 的
        // 输入端求和负责那一步; 本层只保留"未知节点"的校验。
        for &node in sources.keys() {
            self.slot_of
                .get(&node)
                .copied()
                .ok_or(RenderError::UnknownNode(node))?;
        }
        for (node, source) in sources {
            let slot = self.slot_of[&node];
            self.states[slot].source = Some(source);
        }
        for state in &self.states {
            if state.incoming.is_empty() && state.source.is_none() {
                return Err(RenderError::MissingSource(state.node));
            }
        }

        // ---- 1a. ⭐ 逐件＋侧链期 4：把已求值的 lane 键路由交給对应节点的源 ----
        //
        // 收据已在挂接时把这些边算作已求值 ⇒ 源不接受就是假收据：
        // 响亮失败，⛔ 不静默丢弃。没有 lane 路由的计划一个源都不碰。
        for (node, routes) in &self.lane_key_routes {
            let slot = self.slot_of[node];
            let source = some_or_return!(
                self.states[slot].source.as_mut(),
                Err(RenderError::MissingSource(*node))
            );
            if !source.attach_lane_keys(routes) {
                return Err(RenderError::Source {
                    node: *node,
                    message: "lane 级侧链键路由无处落点：该节点的源不是逐件分组源".to_owned(),
                });
            }
        }

        // ---- 1b. ⭐ 第五份报告 B-1：区间渲染先定位 ----
        //
        // `start_frame > 0` 时把每个已装载的源定位到起点（跨点音符由
        // 支持追补的源预滚追补，语义见 [`RenderOptions::start_frame`]
        // 与 [`AudioSource::seek_to`]）；
        // 任一源拒绝定位 ⇒ 整次执行响亮失败，⛔ 不回退成"从 0 渲再切"
        // （那正是本条要删掉的假区间渲染）。`start_frame == 0` 时一个
        // 源都不碰 ⇒ 旧行为逐位不变。
        let start_frame = self.options.start_frame;
        if start_frame > 0 {
            for state in &mut self.states {
                if let Some(source) = &mut state.source {
                    source
                        .seek_to(start_frame)
                        .map_err(|message| RenderError::Source {
                            node: state.node,
                            message: format!("区间渲染定位到帧 {start_frame} 失败: {message}"),
                        })?;
                }
            }
        }

        let thread_count = match self.options.threads {
            None | Some(0) => default_thread_count().max(1),
            Some(n) => n,
        };
        let blocks = total_frames.div_ceil(block_size as u64);
        // `frames * channels` 的可表示性由 `compile` 的 `checked_mul` 定下 (那一步不过就
        // 拿不到这个计划), 因此这里的乘法不会溢出 —— 不需要第二遍检查。
        let mut samples = vec![0.0f32; (total_frames as usize) * channels];
        if let Some(progress) = progress {
            progress(0, total_frames);
        }

        let has_parallel_layer = self
            .layers
            .iter()
            .enumerate()
            .any(|(layer, &(start, end))| {
                end - start > 1 && !self.layer_key_orders.contains_key(&layer)
            });

        if thread_count <= 1 || !has_parallel_layer {
            let states = &mut self.states;
            let layers = &self.layers;
            let layer_key_orders = &self.layer_key_orders;
            let master_slot = self.master_slot;
            for block_index in 0..blocks {
                // ⭐ B-1：块从 `start_frame` 起连续推进（源的推进契约读的是
                // 绝对 `first_frame`）；写进输出缓冲的偏移按**区间内**位置算。
                let first_frame = start_frame + block_index * block_size as u64;
                let frames =
                    ((total_frames - block_index * block_size as u64) as usize).min(block_size);
                let context = BlockContext {
                    block_index,
                    first_frame,
                    frames,
                    channels,
                    sample_rate: self.options.sample_rate,
                    seed: self.options.seed,
                };
                let width = context.width();

                for (layer, &(start, end)) in layers.iter().enumerate() {
                    if let Some(order) = layer_key_orders.get(&layer) {
                        for &slot in order {
                            let node_id = states[slot].node;
                            let mut state =
                                std::mem::replace(&mut states[slot], detached_state(node_id));
                            let rendered = render_node(&mut state, &*states, context, width);
                            states[slot] = state;
                            rendered?;
                        }
                        continue;
                    }
                    let (done, current) = states.split_at_mut(start);
                    let done: &[NodeState] = done;
                    let current = &mut current[..end - start];
                    for state in current {
                        render_node(state, done, context, width)?;
                    }
                }

                let master = &states[master_slot].buffer[..width];
                let offset = (block_index as usize) * block_size * channels;
                samples[offset..offset + width].copy_from_slice(master);
                if let Some(progress) = progress {
                    progress(
                        ((block_index + 1) * block_size as u64).min(total_frames),
                        total_frames,
                    );
                }
            }
        } else {
            // 粗粒度宏块调度：把每层最多 64 块（8192 帧 @ 128 帧块）合批到一次 Rayon 派发，
            // 并将单节点层（如 master）直接在调用线程执行，避免逐 128 帧同步屏障开销，
            // 同时严格保持每节点按 block_index 升序串行推进与固定入边归约顺序 [ARCH-DET-002]。
            let pool = cached_thread_pool(thread_count)?;
            let block_width = block_size * channels;
            let chunk_blocks = (8192 / block_size.max(1))
                .clamp(1, 64)
                .min(usize::try_from(blocks).unwrap_or(usize::MAX))
                .max(1);
            let mut chunk_buffers: Vec<Vec<f32>> =
                vec![vec![0.0; chunk_blocks * block_width]; self.states.len()];
            let mut chunk_key_buffers: Vec<Vec<f32>> = self
                .states
                .iter()
                .map(|s| {
                    if s.key_tap {
                        vec![0.0; chunk_blocks * block_width]
                    } else {
                        Vec::new()
                    }
                })
                .collect();

            pool.install(|| -> Result<(), RenderError> {
                let states = &mut self.states;
                let layers = &self.layers;
                let layer_key_orders = &self.layer_key_orders;
                let master_slot = self.master_slot;
                let sample_rate = self.options.sample_rate;
                let seed = self.options.seed;

                let mut chunk_start = 0u64;
                while chunk_start < blocks {
                    let chunk_len = ((blocks - chunk_start) as usize).min(chunk_blocks);
                    for (layer, &(start, end)) in layers.iter().enumerate() {
                        if let Some(order) = layer_key_orders.get(&layer) {
                            for &slot in order {
                                let state = &mut states[slot];
                                let mut my_buf = std::mem::take(&mut chunk_buffers[slot]);
                                let mut my_key = std::mem::take(&mut chunk_key_buffers[slot]);
                                let rendered = render_node_chunk(
                                    state,
                                    &mut my_buf,
                                    &mut my_key,
                                    &chunk_buffers,
                                    &chunk_key_buffers,
                                    chunk_start,
                                    chunk_len,
                                    total_frames,
                                    start_frame,
                                    block_size,
                                    channels,
                                    block_width,
                                    sample_rate,
                                    seed,
                                );
                                chunk_buffers[slot] = my_buf;
                                chunk_key_buffers[slot] = my_key;
                                rendered?;
                            }
                            continue;
                        }
                        let (done_bufs, rest_bufs) = chunk_buffers.split_at_mut(start);
                        let (done_keys, rest_keys) = chunk_key_buffers.split_at_mut(start);
                        let done_bufs: &[Vec<f32>] = done_bufs;
                        let done_keys: &[Vec<f32>] = done_keys;
                        let current_states = &mut states[start..end];
                        let current_bufs = &mut rest_bufs[..end - start];
                        let current_keys = &mut rest_keys[..end - start];
                        if end - start <= 1 {
                            for ((state, my_buf), my_key) in current_states
                                .iter_mut()
                                .zip(current_bufs.iter_mut())
                                .zip(current_keys.iter_mut())
                            {
                                render_node_chunk(
                                    state,
                                    my_buf,
                                    my_key,
                                    done_bufs,
                                    done_keys,
                                    chunk_start,
                                    chunk_len,
                                    total_frames,
                                    start_frame,
                                    block_size,
                                    channels,
                                    block_width,
                                    sample_rate,
                                    seed,
                                )?;
                            }
                        } else {
                            current_states
                                .par_iter_mut()
                                .zip(current_bufs.par_iter_mut())
                                .zip(current_keys.par_iter_mut())
                                .try_for_each(|((state, my_buf), my_key)| {
                                    render_node_chunk(
                                        state,
                                        my_buf,
                                        my_key,
                                        done_bufs,
                                        done_keys,
                                        chunk_start,
                                        chunk_len,
                                        total_frames,
                                        start_frame,
                                        block_size,
                                        channels,
                                        block_width,
                                        sample_rate,
                                        seed,
                                    )
                                })?;
                        }
                    }

                    let master_buf = &chunk_buffers[master_slot];
                    for local_b in 0..chunk_len {
                        let block_index = chunk_start + local_b as u64;
                        let frames = ((total_frames - block_index * block_size as u64) as usize)
                            .min(block_size);
                        let width = frames * channels;
                        let src_offset = local_b * block_width;
                        let dst_offset = (block_index as usize) * block_width;
                        samples[dst_offset..dst_offset + width]
                            .copy_from_slice(&master_buf[src_offset..src_offset + width]);
                    }
                    chunk_start += chunk_len as u64;
                    if let Some(progress) = progress {
                        progress(
                            (chunk_start * block_size as u64).min(total_frames),
                            total_frames,
                        );
                    }
                }
                Ok(())
            })?;
        }

        let digest = RenderOutput::digest_of(&samples);
        Ok(RenderOutput {
            samples,
            frames: total_frames,
            channels,
            blocks,
            longest_path_frames: self.longest_path_frames,
            digest,
        })
    }
}

/// 同层侧链声明边里落在有向环上的边身份集合（逐件＋侧链线期 1）。
///
/// 环检测只看**同层**声明边（源、目的都在保留子图里）：跨层边的源层严格
/// 更小、沿边层号严格递增 ⇒ 不可能成环；环必全同层。自边是长度为 1 的环。
/// 判定用可达性：边 `u → v` 在环上 ⇔ `v` 能沿同层声明边到达 `u`。图规模
/// 是工程节点数，逐点 DFS 是编译期一次性成本。
fn same_layer_cycle_edge_ids(
    declarations: &[SidechainEdgeDecl],
    slot_of: &BTreeMap<EntityId, usize>,
    level_of_slot: &[u32],
) -> BTreeSet<EntityId> {
    let mut adjacency: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut same_layer: Vec<(EntityId, usize, usize)> = Vec::new();
    for (edge_id, source_node, dest_node, ..) in declarations {
        let (Some(&source_slot), Some(&dest_slot)) =
            (slot_of.get(source_node), slot_of.get(dest_node))
        else {
            continue;
        };
        if level_of_slot[source_slot] != level_of_slot[dest_slot] {
            continue;
        }
        adjacency.entry(source_slot).or_default().push(dest_slot);
        same_layer.push((*edge_id, source_slot, dest_slot));
    }
    // 每个有出边的节点沿声明边可达的集合（含自身，当且仅当它在环上或有自边）。
    let mut reachable: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &start in adjacency.keys() {
        let mut seen = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            if let Some(next) = adjacency.get(&node) {
                stack.extend(next.iter().copied());
            }
        }
        reachable.insert(start, seen);
    }
    same_layer
        .iter()
        .filter(|(_, source_slot, dest_slot)| {
            reachable
                .get(dest_slot)
                .is_some_and(|set| set.contains(source_slot))
        })
        .map(|(edge_id, _, _)| *edge_id)
        .collect()
}

/// 占位状态：同层键层串行渲染时，把当前节点的状态整份取出后留在槽位里的
/// 空壳。它**从不被渲染**（`render_node` 只读已渲染节点的 `buffer` /
/// `key_buffer`；当前节点不是自己的入边源，已求值的键源也必已渲染），
/// 渲染完立即换回真状态。
fn detached_state(node: EntityId) -> NodeState {
    NodeState {
        node,
        buffer: Vec::new(),
        source: None,
        incoming: Vec::new(),
        send_automations: Vec::new(),
        device_param_automations: Vec::new(),
        delay_lines: Vec::new(),
        scratch: Vec::new(),
        input: InputStage::new(),
        inserts: None,
        phase_delay: None,
        phase_invert: false,
        key_buffer: Vec::new(),
        key_input: None,
        key_tap: false,
        key_gain: 1.0,
        output: OutputStage::new(),
    }
}

enum UpstreamView<'a> {
    States(&'a [NodeState]),
    Chunk {
        buffers: &'a [Vec<f32>],
        key_buffers: &'a [Vec<f32>],
        offset: usize,
    },
}

impl<'a> UpstreamView<'a> {
    #[inline]
    fn buffer(&self, slot: usize, width: usize) -> &[f32] {
        match self {
            Self::States(states) => &states[slot].buffer[..width],
            Self::Chunk {
                buffers, offset, ..
            } => &buffers[slot][*offset..*offset + width],
        }
    }

    #[inline]
    fn key_buffer(&self, slot: usize, start: usize, end: usize) -> &[f32] {
        match self {
            Self::States(states) => &states[slot].key_buffer[start..end],
            Self::Chunk {
                key_buffers,
                offset,
                ..
            } => &key_buffers[slot][*offset + start..*offset + end],
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_node_chunk(
    state: &mut NodeState,
    my_buf: &mut [f32],
    my_key: &mut [f32],
    done_bufs: &[Vec<f32>],
    done_keys: &[Vec<f32>],
    chunk_start: u64,
    chunk_len: usize,
    total_frames: u64,
    start_frame: u64,
    block_size: usize,
    channels: usize,
    block_width: usize,
    sample_rate: u32,
    seed: u64,
) -> Result<(), RenderError> {
    for local_b in 0..chunk_len {
        let block_index = chunk_start + local_b as u64;
        let first_frame = start_frame + block_index * block_size as u64;
        let frames = ((total_frames - block_index * block_size as u64) as usize).min(block_size);
        let context = BlockContext {
            block_index,
            first_frame,
            frames,
            channels,
            sample_rate,
            seed,
        };
        let width = context.width();
        let upstream_offset = local_b * block_width;
        let upstream = UpstreamView::Chunk {
            buffers: done_bufs,
            key_buffers: done_keys,
            offset: upstream_offset,
        };
        render_node_with_upstream(state, &upstream, context, width)?;
        my_buf[upstream_offset..upstream_offset + width].copy_from_slice(&state.buffer[..width]);
        if state.key_tap {
            my_key[upstream_offset..upstream_offset + width]
                .copy_from_slice(&state.key_buffer[..width]);
        }
    }
    Ok(())
}

/// 渲染一个节点的一块：**输入端求和**（自己的源 ＋ 全部入边）→ **输入级**
/// （[`InputStage`]，主总线推子；恒等时不碰样本）→ 插入链 → **输出级**
/// （[`OutputStage`]，任务单 `#296`）。
///
/// ⭐ 任务单 `#240`（Logic Pro 的通道条语义）：Logic 的通道条只有一种形状 ——
/// `输入端求和 → 插入链 → 输出`，软件音源的输出就接在**输入端**。因此这里**不是**
/// 两条分支（"源节点" vs "总线节点"），而是一条：`buffer` 先装自己的源（若有），
/// 再把全部入边按固定顺序累加到**同一个** `buffer` 上，最后过插入链。
///
/// 关键性质（判据 `insert_chain.rs::the_source_and_the_incoming_edge_are_summed_before_the_insert_chain`
/// 钉住）：两路在插入链**之前**已经合并 ⇒ 插入链同时处理两路，而不是只处理入边。
fn render_node(
    state: &mut NodeState,
    done: &[NodeState],
    context: BlockContext,
    width: usize,
) -> Result<(), RenderError> {
    let upstream = UpstreamView::States(done);
    render_node_with_upstream(state, &upstream, context, width)
}

fn render_node_with_upstream(
    state: &mut NodeState,
    done: &UpstreamView<'_>,
    context: BlockContext,
    width: usize,
) -> Result<(), RenderError> {
    let NodeState {
        node,
        buffer,
        source,
        incoming,
        send_automations,
        device_param_automations,
        delay_lines,
        scratch,
        input,
        inserts,
        phase_delay,
        phase_invert,
        key_buffer,
        key_input,
        key_tap,
        key_gain,
        output,
    } = state;

    // ---- 输入端: 自己的源（若有）先写进来 ----
    //
    // 与 Logic 同形: 软件音源的输出进入通道条的**输入端**（与 send 同一个加法点）,
    // 而不是在插入链之后另加一路。源节点的 `inserts` 因此也处理自己的源
    // （这正是 `#173` 主总线挂链之后一直没变的那条路径）。
    buffer[..width].fill(0.0);
    if let Some(source) = source.as_mut() {
        source.render_block(context, &mut buffer[..width])?;
    } else if incoming.is_empty() {
        // 源槽为空且没有入边 ⇒ 没有声音可发; 保留 `MissingSource` 的响亮失败
        // （编译期不拒绝源槽为空的总线, 因为它的声音由入边归约得到）。
        return Err(RenderError::MissingSource(*node));
    }

    // ---- 输入端: 全部入边累加到同一个 buffer（含自己的源） ----
    //
    // [ARCH-DET-002] 固定顺序的**单线程串行累加**。`incoming` 在编译期已按
    // (source_node, edge_id) 字典序排好, 这里的 for 循环顺序就是全部。
    for (index, contribution) in incoming.iter().enumerate() {
        let upstream = done.buffer(contribution.source_slot, width);
        let line = &mut delay_lines[index];
        let source_slice = if line.is_bypass() {
            // 绝大多数边没有补偿延迟: 直接累加, 连一次拷贝都不要。
            upstream
        } else {
            line.process(upstream, &mut scratch[..width]);
            &scratch[..width]
        };
        // 任务单 `#256`：发送增益自动化挂在这一条**入边**上。没有泳道、或泳道恒等
        // ⇒ 走与修前**逐位相同**的 `sum::accumulate_into`；非恒等 ⇒ 块级求值 +
        // 逐样本 5 ms 平滑后累加（与 `TrackVolume` 共用同一套求值/平滑实现）。
        match &mut send_automations[index] {
            Some(automation) if !automation.is_identity() => {
                automation.accumulate_block(
                    source_slice,
                    &mut buffer[..width],
                    context.first_frame,
                    context.frames,
                    context.channels,
                    contribution.gain,
                );
            }
            _ => {
                sum::accumulate_into(source_slice, &mut buffer[..width], contribution.gain);
            }
        }
    }
    // ---- 输入级（母带链序修复）：求和之后、插入链之前 ----
    //
    // 主总线推子挂在这里（[`InputStage`]，调用方经 `attach_input_stage` 挂）：
    // 推子先把信号送进插入链，链尾的限幅器因此是母带链最后一环 —— 推子推过
    // 0 dB 只会让限幅器压得更多，⛔ 不再把限幅后的成品整体抬过 0 dBFS。
    // 恒等（未挂 / 推子 0 dB）时一个样本都不碰。
    input.apply_gain(
        buffer,
        context.first_frame,
        context.frames,
        context.channels,
    );
    // 插入点: **输入端求和之后**（本票的裁决 —— Aux 返回轨因此也能被它自己的链处理）。
    // ⭐ 任务单 `#173`：主总线也走这一行（`inserts` 不再是 `None`）⇒ 导出里
    // master 上的设备真的生效；顺序与实时侧同一条链：EQ → 混响 → 卷积。
    // ⭐ 任务单 `#240`：自己的源也已经在上面进了 `buffer` ⇒ 同一条链同时处理两路。
    // ⭐ 任务单 `#266`：有**非恒等**设备参数泳道时，把本块按 128 帧切段，每段**起点**
    // 求一次曲线值 → `apply_device_params`（`ChannelStrip::set_params` 重算系数）→
    // 再跑那一段。⛔ 不逐样本平滑：改的是参数，不是增益。没有设备参数泳道（或全是恒等）
    // 时走**原来那一句** `inserts.process` ⇒ 产物逐位不变（含任意 `block_size`）。
    if let Some(inserts) = inserts.as_mut() {
        if device_param_automations
            .iter()
            .all(DeviceParamAutomation::is_identity)
        {
            if let Some(source_slot) = *key_input {
                inserts.process_with_key(
                    &mut buffer[..width],
                    done.key_buffer(source_slot, 0, width),
                    *key_gain,
                );
            } else {
                inserts.process(&mut buffer[..width]);
            }
        } else {
            let channels = context.channels;
            let mut offset = 0usize;
            while offset < context.frames {
                let chunk = (context.frames - offset).min(AUTOMATION_BLOCK_SIZE);
                let block_first = context.first_frame.saturating_add(offset as u64);
                for automation in device_param_automations.iter_mut() {
                    // 字段来自泳道自己（`#267`：通道条整组；`#293`：混响/卷积标量），
                    // ⛔ 本层不写"哪些名字"的表。
                    if let (Some(value), Some(field)) =
                        (automation.value_at_block(block_first), automation.field())
                    {
                        inserts.apply_device_params(field, value);
                    }
                }
                if let Some(source_slot) = *key_input {
                    let key = done.key_buffer(
                        source_slot,
                        offset * channels,
                        (offset + chunk) * channels,
                    );
                    inserts.process_with_key(
                        &mut buffer[offset * channels..(offset + chunk) * channels],
                        key,
                        *key_gain,
                    );
                } else {
                    inserts.process(&mut buffer[offset * channels..(offset + chunk) * channels]);
                }
                offset += chunk;
            }
        }
    }
    // ---- 键抽头（侧链 v1）：插入链之后、输出级之前 ----
    //
    // 抽头点 = 链后、声相前；**推子前后看节点种类**：有音源的轨，推子在源侧就已
    // 乘进样本（`NoteSchedule::track_gain` / `TrackSource` 的增益）⇒ 这里是推子**后**；
    // 总线节点的推子在本函数末尾的 `output.apply`（抽头之后）⇒ 那里才是推子前。
    // 离线 PDC 在边上、不在节点缓冲里，因此抽头天然不含 PDC。只有被某条已求值侧链边抽头的节点
    // 才写（`key_tap` 由 `attach_key_armed_nodes` 置真并配好块宽缓冲；
    // `width <= block_size * channels` 恒成立 ⇒ 切片不越界）。
    if *key_tap {
        key_buffer[..width].copy_from_slice(&buffer[..width]);
    }
    // ---- 输出级（任务单 `#296`）：**插入链之后**、母线求和之前 ----
    //
    // 这是"通道条"的最后一级（源 → 插入 → 推子 → 声相 → 母线）。本单只让
    // 总线节点有推子、主总线有声相（见 [`OutputStage`] 的文档）；恒等时
    // `apply` 第一条判据就返回 ⇒ 其它节点、以及没有接线过的计划逐位不变。
    output.apply(
        buffer,
        context.first_frame,
        context.frames,
        context.channels,
    );
    // ---- 手动相位对齐（第一层）：输出级之后、下游读节点 buffer 之前 ----
    //
    // 位置刻意在最后：延时与反转作用于本轨的**最终**输出（源＋入边＋插入＋
    // 推子/声相），下游节点读到的就是对齐后的信号。有效延时已在编译期做过
    // 最小值平移（负延时 = 相对提前），这里只剩 ≥ 0 的延时与一个开关；
    // 恒等轨（`phase_delay` 为 `None` 且不反转）一个样本都不碰。
    // `scratch` 在入边循环之后已无用，复用它作延迟线的中转缓冲。
    if let Some(line) = phase_delay.as_mut() {
        line.process(&buffer[..width], &mut scratch[..width]);
        buffer[..width].copy_from_slice(&scratch[..width]);
    }
    if *phase_invert {
        for sample in buffer[..width].iter_mut() {
            *sample = -*sample;
        }
    }
    Ok(())
}
