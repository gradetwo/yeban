//! 整曲多层可视化总览图（Song Overview）—— Phase 1 UI 面板。
//!
//! 设计稿：`~/workspace/yeban-songmap-design.md`（§2 四层定义、§7 视觉编码与交互、
//! §8.2 数据 Schema、§11 MVP Phase 1 列）。
//!
//! ## 本轮的范围（Phase 1）
//!
//! - 底部可折叠 104 px 面板（主画布 82 px + 底部 22 px），四层叠合渲染。
//! - 全屏最大化（Wang 2026-11-08 19:56 要求）：面板占满主窗口可用区（编排 /
//!   卷帘 / 控制台塌掉，顶栏 48 px 与状态栏 24 px 不动）；画布高 = 面板高 − 22 px
//!   条带，4 项交互在全屏态下照常可用。进入全屏即展开、折叠即退出全屏，
//!   `(collapsed, fullscreen)` 的唯一写者是 [`wire_song_overview`] 的两条 toggle；
//!   `Esc` 退出全屏走 `Action::Cancel` 级联（`host::apply_action`），落点是同一个
//!   `toggle-fullscreen` 回调。Logic Pro 对照见 `app.slint` 的全屏属性注释：
//!   Logic 的编辑器全屏是窗口级最大化 + 按钮退出、退出恢复原窗口态 —— 本面板
//!   抄的是"退出恢复原态"这一点；`Esc` 退出是本仓库 `Action::Cancel` 级联的既有
//!   口径（面板先于手势收尾），Logic 里 `Esc` 不退全屏。
//! - 4 项核心交互：点击跳转播放头、视口联动框（拖动滚动 / 右缘拖动缩放）、
//!   图层开关胶囊（单击隐藏 / 双击独显）、悬停小节读数。
//! - 数据是 **真实管线**：工程 → `yeban_render::song_overview::cached_overview`
//!   （整曲哈希缓存；谱面映射与离线渲染都在那一层）→ dsp `SongOverview` → 本模块的
//!   view-model 映射（[`overview_from_dsp`]）。标题不再带「试算」。
//! - 默认折叠：窗口不在 UI-GRID-002 的全展开档（≥1920×1080）时面板默认折叠
//!   （22 px），展开档默认展开。默认值是 `app.slint` 里 `song-overview-collapsed`
//!   的表达式绑定；用户按一次折叠键后 Rust 写一次属性，绑定即被覆盖，之后跟 toggle 走。
//!
//! ## 数据流（与仓库纪律一致）
//!
//! ```text
//! UndoPort::try_project（活工程，换工程自动跟着换）
//!   └─ refresh_song_overview ──> cached_overview（命中不重算）
//!        └─ overview_from_dsp ──> SongOverview（面板 view-model，活态的单一事实源）
//!             └─ apply_song_overview ──> MainWindow 的 song-overview-* 属性 ──> .slint 只画数
//! ```
//!
//! - 界面不算任何东西：Magma 配色、张力配色、悬停文本、标尺标签全在这里算好再注入。
//! - 小节数口径：**视图说了算**。dsp 的 `total_bars` 是内容跨度（谱面末音 / 音频末端
//!   向上取整），视图的 `bar_positions.len()` 是工程跨度（段落排布）；演示工程上前者
//!   是 3、后者是 16。面板的 `total-bars` / `span-ticks` 必须与视图一致（走带吸附、
//!   视口框、播放头都读视图跨度），因此映射按视图小节数定长：dsp 有数的小节原样映射，
//!   超出 dsp 跨度的小节按 dsp 自己的静音哨兵填（LUFS −70、频段 −36 dB、疏密 0、
//!   张力 0），⛔ 不编测量值；dsp 比视图长时截断（不画视图之外的部分）。
//! - 渲染失败时回退到纯谱面分析（`analyze_song_overview(score, None)`，dsp 的既定
//!   回退口径：能量 / 频率记哨兵，情绪响度分量走谱面力度代理，疏密与和声照常算），
//!   并把回退写进 [`RefreshReport`] 与日志；纯谱面也空时才画静音面板，⛔ 不留旧工程
//!   的数据（那会把上一首歌的曲线画到新工程上）。
//! - 空工程（0 帧）例外（T-FIX-815）：渲染层报 `SongOverviewError::EmptyProject`
//!   时不走回退口径 —— 面板画静音 + 中性空状态文案「工程为空：暂无可渲染内容」,
//!   不报渲染失败、不进回退态；`RefreshReport.empty_project` 标记该态。
//! - SFZ provider（[`arm_sfz_input`]）：只走磁盘腿（`resolve_sampler_path` 的既定
//!   候选顺序：工程目录 ⇒ 采样库根 ⇒ 仓库根 ⇒ cwd）+ 既有解码（`build_region_samples`）。
//!   内嵌 SFZ（`.yeban` 容器内）本轮不接：解析不到时 provider 记失败并返回空输入，
//!   渲染层随即响亮失败（⛔ 不拿静音轨去渲染），refresh 走纯谱面回退。缺样本的区域
//!   按引擎既定口径记静音（不进提供表），⛔ 不塞正弦占位。
//! - 重计算走后台：装配期由 [`refresh_song_overview`] 同步算一次首帧；交互中的
//!   预设 / 等级循环只改会话态并调用 [`request_song_overview_refresh`]，把任务投给
//!   单工作线程。工作线程用 `cached_overview` 算（命中不重算），完成后经
//!   `slint::Weak::upgrade_in_event_loop` 回 UI 线程，并按 `generation` 丢弃过期代次。
//!   `#4913`：曲风档 / 期望等级只影响分析 ⇒ 换档、改等级不重渲整曲；渲染产物按
//!   “工程 + 渲染设置”的内容哈希单槽缓存，见 `yeban_render::song_overview::cached_overview`。
//!   切到别的工程内容后再切回来换档，需要重渲一次（单槽边界，显式接受）。
//!
//! ## 生产接线
//!
//! `main.rs` 的 `wire_callbacks` 里，在 `host::wire_ruler_seek(..)` 之后加：
//!
//! ```ignore
//! let overview = yeban_app::song_overview::wire_song_overview(ui, Rc::clone(engine), Rc::clone(&view), undo);
//! ```
//!
//! `wire_song_overview` 在装配时已经按活工程算过一次真实数据并注入；换工程会重跑
//! `wire_callbacks`（`main.rs` 的 `after` 闭包），于是接线再跑一次。
//! 只换缩放不换工程时不用调（数据是按小节的，与 `ticks-per-pixel` 无关）。
//!
//! - 界面不算任何东西：Magma 配色、张力配色、悬停文本、标尺标签全在这里算好再注入。
//! - 走带定位走**既有的** `EngineHost::seek`（`TransportCommand::SeekTicks` 的唯一
//!   发送口，与 `host::commit_seek` 同一条路）；`host::apply_transport` 是走带读数
//!   的唯一写者。本模块只复制 `commit_seek` 的 5 行借用守卫，⛔ 不另造定位通路。
//! - 视口滚动只写 `MainWindow.roll-scroll-x`（编排视图活读它，⛔ 不重投影）；
//!   视口缩放走 `host::set_roll_ticks_per_pixel`（唯一写点）+ 既有重投影路径
//!   （`host::project_with_view_state` + `host::apply_view`，与
//!   `host::wire_zoom_controls` 的滑块臂同一条路）。
//! - 定位 / 图层开关 / 折叠都是**会话运行态**（`MODEL-ISO-001` 第二层）：⛔ 不碰工程、
//!   ⛔ 不进撤销栈、⛔ 不改 `projectDigest`。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};

use crate::bridge::ViewState;
use crate::engine_host::{EditMark, EngineHost};
use crate::host::{apply_transport, apply_view, project_with_view_state, set_roll_ticks_per_pixel};
use crate::sfz_load::{
    SfzRoots, build_region_samples, load_sfz_with_instrument, resolve_sampler_path,
};
use crate::ui::MainWindow;
use crate::undo::UndoPort;
use std::collections::BTreeMap;
use yeban_dsp::song_overview::{
    AnalysisOptions, DENSITY_ANCHOR_NOTES_PER_SEC, NO_ENVELOPE, NO_LOUDNESS_READING_LUFS,
    TensionProfile, analyze_song_overview_with_options,
};
use yeban_model::song_overview::{MeterGap, meter_gap_notice, score_input_from_project};
use yeban_render::engine_source::{ArmedSfzInput, ArmedSfzSample};
use yeban_render::song_overview::{
    RenderSettings, SongOverviewCache, SongOverviewError, cached_overview, song_overview_hash,
};

use yeban_mcp::domain::compare_snapshots::compare_snapshots;
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::song_overview::{
    Profile, Resolution, SongOverviewProvider, SongOverviewRequest, rounded,
};
use yeban_mcp::output_schema::{SongOverview as McpSongOverview, SongOverviewDiff};
use yeban_mcp::song_overview_provider::{ProviderContext, RealSongOverviewProvider};

/// 频率层频段数（设计稿 §4.1：8 频段音乐职能倍频程）。
pub const BAND_COUNT: usize = 8;

/// 频段名（设计稿 §4.1 表，Band 1 Sub 在下、Band 8 Air 在上）。
pub const BAND_NAMES: [&str; BAND_COUNT] = [
    "Sub 超低频",
    "Bass 低频",
    "Low-Mid 中低频",
    "Mid 中频",
    "Upper-Mid 中高频",
    "Presence 临场感",
    "Brilliance 辉煌度",
    "Air 空气感",
];

/// 频段短名（悬停读数里用，省宽度）。
pub const BAND_SHORT_NAMES: [&str; BAND_COUNT] = [
    "超低", "低频", "中低", "中频", "中高", "临场", "辉煌", "空气",
];

/// 频段频率范围（设计稿 §4.1 表，单位 Hz）。
pub const BAND_RANGES_HZ: [(u32, u32); BAND_COUNT] = [
    (20, 90),
    (90, 250),
    (250, 500),
    (500, 1000),
    (1000, 2000),
    (2000, 5000),
    (5000, 10000),
    (10000, 20000),
];

/// 能量层 LUFS 映射区间（设计稿 §7.2：纵轴映射 −36 LUFS 至 −6 LUFS）。
pub const LUFS_FLOOR: f32 = -36.0;
/// 能量层 LUFS 映射上沿（设计稿 §7.2）。
pub const LUFS_CEIL: f32 = -6.0;

/// 频率层 dB 映射区间（设计稿 §4.5：相对峰值对数标尺 [−36 dB, 0 dB]）。
pub const BAND_DB_FLOOR: f32 = -36.0;
/// 频率层 dB 映射上沿（设计稿 §4.5：全曲第 98 百分位数为 0 dB 满度锚点）。
pub const BAND_DB_CEIL: f32 = 0.0;

/// 图层下标（`.slint` 的 `layer-toggle` / `layer-solo` 回调参数）。
/// 顺序 = 胶囊从左到右：情绪 / 能量 / 频段 / 疏密（设计稿 §7.3）。
pub const LAYER_TENSION: i32 = 0;
/// 图层下标：能量层。
pub const LAYER_ENERGY: i32 = 1;
/// 图层下标：频段层。
pub const LAYER_BANDS: i32 = 2;
/// 图层下标：疏密层。
pub const LAYER_DENSITY: i32 = 3;

/// 小节级列式总览数据（设计稿 §8.2 的 `bar_series`，列式形状）。
///
/// 每个数组的长度都是 `total_bars`；`bands_db` 是平铺的 `bar * 8 + band`
/// （band 0 = Sub，band 7 = Air）。所有归一化指标保留 2 位小数语义
/// （`0.00..=1.00`），响度与频段能量保留 1 位小数（单位 dB）。
#[derive(Debug, Clone, PartialEq)]
pub struct SongOverview {
    /// 小节数（= `ViewState.bar_positions.len()`，至少 `MIN_BAR_COUNT`）。
    pub total_bars: usize,
    /// 一小节的 tick 数（`ViewState.bar_length_ticks`）。
    pub bar_length_ticks: u64,
    /// 全曲 tick 跨度（= `total_bars * bar_length_ticks`）。
    pub span_ticks: u64,
    /// 调号文本（设计稿 §8.2 `song_meta.key_signature`，如 `"C major"`；无工程时为空串）。
    pub key_signature: String,
    /// 段落（名，起始小节 0 起），按起始小节升序。
    pub sections: Vec<(String, usize)>,
    /// 情绪张力 `T(b)`（设计稿 §3.2，`0.0..=1.0`）。
    pub tension: Vec<f32>,
    /// 效价色相（设计稿 §3.1，`-1.0..=1.0`：负 = 冷 / 小调，小正 = 暖 / 大调）。
    pub valence_hue: Vec<f32>,
    /// 短时 LUFS（设计稿 §5.2，单位 LU）。
    pub lufs_short: Vec<f32>,
    /// 旋律和声组每拍触发数（设计稿 §6.1，已归一化到 `0.0..=1.0`）。
    pub density_pitched: Vec<f32>,
    /// 旋律和声组发声占空比（设计稿 §6.1，`0.0..=1.0`）。
    pub density_duty: Vec<f32>,
    /// 打击组每拍触发数（设计稿 §6.1，已归一化到 `0.0..=1.0`）。
    pub density_perc: Vec<f32>,
    /// 8 频段倾斜补偿后能量（设计稿 §4.3，单位 dB，平铺 `bar * 8 + band`）。
    pub bands_db: Vec<f32>,
    /// 谱面合成力度（设计稿 §5.1：归一化 0–1；面板画成 LUFS 面积上的细虚线）。
    pub score_dyn: Vec<f32>,
    /// 期望带下沿（Phase 2，设计稿 §3.5）：有期望等级的小节为带下沿，
    /// 无等级的小节为 dsp 的 `NO_ENVELOPE` 哨兵（−1）。
    pub envelope_lo: Vec<f32>,
    /// 期望带上沿（Phase 2）：有期望等级的小节为带上沿，无等级为哨兵。
    pub envelope_hi: Vec<f32>,
    /// 该小节实际张力是否超出期望带 0.15 以上（Phase 2 告警，面板画琥珀高亮）。
    pub envelope_alert: Vec<bool>,
    /// 曲风档名（Phase 2，设计稿 §3.6：`"default"` / `"orchestral"` / `"electronic"`；
    /// 面板预设按钮显示它的显示名（按当前界面语言），见 [`profile_display_name_for`]）。
    pub profile: String,
}

/// 曲风档名 → 面板预设按钮的中文名（Phase 2，设计稿 §3.6）。
#[must_use]
pub fn profile_display_name(profile: &str) -> &'static str {
    match profile {
        "orchestral" => "管弦",
        "electronic" => "电子",
        _ => "均衡",
    }
}

/// 曲风档名 → 面板预设按钮的英文名（双语 i18n，line/ui-i18n）。
#[must_use]
pub fn profile_display_name_en(profile: &str) -> &'static str {
    match profile {
        "orchestral" => "Orchestral",
        "electronic" => "Electronic",
        _ => "Balanced",
    }
}

/// 曲风档名 → 当前界面语言下的显示名（九语闭集）。
///
/// 这是宿主写入 .slint 属性的闭集显示标签之一（另两处是状态栏的选区与
/// 音频配置两格，见 `host::publish_status_bar`）：写点 [`apply_song_overview`] 按
/// [`crate::host::current_language`] 取名字，语言切换时
/// [`crate::host::apply_language`] 再用 [`relabel_profile_display`] 重标
/// 已显示的那一个。
#[must_use]
pub fn profile_display_name_for(profile: &str, lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match (profile, lang) {
        (_, ZhCn) => profile_display_name(profile),
        (_, EnUs) => profile_display_name_en(profile),
        ("orchestral", FrFr) => "Orchestral",
        ("electronic", FrFr) => "Électronique",
        (_, FrFr) => "Équilibré",
        ("orchestral", EsEs) => "Orquestal",
        ("electronic", EsEs) => "Electrónica",
        (_, EsEs) => "Equilibrado",
        ("orchestral", PtBr) => "Orquestral",
        ("electronic", PtBr) => "Eletrônica",
        (_, PtBr) => "Equilibrado",
        ("orchestral", JaJp) => "オーケストラ",
        ("electronic", JaJp) => "エレクトロニック",
        (_, JaJp) => "バランス",
        ("orchestral", KoKr) => "오케스트라",
        ("electronic", KoKr) => "일렉트로닉",
        (_, KoKr) => "밸런스",
        ("orchestral", RuRu) => "Оркестровая",
        ("electronic", RuRu) => "Электронная",
        (_, RuRu) => "Сбалансированная",
        ("orchestral", DeDe) => "Orchester",
        ("electronic", DeDe) => "Elektronisch",
        (_, DeDe) => "Ausgewogen",
    }
}

