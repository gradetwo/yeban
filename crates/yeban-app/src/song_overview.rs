//! 整曲多层可视化总览图（Song Overview）—— Phase 1 UI 面板。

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
    Profile, Resolution, SongOverviewProvider, SongOverviewRequest, full_precision,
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
pub const LAYER_TENSION: i32 = 0;
/// 图层下标：能量层。
pub const LAYER_ENERGY: i32 = 1;
/// 图层下标：频段层。
pub const LAYER_BANDS: i32 = 2;
/// 图层下标：疏密层。
pub const LAYER_DENSITY: i32 = 3;

/// 小节级列式总览数据（设计稿 §8.2 的 `bar_series`，列式形状）。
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
    pub envelope_lo: Vec<f32>,
    /// 期望带上沿（Phase 2）：有期望等级的小节为带上沿，无等级为哨兵。
    pub envelope_hi: Vec<f32>,
    /// 该小节实际张力是否超出期望带 0.15 以上（Phase 2 告警，面板画琥珀高亮）。
    pub envelope_alert: Vec<bool>,
    /// 曲风档名（Phase 2，设计稿 §3.6：`"default"` / `"orchestral"` / `"electronic"`；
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
const MAGMA_STOPS: [(u8, u8, u8); 5] = [
    (0x12, 0x13, 0x1A),
    (0x3B, 0x1C, 0x54),
    (0x8C, 0x29, 0x56),
    (0xE0, 0x68, 0x38),
    (0xFC, 0xE8, 0xA6),
];

