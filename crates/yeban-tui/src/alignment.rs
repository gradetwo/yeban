//! TUI 与 GUI 功能对齐模块（D5 / A12）：
//! 控制台页签、AI 提案抽屉与 A/B 盲听、工具系统、真峰值/LUFS 持久读数、
//! 音频片段波形峰包络以及自动保存状态。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use yeban_app::input::Tool;
use yeban_model::Op;
use yeban_model::ids::AssetHash;

/// 控制台底部抽屉页签（对齐 GUI `F3` / `SelectConsoleTab`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleTab {
    /// 1：多轨混音台（推子、声相、静音/独奏、逐轨电平）。
    Mixer,
    /// 2：设备链与宏参数机架。
    Rack,
    /// 3：主总线电平、真峰值 (dBTP) 与综合响度 (LUFS / LRA)。
    Meters,
    /// 4：AI 提案抽屉与 A/B 盲听审阅。
    Ai,
}

impl ConsoleTab {
    /// 全部页签（按 GUI 页签序 1..=4）。
    pub const ALL: [Self; 4] = [Self::Mixer, Self::Rack, Self::Meters, Self::Ai];

    /// 由 1-based 页签编号解析（1=混音台，2=设备链，3=电平响度，4=AI 提案）。
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            1 => Some(Self::Mixer),
            2 => Some(Self::Rack),
            3 => Some(Self::Meters),
            4 => Some(Self::Ai),
            _ => None,
        }
    }

    /// 由命令行关键词解析。
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "1" | "mixer" | "mix" => Some(Self::Mixer),
            "2" | "rack" | "devices" | "fx" => Some(Self::Rack),
            "3" | "meters" | "meter" | "loudness" | "lufs" => Some(Self::Meters),
            "4" | "ai" | "proposal" | "proposals" => Some(Self::Ai),
            _ => None,
        }
    }

    /// 1-based 页签编号。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Mixer => 1,
            Self::Rack => 2,
            Self::Meters => 3,
            Self::Ai => 4,
        }
    }

    /// 中文页签标题。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mixer => "1:混音台",
            Self::Rack => "2:设备链",
            Self::Meters => "3:响度电平",
            Self::Ai => "4:AI提案",
        }
    }
}

/// AI 提案 A/B 盲听模式（对齐 GUI `AuditionMain` / `AuditionProposal`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuditionMode {
    /// A：主线工程。
    #[default]
    Main,
    /// B：当前选中的待审阅提案。
    Proposal,
}

impl AuditionMode {
    /// 中文徽标。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Main => "A:主线",
            Self::Proposal => "B:提案",
        }
    }
}

/// 一条待审阅的 AI 编曲/节奏提案（采纳前不修改工程，采纳时原子提交进 `UndoPort`）。
#[derive(Clone, Debug)]
pub struct AiProposal {
    /// 提案序号（1 起）。
    pub id: usize,
    /// 简短标题。
    pub title: String,
    /// 变更摘要（小节数、音符数、目标轨等）。
    pub summary: String,
    /// 采纳时原子提交的模型操作序列。
    pub ops: Vec<Op>,
}

/// AI 提案抽屉状态。
#[derive(Clone, Debug, Default)]
pub struct AiDrawerState {
    /// 待审阅提案队列。
    pub proposals: Vec<AiProposal>,
    /// 当前高亮下标。
    pub selected: usize,
    /// 下一个提案编号。
    next_id: usize,
    /// 当前 A/B 试听模式。
    pub audition: AuditionMode,
}

impl AiDrawerState {
    /// 入队一条新提案并选中它，返回分配的提案编号。
    pub fn push(&mut self, title: String, summary: String, ops: Vec<Op>) -> usize {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.proposals.push(AiProposal {
            id,
            title,
            summary,
            ops,
        });
        self.selected = self.proposals.len().saturating_sub(1);
        id
    }