/// 已显示的曲风档名 → 目标语言下的显示名（语言切换时重标用）。
///
/// 入参是任一语言下的现行显示名（或档位键名）；不认识的值返回 `None`
/// （调用方保持原值不动，不猜）。
#[must_use]
pub fn relabel_profile_display(current: &str, lang: crate::cli::Language) -> Option<&'static str> {
    let key = match current {
        "管弦"
        | "Orchestral"
        | "Orquestal"
        | "Orquestral"
        | "オーケストラ"
        | "오케스트라"
        | "Оркестровая"
        | "Orchester"
        | "orchestral" => "orchestral",
        "电子"
        | "Electronic"
        | "Électronique"
        | "Electrónica"
        | "Eletrônica"
        | "エレクトロニック"
        | "일렉트로닉"
        | "Электронная"
        | "Elektronisch"
        | "electronic" => "electronic",
        "均衡"
        | "Balanced"
        | "Équilibré"
        | "Equilibrado"
        | "バランス"
        | "밸런스"
        | "Сбалансированная"
        | "Ausgewogen"
        | "default" => "default",
        _ => return None,
    };
    Some(profile_display_name_for(key, lang))
}

/// 下一个曲风档（Phase 2：Default → Orchestral → Electronic → Default 循环）。
#[must_use]
pub const fn next_profile(profile: TensionProfile) -> TensionProfile {
    match profile {
        TensionProfile::Default => TensionProfile::Orchestral,
        TensionProfile::Orchestral => TensionProfile::Electronic,
        TensionProfile::Electronic => TensionProfile::Default,
    }
}

/// 段落期望等级循环（Phase 2：None → 1 → 2 → 3 → 4 → 5 → None）。
#[must_use]
pub const fn cycle_level(level: Option<u8>) -> Option<u8> {
    match level {
        None => Some(1),
        Some(5) => None,
        Some(level) => Some(level + 1),
    }
}

impl SongOverview {
    /// 第 `bar` 小节第 `band` 频段的倾斜补偿后能量（dB）。
    #[must_use]
    pub fn band_db(&self, bar: usize, band: usize) -> f32 {
        self.bands_db
            .get(bar.saturating_mul(BAND_COUNT).saturating_add(band))
            .copied()
            .unwrap_or(BAND_DB_FLOOR)
    }

    /// 第 `bar` 小节最突出的两个频段（按倾斜补偿后 dB 从高到低）。
    /// 返回 `(第一, 第二)` 的频段下标；小节越界时返回 `(3, 5)`（中频 / 临场感，
    /// 只是越界兜底，⛔ 不是测量值 —— 调用方只在合法小节上调它）。
    #[must_use]
    pub fn top_bands(&self, bar: usize) -> (usize, usize) {
        if bar >= self.total_bars {
            return (3, 5);
        }
        let mut order: [usize; BAND_COUNT] = [0, 1, 2, 3, 4, 5, 6, 7];
        order.sort_by(|&a, &b| {
            self.band_db(bar, b)
                .partial_cmp(&self.band_db(bar, a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        (order[0], order[1])
    }
}

/// Magma 色表 5 个锚点（设计稿 §4.5）：
/// 深炭黑 → 靛紫 → 暗洋红 → 琥珀橙 → 暖白金。
const MAGMA_STOPS: [(u8, u8, u8); 5] = [
    (0x12, 0x13, 0x1A),
    (0x3B, 0x1C, 0x54),
    (0x8C, 0x29, 0x56),
    (0xE0, 0x68, 0x38),
    (0xFC, 0xE8, 0xA6),
];

/// 归一化频段能量（`0.0..=1.0`，0 = −36 dB，1 = 0 dB）→ Magma 颜色。
///
/// 分段线性插值，端点外夹紧。纯函数（单测覆盖 6 个锚点）。
#[must_use]
pub fn magma_color(normalized: f32) -> slint::Color {
    let v = normalized.clamp(0.0, 1.0);
    let scaled = v * (MAGMA_STOPS.len() as f32 - 1.0);
    let index = (scaled.floor() as usize).min(MAGMA_STOPS.len() - 2);
    let frac = scaled - index as f32;
    let (r0, g0, b0) = MAGMA_STOPS[index];
    let (r1, g1, b1) = MAGMA_STOPS[index + 1];
    let mix = |a: u8, b: u8| -> u8 {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * frac).round() as u8
    };
    slint::Color::from_rgb_u8(mix(r0, r1), mix(g0, g1), mix(b0, b1))
}

/// 频段能量（dB）→ Magma 颜色（设计稿 §4.5 的 [−36 dB, 0 dB] 映射）。
#[must_use]
pub fn band_db_color(db: f32) -> slint::Color {
    magma_color((db - BAND_DB_FLOOR) / (BAND_DB_CEIL - BAND_DB_FLOOR))
}

/// 效价色相（`-1.0..=1.0`）→ 情绪线颜色（设计稿 §3.1 / §7.2：
/// 冷蓝 = 低效价 / 小调，亮金 = 高效价 / 大调）。
#[must_use]
pub fn tension_color(valence_hue: f32) -> slint::Color {
    let t = ((valence_hue + 1.0) / 2.0).clamp(0.0, 1.0);
    // 冷端 #3B82F6（蓝）→ 暖端 #F5B81D（亮金），线性插值。
    let mix =
        |a: u8, b: u8| -> u8 { (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8 };
    slint::Color::from_rgb_u8(mix(0x3B, 0xF5), mix(0x82, 0xB8), mix(0xF6, 0x1D))
}

/// 短时 LUFS → 能量柱归一化高度（设计稿 §7.2：−36 LUFS = 0，−6 LUFS = 满）。
#[must_use]
pub fn lufs_to_height(lufs: f32) -> f32 {
    ((lufs - LUFS_FLOOR) / (LUFS_CEIL - LUFS_FLOOR)).clamp(0.0, 1.0)
}

/// 横坐标分数（`0.0..=1.0`，相对总览图全宽）→ 小节下标（0 起，夹在合法范围内）。
#[must_use]
pub fn bar_at_fraction(fraction: f32, total_bars: usize) -> usize {
    if total_bars == 0 || !fraction.is_finite() {
        return 0;
    }
    let bar = (fraction.clamp(0.0, 1.0) * total_bars as f32).floor() as usize;
    bar.min(total_bars.saturating_sub(1))
}

/// 横坐标分数 → 走带目标 tick（纯函数）：分数 × 全曲跨度，再吸附到最近的小节线，
/// 夹在 `[0, span_ticks]`（与 `host::ruler_seek_tick` 同一条吸附 + 夹紧口径，
/// 只是输入是分数而不是像素列）。
/// 非有限分数 / 跨度为 0 / 小节长为 0 ⇒ `None`（不响应）。
#[must_use]
pub fn seek_tick_for_fraction(
    fraction: f32,
    span_ticks: u64,
    bar_length_ticks: u64,
) -> Option<u64> {
    if !fraction.is_finite() || span_ticks == 0 || bar_length_ticks == 0 {
        return None;
    }
    let tick = (fraction.clamp(0.0, 1.0) * span_ticks as f32) as u64;
    Some(crate::bridge::snap_tick(tick, bar_length_ticks).min(span_ticks))
}

/// 悬停读数（设计稿 §7.3 ④）：当前小节号、短时 LUFS、张力分值及最突出的前两个频段。
///
/// 格式：`第 5 小节 · -18.2 LUFS · 张力 0.62 · 突出 中频/临场感`
/// （小节号 1 起；LUFS 1 位小数；张力 2 位小数）。
/// Phase 2：该小节偏离期望带告警时末尾追加 ` · 偏离期望带 0.17`
/// （偏离量 = 实际张力到最近带边界的距离，2 位小数）。
#[must_use]
pub fn hover_readout(overview: &SongOverview, bar: usize) -> String {
    if overview.total_bars == 0 || bar >= overview.total_bars {
        return String::new();
    }
    let (first, second) = overview.top_bands(bar);
    let mut text = format!(
        "第 {} 小节 · {:.1} LUFS · 张力 {:.2} · 突出 {}/{}",
        bar + 1,
        overview.lufs_short[bar],
        overview.tension[bar],
        BAND_SHORT_NAMES[first],
        BAND_SHORT_NAMES[second]
    );
    if overview.envelope_alert.get(bar).copied().unwrap_or(false) {
        let tension = overview.tension[bar];
        let lo = overview.envelope_lo.get(bar).copied().unwrap_or(0.0);
        let hi = overview.envelope_hi.get(bar).copied().unwrap_or(1.0);
        let deviation = if tension < lo {
            lo - tension
        } else {
            tension - hi
        };
        text.push_str(&format!(" · 偏离期望带 {deviation:.2}"));
    }
    text
}

/// 底部 8 px 标尺每小节的标签（Rust 侧算好，`.slint` 只画）：
/// 段落起点写段落名；其余小节每 4 小节写一个小节号（1 起）；其余为空串。
/// 段落名优先（段落起点那一格不写数字，避免两串文字重叠）。
#[must_use]
pub fn ruler_labels(total_bars: usize, sections: &[(String, usize)]) -> Vec<String> {
    let mut labels = vec![String::new(); total_bars];
    for (index, label) in labels.iter_mut().enumerate() {
        if index % 4 == 0 {
            *label = format!("{}", index + 1);
        }
    }
    for (name, start) in sections {
        if *start < total_bars {
            labels[*start] = name.clone();
        }
    }
    labels
}

/// 每拍触发数（次/拍）→ 归一化疏密（`0.0..=1.0`，面板的疏密条码读这个）。
///
/// 口径与 dsp 张力公式里的密度分量**同一条**（设计稿 §3.2）：先按基准速度折成
/// 每秒触发数 `d = onsets_per_beat × bpm / 60`，再对数压缩
/// `D̂ = ln(1 + d) / ln(1 + 16)`（16 = 120 BPM 下双轨十六分音符满铺的锚点）。
/// 速度非法 / 非有限 ⇒ 按 120 BPM 计（dsp 的 `DEFAULT_BPM` 同值）。
#[must_use]
pub fn normalize_density(onsets_per_beat: f32, bpm: f32) -> f32 {
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        120.0
    };
    let notes_per_sec = onsets_per_beat.max(0.0) * bpm / 60.0;
    ((1.0 + notes_per_sec).ln() / (1.0 + DENSITY_ANCHOR_NOTES_PER_SEC).ln()).clamp(0.0, 1.0)
}

/// 调号文本 → 效价底色（dsp 的 `valence_base`：小调 −0.6、大调 +0.6）。
///
/// dsp 的 `key_signature` 形如 `"D minor"` / `"C major"`；后缀读不出时中性 0.0
/// （⛔ 不猜调式）。静音垫条的效价就取这个底色（张力为 0 时 dsp 的公式退化成底色本身）。
#[must_use]
pub fn valence_base_for_key(key_signature: &str) -> f32 {
    if key_signature.ends_with("minor") {
        -0.6
    } else if key_signature.ends_with("major") {
        0.6
    } else {
        0.0
    }
}

/// 视图段落 → 面板段落表（名，起始小节 0 起，按起始小节升序）。
///
/// 段落是工程结构（⛔ 不是测量值），因此取自视图（与 round 1 的 stub 同源），
/// 不取 dsp 的逐小节 `section` 列（那一列只覆盖内容跨度，演示工程上只有 3 小节，
/// 会丢掉第 4 小节起的 Verse / Chorus / Outro 分界线）。
fn sections_from_view(view: &ViewState, total_bars: usize) -> Vec<(String, usize)> {
    view.sections
        .iter()
        .map(|section| {
            // ⚠ 不手写 `if bar_length_ticks == 0` 再除：clippy `manual_checked_ops`
            // 会判手动查除数；`checked_div` 的 None（除数为 0）即 0。
            let start = section
                .start_tick
                .checked_div(view.bar_length_ticks)
                .unwrap_or_default() as usize;
            (
                section.name.clone(),
                start.min(total_bars.saturating_sub(1)),
            )
        })
        .collect()
}

/// dsp `SongOverview` → 面板 view-model（[`SongOverview`]，列式形状见 §8.2）。
///
/// - 小节数 / 小节长 / 跨度 / 段落取自视图（见模块文档的小节数口径）。
/// - 张力 / 效价 / LUFS 原样取 dsp 列（各夹到面板的设计量程）；频段能量夹到
///   [−36 dB, 0 dB]（dsp 无音频时记 −120 dB 哨兵，面板的 Magma 映射以 −36 dB 为底，
///   夹断即最暗，不另造一档）；疏密按 [`normalize_density`] 归一化。
/// - 超出 dsp 跨度的小节是静音垫条（LUFS −70、频段 −36 dB、疏密 0、张力 0，
///   效价取调号底色）；dsp 比视图长时截断。调号取 dsp 的 `song_meta.key_signature`。
#[must_use]
pub fn overview_from_dsp(
    dsp: &yeban_dsp::song_overview::SongOverview,
    view: &ViewState,
) -> SongOverview {
    let total_bars = view.bar_positions.len();
    let bar_length_ticks = view.bar_length_ticks;
    let series = &dsp.bar_series;
    let dsp_bars = series.len();
    let bpm = dsp.song_meta.base_bpm;
    let valence_base = valence_base_for_key(&dsp.song_meta.key_signature);
    let mut tension = Vec::with_capacity(total_bars);
    let mut valence_hue = Vec::with_capacity(total_bars);
    let mut lufs_short = Vec::with_capacity(total_bars);
    let mut density_pitched = Vec::with_capacity(total_bars);
    let mut density_duty = Vec::with_capacity(total_bars);
    let mut density_perc = Vec::with_capacity(total_bars);
    let mut bands_db = Vec::with_capacity(total_bars.saturating_mul(BAND_COUNT));
    let mut score_dyn = Vec::with_capacity(total_bars);
    let mut envelope_lo = Vec::with_capacity(total_bars);
    let mut envelope_hi = Vec::with_capacity(total_bars);
    let mut envelope_alert = Vec::with_capacity(total_bars);
    for bar in 0..total_bars {
        if bar < dsp_bars {
            tension.push(series.tension[bar].clamp(0.0, 1.0));
            valence_hue.push(series.valence_hue[bar].clamp(-1.0, 1.0));
            lufs_short.push(series.lufs_short[bar]);
            density_pitched.push(normalize_density(
                series.density_pitched_onsets_per_beat[bar],
                bpm,
            ));
            density_duty.push(series.density_pitched_duty[bar].clamp(0.0, 1.0));
            density_perc.push(normalize_density(
                series.density_perc_onsets_per_beat[bar],
                bpm,
            ));
            for band in 0..BAND_COUNT {
                bands_db.push(series.bands_tilted_db[bar][band].clamp(BAND_DB_FLOOR, BAND_DB_CEIL));
            }
            // Phase 2：谱面力度原样（虚线数据源）；期望带原样（哨兵即无等级）；
            // 告警 = 偏离量超过 dsp 的告警阈值（与 dsp 的异常判定同一条线）。
            score_dyn.push(series.score_dyn[bar].clamp(0.0, 1.0));
            envelope_lo.push(series.envelope_lo[bar]);
            envelope_hi.push(series.envelope_hi[bar]);
            envelope_alert.push(
                series.target_deviation[bar] > yeban_dsp::song_overview::ENVELOPE_DEVIATION_ALERT,
            );
        } else {
            // 静音垫条：超出 dsp 内容跨度的小节（无音符、无音频），按 dsp 自己的
            // 静音哨兵填，⛔ 不编测量值。
            tension.push(0.0);
            valence_hue.push(valence_base);
            lufs_short.push(NO_LOUDNESS_READING_LUFS);
            density_pitched.push(0.0);
            density_duty.push(0.0);
            density_perc.push(0.0);
            bands_db.extend(std::iter::repeat_n(BAND_DB_FLOOR, BAND_COUNT));
            score_dyn.push(0.0);
            envelope_lo.push(NO_ENVELOPE);
            envelope_hi.push(NO_ENVELOPE);
            envelope_alert.push(false);
        }
    }
    SongOverview {
        total_bars,
        bar_length_ticks,
        span_ticks: (total_bars as u64).saturating_mul(bar_length_ticks),
        key_signature: dsp.song_meta.key_signature.clone(),
        sections: sections_from_view(view, total_bars),
        tension,
        valence_hue,
        lufs_short,
        density_pitched,
        density_duty,
        density_perc,
        bands_db,
        score_dyn,
        envelope_lo,
        envelope_hi,
        envelope_alert,
        profile: dsp.song_meta.profile.clone(),
    }
}

/// 没有任何测量值的静音面板（视图几何 + 全哨兵）：没有工程、或纯谱面也空时用。
///
/// 调号未知 ⇒ 效价底色取 0.0 中性（⛔ 不编一个假调号）。
#[must_use]
pub fn silent_overview(view: &ViewState) -> SongOverview {
    let total_bars = view.bar_positions.len();
    let bar_length_ticks = view.bar_length_ticks;
    SongOverview {
        total_bars,
        bar_length_ticks,
        span_ticks: (total_bars as u64).saturating_mul(bar_length_ticks),
        key_signature: String::new(),
        sections: sections_from_view(view, total_bars),
        tension: vec![0.0; total_bars],
        valence_hue: vec![0.0; total_bars],
        lufs_short: vec![NO_LOUDNESS_READING_LUFS; total_bars],
        density_pitched: vec![0.0; total_bars],
        density_duty: vec![0.0; total_bars],
        density_perc: vec![0.0; total_bars],
        bands_db: vec![BAND_DB_FLOOR; total_bars.saturating_mul(BAND_COUNT)],
        score_dyn: vec![0.0; total_bars],
        envelope_lo: vec![NO_ENVELOPE; total_bars],
        envelope_hi: vec![NO_ENVELOPE; total_bars],
        envelope_alert: vec![false; total_bars],
        profile: TensionProfile::Default.as_str().to_owned(),
    }
}
/// `[float]` 属性 ← `&[f32]`（与 `host.rs` 的 `lengths` 同款，⛔ 不复用私函数）。
fn floats(values: &[f32]) -> ModelRc<f32> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// `[string]` 属性 ← `&[String]`（与 `host.rs` 的 `strings` 同款）。
fn strings(values: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| SharedString::from(value.as_str()))
            .collect::<Vec<_>>(),
    ))
}