/// 归一化频段能量（`0.0..=1.0`，0 = −36 dB，1 = 0 dB）→ Magma 颜色。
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
#[must_use]
pub fn tension_color(valence_hue: f32) -> slint::Color {
    let t = ((valence_hue + 1.0) / 2.0).clamp(0.0, 1.0);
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
fn sections_from_view(view: &ViewState, total_bars: usize) -> Vec<(String, usize)> {
    view.sections
        .iter()
        .map(|section| {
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
            for value in &series.bands_tilted_db[bar] {
                bands_db.push(value.clamp(BAND_DB_FLOOR, BAND_DB_CEIL));
            }
            score_dyn.push(series.score_dyn[bar].clamp(0.0, 1.0));
            envelope_lo.push(series.envelope_lo[bar]);
            envelope_hi.push(series.envelope_hi[bar]);
            envelope_alert.push(
                series.target_deviation[bar] > yeban_dsp::song_overview::ENVELOPE_DEVIATION_ALERT,
            );
        } else {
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
pub fn apply_song_overview(ui: &MainWindow, overview: &SongOverview) {
    ui.set_song_overview_total_bars(i32::try_from(overview.total_bars).unwrap_or(i32::MAX));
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
    pub empty_project: bool,
    /// 失败 / 回退的原因（成功且全量时为 `None`；回退时记渲染失败原文）。
    pub error: Option<String>,
    /// 有拍号变化时的触发事实——面板必须把它响亮显示出来；文案在 app 侧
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
pub struct SongOverviewLive {
    /// 活工程的来源（`try_project()`，换工程自动跟着换；`None` ⇒ 无工程）。
    pub port: Option<Rc<UndoPort>>,
    /// SFZ 磁盘解析的工程目录根（装配时从引擎现读；换工程重接线时重读）。
    pub project_dir: Option<std::path::PathBuf>,
    /// 整曲哈希缓存（`cached_overview` 的进程内缓存，跨刷新常驻）。
    pub cache: Arc<Mutex<SongOverviewCache>>,
    /// T-FIX-603：A/B 捕获专用的**懒初始化常驻** provider（自带整曲哈希缓存；首次捕获时在后台线程构建，打开/切换工程零资产拷贝）。
    pub ab_provider_cache: Arc<Mutex<Option<Arc<RealSongOverviewProvider>>>>,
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
    pub profile: TensionProfile,
    /// 段落期望张力等级表（Phase 2，设计稿 §3.5）：段落名 → 1–5 级；
    pub expected_levels: BTreeMap<String, u8>,
    /// A/B 快照（Phase 2 对比面；两次捕获都走同一份 `RealSongOverviewProvider`）。
    pub compare: AbCompare,
    /// 最近一次请求代号；工作线程结果回到 UI 线程时按它丢弃过期代次。
    pub generation: u64,
    /// 是否有任务在飞（供判据读；UI 回调不依赖它做阻塞）。
    pub in_flight: bool,
    /// 最近一次已发布分析对应的编辑标记（T-FIX-2004995 / T-FIX-2014084）；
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
#[doc(hidden)]
pub struct SongOverviewCaptureJob {
    /// 本次捕获的结果要落在哪一格 A/B 对比快照（`CaptureSlot::A` 或
    pub slot: CaptureSlot,
    /// 点击捕获时的活工程快照。
    pub project: yeban_model::YebanProjectV1,
    /// 请求口径（分辨率 / 曲风档 / 期望等级表），与刷新路同源。
    pub request: SongOverviewRequest,
    /// 工程目录（用于懒构建 provider）。
    pub project_dir: Option<std::path::PathBuf>,
    /// UI 线程 O(1) 共享的资产引用（首次捕获时在后台线程解包构建 provider）。
    pub assets_shared: Vec<(yeban_model::AssetHash, Arc<Vec<u8>>)>,
    /// 常驻 provider 缓存槽（后台线程懒初始化并复用整曲哈希缓存）。
    pub provider_cache: Arc<Mutex<Option<Arc<RealSongOverviewProvider>>>>,
}

/// T-FIX-603：A/B 捕获的计算接缝（判据用慢实现把后台线程按住，证明 UI 不被阻塞）。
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
#[doc(hidden)]
pub type SongOverviewAnalysisHook =
    Arc<dyn Fn(&SongOverviewAnalysisJob) -> SongOverviewAnalysisOutcome + Send + Sync>;

/// SFZ 武装输入（`cached_overview` 的 provider）：磁盘腿。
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
    if let Some(error) = report.error.as_deref() {
        crate::toast::notify(ui, error.to_owned(), true);
        ui.set_show_floating_toast(true);
    }
}

/// 回执 → 面板文案（唯一构造点；空串 ⇒ 正常全量分析）。
fn analysis_status_text(report: &RefreshReport) -> String {
    analysis_status_text_with(report, report.meter_gap.map(meter_gap_text))
}

fn analysis_status_text_with(report: &RefreshReport, gap_text: Option<String>) -> String {
    if report.empty_project {
        return EMPTY_PROJECT_STATUS.to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(error) = report.error.as_deref() {
        parts.push(format!("纯谱面回退：{error}；能量/频率为谱面代理值"));
    } else if report.score_only {
        parts.push("纯谱面分析（工程较大）：能量/频率为谱面代理值".to_owned());
    }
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
pub fn relabel_song_overview_meter_gap_status(
    ui: &MainWindow,
    previous: crate::cli::Language,
    lang: crate::cli::Language,
) {
    let gap = some_or_return!(meter_gap_from_code(ui.get_song_overview_meter_gap_kind()));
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

/// When seeking from the song overview to a tick outside the visible timeline window,
/// return the clamped horizontal scroll offset that brings the target into view (ISS-MY846FCZ-7D7219).
#[must_use]
pub(crate) fn overview_seek_scroll_target_px(
    tick: u64,
    ticks_per_pixel: u64,
    current_scroll_x: f32,
    viewport_px: f32,
    content_px: f32,
) -> Option<f32> {
    if !viewport_px.is_finite() || viewport_px <= 0.0 {
        return None;
    }
    let tpp = ticks_per_pixel.max(1) as f32;
    let target_px = (tick as f32 / tpp).max(0.0);
    let max_scroll = (content_px.max(target_px + viewport_px * 0.1) - viewport_px).max(0.0);
    if target_px >= current_scroll_x && target_px <= current_scroll_x + viewport_px * 0.9 {
        return None;
    }
    Some((target_px - viewport_px * 0.35).clamp(0.0, max_scroll))
}

/// 走带定位的提交口（与 `host::commit_seek` 同一条路，只是那一个函数是私有的）。
fn commit_overview_seek(ui: &MainWindow, engine: &Rc<RefCell<EngineHost>>, tick: u64) {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("transport-seek");
    let Ok(mut engine) = engine.try_borrow_mut() else {
        eprintln!("[yeban-app] 忽略总览图定位：引擎正被同一线程借用（重入）⇒ 本次定位无效");
        return;
    };
    let reading = engine.seek_nonblocking(tick);
    drop(engine);
    apply_transport(ui, reading);
    let viewport_px = ui.get_arrangement_timeline_px();
    let content_px = ui.get_arrangement_content_px();
    let tpp = u64::try_from(ui.get_roll_ticks_per_pixel().max(1)).unwrap_or(1);
    if let Some(scroll_target) =
        overview_seek_scroll_target_px(tick, tpp, ui.get_roll_scroll_x(), viewport_px, content_px)
    {
        ui.invoke_arrangement_scroll_to(scroll_target);
    }
}

/// 视口缩放的重投影（与 `host::wire_zoom_controls` 的滑块臂同一条路）。
fn reproject_after_zoom(ui: &MainWindow, port: &Option<Rc<UndoPort>>) {
    let port = some_or_return!(port.as_ref());
    let view = ok_or_return!(some_or_return!(
        port.with_project(|project| project_with_view_state(project, ui))
    ));
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    apply_view(ui, &view, width, ui.get_roll_scroll_x());
}

/// 捕获当前工程的**完整** MCP 总览快照（A/B 对比用）。
fn make_capture_job(
    state: &SongOverviewLive,
    slot: CaptureSlot,
) -> Result<SongOverviewCaptureJob, String> {
    let port = some_or_return!(
        &state.port,
        Err("没有打开的工程（撤销端口未装配）".to_owned())
    );
    let project = some_or_return!(port.try_project(), Err("没有打开的工程".to_owned()));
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
    let assets_shared = port.assets_for_save_shared();
    Ok(SongOverviewCaptureJob {
        slot,
        project,
        request,
        project_dir: state.project_dir.clone(),
        assets_shared,
        provider_cache: Arc::clone(&state.ab_provider_cache),
    })
}

/// T-FIX-603：A/B 捕获的**生产计算**（在后台线程跑）。
pub fn capture_compare_snapshot_job(
    job: &SongOverviewCaptureJob,
) -> Result<McpSongOverview, String> {
    let provider = {
        let mut slot = job
            .provider_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = slot.as_ref() {
            Arc::clone(existing)
        } else {
            let assets: BTreeMap<_, _> = job
                .assets_shared
                .iter()
                .map(|(hash, bytes)| (hash.clone(), (**bytes).clone()))
                .collect();
            let created = Arc::new(RealSongOverviewProvider::new(ProviderContext::shared(
                job.project_dir.clone(),
                Arc::new(assets),
            )));
            *slot = Some(Arc::clone(&created));
            created
        }
    };
    provider
        .overview(&job.project, &job.request)
        .map(|overview| full_precision(overview, job.project.bpm))
        .map_err(|error| fault_message(&error))
}

/// T-FIX-603：capture 回调的 UI 线程部分 —— **只组装任务 + 写"计算中"**，
fn dispatch_capture(state: &Rc<RefCell<SongOverviewLive>>, slot: CaptureSlot, ui: &MainWindow) {
    let job = match make_capture_job(&state.borrow(), slot) {
        Ok(job) => job,
        Err(message) => {
            ui.set_song_overview_ab_status(format!("存 {} 失败：{message}", slot.label()).into());
            return;
        }
    };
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
    let ab_provider_cache = Arc::new(Mutex::new(None));
    let (capture_tx, capture_rx) = mpsc::channel();
    spawn_song_overview_capture_worker(ui.as_weak(), Arc::clone(&core), capture_rx, capture_hook);
    let (job_tx, job_rx) = mpsc::channel();
    spawn_song_overview_worker(ui.as_weak(), Arc::clone(&core), job_rx, hook);
    let state = Rc::new(RefCell::new(SongOverviewLive {
        port: port.clone(),
        project_dir,
        cache,
        ab_provider_cache,
        core,
        job_tx,
        capture_tx,
    }));
    if blocking_first_frame {
        let _assembly_report = refresh_song_overview(ui, &view.borrow(), &state);
    } else {
        let _assembly_generation = request_song_overview_refresh(ui, &view.borrow(), &state);
    }

    ui.set_song_overview_ab_status("".into());

    let weak = ui.as_weak();
    ui.on_song_overview_seek({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        let view = Rc::clone(&view);
        move |fraction| {
            let ui = some_or_return!(weak.upgrade());
            let borrowed = view.borrow();
            let tick = some_or_return!(seek_tick_for_fraction(
                fraction,
                (borrowed.bar_positions.len() as u64).saturating_mul(borrowed.bar_length_ticks),
                borrowed.bar_length_ticks,
            ));
            drop(borrowed);
            commit_overview_seek(&ui, &engine, tick);
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_hover({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move |fraction| {
            let ui = some_or_return!(weak.upgrade());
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

    let weak = ui.as_weak();
    ui.on_song_overview_layer_toggle({
        let weak = weak.clone();
        move |index| {
            let ui = some_or_return!(weak.upgrade());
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

    let weak = ui.as_weak();
    ui.on_song_overview_layer_solo({
        let weak = weak.clone();
        move |index| {
            let ui = some_or_return!(weak.upgrade());
            if !(0..=3).contains(&index) {
                return;
            }
            let shown = [
                ui.get_song_overview_show_tension(),
                ui.get_song_overview_show_energy(),
                ui.get_song_overview_show_bands(),
                ui.get_song_overview_show_density(),
            ];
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

    let weak = ui.as_weak();
    ui.on_song_overview_band_solo_requested({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        move |band| {
            let ui = some_or_return!(weak.upgrade());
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

    let weak = ui.as_weak();
    ui.on_song_overview_viewport_scroll({
        let weak = weak.clone();
        move |target_px| {
            let ui = some_or_return!(weak.upgrade());
            if target_px.is_finite() {
                ui.set_roll_scroll_x(target_px.max(0.0));
            }
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_viewport_zoom({
        let weak = weak.clone();
        let port = port.clone();
        move |target_tpp| {
            let ui = some_or_return!(weak.upgrade());
            let tpp = ok_or_return!(u64::try_from(target_tpp));
            if set_roll_ticks_per_pixel(&ui, tpp) {
                reproject_after_zoom(&ui, &port);
            }
        }
    });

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

    let weak = ui.as_weak();
    ui.on_song_overview_profile_cycle({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move || {
            let ui = some_or_return!(weak.upgrade());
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

    let weak = ui.as_weak();
    ui.on_song_overview_target_cycle({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move |section_index| {
            let ui = some_or_return!(weak.upgrade());
            let index = ok_or_return!(usize::try_from(section_index));
            let name = {
                let core = Arc::clone(&state.borrow().core);
                let core = core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                core.data.sections.get(index).map(|(name, _)| name.clone())
            };
            let name = some_or_return!(name);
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

    let weak = ui.as_weak();
    ui.on_song_overview_capture_a({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = some_or_return!(weak.upgrade());
            dispatch_capture(&state, CaptureSlot::A, &ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_capture_b({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = some_or_return!(weak.upgrade());
            dispatch_capture(&state, CaptureSlot::B, &ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_song_overview_compare_ab({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = some_or_return!(weak.upgrade());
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

    let weak = ui.as_weak();
    ui.on_song_overview_refresh({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        let view = Rc::clone(&view);
        move || {
            let ui = some_or_return!(weak.upgrade());
            let _ = request_song_overview_refresh(&ui, &view.borrow(), &state);
        }
    });

    state
}

#[cfg(test)]
mod overview_seek_scroll_tests {
    use super::overview_seek_scroll_target_px;

    #[test]
    fn overview_seek_scrolls_late_bar_into_view_and_clamps() {
        let tpp = 16_u64;
        let bar_ticks = 3840_u64;
        let content_px = (1101_u64 * bar_ticks) as f32 / tpp as f32;
        let viewport_px = 1360.0_f32;

        // Bar 2 is already visible at scroll 0 -> no jump.
        assert_eq!(
            overview_seek_scroll_target_px(2 * bar_ticks, tpp, 0.0, viewport_px, content_px),
            None
        );

        // Bar 1050 of 1101 -> scroll target places bar 1050 inside the visible viewport and within [0, content - viewport].
        let target_tick = 1050 * bar_ticks;
        let target_px = target_tick as f32 / tpp as f32;
        let scroll = overview_seek_scroll_target_px(target_tick, tpp, 0.0, viewport_px, content_px)
            .expect("late bar must scroll arrangement view");
        let max_scroll = content_px - viewport_px;
        assert!(scroll > 0.0 && scroll <= max_scroll);
        assert!(
            target_px >= scroll && target_px <= scroll + viewport_px,
            "target_px={target_px} must fall inside [{scroll}, {}]",
            scroll + viewport_px
        );

        // Bar 1100 clamps cleanly to max_scroll.
        let end_scroll =
            overview_seek_scroll_target_px(1100 * bar_ticks, tpp, 0.0, viewport_px, content_px)
                .expect("end bar must scroll arrangement view");
        assert!(end_scroll <= max_scroll + 0.5);
    }
}