    /// 当前选中的提案。
    #[must_use]
    pub fn current(&self) -> Option<&AiProposal> {
        self.proposals.get(self.selected)
    }

    /// 取出并移除当前选中的提案（用于采纳）。
    pub fn take_selected(&mut self) -> Option<AiProposal> {
        if self.selected >= self.proposals.len() {
            return None;
        }
        let item = self.proposals.remove(self.selected);
        if self.selected >= self.proposals.len() && !self.proposals.is_empty() {
            self.selected = self.proposals.len() - 1;
        }
        if self.proposals.is_empty() {
            self.audition = AuditionMode::Main;
        }
        Some(item)
    }

    /// 拒绝并移除当前选中的提案。
    pub fn reject_selected(&mut self) -> Option<AiProposal> {
        self.take_selected()
    }

    /// 清空全部提案。
    pub fn clear(&mut self) -> usize {
        let count = self.proposals.len();
        self.proposals.clear();
        self.selected = 0;
        self.audition = AuditionMode::Main;
        count
    }

    /// 下一条提案。
    pub fn select_next(&mut self) {
        if !self.proposals.is_empty() {
            self.selected = (self.selected + 1) % self.proposals.len();
        }
    }

    /// 上一条提案。
    pub fn select_prev(&mut self) {
        if !self.proposals.is_empty() {
            self.selected = if self.selected == 0 {
                self.proposals.len() - 1
            } else {
                self.selected - 1
            };
        }
    }
}

/// 最近一次主总线真峰值 / LUFS 响度读数（供检查器与控制台「响度电平」页签持久显示）。
#[derive(Clone, Debug, PartialEq)]
pub struct LoudnessSnapshot {
    /// 真峰值（dBTP）。
    pub true_peak_dbtp: Option<f32>,
    /// 综合响度（LUFS）。
    pub integrated_lufs: Option<f32>,
    /// 响度动态范围（LU）。
    pub loudness_range_lu: Option<f32>,
    /// 格式化后的单行摘要。
    pub summary: String,
}

/// 自动保存状态（对齐 GUI 自动保存能力，关闭 A12 的 TUI 面缺口）。
#[derive(Clone, Debug, Default)]
pub struct AutosaveState {
    /// 是否开启自动保存。
    pub enabled: bool,
    /// 最近一次自动保存落盘路径。
    pub last_path: Option<PathBuf>,
    /// 本会话已执行的自动保存次数。
    pub count: u64,
}

/// GUI 共享 [`Tool`] 枚举的中文短名（顶栏徽标与检查器显示）。
#[must_use]
pub const fn tool_label(tool: Tool) -> &'static str {
    match tool {
        Tool::Select => "选择",
        Tool::Pencil => "铅笔",
        Tool::Knife => "剪刀",
        Tool::Velocity => "力度",
        Tool::Eraser => "橡皮",
    }
}

/// 解析 `:tool <name>` 参数。
#[must_use]
pub fn parse_tool(token: &str) -> Option<Tool> {
    match token.trim().to_ascii_lowercase().as_str() {
        "1" | "select" | "arrow" => Some(Tool::Select),
        "2" | "pencil" | "draw" => Some(Tool::Pencil),
        "3" | "knife" | "split" | "cut" => Some(Tool::Knife),
        "4" | "velocity" | "vel" => Some(Tool::Velocity),
        "5" | "eraser" | "erase" => Some(Tool::Eraser),
        _ => None,
    }
}

/// 8 级 Unicode 竖条波形字符（索引 `0..=7`）。
pub const WAVEFORM_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// 音频资产峰包络缓存（按 `AssetHash` 缓存 64 格归一化峰值 `0..=7`，绘制零解码）。
#[derive(Clone, Debug, Default)]
pub struct WaveformCache {
    peaks: RefCell<BTreeMap<AssetHash, Vec<u8>>>,
}