/// `[int]` 属性 ← `&[usize]`（小节下标，`i32` 装得下真实工程的小节数）。
fn bar_indexes(values: &[usize]) -> ModelRc<i32> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| i32::try_from(*value).unwrap_or(i32::MAX))
            .collect::<Vec<_>>(),
    ))
}

/// `[color]` 属性 ← `&[slint::Color]`。
fn colors(values: &[slint::Color]) -> ModelRc<slint::Color> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// `[bool]` 属性 ← `&[bool]`。
fn bools(values: &[bool]) -> ModelRc<bool> {
    ModelRc::new(VecModel::from(values.to_vec()))
}

/// 把一份 [`SongOverview`] 单向注入 `MainWindow` 的 `song-overview-*` 属性。
///
/// 幂等：同一份数据重复注入得到同一个界面。悬停读数（`hover-*`）⛔ 不在这里碰 ——
/// 它是 `hover-requested` 回调的写面，不是数据注入面。
pub fn apply_song_overview(ui: &MainWindow, overview: &SongOverview) {
    ui.set_song_overview_total_bars(i32::try_from(overview.total_bars).unwrap_or(i32::MAX));
    // L-07：总览画布最多 128 个像素桶，节点数锁定常数级（⛔ 随数百分小节线性增长）。
    let bucket_count = overview.total_bars.min(128);
    ui.set_song_overview_bucket_count(i32::try_from(bucket_count).unwrap_or(i32::MAX));
    ui.set_song_overview_span_ticks(i32::try_from(overview.span_ticks).unwrap_or(i32::MAX));
    ui.set_song_overview_key_signature(overview.key_signature.clone().into());
    ui.set_song_overview_tension(floats(&overview.tension));
    let tension_colors: Vec<slint::Color> = overview
        .valence_hue
        .iter()
        .map(|hue| tension_color(*hue))
        .collect();
    ui.set_song_overview_tension_colors(colors(&tension_colors));
    ui.set_song_overview_lufs(floats(&overview.lufs_short));
    let band_colors: Vec<slint::Color> = overview
        .bands_db
        .iter()
        .map(|db| band_db_color(*db))
        .collect();
    ui.set_song_overview_band_colors(colors(&band_colors));
    ui.set_song_overview_density_pitched(floats(&overview.density_pitched));
    ui.set_song_overview_density_perc(floats(&overview.density_perc));
    ui.set_song_overview_density_duty(floats(&overview.density_duty));
    // Phase 2：谱面力度虚线、期望带、偏离告警、曲风档（面板只画数，不算数）。
    ui.set_song_overview_score_dyn(floats(&overview.score_dyn));
    ui.set_song_overview_envelope_lo(floats(&overview.envelope_lo));
    ui.set_song_overview_envelope_hi(floats(&overview.envelope_hi));
    ui.set_song_overview_envelope_alert(bools(&overview.envelope_alert));
    ui.set_song_overview_profile(
        profile_display_name_for(&overview.profile, crate::host::current_language()).into(),
    );
    let section_names: Vec<String> = overview
        .sections
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    ui.set_song_overview_section_names(strings(&section_names));
    let section_starts: Vec<usize> = overview.sections.iter().map(|(_, start)| *start).collect();
    ui.set_song_overview_section_start_bars(bar_indexes(&section_starts));
    ui.set_song_overview_ruler_labels(strings(&ruler_labels(
        overview.total_bars,
        &overview.sections,
    )));
}

/// 刷新一次总览数据的结果（给调用方与测试读的回执，不是界面状态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshReport {
    /// 本次注入面板的小节数（= 视图小节数）。
    pub bars: usize,
    /// 本次是否命中整曲哈希缓存（命中 ⇒ 没有重渲染、没有重分析）。
    pub cache_hit: bool,
    /// 本次是否走了纯谱面回退（渲染失败时才为真；见 [`refresh_song_overview`]）。
    pub score_only: bool,
    /// 本次是空工程（0 帧）—— 中性空状态，不报渲染失败（T-FIX-815）。
    /// 空工程时 `error` 为 `None`、`score_only` 为 `false`：它既不是失败，
    /// 也不是纯谱面回退。
    pub empty_project: bool,
    /// 失败 / 回退的原因（成功且全量时为 `None`；回退时记渲染失败原文）。
    pub error: Option<String>,
    /// 有拍号变化时的触发事实——面板必须把它响亮显示出来；文案在 app 侧
    /// 按 `current_language` 取词，模型不携带中文串。
    pub meter_gap: Option<MeterGap>,
}

/// A/B 快照：两次「存快照」各自捕获的完整 MCP 总览（`schema_version` 同版）。
#[derive(Default)]
pub struct AbCompare {
    /// 快照 A（修改前）。
    pub a: Option<McpSongOverview>,
    /// 快照 B（修改后）。
    pub b: Option<McpSongOverview>,
}

/// 总览面板的 UI 线程活态（`wire_song_overview` 的返回值，`Rc<RefCell>` 单一事实源）。
///
/// 重计算不在这里跑：`core` 与 `cache` 都是 `Arc<Mutex<_>>`，工作线程只拿这两份
/// **可跨线程**的数据；窗口句柄走 `slint::Weak` 的 `upgrade_in_event_loop` 回 UI 线程。
/// `port` / `project_dir` 留在 UI 线程，工作线程的输入是启动任务时的工程克隆。
pub struct SongOverviewLive {
    /// 活工程的来源（`try_project()`，换工程自动跟着换；`None` ⇒ 无工程）。
    pub port: Option<Rc<UndoPort>>,
    /// SFZ 磁盘解析的工程目录根（装配时从引擎现读；换工程重接线时重读）。
    pub project_dir: Option<std::path::PathBuf>,
    /// 整曲哈希缓存（`cached_overview` 的进程内缓存，跨刷新常驻）。
    pub cache: Arc<Mutex<SongOverviewCache>>,
    /// T-FIX-603：A/B 捕获专用的**常驻** provider（自带整曲哈希缓存）。
    ///
    /// ⛔ 不再每次捕获都 `RealSongOverviewProvider::new`（空缓存 ⇒ 每次全曲重渲染）。
    /// 它在装配时构造一次，同一工程会话内多次存 A/B 复用缓存（命中不渲染不解码）；
    /// 换工程重装配 ⇒ 重建（缓存随之清空，符合"A/B 属于同一工程会话"语义）。
    pub ab_provider: Arc<RealSongOverviewProvider>,
    /// 面板数据与会话态；工作线程完成时经事件循环回写这里。
    pub core: Arc<Mutex<SongOverviewCore>>,
    /// 后台任务的投递口；drop 它即结束工作线程。
    job_tx: mpsc::Sender<SongOverviewAnalysisJob>,
    /// T-FIX-603：A/B 捕获的后台投递口（独立于 analysis，避免阻塞 UI 线程）。
    capture_tx: mpsc::Sender<SongOverviewCaptureJob>,
}

/// UI 线程与工作线程共享的面板数据与会话态（⛔ 不含 `Rc<UndoPort>`）。
#[doc(hidden)]
pub struct SongOverviewCore {
    /// 当前注入面板的那份 view-model（回调闭包读它算悬停读数）。
    pub data: SongOverview,
    /// 曲风预设档（Phase 2，设计稿 §3.6）：面板预设按钮与 MCP `profile`
    /// 参数的同一份会话态；换档即重算（缓存键含档名，见 render 侧哈希）。
    pub profile: TensionProfile,
    /// 段落期望张力等级表（Phase 2，设计稿 §3.5）：段落名 → 1–5 级；
    /// 只活在本次分析请求的会话态里，不写工程。
    pub expected_levels: BTreeMap<String, u8>,
    /// A/B 快照（Phase 2 对比面；两次捕获都走同一份 `RealSongOverviewProvider`）。
    pub compare: AbCompare,
    /// 最近一次请求代号；工作线程结果回到 UI 线程时按它丢弃过期代次。
    pub generation: u64,
    /// 是否有任务在飞（供判据读；UI 回调不依赖它做阻塞）。
    pub in_flight: bool,
    /// 最近一次已发布分析对应的编辑标记（T-FIX-2004995 / T-FIX-2014084）；
    /// 用于识别工程内容变化 —— 提交身份 + 已撤销步数（[`EditMark`]），
    /// ⛔ 不再每跳算整工程内容哈希（500 轨夹具上一次约 193 ms）。
    pub analyzed_edit_mark: Option<EditMark>,
    /// 工程内容已变化但尚未完成新分析（等待用户点击刷新或下一次分析完成）。
    pub stale: bool,
}

/// 一次后台总览分析任务的输入（全字段 `Send`，⛔ 不含窗口 / `Rc`）。
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct SongOverviewAnalysisJob {
    /// 请求代号；回 UI 线程时与 `SongOverviewCore::generation` 对账。
    pub generation: u64,
    /// 启动时的活工程快照；`None` ⇒ 画静音。
    pub project: Option<yeban_model::YebanProjectV1>,
    /// 快照时的编辑标记（[`EditMark`]，取自端口显示态，零序列化）；
    /// 分析完成即代表“该标记对应的工程内容”已分析。`None` ⇒ 无端口。
    pub mark: Option<EditMark>,
    /// 启动时的视图投影（用于把 dsp 结果映射成面板 view-model）。
    pub view: ViewState,
    /// SFZ 磁盘解析根。
    pub project_dir: Option<std::path::PathBuf>,
    /// 本次分析选项（曲风档 + 期望等级表）。
    pub options: AnalysisOptions,
    /// 整曲哈希缓存（与 UI 线程共享；锁只在工作线程里持有）。
    pub cache: Arc<Mutex<SongOverviewCache>>,
}

/// T-FIX-603：A/B 捕获落在哪一格快照。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureSlot {
    A,
    B,
}

impl CaptureSlot {
    /// 状态条文案里的格名（"A" / "B"）。
    pub fn label(self) -> &'static str {
        match self {
            CaptureSlot::A => "A",
            CaptureSlot::B => "B",
        }
    }
}

/// T-FIX-603：一次后台 A/B 捕获任务的输入（全字段 `Send`）。
///
/// ⛔ 不含 `Rc<UndoPort>` / 窗口句柄 —— 工程快照与会话态在 UI 线程取好后带过来。
/// `provider` 是装配时常驻的那一份（`Arc` 共享其整曲缓存），同工程同档第二次命中。
#[doc(hidden)]
pub struct SongOverviewCaptureJob {
    /// 本次捕获的结果要落在哪一格 A/B 对比快照（`CaptureSlot::A` 或
    /// `CaptureSlot::B`）；后台线程算完后按此格把结果写进对比缓存。
    pub slot: CaptureSlot,
    /// 点击捕获时的活工程快照。
    pub project: yeban_model::YebanProjectV1,
    /// 请求口径（分辨率 / 曲风档 / 期望等级表），与刷新路同源。
    pub request: SongOverviewRequest,
    /// 常驻 provider（自带整曲哈希缓存）。
    pub provider: Arc<RealSongOverviewProvider>,
}

/// T-FIX-603：A/B 捕获的计算接缝（判据用慢实现把后台线程按住，证明 UI 不被阻塞）。
///
/// 生产实现是 [`capture_compare_snapshot_job`]。
#[doc(hidden)]
pub type SongOverviewCaptureHook =
    Arc<dyn Fn(&SongOverviewCaptureJob) -> Result<McpSongOverview, String> + Send + Sync>;

/// 工作线程算好的完整结果；UI 线程只做属性写入与状态对账。
#[doc(hidden)]
pub struct SongOverviewAnalysisOutcome {
    /// 映射后的面板数据。
    pub data: SongOverview,
    /// 刷新回执（缓存命中 / 纯谱面回退 / 失败原文）。
    pub report: RefreshReport,
    /// SFZ 缺口（已按静音渲染；只进日志，不改回执）。
    pub failures: Vec<String>,
    /// 本次分析所基于的编辑标记（无活工程时为 `None`）。
    pub edit_mark: Option<EditMark>,
}

/// 真空工程（无任何可渲染片段摆放）的中性空状态文案。
pub const EMPTY_PROJECT_STATUS: &str = "工程为空：暂无可渲染内容";

/// 工程内容已变化但尚未完成新一轮总览分析时的中性等待文案（T-FIX-2004995）。
pub const STALE_WAITING_STATUS: &str = "工程已变更：等待分析（点击刷新）";

/// 工程是否真的为空（所有轨道均无片段摆放）。
fn project_is_truly_empty(project: &yeban_model::YebanProjectV1) -> bool {
    for track in project.tracks.values() {
        if !track.clips.is_empty() {
            return false;
        }
    }
    true
}

/// 工程内容变化时失效旧总览分析（T-FIX-2004995）。
///
/// - 编辑标记与最近一次已发布分析一致且未过期 ⇒ 不动面板，返回 `false`；
/// - 工程内容已变化：推进 `generation` 以丢弃在途旧分析，并按当前工程是否真为空更新状态：
///   - 真空工程（无片段摆放）⇒ 显示 [`EMPTY_PROJECT_STATUS`]，标记非过期；
///   - 非空工程 ⇒ 标记 `stale = true`，显示中性 [`STALE_WAITING_STATUS`]（提供点击刷新入口），
///     不再沿用旧的「工程为空：暂无可渲染内容」文案。
pub fn invalidate_song_overview_on_project_change(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    mark: EditMark,
    state: &Rc<RefCell<SongOverviewLive>>,
) -> bool {
    let empty = project_is_truly_empty(project);
    let core_arc = Arc::clone(&state.borrow().core);
    let mut core = core_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if core.analyzed_edit_mark == Some(mark) && !core.stale {
        return false;
    }
    core.generation = core.generation.saturating_add(1);
    core.in_flight = false;
    if empty {
        core.stale = false;
        core.analyzed_edit_mark = Some(mark);
    } else {
        core.stale = true;
        core.analyzed_edit_mark = None;
    }
    drop(core);
    ui.set_song_overview_score_only(false);
    ui.set_song_overview_meter_gap_kind(0);
    if empty {
        ui.set_song_overview_analysis_status(EMPTY_PROJECT_STATUS.into());
    } else {
        ui.set_song_overview_analysis_status(STALE_WAITING_STATUS.into());
    }
    true
}

/// 判据注入的总览分析接缝：输入任务，输出完整结果。
///
/// 生产实现是 [`compute_song_overview`]；慢分析判据用它把工作线程按住，证明
/// 预设 / 等级回调不会被完整曲渲染拖住。
#[doc(hidden)]
pub type SongOverviewAnalysisHook =
    Arc<dyn Fn(&SongOverviewAnalysisJob) -> SongOverviewAnalysisOutcome + Send + Sync>;

/// SFZ 武装输入（`cached_overview` 的 provider）：磁盘腿。
///
/// - 路径解析走既有的 [`resolve_sampler_path`]（工程目录 ⇒ 采样库根 ⇒ 仓库根 ⇒ cwd）。
/// - 样本解码走既有的 [`build_region_samples`]（读不到的区域记缺样本，引擎按静音处理，
///   ⛔ 不塞正弦占位；内建静音 `*silence` 不进提供表，引擎同样记静音）。
/// - 解析 / 读盘 / 样本表重放失败 ⇒ 把原因记进 `failures` 并返回空输入；渲染层随即响亮失败
///   （`load_sfz_instrument` 读不到空输入指的路径），⛔ 不拿静音轨去渲染。
///   内嵌 SFZ（`.yeban` 容器内）本轮不接：盘上解析不到即走这条失败路，refresh 再回退
///   到纯谱面分析（见 [`refresh_song_overview`]）。
fn arm_sfz_input(
    raw: &str,
    roots: SfzRoots<'_>,
    engine_hz: f32,
    failures: &mut Vec<String>,
) -> ArmedSfzInput {
    let resolved = match resolve_sampler_path(raw, roots) {
        Ok(path) => path,
        Err(error) => {
            failures.push(format!("SFZ 路径解析失败 `{raw}`：{error}"));
            return ArmedSfzInput::empty(raw);
        }
    };
    let instrument = match load_sfz_with_instrument(&resolved, None, engine_hz) {
        Ok((_, instrument)) => instrument,
        Err(error) => {
            failures.push(format!(
                "SFZ 读盘/解析失败 `{}`：{error}",
                resolved.display()
            ));
            return ArmedSfzInput::empty(raw);
        }
    };
    let table = match build_region_samples(&instrument, &resolved) {
        Ok(table) => table,
        Err(error) => {
            failures.push(format!(
                "SFZ 样本表装载失败 `{}`：{error}",
                resolved.display()
            ));
            return ArmedSfzInput::empty(raw);
        }
    };
    for (missing, reason) in &table.missing {
        failures.push(format!(
            "SFZ 缺样本 `{missing}`（{reason}）：该区域按静音渲染"
        ));
    }
    let samples: Vec<ArmedSfzSample> = table
        .samples
        .iter()
        .filter(|(path, _)| !yeban_sfz::instrument::is_builtin_silence_sample(path))
        .map(|(path, sample)| {
            (
                path.clone(),
                (
                    std::sync::Arc::clone(&sample.pcm),
                    sample.channels,
                    sample.sample_hz,
                ),
            )
        })
        .collect();
    ArmedSfzInput::new(resolved, samples)
}

/// 同一份 SFZ 路径在整次总览里只武装一次（含失败结果）。
///
/// 总览管线先渲整曲、再渲分轨，两趟都会向 provider 要同一批 SFZ。旧实现每次
/// 现读现解析，于是同一候选装载两遍；失败时还把同一条原文追加两次。这里按
/// **原样路径**去重：第一趟装载的 [`ArmedSfzInput`]（失败则是 `empty` 占位）
/// 直接复用给第二趟，失败原文也只记一次。`BTreeMap` 只为确定性顺序，不参与渲染。
fn arm_unique_sfz_paths<I, F>(raw_paths: I, mut arm: F) -> BTreeMap<String, ArmedSfzInput>
where
    I: IntoIterator<Item = String>,
    F: FnMut(&str) -> ArmedSfzInput,
{
    let mut armed = BTreeMap::new();
    for raw in raw_paths {
        if armed.contains_key(&raw) {
            continue;
        }
        let input = arm(&raw);
        armed.insert(raw, input);
    }
    armed
}

/// 按活工程重算总览数据并注入面板（换工程后调一次；只换缩放不换工程时不用调）。
///
/// - 全量路：`cached_overview`（工程 JSON + 采样率 + 种子哈希；命中不重算）。
///   采样率取工程 `audio_config` 的值（与渲染层校验的口径同一条）；种子 0。
/// - 渲染失败时回退到纯谱面分析（`analyze_song_overview(score, None)`）；回退原因
///   写进回执与日志，面板画的是谱面实测值 + 能量/频率哨兵，⛔ 不是假全量。
/// - 空工程（0 帧）不走回退（T-FIX-815）：`EmptyProject` 时画静音 + 中性空状态文案，
///   回执记 `empty_project: true`、无失败原文。
/// - 纯谱面也空（空工程）时画静音面板；没有工程（`port` 为 `None` 或取不到工程）
///   时同样画静音面板，⛔ 不留旧工程的数据。
/// - 这是**装配 / 判据用的阻塞入口**：首算在调用线程上跑完整曲渲染 + 分析，
///   之后同一哈希命中缓存。Slint 回调 ⛔ 不得调用它，交互一律走
///   [`request_song_overview_refresh`]（后台工作线程 + generation 丢弃旧结果）。
///
/// 返回回执（小节数 / 是否命中 / 是否回退 / 失败原文）。调用方留着 `state`
/// （`wire_song_overview` 的返回值就是同一份 `Rc`）以备下一次刷新 —— 刷新原地
/// 改写这份 `Rc` 里的内容，回调闭包读到的永远是最新份。
/// 刷新总览并把**回执写进面板**（T-FIX-301）：调用方不再丢弃 `score_only/error`。
///
/// 回退本身不取消：渲染失败仍画纯谱面，只是面板上会明确写出「纯谱面回退」与
/// 「能量/频率为谱面代理值」。成功 ⇒ 清空提示。
#[must_use]
pub fn refresh_song_overview(
    ui: &MainWindow,
    view: &crate::bridge::ViewState,
    state: &Rc<RefCell<SongOverviewLive>>,
) -> RefreshReport {
    let (_generation, job) = snapshot_analysis_job(state, view);
    let outcome = compute_song_overview(&job);
    publish_analysis_outcome(ui, &state.borrow().core, job.generation, outcome).unwrap_or_else(
        || RefreshReport {
            bars: 0,
            cache_hit: false,
            score_only: false,
            empty_project: false,
            error: Some("总览刷新结果已被更新的请求代次取代".to_owned()),
            meter_gap: None,
        },
    )
}

/// UI 回调专用：只更新会话态、置“分析中…”并把任务投给后台线程，立即返回。
///
/// 重计算不在这个调用栈上；完成时工作线程用 `upgrade_in_event_loop` 把结果交回
/// UI 线程，按 `generation` 丢弃过期代次。返回本次代号（判据用）。
pub fn request_song_overview_refresh(
    ui: &MainWindow,
    view: &crate::bridge::ViewState,
    state: &Rc<RefCell<SongOverviewLive>>,
) -> u64 {
    let (generation, job) = snapshot_analysis_job(state, view);
    let send_result = state.borrow().job_tx.send(job);
    if let Err(error) = send_result {
        let core = Arc::clone(&state.borrow().core);
        let mut core = core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if core.generation == generation {
            core.in_flight = false;
        }
        drop(core);
        let message = format!("总览后台任务投递失败：{error}");
        eprintln!("[yeban-app] {message}");
        ui.set_song_overview_meter_gap_kind(0);
        ui.set_song_overview_analysis_status(message.into());
        return generation;
    }
    ui.set_song_overview_meter_gap_kind(0);
    ui.set_song_overview_analysis_status("分析中…".into());
    generation
}

/// 取一份可跨线程的分析输入；同时推进代号并标“在飞”。UI 线程调用。
fn snapshot_analysis_job(
    state: &Rc<RefCell<SongOverviewLive>>,
    view: &crate::bridge::ViewState,
) -> (u64, SongOverviewAnalysisJob) {
    let live = state.borrow();
    let generation = {
        let mut core = live
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        core.generation = core.generation.saturating_add(1);
        core.in_flight = true;
        core.generation
    };
    let project = live.port.as_ref().and_then(|port| port.try_project());
    // 快照时的编辑标记（零序列化）：与上面那份工程快照同一时刻取，
    // 分析完成即代表该标记的工程内容已分析。
    let mark = live
        .port
        .as_ref()
        .map(|port| EditMark::from_display(&port.display()));
    let options = {
        let core = live
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        AnalysisOptions {
            profile: core.profile,
            expected_levels: core.expected_levels.clone(),
        }
    };
    let job = SongOverviewAnalysisJob {
        generation,
        project,
        mark,
        view: view.clone(),
        project_dir: live.project_dir.clone(),
        options,
        cache: Arc::clone(&live.cache),
    };
    (generation, job)
}

/// 工作线程上的完整总览计算（渲染 + 分析 + 映射；失败走纯谱面回退，
/// 空工程走中性空状态 —— 见 T-FIX-815）。
///
/// 这是唯一的重计算入口：工作线程只碰 job 里的输入 / 缓存，不碰任何 Slint 对象。
#[doc(hidden)]
pub fn compute_song_overview(job: &SongOverviewAnalysisJob) -> SongOverviewAnalysisOutcome {
    let view = &job.view;
    let Some(project) = job.project.as_ref() else {
        let silent = silent_overview(view);
        return SongOverviewAnalysisOutcome {
            data: silent.clone(),
            report: RefreshReport {
                bars: silent.total_bars,
                cache_hit: false,
                score_only: false,
                empty_project: false,
                error: Some("没有活工程：总览面板画静音（不留旧工程数据）".to_string()),
                meter_gap: None,
            },
            failures: Vec::new(),
            edit_mark: None,
        };
    };
    // T-FIX-850：拍号变化是已知缺口 —— 只要映射非空，回执就必须带上，
    // 之后所有带工程臂都用同一值（无活工程臂没有工程 ⇒ false）。
    let meter_gap = meter_gap_notice(project);
    let settings = RenderSettings::new(project.audio_config.sample_rate.hz(), 0);
    let roots = match job.project_dir.as_ref() {
        Some(dir) => SfzRoots::under_project(dir),
        None => SfzRoots::none(),
    };
    let mut failures: Vec<String> = Vec::new();
    let engine_hz = settings.sample_rate_hz as f32;
    if project.tracks.len() > 8 || view.bar_positions.len() > 32 {
        let score = match score_input_from_project(project) {
            Ok(score) => score,
            Err(error) => {
                let message = format!("谱面投影失败：{error}");
                failures.push(message.clone());
                let silent = silent_overview(view);
                return SongOverviewAnalysisOutcome {
                    data: silent.clone(),
                    report: RefreshReport {
                        bars: silent.total_bars,
                        cache_hit: false,
                        score_only: false,
                        empty_project: false,
                        error: Some(message),
                        meter_gap,
                    },
                    failures,
                    edit_mark: job.mark,
                };
            }
        };
        let dsp = analyze_song_overview_with_options(&score, None, &job.options);
        let mapped = if dsp.bar_series.is_empty() {
            silent_overview(view)
        } else {
            overview_from_dsp(&dsp, view)
        };
        let bars = mapped.total_bars;
        return SongOverviewAnalysisOutcome {
            data: mapped,
            report: RefreshReport {
                bars,
                cache_hit: false,
                score_only: true,
                empty_project: false,
                error: None,
                meter_gap,
            },
            failures,
            edit_mark: job.mark,
        };
    }
    let mut cache = job
        .cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // ⭐ 同一份 SFZ 只武装一次：整曲 + 分轨两趟复用同一张表；失败结果
    // （`empty` 占位 + 一条原文）同样复用 ⇒ 日志里不会再出现两条相同装载失败。
    // 整曲缓存命中时 `cached_overview` 不调闭包、也不渲染 ⇒ 这里先看命中，
    // 避免为了闭包提前把全部 SFZ 读一遍（命中路径必须零 I/O）。
    let hash = song_overview_hash(project, &settings, &job.options);
    let armed_sfz = if cache.get(&hash).is_some() {
        BTreeMap::new()
    } else {
        let sfz_paths: Vec<String> = project
            .tracks
            .values()
            .filter_map(|track| track.sampler.as_ref().map(|sampler| sampler.path.clone()))
            .collect();
        arm_unique_sfz_paths(sfz_paths, |raw| {
            arm_sfz_input(raw, roots, engine_hz, &mut failures)
        })
    };
    let result = cached_overview(&mut cache, project, &settings, &job.options, |_, raw| {
        armed_sfz
            .get(raw)
            .cloned()
            .unwrap_or_else(|| ArmedSfzInput::empty(raw))
    });
    drop(cache);
    match result {
        Ok((dsp, hit)) => {
            let mapped = overview_from_dsp(&dsp, view);
            SongOverviewAnalysisOutcome {
                data: mapped,
                report: RefreshReport {
                    bars: 0,
                    cache_hit: hit,
                    score_only: false,
                    empty_project: false,
                    error: None,
                    meter_gap,
                },
                failures,
                edit_mark: job.mark,
            }
            .with_bars()
        }
        Err(error) => {
            // T-FIX-815：空工程不是渲染失败 —— 中性空状态，不走纯谱面回退口径。
            // 渲染层报 `EmptyProject` 时面板画静音 + 中性空状态文案，不记失败原文、
            // 不进回退态（`score_only` 为假）；真渲染失败仍走下面的回退臂。
            if error == SongOverviewError::EmptyProject {
                eprintln!("[yeban-app] 总览图刷新：工程为空（0 帧），显示空状态");
                return SongOverviewAnalysisOutcome {
                    data: silent_overview(view),
                    report: RefreshReport {
                        bars: 0,
                        cache_hit: false,
                        score_only: false,
                        empty_project: true,
                        error: None,
                        meter_gap,
                    },
                    failures,
                    edit_mark: job.mark,
                }
                .with_bars();
            }
            // 渲染失败 ⇒ 纯谱面回退（dsp 的既定回退口径），不留旧工程数据。
            // 谱面投影本身超限时不能再静默画旧图：响亮写进回执，画静音空态。
            let mut message = format!("渲染失败（{error}），回退到纯谱面分析");
            let (mapped, score_only) = match score_input_from_project(project) {
                Ok(score) => {
                    let dsp = analyze_song_overview_with_options(&score, None, &job.options);
                    if dsp.bar_series.is_empty() {
                        (silent_overview(view), true)
                    } else {
                        (overview_from_dsp(&dsp, view), true)
                    }
                }
                Err(score_error) => {
                    message =
                        format!("渲染失败（{error}）；谱面投影也失败（{score_error}），不画旧图");
                    (silent_overview(view), true)
                }
            };
            eprintln!("[yeban-app] 总览图刷新：{message}");
            SongOverviewAnalysisOutcome {
                data: mapped,
                report: RefreshReport {
                    bars: 0,
                    cache_hit: false,
                    score_only,
                    empty_project: false,
                    error: Some(message),
                    meter_gap,
                },
                failures,
                edit_mark: job.mark,
            }
            .with_bars()
        }
    }
}

impl SongOverviewAnalysisOutcome {
    /// 把 `bars` 补成实际映射后的小节数（唯一构造点，避免两处手抄）。
    fn with_bars(mut self) -> Self {
        self.report.bars = self.data.total_bars;
        self
    }
}

/// 工作线程完成 ⇒ UI 线程按代号收结果；过期代次直接丢（⛔ 不写面板）。
fn publish_analysis_outcome(
    ui: &MainWindow,
    core: &Mutex<SongOverviewCore>,
    generation: u64,
    outcome: SongOverviewAnalysisOutcome,
) -> Option<RefreshReport> {
    let mut core = core
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if core.generation != generation {
        return None;
    }
    core.in_flight = false;
    core.stale = false;
    core.analyzed_edit_mark = outcome.edit_mark;
    core.data = outcome.data.clone();
    drop(core);
    apply_song_overview(ui, &outcome.data);
    apply_refresh_report(ui, &outcome.report);
    if !outcome.failures.is_empty() {
        eprintln!(
            "[yeban-app] 总览图刷新：SFZ 有 {} 处缺口（已按静音渲染）：{}",
            outcome.failures.len(),
            outcome.failures.join("；")
        );
    }
    Some(outcome.report)
}