impl WaveformCache {
    /// 取或计算 `asset` 对应的 64 格归一化峰值并渲染指定窗口的 Unicode 波形。
    #[must_use]
    pub fn render_slice_for(
        &self,
        asset: &AssetHash,
        raw_bytes: Option<&[u8]>,
        start_frac: f32,
        end_frac: f32,
        width: usize,
    ) -> Option<String> {
        let mut peaks = self.peaks.borrow_mut();
        if !peaks.contains_key(asset) {
            let bytes = raw_bytes?;
            let computed = compute_waveform_levels(bytes, 64);
            peaks.insert(asset.clone(), computed);
        }
        peaks
            .get(asset)
            .map(|p| render_waveform_slice(p, start_frac, end_frac, width))
    }

    /// 工程切换时清空缓存。
    pub fn clear(&self) {
        self.peaks.borrow_mut().clear();
    }
}

/// 从音频资产字节提取 `bins` 个 `0..=7` 归一化峰值等级（支持 RIFF WAV 16-bit PCM 精确解码，
/// 其他格式按有效载荷分箱能量近似，恒不 panic、不分配大缓冲）。
#[must_use]
pub fn compute_waveform_levels(bytes: &[u8], bins: usize) -> Vec<u8> {
    let bins = bins.max(1);
    if bytes.is_empty() {
        return vec![0; bins];
    }
    // 尝试解析标准 RIFF/WAVE 16-bit PCM 的 data 块
    if bytes.len() >= 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        let mut pos = 12_usize;
        while pos + 8 <= bytes.len() {
            let chunk_id = &bytes[pos..pos + 4];
            let chunk_len = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]) as usize;
            let data_start = pos + 8;
            let data_end = data_start.saturating_add(chunk_len).min(bytes.len());
            if chunk_id == b"data" && data_end > data_start + 1 {
                let pcm = &bytes[data_start..data_end];
                let sample_count = pcm.len() / 2;
                let mut out = Vec::with_capacity(bins);
                for b in 0..bins {
                    let s0 = b * sample_count / bins;
                    let s1 = ((b + 1) * sample_count / bins)
                        .max(s0 + 1)
                        .min(sample_count);
                    let mut peak = 0_u32;
                    let step = ((s1 - s0) / 64).max(1);
                    let mut s = s0;
                    while s < s1 {
                        let sample = i16::from_le_bytes([pcm[s * 2], pcm[s * 2 + 1]]);
                        peak = peak.max(u32::from(sample.unsigned_abs()));
                        s += step;
                    }
                    let level = ((peak * 7) / 32_768).min(7) as u8;
                    out.push(level);
                }
                return out;
            }
            pos = data_end + (chunk_len & 1);
        }
    }
    // 非 WAV 或无 data 块：按字节偏差分箱估算包络
    let mut out = Vec::with_capacity(bins);
    for b in 0..bins {
        let i0 = b * bytes.len() / bins;
        let i1 = ((b + 1) * bytes.len() / bins).max(i0 + 1).min(bytes.len());
        let mut peak = 0_u8;
        let step = ((i1 - i0) / 64).max(1);
        let mut i = i0;
        while i < i1 {
            let diff = bytes[i].abs_diff(128);
            peak = peak.max(diff);
            i += step;
        }
        out.push(((u16::from(peak) * 7) / 128).min(7) as u8);
    }
    out
}