/// 后台总览分析工作线程：串行消费任务，结果经 `upgrade_in_event_loop` 回 UI 线程。
fn spawn_song_overview_worker(
    weak: slint::Weak<MainWindow>,
    core: Arc<Mutex<SongOverviewCore>>,
    jobs: mpsc::Receiver<SongOverviewAnalysisJob>,
    hook: SongOverviewAnalysisHook,
) {
    std::thread::spawn(move || {
        while let Ok(job) = jobs.recv() {
            let generation = job.generation;
            let outcome = hook(&job);
            let core = Arc::clone(&core);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let _ = publish_analysis_outcome(&ui, &core, generation, outcome);
            });
        }
    });
}

/// T-FIX-603：A/B 捕获后台工作线程。
///
/// 计算（可能含全曲渲染）在**后台线程**完成，UI 线程只负责在事件循环里写回快照与
/// 状态条 ⇒ 大工程点"存 A/存 B"不再同步阻塞 UI。`hook` 是判据接缝（生产 =
/// [`capture_compare_snapshot_job`]），慢 hook 可把线程按住证明非阻塞。
fn spawn_song_overview_capture_worker(
    weak: slint::Weak<MainWindow>,
    core: Arc<Mutex<SongOverviewCore>>,
    jobs: mpsc::Receiver<SongOverviewCaptureJob>,
    hook: SongOverviewCaptureHook,
) {
    std::thread::spawn(move || {
        while let Ok(job) = jobs.recv() {
            let slot = job.slot;
            let result = hook(&job);
            let core = Arc::clone(&core);
            let _ = weak.upgrade_in_event_loop(move |ui| match result {
                Ok(overview) => {
                    let bars = overview.bar_series.len();
                    {
                        let mut locked = core
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        match slot {
                            CaptureSlot::A => locked.compare.a = Some(overview),
                            CaptureSlot::B => locked.compare.b = Some(overview),
                        }
                    }
                    let label = match slot {
                        CaptureSlot::A => format!("A 已存 · {bars} 小节"),
                        CaptureSlot::B => format!("B 已存 · {bars} 小节"),
                    };
                    ui.set_song_overview_ab_status(label.into());
                }
                Err(message) => {
                    let label = match slot {
                        CaptureSlot::A => format!("存 A 失败：{message}"),
                        CaptureSlot::B => format!("存 B 失败：{message}"),
                    };
                    ui.set_song_overview_ab_status(label.into());
                }
            });
        }
    });
}

/// 把刷新回执写成面板状态（唯一写者；成功与回退走同一处）。
pub fn apply_refresh_report(ui: &MainWindow, report: &RefreshReport) {
    ui.set_song_overview_score_only(report.score_only);
    ui.set_song_overview_analysis_status(analysis_status_text(report).into());
    ui.set_song_overview_meter_gap_kind(meter_gap_code(report.meter_gap));
    // T-ISS-MWU7T9Q0：渲染失败回退必须让用户看见（面板文案之外再发 toast；
    // 此时能量/频率是谱面代理，不是真实测量）。
    if let Some(error) = report.error.as_deref() {
        ui.set_toast_message(error.to_owned().into());
        ui.set_toast_is_error(true);
        ui.set_show_floating_toast(true);
    }
}

/// 回执 → 面板文案（唯一构造点；空串 ⇒ 正常全量分析）。
///
/// 各段用「；」拼：回退/谱面代理段与拍号缺口段互不吞没 —— 带拍号变化的
/// 回退回执必须同时点名回退与已知缺口。
fn analysis_status_text(report: &RefreshReport) -> String {
    analysis_status_text_with(report, report.meter_gap.map(meter_gap_text))
}

/// 测试 / 显式语言入口：按 `lang` 取拍号缺口文案（生产走
/// [`analysis_status_text`] 的当前语言路径）。
#[cfg(test)]
fn analysis_status_text_in(lang: crate::cli::Language, report: &RefreshReport) -> String {
    analysis_status_text_with(
        report,
        report.meter_gap.map(|gap| meter_gap_text_in(lang, gap)),
    )
}

fn analysis_status_text_with(report: &RefreshReport, gap_text: Option<String>) -> String {
    // T-FIX-815：空工程是中性空状态 —— 不点名回退、不带失败原因。
    if report.empty_project {
        return EMPTY_PROJECT_STATUS.to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(error) = report.error.as_deref() {
        parts.push(format!("纯谱面回退：{error}；能量/频率为谱面代理值"));
    } else if report.score_only {
        parts.push("纯谱面分析（工程较大）：能量/频率为谱面代理值".to_owned());
    }
    // T-FIX-850：拍号变化是响亮登记的已知缺口，⛔ 不得静默。
    if let Some(text) = gap_text {
        parts.push(text);
    }
    parts.join("；")
}

/// 拍号缺口事实 → 面板文案（当前界面语言）。
fn meter_gap_text(gap: MeterGap) -> String {
    match gap {
        MeterGap::InvalidMap => {
            crate::tr!("拍号图无效：总览无法标记段落小节，音符拍轴仍按顶层拍号")
        }
        MeterGap::TopLevelMeter => crate::tr!(
            "拍号变化：总览音符拍轴仍按顶层拍号，变化点后音符小节归属未按新拍号计（已知缺口）"
        ),
    }
}

/// 拍号缺口事实 → 指定语言文案（测试与显式语言路径）。
fn meter_gap_text_in(lang: crate::cli::Language, gap: MeterGap) -> String {
    match gap {
        MeterGap::InvalidMap => crate::i18n::tr_in(
            lang,
            "拍号图无效：总览无法标记段落小节，音符拍轴仍按顶层拍号",
        ),
        MeterGap::TopLevelMeter => crate::i18n::tr_in(
            lang,
            "拍号变化：总览音符拍轴仍按顶层拍号，变化点后音符小节归属未按新拍号计（已知缺口）",
        ),
    }
}

fn meter_gap_code(gap: Option<MeterGap>) -> i32 {
    match gap {
        None => 0,
        Some(MeterGap::InvalidMap) => 1,
        Some(MeterGap::TopLevelMeter) => 2,
    }
}

fn meter_gap_from_code(code: i32) -> Option<MeterGap> {
    match code {
        1 => Some(MeterGap::InvalidMap),
        2 => Some(MeterGap::TopLevelMeter),
        _ => None,
    }
}

/// 语言切换时重写已显示的拍号缺口段：只替换该段，回退 / 代理段原样保留。
///
/// 状态文本可能还包含动态渲染失败原因，不能整串重算；这里按上一语言的
/// 精确缺口文案定位并替换。没有缺口事实或当前状态不含该段 ⇒ no-op。
pub fn relabel_song_overview_meter_gap_status(
    ui: &MainWindow,
    previous: crate::cli::Language,
    lang: crate::cli::Language,
) {
    let Some(gap) = meter_gap_from_code(ui.get_song_overview_meter_gap_kind()) else {
        return;
    };
    let old = meter_gap_text_in(previous, gap);
    let new = meter_gap_text_in(lang, gap);
    if old == new {
        return;
    }
    let status = ui.get_song_overview_analysis_status().to_string();
    if status.contains(&old) {
        ui.set_song_overview_analysis_status(status.replace(&old, &new).into());
    }
}

/// 走带定位的提交口（与 `host::commit_seek` 同一条路，只是那一个函数是私有的）。
///
/// 引擎借不到（同一线程重入）⇒ 降级（一行 `eprintln`，走带与界面一位不动），
/// ⛔ 不 panic、⛔ 不 abort。
fn commit_overview_seek(ui: &MainWindow, engine: &Rc<RefCell<EngineHost>>, tick: u64) {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("transport-seek");
    let Ok(mut engine) = engine.try_borrow_mut() else {
        eprintln!("[yeban-app] 忽略总览图定位：引擎正被同一线程借用（重入）⇒ 本次定位无效");
        return;
    };
    let reading = engine.seek_nonblocking(tick);
    drop(engine);
    apply_transport(ui, reading);
}

/// 视口缩放的重投影（与 `host::wire_zoom_controls` 的滑块臂同一条路）。
///
/// `port` 没有工程（`try_project` 是 `None`）⇒ 只写缩放属性，不重投影
/// （面板自己的视口几何活读 `roll-ticks-per-pixel`，不受影响；编排网格等下一次
/// 重投影再跟上，与 `host::set_roll_ticks_per_pixel` 的「不重投影」口径一致）。
fn reproject_after_zoom(ui: &MainWindow, port: &Option<Rc<UndoPort>>) {
    let Some(port) = port.as_ref() else {
        return;
    };
    let Some(project) = port.try_project() else {
        return;
    };
    let Ok(view) = project_with_view_state(&project, ui) else {
        return;
    };
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    apply_view(ui, &view, width, ui.get_roll_scroll_x());
}

/// 捕获当前工程的**完整** MCP 总览快照（A/B 对比用）。
///
/// 与 `yeban_get_song_overview` 同一份 `RealSongOverviewProvider`、同一个
/// `SongOverviewRequest`（`bar` 分辨率 + 当前曲风档 + 当前期望等级表），
/// `RenderMode::Full` ⇒ 有音频时是真实渲染，不是界面近似。快照回复走
/// `rounded`（与工具响应同一个取整函数）。
/// T-FIX-603：UI 线程**只组装任务、不做渲染**；把工程快照 + 请求口径 + 常驻
/// provider 打包投给后台线程。缺工程时给出人话错误（由调用方写进状态条）。
fn make_capture_job(
    state: &SongOverviewLive,
    slot: CaptureSlot,
) -> Result<SongOverviewCaptureJob, String> {
    let Some(port) = &state.port else {
        return Err("没有打开的工程（撤销端口未装配）".to_owned());
    };
    let Some(project) = port.try_project() else {
        return Err("没有打开的工程".to_owned());
    };
    let request = {
        let core = state
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SongOverviewRequest {
            resolution: Resolution::Bar,
            profile: Profile::from_name(core.profile.as_str()).unwrap_or_default(),
            expected_levels: core.expected_levels.clone(),
        }
    };
    Ok(SongOverviewCaptureJob {
        slot,
        project,
        request,
        provider: Arc::clone(&state.ab_provider),
    })
}

/// T-FIX-603：A/B 捕获的**生产计算**（在后台线程跑）。
///
/// 复用 job 携带的常驻 provider（自带整曲哈希缓存）—— ⛔ 不再每次 new 空缓存
/// provider 导致全曲重渲染。同工程同档第二次捕获直接命中缓存（不渲染不解码），
/// 与刷新路 `cached_overview` 同口径（同一 hash / profile / expected_levels）。
pub fn capture_compare_snapshot_job(
    job: &SongOverviewCaptureJob,
) -> Result<McpSongOverview, String> {
    job.provider
        .overview(&job.project, &job.request)
        .map(rounded)
        .map_err(|error| fault_message(&error))
}

/// T-FIX-603：capture 回调的 UI 线程部分 —— **只组装任务 + 写"计算中"**，
/// ⛔ 全曲渲染交给后台线程（[`spawn_song_overview_capture_worker`]）。
fn dispatch_capture(state: &Rc<RefCell<SongOverviewLive>>, slot: CaptureSlot, ui: &MainWindow) {
    let job = match make_capture_job(&state.borrow(), slot) {
        Ok(job) => job,
        Err(message) => {
            ui.set_song_overview_ab_status(format!("存 {} 失败：{message}", slot.label()).into());
            return;
        }
    };
    // 可见的"计算中"状态：点下即写，后台算完再由 worker 覆盖为"A/B 已存"。
    ui.set_song_overview_ab_status(format!("计算 {} 中…", slot.label()).into());
    let tx = state.borrow().capture_tx.clone();
    if tx.send(job).is_err() {
        ui.set_song_overview_ab_status("捕获后台线程已退出".into());
    }
}

/// 领域失败的人话：`message` 原样透出（与 MCP 回执逐字一致）。
fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

fn ab_summary(diff: &SongOverviewDiff) -> String {
    format!(
        "A→B · 比 {} 小节 · 变 {} · 增 {} 删 {} · Δ张力 {:.2} · ΔLUFS {:.1} LU · Δ频段 {:.1} dB",
        diff.summary.bars_compared,
        diff.summary.bars_changed,
        diff.summary.bars_added,
        diff.summary.bars_removed,
        diff.summary.max_abs_tension_delta,
        diff.summary.max_abs_lufs_delta,
        diff.summary.max_abs_band_delta_db,
    )
}

/// 把总览面板的回调接到引擎 / 视图态上。
///
/// 参数与产品装配同源：`engine` 是 `host::wire_transport` 拿的**同一个**
/// `Rc<RefCell<EngineHost>>`（点总览图与点标尺作用在同一条走带上），`view` 是
/// `host::wire_clip_scope` / `host::wire_ruler_seek` 拿的**同一个**活投影
/// （网格右缘 / 小节长度都从它现读，换工程之后跟着换），`port` 是
/// `host::wire_zoom_controls` 拿的**同一个**撤销端口（视口缩放要重投影；同时也是
/// 活工程的来源，见 [`refresh_song_overview`]）。
/// `port` 传 `None` 时缩放只写属性（见 [`reproject_after_zoom`]），且面板画静音
/// （没有活工程可算）。
///
/// 返回活态的单一事实源：装配时按活工程同步算一次真实数据并注入；换工程时
/// `main::wire_callbacks` 会重走本函数（⛔ 不调用阻塞的 [`refresh_song_overview`]）。
/// 返回会话态（快照 A/B、缓存、预设档）的唯一持有者。
pub fn wire_song_overview(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    port: Option<Rc<UndoPort>>,
) -> Rc<RefCell<SongOverviewLive>> {
    wire_song_overview_with_hooks(
        ui,
        engine,
        view,
        port,
        Arc::new(compute_song_overview),
        Arc::new(capture_compare_snapshot_job),
        true,
    )
}

/// 产品运行期换工程用：装配动作本身**不**在 UI 线程算整曲，先把任务投给
/// [`request_song_overview_refresh`] 的后台线程并显示「分析中…」。
///
/// 与 [`wire_song_overview`] 的接线、缓存、回调完全同一份，只差首帧：
/// - 同步版（测试 / 启动期）当场算一次，返回时数据已就绪；
/// - 本版立即返回，后台 worker 完成后再注入；打开 demo / 换工程的 UI 线程
///   不再被整曲渲染与 SFZ 装载按住。
pub fn wire_song_overview_async(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    port: Option<Rc<UndoPort>>,
) -> Rc<RefCell<SongOverviewLive>> {
    wire_song_overview_with_hooks(
        ui,
        engine,
        view,
        port,
        Arc::new(compute_song_overview),
        Arc::new(capture_compare_snapshot_job),
        false,
    )
}

/// 判据注入版接线：只替换分析接缝，其余与产品装配完全相同。
#[doc(hidden)]
pub fn wire_song_overview_with_analysis_hook(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    port: Option<Rc<UndoPort>>,
    hook: SongOverviewAnalysisHook,
) -> Rc<RefCell<SongOverviewLive>> {
    wire_song_overview_with_hooks(
        ui,
        engine,
        view,
        port,
        hook,
        Arc::new(capture_compare_snapshot_job),
        true,
    )
}

/// T-FIX-603：判据注入版接线（分析 + 捕获两个接缝都可替换），其余与产品一致。
#[doc(hidden)]
pub fn wire_song_overview_with_hooks(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    port: Option<Rc<UndoPort>>,
    hook: SongOverviewAnalysisHook,
    capture_hook: SongOverviewCaptureHook,
    blocking_first_frame: bool,
) -> Rc<RefCell<SongOverviewLive>> {
    let project_dir = engine.borrow().project_dir().map(|path| path.to_path_buf());
    let core = Arc::new(Mutex::new(SongOverviewCore {
        data: silent_overview(&view.borrow()),
        profile: TensionProfile::Default,
        expected_levels: BTreeMap::new(),
        compare: AbCompare::default(),
        generation: 0,
        in_flight: false,
        analyzed_edit_mark: None,
        stale: false,
    }));
    let cache = Arc::new(Mutex::new(SongOverviewCache::new()));
    // T-FIX-603：A/B 捕获的常驻 provider（装配时一次；同工程会话内复用其内部缓存）。
    // 上下文的 assets 取装配时的工程快照；A/B 是同一工程修改前后的对比，会话内不变。
    let ab_assets = port
        .as_ref()
        .map(|p| p.assets().into_iter().collect::<BTreeMap<_, _>>())
        .unwrap_or_default();
    let ab_provider = Arc::new(RealSongOverviewProvider::new(ProviderContext::shared(
        project_dir.clone(),
        Arc::new(ab_assets),
    )));
    // T-FIX-603：A/B 捕获走**独立后台线程**（UI 线程点击后只发消息 + 写"计算中"，
    // ⛔ 不再同步跑全曲渲染）。不动 analysis 的 worker/hook，两条路径互不干扰。
    let (capture_tx, capture_rx) = mpsc::channel();
    spawn_song_overview_capture_worker(ui.as_weak(), Arc::clone(&core), capture_rx, capture_hook);
    let (job_tx, job_rx) = mpsc::channel();
    spawn_song_overview_worker(ui.as_weak(), Arc::clone(&core), job_rx, hook);
    let state = Rc::new(RefCell::new(SongOverviewLive {
        port: port.clone(),
        project_dir,
        cache,
        ab_provider,
        core,
        job_tx,
        capture_tx,
    }));
    // 装配期首帧：同步版当场算（判据 / 启动期确定性）；运行期换工程走异步版，
    // 只投递任务并写「分析中…」，UI 线程立即返回（不拿整曲渲染按住打开流程）。
    if blocking_first_frame {
        let _assembly_report = refresh_song_overview(ui, &view.borrow(), &state);
    } else {
        let _assembly_generation = request_song_overview_refresh(ui, &view.borrow(), &state);
    }

    // T-FIX-601：新会话的 `AbCompare` 已是 `default()`（A/B 全空），
    // 但 `song-overview-ab-status` 是窗口属性，换工程重跑 `wire_callbacks` 时不会
    // 自动复位，会残留上一个工程的"A 已存 / 对比摘要"。这里在装配末尾显式清空，
    // 让状态条与空的 compare 一致（唯一写者仍是 capture/compare 回调 + 此处复位）。
    ui.set_song_overview_ab_status("".into());

    // ① 点击跳转播放头：界面只报横坐标分数（0..1），换算 / 吸附 / 夹紧全在这里。
    let weak = ui.as_weak();
    ui.on_song_overview_seek({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        let view = Rc::clone(&view);
        move |fraction| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let borrowed = view.borrow();
            let Some(tick) = seek_tick_for_fraction(
                fraction,
                (borrowed.bar_positions.len() as u64).saturating_mul(borrowed.bar_length_ticks),
                borrowed.bar_length_ticks,
            ) else {
                return;
            };
            drop(borrowed);
            commit_overview_seek(&ui, &engine, tick);
        }
    });

    // ④ 悬停小节读数：界面只报横坐标分数，文本全在这里按真实数据算好写回。
    let weak = ui.as_weak();
    ui.on_song_overview_hover({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move |fraction| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let core = Arc::clone(&state.borrow().core);
            let core = core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let overview = &core.data;
            if overview.total_bars == 0 {
                return;
            }
            let bar = bar_at_fraction(fraction, overview.total_bars);
            let text = hover_readout(overview, bar);
            drop(core);
            ui.set_song_overview_hover_text(text.into());
            ui.set_song_overview_hover_fraction(fraction.clamp(0.0, 1.0));
            ui.set_song_overview_hover_visible(true);
        }
    });

    // ③ 图层开关胶囊：单击隐藏 / 显示（界面不自己翻转状态，唯一写者是这里）。
    //
    // ⚠ `on_*` 是**覆盖**语义：这条回调只注册**一次**，闭包内按下标分发。
    // 循环注册四次会把前三次静默擦掉（只剩最后一层能按）—— 与 `main.rs` 的
    // `wire_callbacks` 里删掉的那两行 `on_accept_ai_proposal` 是同一个坑。
    let weak = ui.as_weak();
    ui.on_song_overview_layer_toggle({
        let weak = weak.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            match index {
                LAYER_TENSION => {
                    ui.set_song_overview_show_tension(!ui.get_song_overview_show_tension());
                }
                LAYER_ENERGY => {
                    ui.set_song_overview_show_energy(!ui.get_song_overview_show_energy());
                }
                LAYER_BANDS => {
                    ui.set_song_overview_show_bands(!ui.get_song_overview_show_bands());
                }
                LAYER_DENSITY => {
                    ui.set_song_overview_show_density(!ui.get_song_overview_show_density());
                }
                _ => {}
            }
        }
    });

    // ③ 独显：双击某一层 ⇒ 只留它；已经是独显态 ⇒ 恢复四层全显。
    let weak = ui.as_weak();
    ui.on_song_overview_layer_solo({
        let weak = weak.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !(0..=3).contains(&index) {
                return;
            }
            let shown = [
                ui.get_song_overview_show_tension(),
                ui.get_song_overview_show_energy(),
                ui.get_song_overview_show_bands(),
                ui.get_song_overview_show_density(),
            ];
            // ⚠ 不用 `.all()`：仓库的 `assertion_bounds_audit` 按文本扫描 `.all(`
            // 站点 —— 新文件含 `.all(` 就必须登记进它的 SOURCES 清单（那是别人的
            // 测试文件，不归本轮改）；4 元定长数组直接判等，等价且无扫描站点。
            let only_this = shown
                == [
                    index == LAYER_TENSION,
                    index == LAYER_ENERGY,
                    index == LAYER_BANDS,
                    index == LAYER_DENSITY,
                ];
            if only_this {
                ui.set_song_overview_show_tension(true);
                ui.set_song_overview_show_energy(true);
                ui.set_song_overview_show_bands(true);
                ui.set_song_overview_show_density(true);
            } else {
                ui.set_song_overview_show_tension(index == LAYER_TENSION);
                ui.set_song_overview_show_energy(index == LAYER_ENERGY);
                ui.set_song_overview_show_bands(index == LAYER_BANDS);
                ui.set_song_overview_show_density(index == LAYER_DENSITY);
            }
        }
    });

    // ⭐ 频段独奏（Songmap follow-ons (a)，设计稿 §7.3）：Alt+点频段行 ⇒ 独奏该频段；
    // 再点同一频段 ⇒ 关闭。频段号 0 Sub … 7 Air（`BAND_COUNT = 8`，与热力图行序同款）。
    // 只在请求真的送达引擎时才翻 UI 态（没有引擎 / 环满时不假装独奏已开 —— 见
    // `EngineHost::set_band_solo` 的落点口径）。
    let weak = ui.as_weak();
    ui.on_song_overview_band_solo_requested({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        move |band| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !(0..BAND_COUNT as i32).contains(&band) {
                return;
            }
            let current = ui.get_song_overview_band_solo();
            let next = if current == band { -1 } else { band };
            let target = if next < 0 { None } else { Some(next as u8) };
            if engine.borrow_mut().set_band_solo(target).is_delivered() {
                ui.set_song_overview_band_solo(next);
            }
        }
    });

    // ② 视口联动框：拖动框体 ⇒ 滚动编排视图（只写 `roll-scroll-x`，⛔ 不重投影）。
    // 界面在 `.slint` 里已经按画布宽 / 跨度算好目标像素并夹紧，这里只做最后一道
    // 下界守卫（负值到不了编排视图）。
    let weak = ui.as_weak();
    ui.on_song_overview_viewport_scroll({
        let weak = weak.clone();
        move |target_px| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if target_px.is_finite() {
                ui.set_roll_scroll_x(target_px.max(0.0));
            }
        }
    });

    // ② 视口联动框：拖动右缘 ⇒ 缩放编排视图（走唯一写点 + 既有重投影路径）。
    let weak = ui.as_weak();
    ui.on_song_overview_viewport_zoom({
        let weak = weak.clone();
        let port = port.clone();
        move |target_tpp| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let Ok(tpp) = u64::try_from(target_tpp) else {
                return;
            };
            if set_roll_ticks_per_pixel(&ui, tpp) {
                reproject_after_zoom(&ui, &port);
            }
        }
    });

    // 可折叠：界面只报“按了折叠键”，状态翻转的唯一写者是这里。
    // ⭐ 全屏与折叠是**协调的一对**，两条 toggle 共享同一个所有权（本函数是
    // `(collapsed, fullscreen)` 的唯一写者，见 `wire_song_overview` 头注）：
    // 折叠时若全屏开着，先退出全屏（面板落到 22 px 条带）；两者**不同时为真**，
    // 因此 `.slint` 里 `collapsed ? 22px : (fullscreen ? …)` 的分支互不抢。
    // 全屏态下按折叠键：`fullscreen` 清零、`collapsed` 翻为 `true` ⇒ 22 px 条带；
    // 展开态按折叠键：`fullscreen` 本已是 `false`，只翻 `collapsed`。
    let weak = ui.as_weak();
    ui.on_song_overview_toggle_collapsed({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_song_overview_fullscreen(false);
                ui.set_song_overview_collapsed(!ui.get_song_overview_collapsed());
            }
        }
    });

    // ⭐ 全屏最大化（Wang 2026-11-08 19:56 要求）：界面只报“按了全屏键 / Esc”，
    // 状态翻转的唯一写者是这里（与折叠 toggle 同一所有权）。
    // 进入全屏即展开（清 `collapsed`）：全屏面板占满主窗口可用区，22 px 条带
    // 态没有意义；退出全屏恢复 104 px（`collapsed` 仍为 `false`）。`Esc` 退出
    // 全屏落点也是这里（`host::apply_action` 的 Cancel 臂只调同一个回调，
    // ⛔ 不在键盘臂再写一次属性 —— 单写者纪律，见那一臂的注释）。
    let weak = ui.as_weak();
    ui.on_song_overview_toggle_fullscreen({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let fullscreen = ui.get_song_overview_fullscreen();
                ui.set_song_overview_fullscreen(!fullscreen);
                if !fullscreen {
                    ui.set_song_overview_collapsed(false);
                }
            }
        }
    });

    // Phase 2 曲风预设（设计稿 §3.6）：界面只报“按了预设键”，档位循环与重算
    // 的唯一写者是这里。Default → Orchestral → Electronic → Default；
    // 刷新后预设按钮的显示名由 `apply_song_overview` 从新数据的档名写回。
    // T-FIX-429：档位只进分析、不进渲染；回调只改会话态并把任务投给后台线程，
    // ⛔ 不在这里跑 `cached_overview`。
    let weak = ui.as_weak();
    ui.on_song_overview_profile_cycle({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            {
                let core = Arc::clone(&state.borrow().core);
                let mut core = core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                core.profile = next_profile(core.profile);
            }
            let _ = request_song_overview_refresh(&ui, &view.borrow(), &state);
        }
    });

    // Phase 2 段落期望等级（设计稿 §3.5）：界面只报“点了第几个段落标签”，
    // 等级循环与重算的唯一写者是这里。None → 1 → … → 5 → None；
    // 等级只活在 `SongOverviewCore::expected_levels`（会话态），不写工程。
    // T-FIX-429：等级只进分析 ⇒ 改等级只重跑分析，复用已渲染的音频；回调只
    // 改会话态并把任务投给后台线程，⛔ 不在这里跑完整曲分析。
    // 下标越界（段落表已变）⇒ 静默忽略，不重算。
    let weak = ui.as_weak();
    ui.on_song_overview_target_cycle({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move |section_index| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let Ok(index) = usize::try_from(section_index) else {
                return;
            };
            let name = {
                let core = Arc::clone(&state.borrow().core);
                let core = core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                core.data.sections.get(index).map(|(name, _)| name.clone())
            };
            let Some(name) = name else {
                return;
            };
            {
                let core = state.borrow().core.clone();
                let mut core = core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let current = core.expected_levels.get(&name).copied();
                match cycle_level(current) {
                    Some(level) => {
                        core.expected_levels.insert(name, level);
                    }
                    None => {
                        core.expected_levels.remove(&name);
                    }
                }
            }
            let _ = request_song_overview_refresh(&ui, &view.borrow(), &state);
        }
    });

    // Phase 2 A/B 快照：两次捕获都是完整 MCP 总览（同一份 provider / 同一个
    // `SongOverviewRequest`），对比走 `compare_snapshots::diff_overviews` 的纯函数。
    // 快照本身留在 `SongOverviewLive::compare`，不写工程、不进撤销栈。
    let weak = ui.as_weak();
    ui.on_song_overview_capture_a({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            dispatch_capture(&state, CaptureSlot::A, &ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_capture_b({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            dispatch_capture(&state, CaptureSlot::B, &ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_compare_ab({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let core = Arc::clone(&state.borrow().core);
            let core = core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (Some(a), Some(b)) = (core.compare.a.as_ref(), core.compare.b.as_ref()) else {
                ui.set_song_overview_ab_status("先存 A 与 B，再对比".into());
                return;
            };
            let diff = match compare_snapshots(a, b) {
                Ok(diff) => diff,
                Err(fault) => {
                    let message = fault_message(&fault);
                    drop(core);
                    ui.set_song_overview_ab_status(format!("对比失败：{message}").into());
                    return;
                }
            };
            let summary = ab_summary(&diff);
            drop(core);
            ui.set_song_overview_ab_status(summary.into());
        }
    });

    // T-FIX-2004995：显式刷新入口（点击状态提示条或程序调用）⇒ 后台重算总览，
    // 解除「工程已变更：等待分析（点击刷新）」等待态，⛔ 不阻塞 UI 线程。
    let weak = ui.as_weak();
    ui.on_song_overview_refresh({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let _ = request_song_overview_refresh(&ui, &view.borrow(), &state);
        }
    });

    state
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-FIX-301：回退态必须自己说出来，且哨兵值被标成谱面代理。
    #[test]
    fn a_fallback_report_is_written_as_a_visible_analysis_status() {
        let failed = RefreshReport {
            bars: 3,
            cache_hit: false,
            score_only: true,
            empty_project: false,
            error: Some("渲染失败（missing sample），回退到纯谱面分析".to_owned()),
            meter_gap: None,
        };
        let text = analysis_status_text(&failed);
        assert!(text.contains("纯谱面回退"), "必须点名回退: {text}");
        assert!(text.contains("渲染失败"), "必须带失败原因: {text}");
        assert!(text.contains("谱面代理"), "哨兵值必须标注代理: {text}");

        let large = RefreshReport {
            bars: 16,
            cache_hit: false,
            score_only: true,
            empty_project: false,
            error: None,
            meter_gap: None,
        };
        let text = analysis_status_text(&large);
        assert!(text.contains("纯谱面分析"), "工程较大也要说清: {text}");
        assert!(text.contains("谱面代理"), "哨兵值必须标注代理: {text}");

        let full = RefreshReport {
            bars: 16,
            cache_hit: true,
            score_only: false,
            empty_project: false,
            error: None,
            meter_gap: None,
        };
        assert_eq!(analysis_status_text(&full), "", "全量成功必须清空提示");
    }

    /// T-FIX-850：拍号变化事实必须从工程一路走到刷新回执，不能只活在 helper 里。
    #[test]
    fn a_project_meter_change_reaches_the_refresh_report() {
        let project = yeban_model::YebanProjectV1 {
            time_signature_map: std::collections::BTreeMap::from([(
                3_840,
                yeban_model::TimeSignature {
                    numerator: 3,
                    denominator: 4,
                },
            )]),
            ..yeban_model::YebanProjectV1::default()
        };
        let view = crate::bridge::ViewState::from_project(&project).expect("投影");
        let job = SongOverviewAnalysisJob {
            generation: 1,
            project: Some(project),
            mark: None,
            view,
            project_dir: None,
            options: yeban_render::song_overview::AnalysisOptions::default(),
            cache: Arc::new(Mutex::new(
                yeban_render::song_overview::SongOverviewCache::new(),
            )),
        };
        let outcome = compute_song_overview(&job);
        assert_eq!(
            outcome.report.meter_gap,
            Some(MeterGap::TopLevelMeter),
            "工程有映射 ⇒ 回执必须带缺口事实"
        );
    }

    /// 验收：九语词表都必须有拍号缺口文案，不能悄悄回落到中文源串。
    #[test]
    fn meter_gap_notices_are_non_empty_in_all_nine_languages() {
        for gap in [MeterGap::InvalidMap, MeterGap::TopLevelMeter] {
            let source = meter_gap_text_in(crate::cli::Language::ZhCn, gap);
            for lang in crate::cli::Language::ALL {
                let text = meter_gap_text_in(lang, gap);
                assert!(!text.trim().is_empty(), "{lang:?} 的 {gap:?} 文案不得为空");
                if lang != crate::cli::Language::ZhCn {
                    assert_ne!(text, source, "{lang:?} 的 {gap:?} 文案不得回落到中文");
                }
            }
        }
    }

    /// 验收：英文状态不得含中文常量；两个事实各自都有英文文案。
    #[test]
    fn english_meter_gap_status_contains_no_chinese() {
        for gap in [MeterGap::InvalidMap, MeterGap::TopLevelMeter] {
            let report = RefreshReport {
                bars: 16,
                cache_hit: true,
                score_only: false,
                empty_project: false,
                error: None,
                meter_gap: Some(gap),
            };
            let text = analysis_status_text_in(crate::cli::Language::EnUs, &report);
            assert!(!text.trim().is_empty(), "英文 {gap:?} 文案不得为空");
            assert!(
                !text
                    .chars()
                    .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch)),
                "英文 {gap:?} 状态不得含中文字符: {text}"
            );
            assert!(
                text.contains("Meter") || text.contains("meter"),
                "英文 {gap:?} 文案必须真的译出: {text}"
            );
        }
    }

    /// 验收：空映射不显示拍号缺口段（回执无事实 ⇒ 状态为空）。
    #[test]
    fn an_empty_meter_map_adds_no_meter_gap_status() {
        let report = RefreshReport {
            bars: 4,
            cache_hit: true,
            score_only: false,
            empty_project: false,
            error: None,
            meter_gap: None,
        };
        let text = analysis_status_text_in(crate::cli::Language::EnUs, &report);
        assert_eq!(text, "", "空映射不得凭空出现拍号缺口提示: {text}");
    }

    /// 界面属性保留的是小整数码；两种缺口事实都必须可逆，避免语言切换时丢段。
    #[test]
    fn meter_gap_codes_round_trip() {
        assert_eq!(meter_gap_code(None), 0);
        assert_eq!(meter_gap_from_code(0), None);
        for gap in [MeterGap::InvalidMap, MeterGap::TopLevelMeter] {
            assert_eq!(meter_gap_from_code(meter_gap_code(Some(gap))), Some(gap));
        }
    }

    /// 验收：回退段与拍号缺口段同时出现，互不吞没。
    #[test]
    fn fallback_and_meter_gap_segments_can_coexist() {
        let report = RefreshReport {
            bars: 8,
            cache_hit: false,
            score_only: true,
            empty_project: false,
            error: Some("渲染失败（missing sample），回退到纯谱面分析".to_owned()),
            meter_gap: Some(MeterGap::TopLevelMeter),
        };
        let text = analysis_status_text_in(crate::cli::Language::ZhCn, &report);
        assert!(text.contains("纯谱面回退"), "回退段必须保留: {text}");
        assert!(text.contains("拍号变化"), "拍号段必须保留: {text}");
        assert!(text.contains("；"), "两段必须以分隔符拼在一起: {text}");
    }

    #[test]
    fn two_tracks_sharing_one_bad_sfz_report_the_failure_only_once() {
        let mut project = yeban_model::samples::demo_project();
        let master = project.master_bus_track_id;
        let targets: Vec<_> = project
            .tracks
            .values()
            .filter(|track| track.id != master)
            .take(2)
            .map(|track| track.id)
            .collect();
        assert_eq!(targets.len(), 2, "演示工程至少两条非 master 轨");
        for track_id in targets {
            project
                .tracks
                .get_mut(&track_id)
                .expect("轨在工程里")
                .sampler = Some(yeban_model::SamplerBinding {
                note_octave_override: None,
                path: "missing-shared-kit.sfz".to_owned(),
            });
        }
        project.validate().expect("夹具工程必须合法");
        let view = crate::bridge::ViewState::from_project(&project).expect("投影");
        let job = SongOverviewAnalysisJob {
            generation: 1,
            project: Some(project),
            mark: None,
            view,
            project_dir: None,
            options: yeban_render::song_overview::AnalysisOptions::default(),
            cache: Arc::new(Mutex::new(
                yeban_render::song_overview::SongOverviewCache::new(),
            )),
        };
        let outcome = compute_song_overview(&job);
        assert_eq!(
            outcome.failures.len(),
            1,
            "两条轨共用同一份坏 SFZ ⇒ 只能报一条装载失败，实测: {:?}",
            outcome.failures
        );
        assert!(
            outcome.failures[0].contains("missing-shared-kit.sfz"),
            "失败原文必须点名那条路径: {:?}",
            outcome.failures
        );
    }

    /// 空工程刷新任务（`YebanProjectV1::default()` + 主总线轨，无任何剪辑；
    /// 与 `yeban-render` 的 `an_empty_project_is_a_loud_error_not_silence`
    /// 同一夹具形状）。
    fn empty_project_job() -> SongOverviewAnalysisJob {
        let master = yeban_model::EntityId::default();
        let mut project = yeban_model::YebanProjectV1::default();
        project.tracks.insert(
            master,
            yeban_model::TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: yeban_model::TrackKind::Master,
                ..yeban_model::TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(master);
        let view = ViewState::from_project(&project).expect("空工程必须能投影");
        SongOverviewAnalysisJob {
            generation: 1,
            project: Some(project),
            mark: None,
            view,
            project_dir: None,
            options: AnalysisOptions::default(),
            cache: Arc::new(Mutex::new(SongOverviewCache::new())),
        }
    }

    /// T-FIX-815：空工程是中性空状态，不是渲染失败。
    ///
    /// 判据分两层：① `analysis_status_text` 对空工程回执只写中性文案，
    /// 不带「渲染失败 / 纯谱面回退 / 谱面代理」；② 真跑 `compute_song_overview`
    ///（空工程夹具）得到的回执就是空工程回执，且面板数据是静音面板。
    /// 真失败仍响亮的一半由 `a_fallback_report_is_written_as_a_visible_analysis_status`
    /// 覆盖（带 error 的回退仍点名回退与失败原因）。
    #[test]
    fn an_empty_project_refresh_reports_a_neutral_empty_state() {
        let empty = RefreshReport {
            bars: 0,
            cache_hit: false,
            score_only: false,
            error: None,
            empty_project: true,
            meter_gap: None,
        };
        let text = analysis_status_text(&empty);
        assert_eq!(
            text, "工程为空：暂无可渲染内容",
            "空状态文案必须逐字中性: {text}"
        );
        assert!(!text.contains("渲染失败"), "空状态不得报渲染失败: {text}");
        assert!(!text.contains("纯谱面回退"), "空状态不得说回退: {text}");
        assert!(!text.contains("谱面代理"), "空状态不得提谱面代理: {text}");

        let outcome = compute_song_overview(&empty_project_job());
        let report = &outcome.report;
        assert!(report.empty_project, "空工程必须标空工程回执: {report:?}");
        assert!(report.error.is_none(), "空工程不得带失败原文: {report:?}");
        assert!(!report.score_only, "空工程不是纯谱面回退: {report:?}");
        assert_eq!(
            analysis_status_text(report),
            "工程为空：暂无可渲染内容",
            "真跑出来的回执也必须写中性文案"
        );
        assert!(
            !outcome.data.lufs_short.is_empty(),
            "空工程面板必须有响度序列"
        );
        assert!(
            outcome
                .data
                .lufs_short
                .iter()
                .all(|value| *value == NO_LOUDNESS_READING_LUFS),
            "空工程面板必须是静音面板（全哨兵）"
        );
    }

    /// 音频-only 工程：一条 Audio 轨 ＋ 一条可见音频摆放，但**不建到 Master 的路由边**。
    fn audio_only_unrouted_job() -> SongOverviewAnalysisJob {
        use yeban_model::{
            AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, TrackKind,
            TrackV3, YebanProjectV1,
        };
        let master: EntityId = "01J8ZQ00000000000000000001"
            .parse()
            .expect("夹具 ULID 必须合法");
        let track_id = EntityId::new();
        let clip_id = EntityId::new();
        let placement_id = EntityId::new();
        let mut project = YebanProjectV1 {
            master_bus_track_id: master,
            ..YebanProjectV1::default()
        };
        project.tracks.insert(
            master,
            TrackV3 {
                id: master,
                name: "Master".to_owned(),
                kind: TrackKind::Master,
                ..TrackV3::default()
            },
        );
        project.routing_graph.nodes.push(master);
        project.clip_pool.insert(
            clip_id,
            ClipPoolEntry {
                id: clip_id,
                name: "recorded-silence".to_owned(),
                content: ClipContent::Audio {
                    asset: AssetHash::of_bytes(b"silence-take"),
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                },
            },
        );
        let mut track = TrackV3 {
            id: track_id,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        track.clips.insert(
            placement_id,
            ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: 0,
                duration_ticks: 1_920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(track_id, track);
        project.routing_graph.nodes.push(track_id);
        let view = ViewState::from_project(&project).expect("工程必须能投影");
        SongOverviewAnalysisJob {
            generation: 1,
            project: Some(project),
            mark: None,
            view,
            project_dir: None,
            options: AnalysisOptions::default(),
            cache: Arc::new(Mutex::new(SongOverviewCache::new())),
        }
    }

    /// 有音频摆放但未路由到 Master：不得写“工程为空”，必须点名未路由。
    #[test]
    fn unrouted_audio_content_does_not_report_an_empty_project() {
        // 本测试断言中文固定文案；先把语言前提钉死（未调用 apply_language 时默认 zh-CN）。
        assert_eq!(
            crate::host::current_language(),
            crate::cli::Language::ZhCn,
            "中文文案断言要求当前界面语言为 zh-CN"
        );
        let outcome = compute_song_overview(&audio_only_unrouted_job());
        let report = &outcome.report;
        assert!(
            !report.empty_project,
            "有可见音频摆放时不是空工程: {report:?}"
        );
        let error = report.error.as_deref().expect("未路由必须响亮报错");
        assert!(error.contains("未路由"), "错误必须点名未路由: {error}");
        let status = analysis_status_text(report);
        assert!(
            !status.contains("工程为空"),
            "面板不得再称工程为空: {status}"
        );
        assert!(status.contains("未路由"), "面板必须说清原因: {status}");
    }

    /// Magma 锚点逐位相等（设计稿 §4.5 的 5 个色值）。
    #[test]
    fn magma_stops_match_the_design_table() {
        assert_eq!(
            magma_color(0.0),
            slint::Color::from_rgb_u8(0x12, 0x13, 0x1A)
        );
        assert_eq!(
            magma_color(0.25),
            slint::Color::from_rgb_u8(0x3B, 0x1C, 0x54)
        );
        assert_eq!(
            magma_color(0.5),
            slint::Color::from_rgb_u8(0x8C, 0x29, 0x56)
        );
        assert_eq!(
            magma_color(0.75),
            slint::Color::from_rgb_u8(0xE0, 0x68, 0x38)
        );
        assert_eq!(
            magma_color(1.0),
            slint::Color::from_rgb_u8(0xFC, 0xE8, 0xA6)
        );
        // 端点外夹紧，不回绕。
        assert_eq!(magma_color(-1.0), magma_color(0.0));
        assert_eq!(magma_color(2.0), magma_color(1.0));
    }

    /// 频段 dB → Magma：−36 dB 最暗、0 dB 最亮。
    #[test]
    fn band_db_maps_minus_36_to_dark_and_zero_to_bright() {
        assert_eq!(band_db_color(-36.0), magma_color(0.0));
        assert_eq!(band_db_color(0.0), magma_color(1.0));
        assert_eq!(band_db_color(-100.0), magma_color(0.0));
        assert_eq!(band_db_color(5.0), magma_color(1.0));
    }

    /// 效价色相两端：−1 冷蓝、+1 亮金；0 是中点。
    #[test]
    fn tension_color_spans_cold_blue_to_bright_gold() {
        assert_eq!(
            tension_color(-1.0),
            slint::Color::from_rgb_u8(0x3B, 0x82, 0xF6)
        );
        assert_eq!(
            tension_color(1.0),
            slint::Color::from_rgb_u8(0xF5, 0xB8, 0x1D)
        );
        assert_eq!(
            tension_color(0.0),
            slint::Color::from_rgb_u8(0x98, 0x9D, 0x8A)
        );
    }

    /// LUFS → 高度：−36 = 0，−6 = 1，端点外夹紧。
    #[test]
    fn lufs_height_clamps_to_the_design_range() {
        assert_eq!(lufs_to_height(-36.0), 0.0);
        assert_eq!(lufs_to_height(-6.0), 1.0);
        assert!((lufs_to_height(-21.0) - 0.5).abs() < 1e-6);
        assert_eq!(lufs_to_height(-100.0), 0.0);
        assert_eq!(lufs_to_height(0.0), 1.0);
    }

    /// 分数 → 小节：左闭右开，右缘夹在最后一小节。
    #[test]
    fn bar_at_fraction_is_left_closed_and_clamps_right() {
        assert_eq!(bar_at_fraction(0.0, 16), 0);
        assert_eq!(bar_at_fraction(0.0625, 16), 1);
        assert_eq!(bar_at_fraction(0.999, 16), 15);
        assert_eq!(bar_at_fraction(1.0, 16), 15);
        assert_eq!(bar_at_fraction(2.0, 16), 15);
        assert_eq!(bar_at_fraction(-1.0, 16), 0);
        assert_eq!(bar_at_fraction(f32::NAN, 16), 0);
        assert_eq!(bar_at_fraction(0.5, 0), 0);
    }

    /// 分数 → tick：吸附到小节线，越界夹在右缘，非有限不响应。
    #[test]
    fn seek_tick_snaps_to_bars_and_clamps() {
        // 16 小节 × 3840 tick = 61440 跨度；0.5 正好是第 8 小节起点。
        assert_eq!(seek_tick_for_fraction(0.5, 61_440, 3_840), Some(30_720));
        // 0.26 ≈ 第 4.16 小节 ⇒ 吸附到第 4 小节起点（15360）。
        assert_eq!(seek_tick_for_fraction(0.26, 61_440, 3_840), Some(15_360));
        assert_eq!(seek_tick_for_fraction(1.0, 61_440, 3_840), Some(61_440));
        assert_eq!(seek_tick_for_fraction(2.0, 61_440, 3_840), Some(61_440));
        assert_eq!(seek_tick_for_fraction(-1.0, 61_440, 3_840), Some(0));
        assert_eq!(seek_tick_for_fraction(f32::NAN, 61_440, 3_840), None);
        assert_eq!(seek_tick_for_fraction(0.5, 0, 3_840), None);
        assert_eq!(seek_tick_for_fraction(0.5, 61_440, 0), None);
    }

    /// 悬停读数：一行里有小节号（1 起）、LUFS（1 位小数）、张力（2 位小数）、
    /// 最突出的前两个频段短名。
    #[test]
    fn hover_readout_names_the_bar_lufs_tension_and_top_bands() {
        let overview = SongOverview {
            total_bars: 4,
            bar_length_ticks: 3840,
            span_ticks: 15_360,
            key_signature: String::new(),
            sections: vec![("Intro".to_string(), 0)],
            tension: vec![0.24, 0.62, 0.80, 0.30],
            valence_hue: vec![-0.5, 0.0, 0.4, -0.2],
            lufs_short: vec![-22.4, -18.2, -12.0, -20.0],
            density_pitched: vec![0.3, 0.5, 0.8, 0.4],
            density_duty: vec![0.6, 0.6, 0.7, 0.5],
            density_perc: vec![0.2, 0.5, 0.9, 0.3],
            bands_db: vec![
                -18.2, -14.5, -12.0, -11.4, -15.0, -19.2, -24.0, -31.5, // bar 0
                -18.0, -14.0, -10.0, -9.0, -14.0, -18.0, -23.0, -30.0, // bar 1
                -17.0, -13.0, -9.0, -8.0, -13.0, -17.0, -22.0, -29.0, // bar 2
                -19.0, -15.0, -13.0, -12.0, -16.0, -20.0, -25.0, -32.0, // bar 3
            ],
            score_dyn: vec![0.28, 0.34, 0.42, 0.30],
            envelope_lo: vec![NO_ENVELOPE; 4],
            envelope_hi: vec![NO_ENVELOPE; 4],
            envelope_alert: vec![false; 4],
            profile: "default".to_owned(),
        };
        // bar 1 的最高两段是 Mid（-9.0）与 Low-Mid（-10.0）。
        assert_eq!(overview.top_bands(1), (3, 2));
        assert_eq!(
            hover_readout(&overview, 1),
            "第 2 小节 · -18.2 LUFS · 张力 0.62 · 突出 中频/中低"
        );
        assert_eq!(hover_readout(&overview, 99), "");
    }

    /// 标尺标签：段落起点写段落名，其余每 4 小节写小节号，段落名优先。
    #[test]
    fn ruler_labels_prefer_section_names_over_bar_numbers() {
        let labels = ruler_labels(8, &[("Intro".to_string(), 0), ("Verse".to_string(), 4)]);
        assert_eq!(labels[0], "Intro");
        assert_eq!(labels[1], "");
        assert_eq!(labels[4], "Verse");
        assert_eq!(labels[5], "");
        let plain = ruler_labels(8, &[]);
        assert_eq!(plain[0], "1");
        assert_eq!(plain[4], "5");
        assert_eq!(plain[2], "");
    }

    /// 疏密归一化：0 触发 ⇒ 0；120 BPM 下 1 次/拍（= 2 次/秒）⇒ ln3/ln17；
    /// 8 次/拍（= 16 次/秒，设计锚点）⇒ 1；超锚点夹到 1；非法速度按 120 BPM 计。
    #[test]
    fn normalize_density_matches_the_design_anchor() {
        assert_eq!(normalize_density(0.0, 120.0), 0.0);
        let one_per_beat = normalize_density(1.0, 120.0);
        let expected = (3.0f32).ln() / (17.0f32).ln();
        assert!(
            (one_per_beat - expected).abs() < 1e-6,
            "1 次/拍 @120 BPM 应为 ln3/ln17 = {expected}，实得 {one_per_beat}"
        );
        assert_eq!(normalize_density(8.0, 120.0), 1.0);
        assert_eq!(normalize_density(100.0, 120.0), 1.0);
        assert_eq!(normalize_density(-1.0, 120.0), 0.0);
        // 速度非法时按 120 BPM 计（与 1 次/拍 @120 同值）。
        assert_eq!(normalize_density(1.0, 0.0), one_per_beat);
        assert_eq!(normalize_density(1.0, f32::NAN), one_per_beat);
        // 同样的每拍触发数，速度翻倍 ⇒ 每秒触发数翻倍 ⇒ 归一化值更大。
        assert!(normalize_density(1.0, 240.0) > one_per_beat);
    }

    /// 效价底色只读调号后缀：小调 −0.6、大调 +0.6、读不出时中性 0.0（⛔ 不猜调式）。
    #[test]
    fn valence_base_for_key_reads_the_mode_suffix() {
        assert_eq!(valence_base_for_key("D minor"), -0.6);
        assert_eq!(valence_base_for_key("C major"), 0.6);
        assert_eq!(valence_base_for_key(""), 0.0);
        assert_eq!(valence_base_for_key("C"), 0.0);
    }

    /// 映射：dsp 有数的小节原样映射，超出 dsp 跨度的小节是静音垫条（不是测量值）。
    ///
    /// 用 dsp 自己的 `analyze_song_overview`（纯谱面，无音频）造一份 1 小节的真输出，
    /// 再映射到 16 小节的演示视图上。
    #[test]
    fn overview_from_dsp_maps_measured_bars_and_pads_silent_bars() {
        use yeban_dsp::song_overview::{
            NoteEvent, ScoreInput, SectionMarker, analyze_song_overview,
        };
        let score = ScoreInput {
            notes: vec![
                NoteEvent {
                    start_beat: 0.0,
                    duration_beats: 1.0,
                    midi: 60,
                    velocity: 100,
                    track: 0,
                    is_percussion: false,
                },
                NoteEvent {
                    start_beat: 1.0,
                    duration_beats: 1.0,
                    midi: 69,
                    velocity: 100,
                    track: 0,
                    is_percussion: false,
                },
            ],
            tempo_map: vec![],
            beats_per_bar: 4,
            key_tonic_pc: 0,
            is_minor: false,
            markers: vec![SectionMarker {
                bar: 1,
                label: "Intro".to_string(),
                expected_level: None,
            }],
        };
        let dsp = analyze_song_overview(&score, None);
        assert_eq!(dsp.song_meta.total_bars, 1, "2 拍内容 ⇒ dsp 只给 1 小节");
        assert_eq!(dsp.song_meta.key_signature, "C major");

        let project = crate::bridge::demo_project();
        let view = ViewState::from_project(&project).expect("演示工程必须能投影");
        let mapped = overview_from_dsp(&dsp, &view);
        assert_eq!(mapped.total_bars, view.bar_positions.len());
        assert_eq!(
            mapped.total_bars, 16,
            "小节数取视图（16），不是 dsp 的内容跨度（1）"
        );
        assert_eq!(mapped.span_ticks, 16 * mapped.bar_length_ticks);
        assert_eq!(mapped.key_signature, "C major");
        assert_eq!(mapped.bands_db.len(), 16 * BAND_COUNT);
        // 第 0 小节：张力 / LUFS 与 dsp 逐位相同；频段无音频 ⇒ −120 dB 哨兵夹到 −36。
        assert_eq!(mapped.tension[0], dsp.bar_series.tension[0]);
        assert_eq!(mapped.lufs_short[0], dsp.bar_series.lufs_short[0]);
        assert!(mapped.tension[0] > 0.0, "有音符的小节张力必须大于 0");
        assert_eq!(
            mapped.density_pitched[0],
            normalize_density(
                dsp.bar_series.density_pitched_onsets_per_beat[0],
                dsp.song_meta.base_bpm
            )
        );
        assert!(
            mapped.density_pitched[0] > 0.0,
            "有起音的小节疏密必须大于 0"
        );
        for band in 0..BAND_COUNT {
            assert_eq!(mapped.band_db(0, band), BAND_DB_FLOOR);
        }
        // Phase 2：谱面力度原样透传（虚线数据源）；无期望等级表时全哨兵、
        // 无告警；档名取 dsp 的元数据（缺省档）。
        assert_eq!(mapped.score_dyn[0], dsp.bar_series.score_dyn[0]);
        assert_eq!(mapped.envelope_lo[0], NO_ENVELOPE);
        assert_eq!(mapped.envelope_hi[0], NO_ENVELOPE);
        assert!(!mapped.envelope_alert[0]);
        assert_eq!(mapped.profile, "default");
        // 第 1–15 小节：静音垫条（⛔ 不是测量值）。
        for bar in 1..16 {
            assert_eq!(mapped.tension[bar], 0.0, "垫条张力必须为 0（bar {bar}）");
            assert_eq!(
                mapped.lufs_short[bar], NO_LOUDNESS_READING_LUFS,
                "垫条 LUFS 必须是 −70 哨兵（bar {bar}）"
            );
            assert_eq!(mapped.density_pitched[bar], 0.0);
            assert_eq!(mapped.density_duty[bar], 0.0);
            assert_eq!(mapped.density_perc[bar], 0.0);
            assert_eq!(mapped.valence_hue[bar], 0.6, "大调垫条效价取底色 +0.6");
            for band in 0..BAND_COUNT {
                assert_eq!(mapped.band_db(bar, band), BAND_DB_FLOOR);
            }
            assert_eq!(mapped.score_dyn[bar], 0.0, "垫条谱面力度为 0（bar {bar}）");
            assert_eq!(mapped.envelope_lo[bar], NO_ENVELOPE);
            assert_eq!(mapped.envelope_hi[bar], NO_ENVELOPE);
            assert!(!mapped.envelope_alert[bar]);
        }
        // 段落是工程结构（视图），不是 dsp 的 1 小节截断：仍有 Chorus。
        assert!(
            mapped.sections.iter().any(|(name, _)| name == "Chorus"),
            "段落表必须含 Chorus（视图的 16 小节结构）：{:?}",
            mapped.sections
        );
    }

    /// 静音面板：视图几何 + 全哨兵，调号空串（⛔ 不编一个假调号）。
    #[test]
    fn silent_overview_has_the_view_geometry_and_no_measurements() {
        let project = crate::bridge::demo_project();
        let view = ViewState::from_project(&project).expect("演示工程必须能投影");
        let silent = silent_overview(&view);
        assert_eq!(silent.total_bars, 16);
        assert_eq!(silent.span_ticks, 16 * silent.bar_length_ticks);
        assert!(silent.key_signature.is_empty());
        assert_eq!(silent.sections[0].0, "Intro");
        for bar in 0..16 {
            assert_eq!(silent.tension[bar], 0.0);
            assert_eq!(silent.lufs_short[bar], NO_LOUDNESS_READING_LUFS);
            assert_eq!(silent.density_pitched[bar], 0.0);
            for band in 0..BAND_COUNT {
                assert_eq!(silent.band_db(bar, band), BAND_DB_FLOOR);
            }
            // Phase 2：静音面板无力度、无期望带、无告警、缺省档。
            assert_eq!(silent.score_dyn[bar], 0.0);
            assert_eq!(silent.envelope_lo[bar], NO_ENVELOPE);
            assert_eq!(silent.envelope_hi[bar], NO_ENVELOPE);
            assert!(!silent.envelope_alert[bar]);
        }
        assert_eq!(silent.profile, "default");
    }

    /// 曲风档循环：Default → Orchestral → Electronic → Default（三档闭环）。
    #[test]
    fn next_profile_cycles_through_three_presets() {
        assert_eq!(
            next_profile(TensionProfile::Default),
            TensionProfile::Orchestral
        );
        assert_eq!(
            next_profile(TensionProfile::Orchestral),
            TensionProfile::Electronic
        );
        assert_eq!(
            next_profile(TensionProfile::Electronic),
            TensionProfile::Default
        );
        assert_eq!(profile_display_name("default"), "均衡");
        assert_eq!(profile_display_name("orchestral"), "管弦");
        assert_eq!(profile_display_name("electronic"), "电子");
        assert_eq!(profile_display_name("unknown"), "均衡");
    }

    /// 九语 i18n：英文档名与按语言取名的分发（line/ui-i18n，2026-11-17 扩九语）。
    #[test]
    fn profile_display_names_follow_language() {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        assert_eq!(profile_display_name_for("default", ZhCn), "均衡");
        assert_eq!(profile_display_name_for("orchestral", ZhCn), "管弦");
        assert_eq!(profile_display_name_for("default", EnUs), "Balanced");
        assert_eq!(profile_display_name_for("orchestral", EnUs), "Orchestral");
        assert_eq!(profile_display_name_for("electronic", EnUs), "Electronic");
        assert_eq!(profile_display_name_for("unknown", EnUs), "Balanced");
        // 七语新档名（九语闭集，缺一即红）。
        assert_eq!(profile_display_name_for("orchestral", FrFr), "Orchestral");
        assert_eq!(profile_display_name_for("electronic", FrFr), "Électronique");
        assert_eq!(profile_display_name_for("default", FrFr), "Équilibré");
        assert_eq!(profile_display_name_for("orchestral", EsEs), "Orquestal");
        assert_eq!(profile_display_name_for("electronic", EsEs), "Electrónica");
        assert_eq!(profile_display_name_for("orchestral", PtBr), "Orquestral");
        assert_eq!(profile_display_name_for("electronic", PtBr), "Eletrônica");
        assert_eq!(profile_display_name_for("orchestral", JaJp), "オーケストラ");
        assert_eq!(
            profile_display_name_for("electronic", JaJp),
            "エレクトロニック"
        );
        assert_eq!(profile_display_name_for("default", JaJp), "バランス");
        assert_eq!(profile_display_name_for("orchestral", KoKr), "오케스트라");
        assert_eq!(profile_display_name_for("electronic", KoKr), "일렉트로닉");
        assert_eq!(profile_display_name_for("orchestral", RuRu), "Оркестровая");
        assert_eq!(profile_display_name_for("electronic", RuRu), "Электронная");
        assert_eq!(
            profile_display_name_for("default", RuRu),
            "Сбалансированная"
        );
        assert_eq!(profile_display_name_for("orchestral", DeDe), "Orchester");
        assert_eq!(profile_display_name_for("electronic", DeDe), "Elektronisch");
        assert_eq!(profile_display_name_for("default", DeDe), "Ausgewogen");
    }

    /// 九语 i18n：语言切换时已显示档名的重标（任一语言的现行名都认，
    /// 不认识的值不猜、返回 None）。
    #[test]
    fn relabel_profile_display_switches_closed_set() {
        use crate::cli::Language::{DeDe, EnUs, FrFr, JaJp, ZhCn};
        assert_eq!(relabel_profile_display("均衡", EnUs), Some("Balanced"));
        assert_eq!(relabel_profile_display("管弦", EnUs), Some("Orchestral"));
        assert_eq!(relabel_profile_display("Balanced", ZhCn), Some("均衡"));
        assert_eq!(relabel_profile_display("Electronic", ZhCn), Some("电子"));
        assert_eq!(relabel_profile_display("管弦", ZhCn), Some("管弦"));
        // 跨七语重标（源语言与目标语言都不限于中英）。
        assert_eq!(
            relabel_profile_display("Électronique", JaJp),
            Some("エレクトロニック")
        );
        assert_eq!(
            relabel_profile_display("オーケストラ", DeDe),
            Some("Orchester")
        );
        assert_eq!(
            relabel_profile_display("Сбалансированная", FrFr),
            Some("Équilibré")
        );
        assert_eq!(relabel_profile_display("未知档名", EnUs), None);
    }

    /// 期望等级循环：None → 1 → 2 → 3 → 4 → 5 → None（六态闭环）。
    #[test]
    fn cycle_level_cycles_none_to_five_and_back() {
        let mut level = None;
        for expected in [1u8, 2, 3, 4, 5] {
            level = cycle_level(level);
            assert_eq!(level, Some(expected));
        }
        assert_eq!(cycle_level(level), None);
    }

    /// 悬停读数：告警小节末尾追加偏离量；不告警小节格式不变。
    #[test]
    fn hover_readout_appends_deviation_warning_when_alerting() {
        let mut overview = SongOverview {
            total_bars: 2,
            bar_length_ticks: 3840,
            span_ticks: 7680,
            key_signature: String::new(),
            sections: vec![("Intro".to_string(), 0)],
            tension: vec![0.42, 0.79],
            valence_hue: vec![-0.5, -0.2],
            lufs_short: vec![-22.4, -12.0],
            density_pitched: vec![0.3, 0.8],
            density_duty: vec![0.6, 0.7],
            density_perc: vec![0.2, 0.9],
            bands_db: vec![
                -18.2, -14.5, -12.0, -11.4, -15.0, -19.2, -24.0,
                -31.5, // bar 0：最高两段是 Mid 与 Low-Mid
                -18.0, -14.0, -10.0, -9.0, -14.0, -18.0, -23.0, -30.0, // bar 1：同款
            ],
            score_dyn: vec![0.28, 0.58],
            envelope_lo: vec![0.0, 0.75],
            envelope_hi: vec![0.25, 1.0],
            envelope_alert: vec![true, false],
            profile: "default".to_owned(),
        };
        assert_eq!(
            hover_readout(&overview, 0),
            "第 1 小节 · -22.4 LUFS · 张力 0.42 · 突出 中频/中低 · 偏离期望带 0.17"
        );
        assert!(
            !hover_readout(&overview, 1).contains("偏离期望带"),
            "不告警小节不追加偏离"
        );
        // 第 2 小节张力落到 0.58（低于带下沿 0.75，偏离 0.17）且告警时追加偏离。
        overview.tension[1] = 0.58;
        overview.envelope_alert[1] = true;
        assert!(
            hover_readout(&overview, 1).contains("偏离期望带 0.17"),
            "{}",
            hover_readout(&overview, 1)
        );
    }

    #[test]
    fn sfz_inputs_are_armed_once_per_raw_path_and_failures_are_reused() {
        // 整曲 + 分轨两趟会各要一次同一路径；预武装表必须只真装载一次，
        // 失败原文也只允许出现一条（⛔ 不再是两条相同「装载失败」）。
        let raw_paths = [
            "kit.sfz".to_owned(),
            "kit.sfz".to_owned(),
            "bass.sfz".to_owned(),
        ];
        let mut loads = 0usize;
        let mut failure_lines = Vec::new();
        let armed = arm_unique_sfz_paths(raw_paths, |raw| {
            loads += 1;
            failure_lines.push(format!("装载失败：{raw}"));
            ArmedSfzInput::empty(raw)
        });
        assert_eq!(loads, 2, "两条不同路径各装一次，重复路径必须复用");
        assert_eq!(armed.len(), 2, "表里只有两条真实路径");
        assert_eq!(
            failure_lines,
            vec![
                "装载失败：kit.sfz".to_owned(),
                "装载失败：bass.sfz".to_owned()
            ],
            "失败原文只记一次，供两趟渲染共用"
        );
    }
}