/// 把峰包络切片渲染成指定宽度的 Unicode 波形字符串。
#[must_use]
pub fn render_waveform_slice(peaks: &[u8], start_frac: f32, end_frac: f32, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if peaks.is_empty() {
        return "∿".repeat(width);
    }
    let mut out = String::with_capacity(width * 3);
    let span = (end_frac - start_frac).max(0.001);
    for col in 0..width {
        let f = (start_frac + span * (col as f32 + 0.5) / width as f32).clamp(0.0, 0.9999);
        let idx = ((f * peaks.len() as f32) as usize).min(peaks.len() - 1);
        let level = usize::from(peaks[idx].min(7));
        out.push(WAVEFORM_GLYPHS[level]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_tab_roundtrips_index_and_aliases() {
        for tab in ConsoleTab::ALL {
            assert_eq!(ConsoleTab::from_index(tab.index()), Some(tab));
            assert_eq!(ConsoleTab::parse(&tab.index().to_string()), Some(tab));
        }
        assert_eq!(ConsoleTab::from_index(0), None);
        assert_eq!(ConsoleTab::from_index(5), None);
        assert_eq!(ConsoleTab::parse("mixer"), Some(ConsoleTab::Mixer));
        assert_eq!(ConsoleTab::parse("fx"), Some(ConsoleTab::Rack));
        assert_eq!(ConsoleTab::parse("lufs"), Some(ConsoleTab::Meters));
        assert_eq!(ConsoleTab::parse("ai"), Some(ConsoleTab::Ai));
        assert_eq!(ConsoleTab::parse("unknown"), None);
    }

    #[test]
    fn ai_drawer_queue_audition_and_selection_lifecycle() {
        let mut drawer = AiDrawerState::default();
        assert!(drawer.current().is_none());
        let id1 = drawer.push("提案一".to_owned(), "4 小节".to_owned(), Vec::new());
        let id2 = drawer.push("提案二".to_owned(), "8 小节".to_owned(), Vec::new());
        assert_eq!((id1, id2), (1, 2));
        assert_eq!(drawer.current().map(|p| p.id), Some(2));
        drawer.select_prev();
        assert_eq!(drawer.current().map(|p| p.id), Some(1));
        drawer.select_next();
        assert_eq!(drawer.current().map(|p| p.id), Some(2));
        drawer.audition = AuditionMode::Proposal;
        assert_eq!(drawer.take_selected().map(|p| p.id), Some(2));
        assert_eq!(drawer.audition, AuditionMode::Proposal);
        assert_eq!(drawer.reject_selected().map(|p| p.id), Some(1));
        // 队列清空后自动退回 A 主线试听
        assert_eq!(drawer.audition, AuditionMode::Main);
        assert!(drawer.current().is_none());
    }

    #[test]
    fn parse_tool_covers_all_gui_tools() {
        assert_eq!(parse_tool("select"), Some(Tool::Select));
        assert_eq!(parse_tool("pencil"), Some(Tool::Pencil));
        assert_eq!(parse_tool("knife"), Some(Tool::Knife));
        assert_eq!(parse_tool("vel"), Some(Tool::Velocity));
        assert_eq!(parse_tool("eraser"), Some(Tool::Eraser));
        assert_eq!(parse_tool("bogus"), None);
        assert_eq!(tool_label(Tool::Pencil), "铅笔");
    }

    #[test]
    fn waveform_decodes_riff_pcm_and_renders_unicode_bars() {
        // 构造合法的 16-bit PCM WAV（含 fmt 块，总 60 字节）：前半静音，后半满幅。
        // 解析器只认 >= 44 字节的标准 RIFF/WAVE（此前 36 字节无 fmt 块的
        // 残缺 blob 走字节偏差兜底，首 bin 得 7 而非 0）。
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&52_u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&8_000_u32.to_le_bytes());
        wav.extend_from_slice(&16_000_u32.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        for _ in 0..4 {
            wav.extend_from_slice(&0_i16.to_le_bytes());
        }
        for _ in 0..4 {
            wav.extend_from_slice(&i16::MAX.to_le_bytes());
        }
        let peaks = compute_waveform_levels(&wav, 4);
        assert_eq!(peaks.len(), 4);
        assert_eq!(peaks[0], 0);
        assert!(
            peaks[3] >= 6,
            "expected high peak in loud half, got {peaks:?}"
        );
        let rendered = render_waveform_slice(&peaks, 0.0, 1.0, 4);
        assert_eq!(rendered.chars().count(), 4);
        assert!(rendered.starts_with('▁'));
    }
}
