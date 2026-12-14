//! Logic Pro (`.logicx`) bundle 的**只读探针** [ARCH-FMT-002] / #143。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::str;

use crate::logic::{
    LOGIC_ARRANGE_MIDI_MARKER, LOGIC_FIRST_RECORD_OFFSET, LOGIC_KART_TAG,
    LOGIC_PLACEMENT_LINK_ID_OFFSET, LOGIC_PLACEMENT_POSITION_OFFSET, LOGIC_PLACEMENT_REGION_OFFSET,
    LOGIC_PLACEMENT_TRACK_OFFSET, LOGIC_RECORD_CLUSTER_OFFSET, LOGIC_RECORD_HEADER,
    LOGIC_RECORD_SIZE_OFFSET, LOGIC_REGION_LENGTH_FROM_REST, LOGIC_REGION_NAME_PAYLOAD_OFFSET,
    LOGIC_REGION_ORIGIN_TICKS, LOGIC_REGION_TAG, LOGIC_ROOT_HEADER, LOGIC_ROOT_MAGIC,
    LOGIC_SEQUENCE_TAG, for_each_note_line, region_rest_start,
};

/// Apple 演示工程在 macOS 上的**只读**默认位置（`#139` 实测，8/8）。
pub const DEFAULT_DEMOS_DIR: &str = "/Library/Application Support/Logic/Logic Pro X Demosongs";

/// `ProjectData` 里可读名为 `AuRg` 的音频区域记录（落盘字节是反序的 `gRuA`）。
const AUDIO_REGION_TAG: [u8; 4] = *b"gRuA";

/// `AuRg` 音频区域载荷里名字字段的偏移：`u16` **小端字节数** @ **+0x4a**，
pub const AUDIO_REGION_NAME_PAYLOAD_OFFSET: usize = 0x4A;

/// `AuRg` 音频区域载荷里**长度**的偏移：`u32` 小端，单位 = **音频帧**（不是 tick）。
pub const AUDIO_REGION_LENGTH_FRAMES_OFFSET: usize = 0x16;

/// 音频摆放事件（`qSvE` 载荷里 `+0x00 == 0x24` 的 80 字节事件）里**区域槽**的偏移：
pub const AUDIO_PLACEMENT_LINK_OFFSET: usize = 0x2C;

/// 音频摆放事件的类型标记（`qSvE` 载荷 `+0x00`）。
pub const AUDIO_PLACEMENT_MARKER: u32 = 0x24;

/// `lFuA`（可读名 `AuFl`）—— 音频文件引用记录（落盘字节是反序的 `lFuA`）。
const AUDIO_FILE_TAG: [u8; 4] = *b"lFuA";

/// 名字以这个字面后缀结尾的区域是 Logic 的自动化泳道，不计入音乐区域。
const AUTOMATION_NAME_SUFFIX: &str = "*Automation";

/// 这个名字的区域是 Logic 的 RBA 序列，不计入音乐区域。
const RBA_SEQUENCE_NAME: &str = "RBA Sequence";

/// `qeSM` 载荷里**区域起点**的偏移（相对名字之后的 `rest` 起点）：
pub const LOGIC_REGION_START_FROM_REST: usize = 0xE0;

/// **空区域**的长度哨兵：7,680,000 tick = 8000 拍 = 2000 小节（4/4）。
pub const LOGIC_REGION_EMPTY_LENGTH: u32 = 7_680_000;

/// 一条**非空**区域长度的**下界**：60 tick = 1/64 拍（960 PPQ 下 960 / 16 = 60）。
pub const LOGIC_REGION_LENGTH_MIN: u32 = 60;

/// 一条**非空**区域长度的**上界**：2,196,480 tick = 2288 拍 = 572 小节（4/4）。
pub const LOGIC_REGION_LENGTH_MAX: u32 = 2_196_480;

/// 一条区域长度是否落在 [`LOGIC_REGION_LENGTH_MIN`]..=[`LOGIC_REGION_LENGTH_MAX`]。
#[must_use]
pub const fn is_region_length_in_range(length_ticks: u32) -> bool {
    length_ticks.wrapping_sub(LOGIC_REGION_LENGTH_MIN)
        <= LOGIC_REGION_LENGTH_MAX - LOGIC_REGION_LENGTH_MIN
}

/// 一条 `qeSM` 区域的**摆放读数**（起点 + 长度 + 该区域自己的音符跨度）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionPlacement {
    /// 区域名（载荷 `+0x10` 的 `u16` 字节数 + `+0x12` 起的 UTF-8）。
    pub name: String,
    /// 区域起点（`rest + 0xe0`，960 PPQ tick）。
    pub start_tick: u32,
    /// 区域长度（`rest + 0x3c`，960 PPQ tick）；空区域是
    pub length_ticks: u32,
    /// 该区域的音符条数（其后 `qSvE` 里 [`decode_note_lines`] 的条数）。
    pub notes: usize,
    /// 该区域最后一个音符的**区域相对**结束 tick（`max(起始 + 时值)`）；无音符 = 0。
    pub note_span: u64,
    /// 是否是 Logic 的内部区域（`*Automation` / `RBA Sequence`）。
    pub internal: bool,
}

impl RegionPlacement {
    /// `起点 + 长度`（tick）。空区域的哨兵长度也会被算进去，调用方须先排除
    #[must_use]
    pub fn end_tick(&self) -> u64 {
        u64::from(self.start_tick) + u64::from(self.length_ticks)
    }

    /// 是否是**空区域**（长度 = 哨兵，起点 0、音符 0）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.length_ticks == LOGIC_REGION_EMPTY_LENGTH
    }

    /// 绝对的最后音符结束 tick（`起点 + note_span`）。
    #[must_use]
    pub fn note_end_tick(&self) -> u64 {
        u64::from(self.start_tick) + self.note_span
    }
}

/// bplist00 魔数（8 字节，含版本）。
const BPLIST_MAGIC: &[u8; 8] = b"bplist00";

/// bplist00 文件末尾固定 32 字节的 trailer。
const BPLIST_TRAILER_LEN: usize = 32;

/// 递归解析 plist 对象的最大深度（防恶意/损坏输入的无限递归）。
const BPLIST_MAX_DEPTH: usize = 64;

/// 一台 demo 的**只读**读数。
#[derive(Debug, Clone, PartialEq)]
pub struct LogicInspection {
    /// bundle 目录名（去掉 `.logicx` 后缀），如 `Colors`。
    pub bundle: String,
    /// `ActiveVariant` 对应的三位目录名（如 `000` / `003` / `004`）。
    pub alternative: String,
    /// `MetaData.plist` 的 `SampleRate`（Hz）。
    pub sample_rate: u32,
    /// `MetaData.plist` 的 `BeatsPerMinute`。
    pub bpm: f64,
    /// `MetaData.plist` 的 `NumberOfTracks`（**声明值**）。
    pub declared_tracks: usize,
    /// `payload[0] == 1` 的 `karT` 记录条数（本模块的**实测**轨道数）。
    pub tracks: usize,
    /// 若**不**过滤 `payload[0] == 0` 的非轨道条，会得到的条数。
    pub tracks_including_zero_rows: usize,
    /// `payload[0] == 3` 的 `karT` 记录条数（应恰为 1，master）。
    pub master_tracks: usize,
    /// 所有 `qeSM` 记录条数（**不过滤**内部区域）。
    pub regions_all: usize,
    /// 被过滤掉的内部区域条数（`*Automation` 后缀 + `RBA Sequence`）。
    pub internal_regions: usize,
    /// 过滤内部区域后的区域条数。
    pub regions: usize,
    /// `qSvE` 音符事件数（[`crate::logic::decode_note_lines`] 的口径）。
    pub notes: usize,
    /// `AuRg`（落盘 `gRuA`）记录条数（`#152` 起同时逐条解析到 `LogicImport`）。
    pub audio_regions: usize,
    /// 成功读出摆放字段（起点/长度）的 `qeSM` 条数（应等于 [`Self::regions_all`]）。
    pub region_placements: usize,
    /// 所有区域起点的最大值（`rest+0xe0`，960 PPQ tick）。
    pub region_start_max: u32,
    /// **有音符**区域的 `起点 + 长度` 最大值（tick；哨兵长度不计入）。
    pub region_end_max: u64,
    /// **有音符**区域的 `起点 + 最后音符结束` 最大值（tick）。
    pub note_end_max: u64,
    /// `MetaData.plist` 的 `SongSignatureNumerator`。
    pub numerator: u32,
    /// `MetaData.plist` 的 `SongSignatureDenominator`。
    pub denominator: u32,
    /// `MetaData.plist` 的 `SongKey`（如 `C` / `Bb`）。
    pub song_key: String,
    /// `MetaData.plist` 的 `Version`。
    pub version: i64,
}

impl LogicInspection {
    /// 打印成**一行**（CLI 与判据共用同一格式，避免两处各写一份）。
    #[must_use]
    pub fn report_line(&self) -> String {
        let mut line = String::new();
        let _ = write!(
            line,
            "logic-demo: bundle={} alternative={} sample_rate={} bpm={} tracks={} \
             regions={} non_internal={} notes={} au_rg={} region_placements={} \
             region_start_max={} region_end_max={} note_end_max={}",
            self.bundle,
            self.alternative,
            self.sample_rate,
            self.bpm,
            self.tracks,
            self.regions_all,
            self.regions,
            self.notes,
            self.audio_regions,
            self.region_placements,
            self.region_start_max,
            self.region_end_max,
            self.note_end_max,
        );
        line
    }
}

/// 一组 demo 的合计（CLI 的合计行与判据的合计断言共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogicTotals {
    /// demo 台数。
    pub demos: usize,
    /// `payload[0] == 1` 的轨道条数合计。
    pub tracks: usize,
    /// 所有 `qeSM` 条数合计（过滤前）。
    pub regions_all: usize,
    /// 非内部区域条数合计。
    pub regions: usize,
    /// 音符条数合计。
    pub notes: usize,
    /// `AuRg` 条数合计。
    pub audio_regions: usize,
}

impl LogicTotals {
    /// 从逐台读数求和。
    #[must_use]
    pub fn of(inspections: &[LogicInspection]) -> Self {
        let mut totals = Self {
            demos: inspections.len(),
            ..Self::default()
        };
        for inspection in inspections {
            totals.tracks += inspection.tracks;
            totals.regions_all += inspection.regions_all;
            totals.regions += inspection.regions;
            totals.notes += inspection.notes;
            totals.audio_regions += inspection.audio_regions;
        }
        totals
    }

    /// 合计行（CLI 的最后一行）。
    #[must_use]
    pub fn report_line(&self) -> String {
        format!(
            "logic-total: demos={} tracks={} regions={} non_internal={} notes={} au_rg={}",
            self.demos, self.tracks, self.regions_all, self.regions, self.notes, self.audio_regions,
        )
    }
}

/// 读一台 bundle 的 `ActiveVariant` 与对应的 `Alternatives/<NNN>` 目录。
fn active_alternative(bundle: &Path) -> Result<(String, PathBuf), String> {
    let project_information =
        read_plist(&bundle.join("Resources").join("ProjectInformation.plist"))?;
    let project_information = project_information.as_dict("ProjectInformation.plist")?;
    let alternative = match project_information.get("ActiveVariant") {
        Some(active_variant) => {
            let active_variant = active_variant
                .as_int()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| format!("{}: ActiveVariant 不是非负整数", bundle.display()))?;
            format!("{active_variant:03}")
        }
        None => single_alternative_dir(bundle)?,
    };
    let alternative_dir = bundle.join("Alternatives").join(&alternative);
    Ok((alternative, alternative_dir))
}

/// `ActiveVariant` 缺失时：`Alternatives/` 下**恰好一个**三位数字目录 ⇒ 用它。
fn single_alternative_dir(bundle: &Path) -> Result<String, String> {
    let alternatives = bundle.join("Alternatives");
    let mut found: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&alternatives) {
        for entry in entries.flatten() {
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let name = entry.file_name();
            let name = some_or_continue!(name.to_str());
            if is_dir && name.len() == 3 && name.bytes().all(|byte| byte.is_ascii_digit()) {
                found.push(name.to_owned());
            }
        }
    }
    found.sort();
    match found.as_slice() {
        [only] => Ok(only.clone()),
        _ => Err(format!(
            "{}: 缺少必需键 ActiveVariant（`Resources/ProjectInformation.plist`），\
             且 `Alternatives/` 下不是恰好一个三位目录（实测 {} 个：{:?}）\
             ⇒ 无法确定活动 alternative（⛔ 不硬编码 000）",
            bundle.display(),
            found.len(),
            found
        )),
    }
}

/// 一台 bundle 的**元数据**（`ProjectInformation.plist` + `MetaData.plist` 的七键）。
struct BundleMeta {
    /// `ActiveVariant` 对应的三位目录名。
    alternative: String,
    /// `Alternatives/<NNN>` 目录。
    alternative_dir: PathBuf,
    /// 采样率（Hz）。
    sample_rate: u32,
    /// 速度（BPM）。
    bpm: f64,
    /// `NumberOfTracks` 声明值。
    declared_tracks: usize,
    /// 拍号分子。
    numerator: u32,
    /// 拍号分母。
    denominator: u32,
    /// 调性。
    song_key: String,
    /// 格式版本。
    version: i64,
}

/// 读一台 bundle 的 [`BundleMeta`]。
fn bundle_meta(bundle: &Path) -> Result<BundleMeta, String> {
    let (alternative, alternative_dir) = active_alternative(bundle)?;

    let meta_path = alternative_dir.join("MetaData.plist");
    let meta = read_plist(&meta_path)?;
    let meta = meta.as_dict("MetaData.plist")?;

    let sample_rate = required(meta, "SampleRate", &meta_path)?
        .as_int()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|rate| *rate > 0)
        .ok_or_else(|| format!("{}: SampleRate 不是正整数", meta_path.display()))?;
    let bpm = required(meta, "BeatsPerMinute", &meta_path)?
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| format!("{}: BeatsPerMinute 不是正的有限数", meta_path.display()))?;
    let declared_tracks = required(meta, "NumberOfTracks", &meta_path)?
        .as_int()
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| format!("{}: NumberOfTracks 不是非负整数", meta_path.display()))?;
    let numerator = required(meta, "SongSignatureNumerator", &meta_path)?
        .as_int()
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| format!("{}: SongSignatureNumerator 不是正整数", meta_path.display()))?;
    let denominator = required(meta, "SongSignatureDenominator", &meta_path)?
        .as_int()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            format!(
                "{}: SongSignatureDenominator 不是正整数",
                meta_path.display()
            )
        })?;
    let song_key = required(meta, "SongKey", &meta_path)?
        .as_str()
        .ok_or_else(|| format!("{}: SongKey 不是字符串", meta_path.display()))?
        .to_owned();
    let version = required(meta, "Version", &meta_path)?
        .as_int()
        .ok_or_else(|| format!("{}: Version 不是整数", meta_path.display()))?;
    Ok(BundleMeta {
        alternative,
        alternative_dir,
        sample_rate,
        bpm,
        declared_tracks,
        numerator,
        denominator,
        song_key,
        version,
    })
}

/// 一条正在累积音符的 `qeSM` 区域（`qeSM` 与下一个 `qeSM` 之间配对的 `qSvE`
struct PendingRegion {
    /// 区域起点（`rest + 0xe0`）。
    start_tick: u32,
    /// 区域长度（`rest + 0x3c`）。
    length_ticks: u32,
    /// 已数到的音符条数。
    notes: usize,
    /// 最后一个音符的区域相对结束 tick。
    note_span: u64,
}

impl PendingRegion {
    /// 把这条区域的读数并进汇总。
    fn into_summary(self, summary: &mut RegionSummary) {
        summary.regions += 1;
        summary.start_max = summary.start_max.max(self.start_tick);
        if self.notes > 0 {
            if self.length_ticks != LOGIC_REGION_EMPTY_LENGTH {
                summary.end_max = summary
                    .end_max
                    .max(u64::from(self.start_tick) + u64::from(self.length_ticks));
            }
            summary.note_end_max = summary
                .note_end_max
                .max(u64::from(self.start_tick) + self.note_span);
        }
    }
}

/// 摆放读数的汇总（`inspect_bundle` 填进 [`LogicInspection`]）。
#[derive(Default)]
struct RegionSummary {
    /// 读出摆放字段的区域条数。
    regions: usize,
    /// 起点最大值。
    start_max: u32,
    /// 有音符区域的 `起点 + 长度` 最大值（哨兵长度不计入）。
    end_max: u64,
    /// 有音符区域的 `起点 + 最后音符结束` 最大值。
    note_end_max: u64,
}

/// 读一台 `.logicx` bundle（目录）并数出读数。
pub fn inspect_bundle(bundle: &Path) -> Result<LogicInspection, String> {
    let bundle_name = bundle
        .file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| bundle.display().to_string(), str::to_owned);
    let bundle_name = bundle_name.strip_suffix(".logicx").unwrap_or(&bundle_name);

    let BundleMeta {
        alternative,
        alternative_dir,
        sample_rate,
        bpm,
        declared_tracks,
        numerator,
        denominator,
        song_key,
        version,
    } = bundle_meta(bundle)?;

    let project_data_path = alternative_dir.join("ProjectData");
    let bytes = fs::read(&project_data_path)
        .map_err(|error| format!("读 {} 失败: {error}", project_data_path.display()))?;
    let records = walk_records(&bytes)
        .map_err(|error| format!("{} 的记录流不合法: {error}", project_data_path.display()))?;

    let mut tracks = 0usize;
    let mut zero_rows = 0usize;
    let mut master_tracks = 0usize;
    let mut regions_all = 0usize;
    let mut internal_regions = 0usize;
    let mut notes = 0usize;
    let mut audio_regions = 0usize;
    let mut summary = RegionSummary::default();
    let mut pending: Option<PendingRegion> = None;

    for record in &records {
        if record.tag == LOGIC_KART_TAG && record.object == LOGIC_ARRANGE_OBJECT {
            match record.payload.first().copied() {
                Some(1) => tracks += 1,
                Some(0) => zero_rows += 1,
                Some(3) => master_tracks += 1,
                _ => {}
            }
        } else if record.tag == LOGIC_REGION_TAG {
            regions_all += 1;
            let name = region_name(record.payload, &project_data_path)?;
            if is_internal_region(name) {
                internal_regions += 1;
            }
            if let Some(done) = pending.take() {
                done.into_summary(&mut summary);
            }
            let (start_tick, length_ticks) = region_timing(record.payload, &project_data_path)?;
            pending = Some(PendingRegion {
                start_tick,
                length_ticks,
                notes: 0,
                note_span: 0,
            });
        } else if record.tag == LOGIC_SEQUENCE_TAG {
            let mut seq_notes = 0usize;
            let mut seq_span = 0u64;
            for_each_note_line(record.payload, |start, duration, _, _| {
                seq_notes += 1;
                seq_span = seq_span.max(start + duration);
            });
            notes += seq_notes;
            if let Some(region) = pending.as_mut() {
                region.notes += seq_notes;
                region.note_span = region.note_span.max(seq_span);
            }
        } else if record.tag == AUDIO_REGION_TAG {
            audio_regions += 1;
        }
    }
    if let Some(done) = pending.take() {
        done.into_summary(&mut summary);
    }

    Ok(LogicInspection {
        bundle: bundle_name.to_owned(),
        alternative,
        sample_rate,
        bpm,
        declared_tracks,
        tracks,
        tracks_including_zero_rows: tracks + zero_rows,
        master_tracks,
        regions_all,
        internal_regions,
        regions: regions_all - internal_regions,
        notes,
        audio_regions,
        region_placements: summary.regions,
        region_start_max: summary.start_max,
        region_end_max: summary.end_max,
        note_end_max: summary.note_end_max,
        numerator,
        denominator,
        song_key,
        version,
    })
}

/// 扫描一个目录下所有 `*.logicx` bundle。
pub fn inspect_demos(dir: &Path) -> Result<Option<Vec<LogicInspection>>, String> {
    if !dir.exists() {
        return Ok(None);
    }
    if !dir.is_dir() {
        return Err(format!("{} 不是目录", dir.display()));
    }
    let entries =
        fs::read_dir(dir).map_err(|error| format!("读目录 {} 失败: {error}", dir.display()))?;
    let mut bundles: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("读目录 {} 的条目失败: {error}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() && path.extension().and_then(|ext| ext.to_str()) == Some("logicx") {
            bundles.push(path);
        }
    }
    bundles.sort();
    if bundles.is_empty() {
        return Err(format!(
            "{} 存在，但里面没有一个 `.logicx` bundle（⛔ 不静默跳过）",
            dir.display()
        ));
    }
    let mut inspections = Vec::with_capacity(bundles.len());
    for bundle in bundles {
        inspections.push(
            inspect_bundle(&bundle).map_err(|error| format!("{}: {error}", bundle.display()))?,
        );
    }
    Ok(Some(inspections))
}

/// 读一台 `.logicx` bundle 的**区域摆放**：每条 `qeSM` 一条 [`RegionPlacement`]。
pub fn region_placements(bundle: &Path) -> Result<Vec<RegionPlacement>, String> {
    let (_, alternative_dir) = active_alternative(bundle)?;
    let project_data_path = alternative_dir.join("ProjectData");
    let bytes = fs::read(&project_data_path)
        .map_err(|error| format!("读 {} 失败: {error}", project_data_path.display()))?;
    let records = walk_records(&bytes)
        .map_err(|error| format!("{} 的记录流不合法: {error}", project_data_path.display()))?;

    let mut placements: Vec<RegionPlacement> = Vec::new();
    let mut current: Option<RegionPlacement> = None;
    for record in &records {
        if record.tag == LOGIC_REGION_TAG {
            if let Some(done) = current.take() {
                placements.push(done);
            }
            let name = region_name(record.payload, &project_data_path)?;
            let (start_tick, length_ticks) = region_timing(record.payload, &project_data_path)?;
            current = Some(RegionPlacement {
                name: name.to_owned(),
                start_tick,
                length_ticks,
                notes: 0,
                note_span: 0,
                internal: is_internal_region(name),
            });
        } else if record.tag == LOGIC_SEQUENCE_TAG
            && let Some(region) = current.as_mut()
        {
            for_each_note_line(record.payload, |start, duration, _, _| {
                region.notes += 1;
                region.note_span = region.note_span.max(start + duration);
            });
        }
    }
    if let Some(done) = current.take() {
        placements.push(done);
    }
    Ok(placements)
}

/// 一台 `.logicx` bundle 的**摆放事件**（只读探针，`#151`）。
pub fn placement_events(bundle: &Path) -> Result<Vec<PlacementEvent>, String> {
    let (_, alternative_dir) = active_alternative(bundle)?;
    let project_data_path = alternative_dir.join("ProjectData");
    let bytes = fs::read(&project_data_path)
        .map_err(|error| format!("读 {} 失败: {error}", project_data_path.display()))?;
    let records = walk_records(&bytes)
        .map_err(|error| format!("{} 的记录流不合法: {error}", project_data_path.display()))?;
    Ok(placement_events_in(&records))
}

/// `payload[at..at+4]` 的 `u32` 小端（调用方保证 `at + 4 <= len`）。
fn le_u32(payload: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([
        payload[at],
        payload[at + 1],
        payload[at + 2],
        payload[at + 3],
    ])
}

/// 从记录流里扫出**全部 MIDI 摆放事件**（`#151`）。
/// 以 `at + 0x27 == 0x88`（来自 `PLACEMENT_EVENT_CONST_24_MIDI = 0x8800_0000`）作为稀有字节锚点，
/// 跳过多兆音符序列体中 >99.9% 的无关字节，且对任意偏移与字节流严格等价。
fn placement_events_in(records: &[RecordView<'_>]) -> Vec<PlacementEvent> {
    let origin = u32::try_from(LOGIC_REGION_ORIGIN_TICKS).unwrap_or(u32::MAX);
    let marker = LOGIC_ARRANGE_MIDI_MARKER.to_le_bytes();
    let mut events = Vec::new();
    for record in records {
        if record.tag != LOGIC_SEQUENCE_TAG {
            continue;
        }
        let payload = record.payload;
        if payload.len() < 0x28 {
            continue;
        }
        let mut cursor = 0x27usize;
        while cursor < payload.len() {
            let Some(rel) = payload[cursor..].iter().position(|&b| b == 0x88) else {
                break;
            };
            let pos = cursor + rel;
            cursor = pos + 1;
            let at = pos - 0x27;
            if payload[at..at + 4] != marker
                || payload[at + 0x17] != PLACEMENT_EVENT_CONST_17
                || le_u32(payload, at + 0x1c) != PLACEMENT_EVENT_CONST_1C
                || le_u32(payload, at + 0x24) != PLACEMENT_EVENT_CONST_24_MIDI
            {
                continue;
            }
            let position_tick = le_u32(payload, at + LOGIC_PLACEMENT_POSITION_OFFSET);
            if position_tick < origin {
                continue;
            }
            events.push(PlacementEvent {
                link_id: le_u32(payload, at + 0x10),
                track_1based: u32::from(payload[at + LOGIC_PLACEMENT_TRACK_OFFSET]),
                position_tick,
                region_slot: le_u32(payload, at + LOGIC_PLACEMENT_REGION_OFFSET),
            });
        }
    }
    events
}

/// 单遍同步扫出全部 MIDI 与音频摆放事件：以 `at + 0x1e == 0xff`（来自 `PLACEMENT_EVENT_CONST_1C`）
/// 为稀有字节锚点，避免对多兆音符序列做双遍逐字节扫描。
fn scan_all_placement_events(
    records: &[RecordView<'_>],
) -> (Vec<PlacementEvent>, Vec<ImportAudioPlacement>) {
    let origin = u32::try_from(LOGIC_REGION_ORIGIN_TICKS).unwrap_or(u32::MAX);
    let midi_marker = LOGIC_ARRANGE_MIDI_MARKER.to_le_bytes();
    let audio_marker = AUDIO_PLACEMENT_MARKER.to_le_bytes();
    let mut midi_events = Vec::new();
    let mut audio_events = Vec::new();
    for record in records {
        if record.tag != LOGIC_SEQUENCE_TAG {
            continue;
        }
        let payload = record.payload;
        if payload.len() < 0x28 {
            continue;
        }
        // `at + 0x28 <= payload.len()` 等价于 `pos = at + 0x1e <= payload.len() - 0x0a`
        let scan_end = payload.len() - 0x09;
        let mut cursor = 0x1eusize;
        while cursor < scan_end {
            let Some(rel) = payload[cursor..scan_end].iter().position(|&b| b == 0xff) else {
                break;
            };
            let pos = cursor + rel;
            cursor = pos + 1;
            let at = pos - 0x1e;
            if payload[at + 0x17] != PLACEMENT_EVENT_CONST_17
                || le_u32(payload, at + 0x1c) != PLACEMENT_EVENT_CONST_1C
            {
                continue;
            }
            match le_u32(payload, at + 0x24) {
                PLACEMENT_EVENT_CONST_24_MIDI if payload[at..at + 4] == midi_marker => {
                    let position_tick = le_u32(payload, at + LOGIC_PLACEMENT_POSITION_OFFSET);
                    if position_tick < origin {
                        continue;
                    }
                    midi_events.push(PlacementEvent {
                        link_id: le_u32(payload, at + 0x10),
                        track_1based: u32::from(payload[at + LOGIC_PLACEMENT_TRACK_OFFSET]),
                        position_tick,
                        region_slot: le_u32(payload, at + LOGIC_PLACEMENT_REGION_OFFSET),
                    });
                }
                PLACEMENT_EVENT_CONST_24_AUDIO
                    if at + AUDIO_PLACEMENT_LINK_OFFSET + 4 <= payload.len()
                        && payload[at..at + 4] == audio_marker =>
                {
                    let position_tick = le_u32(payload, at + LOGIC_PLACEMENT_POSITION_OFFSET);
                    if position_tick < origin {
                        continue;
                    }
                    audio_events.push(ImportAudioPlacement {
                        start_tick: position_tick - origin,
                        track_1based: u32::from(payload[at + LOGIC_PLACEMENT_TRACK_OFFSET]),
                        region_slot: le_u32(payload, at + AUDIO_PLACEMENT_LINK_OFFSET),
                        link_id: le_u32(payload, at + LOGIC_PLACEMENT_LINK_ID_OFFSET),
                    });
                }
                _ => {}
            }
        }
    }
    (midi_events, audio_events)
}

/// 槽位 → `(轨道号, 位置)` 的实测绑定表；同一槽位出现**互相矛盾**的读数 ⇒ 记进
fn measured_bindings_from_events(
    events: &[PlacementEvent],
) -> (BTreeMap<u32, (u32, u32)>, BTreeSet<u32>) {
    let mut by_slot: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut ambiguous: BTreeSet<u32> = BTreeSet::new();
    for event in events {
        let value = (event.track_1based, event.position_tick);
        match by_slot.get(&event.region_slot) {
            Some(existing) if *existing != value => {
                ambiguous.insert(event.region_slot);
            }
            Some(_) => {}
            None => {
                by_slot.insert(event.region_slot, value);
            }
        }
    }
    (by_slot, ambiguous)
}

/// `GenM`（可读名 `GenM`；落盘四个字节反过来是 `MneG`）—— 通道状态记录的 tag。
const CHANNEL_STATE_TAG: [u8; 4] = *b"MneG";

/// 一条可导入音符 —— [`decode_note_lines`] 的 `(起始, 时值, 音高, 力度)` 四元组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportNote {
    /// 区域相对起始 tick（`decode_note_lines` 已扣掉 `LOGIC_NOTE_ORIGIN_TICKS`）。
    pub start_tick: u64,
    /// 时值（tick）。
    pub duration_ticks: u64,
    /// 音高（0..=127）。
    pub pitch: u8,
    /// 力度（0..=127）。
    pub velocity: u8,
}

/// 一条**摆放事件**（`qSvE` 载荷里定长 80 字节的 `20 00 00 00` 事件）的实测读数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementEvent {
    /// 事件 `+0x10` 的链接 id（`u32` 小端；demo 实测 `80 / 88 / 92 / …`，步长 4）。
    pub link_id: u32,
    /// 事件 `+0x14` 的**1 起**轨道号（单字节）。
    pub track_1based: u32,
    /// 事件 `+0x04` 的位置（`u32` 小端 = `34560 + 区域起点 tick`）。
    pub position_tick: u32,
    /// 事件 `+0x20` 指向的**区域槽**（`u32` 小端 = `qeSM` 记录头 `+0x08` 的
    pub region_slot: u32,
}

/// 摆放事件 `+0x17` 的实测常量（8/8 台每一个 MIDI 摆放事件都是 `0x89`）。
const PLACEMENT_EVENT_CONST_17: u8 = 0x89;
/// 摆放事件 `+0x1c` 的实测常量（8/8 台每一个 MIDI 摆放事件都是 `0x3fff_ffff`）。
const PLACEMENT_EVENT_CONST_1C: u32 = 0x3fff_ffff;
/// 摆放事件 `+0x24` 的实测常量：**MIDI** 是 `0x8800_0000`，音频是 `0xbc00_0000`。
const PLACEMENT_EVENT_CONST_24_MIDI: u32 = 0x8800_0000;
/// 音频摆放事件 `+0x24` 的实测常量（`#152`；MIDI 是 `0x8800_0000`）。
const PLACEMENT_EVENT_CONST_24_AUDIO: u32 = 0xbc00_0000;

/// 一条 `AuRg` 音频区域记录（只读读数）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAudioRegion {
    /// 区域显示名（载荷 `+0x4a` 的 `u16` 字节数 + `+0x4c` 起的 UTF-8）。
    pub name: String,
    /// 记录头 `+0x08` 的对象号（`>> 16` = 音频摆放事件 `+0x2c` 的区域槽）。
    pub object: u32,
    /// 同一对象号下的 take 序号（记录头 `+0x0c` 的 `u32 >> 16`；`0` = 第一条）。
    pub take_index: u32,
    /// 长度（载荷 `+0x16` 的 `u32`，单位 = **音频帧**）。
    pub length_frames: u32,
}

/// 一条 `lFuA` 音频文件引用（`#152`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAudioFile {
    /// 记录头 `+0x08` 的对象号（与引用它的 `AuRg` 记录同号）。
    pub object: u32,
    /// 文件名（载荷 `+0x08` 的 `u16` **字符数** + `+0x0a` 起的 UTF-16LE）。
    pub name: String,
    /// 载荷 `+0x00` 的 `u32`：Logic 记录的**文件字节数**（与磁盘文件对照的独立读数）。
    pub byte_size: u32,
}

/// 一条**音频摆放事件**（`qSvE` 里 `+0x00 == 0x24` 的 80 字节事件，`#152`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportAudioPlacement {
    /// 区域起点（`+0x04` − 34560，**960 PPQ tick**）。
    pub start_tick: u32,
    /// `+0x14` 的 1 起轨道号。
    pub track_1based: u32,
    /// `+0x2c` 的区域槽（= `AuRg` 对象号 `>> 16`）。
    pub region_slot: u32,
    /// `+0x10` 的链接 id（读数；与 MIDI 摆放同一族编号）。
    pub link_id: u32,
}

/// 一条**可导入**的 `qeSM` 区域（非内部、非空区域哨兵、非零长度）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRegion {
    /// 区域名。
    pub name: String,
    /// 区域起点（`rest + 0xe0`，960 PPQ tick）。
    pub start_tick: u32,
    /// 区域长度（`rest + 0x3c`，960 PPQ tick）。
    pub length_ticks: u32,
    /// 该区域的音符（`decode_note_lines` 原样；区域**相对** tick）。
    pub notes: Vec<ImportNote>,
    /// **实测**轨道号（1 起），来自与之槽位/位置都相等的摆放事件 `+0x14`。
    pub track_1based: Option<u32>,
}

impl ImportRegion {
    /// 这条区域是否绑定到了**合法**的实测轨道（`1 ≤ 轨道号 ≤ 轨数`）。
    #[must_use]
    pub fn is_bound_to_measured_track(&self, track_count: usize) -> bool {
        self.track_1based.is_some_and(|track| {
            usize::try_from(track).is_ok_and(|track| (1..=track_count).contains(&track))
        })
    }
}

/// 一台 `.logicx` 的**导入读取**（仍然是纯字节、只读）。
#[derive(Debug, Clone, PartialEq)]
pub struct LogicImport {
    /// bundle 目录名（去掉 `.logicx` 后缀）。
    pub bundle: String,
    /// `ActiveVariant` 对应的三位目录名。
    pub alternative: String,
    /// `MetaData.plist` 的 `SampleRate`（Hz）。
    pub sample_rate: u32,
    /// `MetaData.plist` 的 `BeatsPerMinute`。
    pub bpm: f64,
    /// 拍号分子。
    pub numerator: u32,
    /// 拍号分母。
    pub denominator: u32,
    /// 速度变化点（除 tick 0 起点；按 tick 升序）。
    pub tempo_changes: Vec<ImportTempoChange>,
    /// 拍号变化点（除 tick 0/header 起点；按 tick 升序）。
    pub meter_changes: Vec<ImportMeterChange>,
    /// 不能安全映射的 tempo/meter 事件（逐条保留；导入器进损失表）。
    pub unsupported_tempo_meter: Vec<UnsupportedTempoMeter>,
    /// `payload[0] == 1` 的 `karT` 记录条数。
    pub tracks: usize,
    /// 所有 `qeSM` 条数（过滤前）。
    pub regions_all: usize,
    /// 内部区域条数（`*Automation` + `RBA Sequence`）。
    pub internal_regions: usize,
    /// 名字以 `*Automation` 结尾的区域条数。
    pub automation_regions: usize,
    /// 名字恰为 `RBA Sequence` 的区域条数。
    pub rba_sequences: usize,
    /// 非内部区域条数（含空区域哨兵）。
    pub regions: usize,
    /// 所有 `qSvE` 的音符条数（[`decode_note_lines`] 口径）。
    pub notes: usize,
    /// `AuRg`（落盘 `gRuA`）记录条数（`#152` 起**逐条解析**，不再只计数）。
    pub audio_regions: usize,
    /// 全部 `AuRg` 区域的逐条读数（记录流顺序）。
    pub audio_region_records: Vec<ImportAudioRegion>,
    /// 全部 `lFuA` 音频文件引用（记录流顺序；对象号与 `AuRg` 同族）。
    pub audio_files: Vec<ImportAudioFile>,
    /// 全部**音频摆放事件**（`qSvE` 里 `24 00 00 00` 的 80 字节事件，记录流顺序）。
    pub audio_placements: Vec<ImportAudioPlacement>,
    /// `GenM`（落盘 `MneG`）记录条数（只计数）。
    pub channel_states: usize,
    /// 可导入区域（非内部、长度 ≠ 空区域哨兵、长度 ≠ 0、长度落在
    pub imported_regions: Vec<ImportRegion>,
    /// 因空区域哨兵（[`LOGIC_REGION_EMPTY_LENGTH`]）被跳过的条数。
    pub skipped_empty_regions: usize,
    /// 因长度为 0 被跳过的条数（模型要求摆放时值非零）。
    pub skipped_zero_length_regions: usize,
    /// 因长度**越界**（不在 [`LOGIC_REGION_LENGTH_MIN`]..=[`LOGIC_REGION_LENGTH_MAX`]）
    pub out_of_range_regions: Vec<ImportRegion>,
    /// 落在任何 `qeSM` 之外（或 `qeSM` 之前）的音符条数。
    pub unpaired_notes: usize,
    /// 可导入区域里**起点 ≥ 区域长度**的音符条数（读数；内容原样保留）。
    pub notes_outside_region: usize,
}

impl LogicImport {
    /// 一个音频槽位对应的 **take 0** 区域（同一文件对象的多条 take 取序号最小的一条）。
    #[must_use]
    pub fn audio_region_for_slot(&self, slot: u32) -> Option<&ImportAudioRegion> {
        self.audio_region_records
            .iter()
            .filter(|region| region.object >> 16 == slot)
            .min_by_key(|region| (region.take_index, region.name.len()))
    }

    /// 一个音频槽位对应的文件引用（`lFuA` 对象号 == `AuRg` 对象号）。
    #[must_use]
    pub fn audio_file_for_slot(&self, slot: u32) -> Option<&ImportAudioFile> {
        let object = slot << 16;
        self.audio_files.iter().find(|file| file.object == object)
    }

    /// 成功绑定到**合法**实测轨道（`1 ≤ 轨道号 ≤ 轨数`）的可导入区域条数（`#151`）。
    #[must_use]
    pub fn measured_track_regions(&self) -> usize {
        self.imported_regions
            .iter()
            .filter(|region| region.is_bound_to_measured_track(self.tracks))
            .count()
    }

    /// 仍按 provisional 轮转的可导入区域条数（`#151`；= 总数 − 实测绑定数）。
    #[must_use]
    pub fn provisional_track_regions(&self) -> usize {
        self.imported_regions.len() - self.measured_track_regions()
    }
}

/// Logic 里一条**要进工程**的速度变化点（`tick` 是 ProjectData 960 PPQ tick）。
#[derive(Clone, Debug, PartialEq)]
pub struct ImportTempoChange {
    /// 变化点 tick（`> 0`；起点 0 由顶层 `bpm` 承担）。
    pub tick: u64,
    /// 新速度（BPM；已从 `round(bpm×10000)` 还原）。
    pub bpm: f64,
}

/// Logic 里一条**要进工程**的拍号变化点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportMeterChange {
    /// 变化点 tick（`> 0`）。
    pub tick: u64,
    /// 新拍号分子（1..=32）。
    pub numerator: u8,
    /// 新拍号分母（1/2/4/8/16/32）。
    pub denominator: u8,
}

/// 读到但**无法安全映射**的 tempo/meter 事件；导入器必须逐条打进损失表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedTempoMeter {
    /// `tempo` / `meter`。
    pub kind: String,
    /// 事件位置（能读出时）；读不出位置 ⇒ `None`。
    pub tick: Option<u64>,
    /// 原始读数（长度/值/偏移）。
    pub raw: String,
    /// 为什么不支持。
    pub reason: String,
}

/// 从 `ProjectData` 的 `qSvE` 记录里解出 tempo / meter 变化点。
fn decode_tempo_meter_maps(
    records: &[RecordView<'_>],
    initial_bpm: f64,
) -> (
    Vec<ImportTempoChange>,
    Vec<ImportMeterChange>,
    Vec<UnsupportedTempoMeter>,
) {
    let mut tempo_changes: Vec<ImportTempoChange> = Vec::new();
    let mut meter_changes: Vec<ImportMeterChange> = Vec::new();
    let mut unsupported: Vec<UnsupportedTempoMeter> = Vec::new();

    for record in records {
        if record.tag != crate::logic::LOGIC_SEQUENCE_TAG {
            continue;
        }
        let marker = some_or_continue!(record.payload.get(..4));
        let marker = u32::from_le_bytes([marker[0], marker[1], marker[2], marker[3]]);
        if marker == crate::logic::LOGIC_TEMPO_MARKER {
            decode_tempo_record(
                record.payload,
                initial_bpm,
                &mut tempo_changes,
                &mut unsupported,
            );
        } else if marker == crate::logic::LOGIC_METER_MARKER {
            decode_meter_record(record.payload, &mut meter_changes, &mut unsupported);
        }
    }
    tempo_changes.sort_by_key(|point| point.tick);
    meter_changes.sort_by_key(|point| point.tick);
    (tempo_changes, meter_changes, unsupported)
}

fn decode_tempo_record(
    payload: &[u8],
    initial_bpm: f64,
    out: &mut Vec<ImportTempoChange>,
    unsupported: &mut Vec<UnsupportedTempoMeter>,
) {
    let tail = crate::logic::LOGIC_EVENT_SEQUENCE_TAIL.len();
    let event = crate::logic::LOGIC_TEMPO_EVENT_LEN;
    if payload.len() < event + tail || !(payload.len() - tail).is_multiple_of(event) {
        unsupported.push(UnsupportedTempoMeter {
            kind: "tempo".to_owned(),
            tick: None,
            raw: format!("len={}", payload.len()),
            reason: format!("速度载荷长度不是 {event}N+{tail}"),
        });
        return;
    }
    let mut max_tick = 0u64;
    let mut seen_ticks: Option<BTreeSet<u64>> =
        (!out.is_empty()).then(|| out.iter().map(|point| point.tick).collect());
    for (index, chunk) in payload[..payload.len() - tail]
        .chunks_exact(event)
        .enumerate()
    {
        let marker = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let raw_tick = chunk
            .get(4..12)
            .and_then(|bytes| bytes.try_into().ok().map(u64::from_le_bytes));
        let Some(position) = raw_tick else {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: None,
                raw: format!("event={index} len={}", chunk.len()),
                reason: "速度事件缺少 u64 位置".to_owned(),
            });
            continue;
        };
        let Some(tick) = position.checked_sub(crate::logic::LOGIC_TEMPO_POSITION_TICKS) else {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: None,
                raw: format!("position={position}"),
                reason: "速度位置小于 tempo 原点 38400".to_owned(),
            });
            continue;
        };
        if marker != crate::logic::LOGIC_TEMPO_MARKER {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: Some(tick),
                raw: format!("marker={marker:#x}"),
                reason: "速度事件首字不是 0x60".to_owned(),
            });
            continue;
        }
        let Some(raw_bpm) = chunk
            .get(crate::logic::LOGIC_TEMPO_VALUE_OFFSET..crate::logic::LOGIC_TEMPO_VALUE_OFFSET + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
        else {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: Some(tick),
                raw: format!("event={index} len={}", chunk.len()),
                reason: "速度事件缺少 u32 速度字".to_owned(),
            });
            continue;
        };
        let bpm = f64::from(raw_bpm) / 10_000.0;
        if !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM).contains(&bpm) {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: Some(tick),
                raw: format!("raw={raw_bpm} bpm={bpm}"),
                reason: format!(
                    "速度不在 [{}, {}]",
                    yeban_model::project::MIN_BPM,
                    yeban_model::project::MAX_BPM
                ),
            });
            continue;
        }
        if tick == 0 {
            if (bpm - initial_bpm).abs() > 0.000_05 {
                unsupported.push(UnsupportedTempoMeter {
                    kind: "tempo".to_owned(),
                    tick: Some(0),
                    raw: format!("event_bpm={bpm} meta_bpm={initial_bpm}"),
                    reason: "起点速度事件与 MetaData 顶层 bpm 不一致".to_owned(),
                });
            }
            continue;
        }
        let is_dup = if let Some(seen) = seen_ticks.as_mut() {
            !seen.insert(tick)
        } else if tick > max_tick {
            max_tick = tick;
            false
        } else {
            let mut seen: BTreeSet<u64> = out.iter().map(|point| point.tick).collect();
            let dup = !seen.insert(tick);
            seen_ticks = Some(seen);
            dup
        };
        if is_dup {
            unsupported.push(UnsupportedTempoMeter {
                kind: "tempo".to_owned(),
                tick: Some(tick),
                raw: format!("bpm={bpm}"),
                reason: "同一 tick 出现多个速度事件".to_owned(),
            });
            continue;
        }
        out.push(ImportTempoChange { tick, bpm });
    }
}

fn decode_meter_record(
    payload: &[u8],
    out: &mut Vec<ImportMeterChange>,
    unsupported: &mut Vec<UnsupportedTempoMeter>,
) {
    let head = crate::logic::LOGIC_METER_BODY_LEN;
    let change = 48usize;
    let tail = crate::logic::LOGIC_EVENT_SEQUENCE_TAIL.len();
    if payload.len() < head + tail || !(payload.len() - head - tail).is_multiple_of(change) {
        unsupported.push(UnsupportedTempoMeter {
            kind: "meter".to_owned(),
            tick: None,
            raw: format!("len={}", payload.len()),
            reason: format!("拍号载荷长度不是 {head}+48N+{tail}"),
        });
        return;
    }
    let mut max_tick = 0u64;
    let mut seen_ticks: Option<BTreeSet<u64>> =
        (!out.is_empty()).then(|| out.iter().map(|point| point.tick).collect());
    for (index, chunk) in payload[head..payload.len() - tail]
        .chunks_exact(change)
        .enumerate()
    {
        let marker = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let Some(raw_tick) = chunk.get(4..8).and_then(|bytes| bytes.try_into().ok()) else {
            unsupported.push(UnsupportedTempoMeter {
                kind: "meter".to_owned(),
                tick: None,
                raw: format!("change={index} len={}", chunk.len()),
                reason: "拍号变化缺少 u32 位置".to_owned(),
            });
            continue;
        };
        let position = u32::from_le_bytes(raw_tick);
        let Some(tick) = u64::from(position).checked_sub(crate::logic::LOGIC_TEMPO_POSITION_TICKS)
        else {
            unsupported.push(UnsupportedTempoMeter {
                kind: "meter".to_owned(),
                tick: None,
                raw: format!("position={position}"),
                reason: "拍号位置小于 tempo 原点 38400".to_owned(),
            });
            continue;
        };
        if marker != crate::logic::LOGIC_METER_MARKER {
            unsupported.push(UnsupportedTempoMeter {
                kind: "meter".to_owned(),
                tick: Some(tick),
                raw: format!("marker={marker:#x}"),
                reason: "拍号变化首字不是 0x30".to_owned(),
            });
            continue;
        }
        let exponent = chunk[crate::logic::LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET];
        let numerator = chunk[crate::logic::LOGIC_METER_NUMERATOR_OFFSET];
        let denominator = 1u8.checked_shl(u32::from(exponent)).unwrap_or(0);
        let value = yeban_model::TimeSignature {
            numerator,
            denominator,
        };
        if value.validate().is_err() {
            unsupported.push(UnsupportedTempoMeter {
                kind: "meter".to_owned(),
                tick: Some(tick),
                raw: format!("num={numerator} den_exp={exponent}"),
                reason: "拍号越出模型允许范围".to_owned(),
            });
            continue;
        }
        if tick == 0 {
            continue;
        }
        let is_dup = if let Some(seen) = seen_ticks.as_mut() {
            !seen.insert(tick)
        } else if tick > max_tick {
            max_tick = tick;
            false
        } else {
            let mut seen: BTreeSet<u64> = out.iter().map(|point| point.tick).collect();
            let dup = !seen.insert(tick);
            seen_ticks = Some(seen);
            dup
        };
        if is_dup {
            unsupported.push(UnsupportedTempoMeter {
                kind: "meter".to_owned(),
                tick: Some(tick),
                raw: format!("num={numerator} den={denominator}"),
                reason: "同一 tick 出现多个拍号事件".to_owned(),
            });
            continue;
        }
        out.push(ImportMeterChange {
            tick,
            numerator,
            denominator,
        });
    }
}

/// 读一台 `.logicx` 的**可导入**字节（只读）。
pub fn import_bundle(bundle: &Path) -> Result<LogicImport, String> {
    let bundle_name = bundle
        .file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| bundle.display().to_string(), str::to_owned);
    let bundle_name = bundle_name.strip_suffix(".logicx").unwrap_or(&bundle_name);

    let meta = bundle_meta(bundle)?;
    let project_data_path = meta.alternative_dir.join("ProjectData");
    let bytes = fs::read(&project_data_path)
        .map_err(|error| format!("读 {} 失败: {error}", project_data_path.display()))?;
    let records = walk_records(&bytes)
        .map_err(|error| format!("{} 的记录流不合法: {error}", project_data_path.display()))?;

    let (midi_placements, audio_placements) = scan_all_placement_events(&records);
    let (placement_by_slot, ambiguous_slots) = measured_bindings_from_events(&midi_placements);
    let tracks = records
        .iter()
        .filter(|record| {
            record.tag == LOGIC_KART_TAG
                && record.object == LOGIC_ARRANGE_OBJECT
                && record.payload.first().copied() == Some(1)
        })
        .count();

    let mut regions_all = 0usize;
    let mut internal_regions = 0usize;
    let mut automation_regions = 0usize;
    let mut rba_sequences = 0usize;
    let mut notes = 0usize;
    let mut audio_regions = 0usize;
    let mut audio_region_records: Vec<ImportAudioRegion> = Vec::new();
    let mut audio_files: Vec<ImportAudioFile> = Vec::new();
    let mut channel_states = 0usize;
    let mut all_regions: Vec<ImportRegion> = Vec::new();
    let (tempo_changes, meter_changes, unsupported_tempo_meter) =
        decode_tempo_meter_maps(&records, meta.bpm);

    for record in &records {
        if record.tag == LOGIC_REGION_TAG {
            regions_all += 1;
            let name = region_name(record.payload, &project_data_path)?;
            if is_internal_region(name) {
                internal_regions += 1;
                if name.ends_with(AUTOMATION_NAME_SUFFIX) {
                    automation_regions += 1;
                } else {
                    rba_sequences += 1;
                }
            }
            let (start_tick, length_ticks) = region_timing(record.payload, &project_data_path)?;
            let region_slot = record.object >> 16;
            let origin = u32::try_from(LOGIC_REGION_ORIGIN_TICKS).unwrap_or(u32::MAX);
            let track_1based = placement_by_slot
                .get(&region_slot)
                .filter(|_| !ambiguous_slots.contains(&region_slot))
                .and_then(|&(track, position)| {
                    (position.checked_sub(origin) == Some(start_tick)
                        && usize::try_from(track).is_ok_and(|t| (1..=tracks).contains(&t)))
                    .then_some(track)
                });
            all_regions.push(ImportRegion {
                name: name.to_owned(),
                start_tick,
                length_ticks,
                notes: Vec::new(),
                track_1based,
            });
        } else if record.tag == LOGIC_SEQUENCE_TAG {
            if let Some(region) = all_regions.last_mut() {
                let mut reserved = false;
                for_each_note_line(
                    record.payload,
                    |start_tick, duration_ticks, pitch, velocity| {
                        if !reserved {
                            reserved = true;
                            region.notes.reserve(record.payload.len() / 32);
                        }
                        notes += 1;
                        region.notes.push(ImportNote {
                            start_tick,
                            duration_ticks,
                            pitch,
                            velocity,
                        });
                    },
                );
            } else {
                for_each_note_line(record.payload, |_, _, _, _| {
                    notes += 1;
                });
            }
        } else if record.tag == AUDIO_REGION_TAG {
            audio_regions += 1;
            audio_region_records.push(audio_region_record(record, &project_data_path)?);
        } else if record.tag == AUDIO_FILE_TAG {
            audio_files.push(audio_file_record(record, &project_data_path)?);
        } else if record.tag == CHANNEL_STATE_TAG {
            channel_states += 1;
        }
    }

    let paired_all: usize = all_regions.iter().map(|region| region.notes.len()).sum();
    let mut imported_regions: Vec<ImportRegion> = Vec::new();
    let mut out_of_range_regions: Vec<ImportRegion> = Vec::new();
    let mut skipped_empty_regions = 0usize;
    let mut skipped_zero_length_regions = 0usize;
    let mut notes_outside_region = 0usize;
    for region in all_regions {
        if is_internal_region(&region.name) {
            continue;
        }
        if region.length_ticks == LOGIC_REGION_EMPTY_LENGTH {
            skipped_empty_regions += 1;
            continue;
        }
        if region.length_ticks == 0 {
            skipped_zero_length_regions += 1;
            continue;
        }
        if !is_region_length_in_range(region.length_ticks) {
            out_of_range_regions.push(region);
            continue;
        }
        let length = u64::from(region.length_ticks);
        notes_outside_region += region
            .notes
            .iter()
            .filter(|note| note.start_tick >= length)
            .count();
        imported_regions.push(region);
    }

    let unpaired_notes = notes.saturating_sub(paired_all);

    Ok(LogicImport {
        bundle: bundle_name.to_owned(),
        alternative: meta.alternative,
        sample_rate: meta.sample_rate,
        bpm: meta.bpm,
        numerator: meta.numerator,
        denominator: meta.denominator,
        tempo_changes,
        meter_changes,
        unsupported_tempo_meter,
        tracks,
        regions_all,
        internal_regions,
        automation_regions,
        rba_sequences,
        regions: regions_all - internal_regions,
        notes,
        audio_regions,
        audio_region_records,
        audio_files,
        audio_placements,
        channel_states,
        imported_regions,
        skipped_empty_regions,
        skipped_zero_length_regions,
        out_of_range_regions,
        unpaired_notes,
        notes_outside_region,
    })
}

/// 从一条 `AuRg`（落盘 `gRuA`）记录读出名字/对象号/take/长度帧。
fn audio_region_record(record: &RecordView<'_>, path: &Path) -> Result<ImportAudioRegion, String> {
    let name_at = AUDIO_REGION_NAME_PAYLOAD_OFFSET;
    let length_at = name_at
        .checked_add(2)
        .ok_or_else(|| format!("{}: 音频区域名偏移溢出", path.display()))?;
    let length_bytes = record
        .payload
        .get(name_at..length_at)
        .ok_or_else(|| format!("{}: AuRg 载荷短于 +0x4c", path.display()))?;
    let name_len = usize::from(u16::from_le_bytes([length_bytes[0], length_bytes[1]]));
    let name_end = length_at
        .checked_add(name_len)
        .ok_or_else(|| format!("{}: AuRg 名字长度溢出", path.display()))?;
    let raw = record.payload.get(length_at..name_end).ok_or_else(|| {
        format!(
            "{}: AuRg 名字越过载荷（+0x4c + {} > {}）",
            path.display(),
            name_len,
            record.payload.len()
        )
    })?;
    let name = str::from_utf8(raw)
        .map_err(|error| format!("{}: AuRg 名字不是 UTF-8: {error}", path.display()))?;
    let frames_at = AUDIO_REGION_LENGTH_FRAMES_OFFSET;
    let raw_frames = record
        .payload
        .get(frames_at..frames_at + 4)
        .ok_or_else(|| format!("{}: AuRg 载荷短于 +0x1a", path.display()))?;
    let length_frames =
        u32::from_le_bytes([raw_frames[0], raw_frames[1], raw_frames[2], raw_frames[3]]);
    Ok(ImportAudioRegion {
        name: name.to_owned(),
        object: record.object,
        take_index: record.sub >> 16,
        length_frames,
    })
}

/// 从一条 `lFuA`（可读名 `AuFl`）记录读出文件名与 Logic 记录的文件字节数。
fn audio_file_record(record: &RecordView<'_>, path: &Path) -> Result<ImportAudioFile, String> {
    let payload = record.payload;
    if payload.len() < 0x0a {
        return Err(format!("{}: lFuA 载荷短于 +0x0a", path.display()));
    }
    let chars = usize::from(u16::from_le_bytes([payload[0x08], payload[0x09]]));
    let end = 0x0ausize
        .checked_add(
            chars
                .checked_mul(2)
                .ok_or_else(|| format!("{}: lFuA 文件名字节数溢出", path.display()))?,
        )
        .ok_or_else(|| format!("{}: lFuA 文件名偏移溢出", path.display()))?;
    if end > payload.len() {
        return Err(format!(
            "{}: lFuA 文件名越过载荷（+0x0a + {} > {}）",
            path.display(),
            chars * 2,
            payload.len()
        ));
    }
    let units: Vec<u16> = (0..chars)
        .map(|index| {
            let at = 0x0a + index * 2;
            u16::from_le_bytes([payload[at], payload[at + 1]])
        })
        .collect();
    let name = String::from_utf16(&units)
        .map_err(|error| format!("{}: lFuA 文件名不是合法 UTF-16: {error}", path.display()))?;
    let byte_size = le_u32(payload, 0);
    Ok(ImportAudioFile {
        object: record.object,
        name,
        byte_size,
    })
}

/// `karT` 记录里"编排轨对象"的对象号（记录头 +0x08 的 `u32` 小端）。
const LOGIC_ARRANGE_OBJECT: u32 = 0x0004_0000;

/// 一台 demo 的区域名是否是 Logic 的**内部**区域（自动化泳道 / RBA 序列）。
fn is_internal_region(name: &str) -> bool {
    name.ends_with(AUTOMATION_NAME_SUFFIX) || name == RBA_SEQUENCE_NAME
}

/// 从 `qeSM` 载荷读出区域名（`+0x10` 是 `u16` 小端字节数，`+0x12` 起 UTF-8）。
fn region_name<'a>(payload: &'a [u8], path: &Path) -> Result<&'a str, String> {
    let name_at = LOGIC_REGION_NAME_PAYLOAD_OFFSET;
    let length_at = name_at
        .checked_add(2)
        .ok_or_else(|| format!("{}: 区域名偏移溢出", path.display()))?;
    let length_bytes = payload
        .get(name_at..length_at)
        .ok_or_else(|| format!("{}: 区域载荷短于 +0x12", path.display()))?;
    let name_len = usize::from(u16::from_le_bytes([length_bytes[0], length_bytes[1]]));
    let name_end = length_at
        .checked_add(name_len)
        .ok_or_else(|| format!("{}: 区域名长度溢出", path.display()))?;
    let raw = payload.get(length_at..name_end).ok_or_else(|| {
        format!(
            "{}: 区域名越过载荷（+0x12 + {} > {}）",
            path.display(),
            name_len,
            payload.len()
        )
    })?;
    str::from_utf8(raw)
        .map_err(|error| format!("{}: 区域名不是合法 UTF-8: {error}", path.display()))
}

/// 从 `qeSM` 载荷读出**摆放**两个字段：`(起点, 长度)`，单位都是 960 PPQ tick。
fn region_timing(payload: &[u8], path: &Path) -> Result<(u32, u32), String> {
    let name = region_name(payload, path)?;
    let rest = region_rest_start(name.len());
    let start = read_u32(payload, rest, LOGIC_REGION_START_FROM_REST, path, "起点")?;
    let length = read_u32(payload, rest, LOGIC_REGION_LENGTH_FROM_REST, path, "长度")?;
    Ok((start, length))
}

/// 读 `payload[rest + offset..][..4]` 的 `u32` 小端；越界时报出**哪个字段**。
fn read_u32(
    payload: &[u8],
    rest: usize,
    offset: usize,
    path: &Path,
    what: &str,
) -> Result<u32, String> {
    let at = rest
        .checked_add(offset)
        .ok_or_else(|| format!("{}: 区域{what}偏移溢出", path.display()))?;
    let end = at
        .checked_add(4)
        .ok_or_else(|| format!("{}: 区域{what}偏移溢出", path.display()))?;
    let raw = payload.get(at..end).ok_or_else(|| {
        format!(
            "{}: 区域{what}越过载荷（rest {rest:#x} + {offset:#x} + 4 > {}）",
            path.display(),
            payload.len()
        )
    })?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// 一条按 36 字节记录头切出来的记录（只保留本探针用到的字段）。
#[derive(Debug)]
struct RecordView<'a> {
    /// 落盘的四个 tag 字节（可读名要反序）。
    tag: [u8; 4],
    /// 记录头 +0x08 的对象号（`u32` 小端）。
    object: u32,
    /// 记录头 +0x0c 的次级编号（`AuRg` 用它存 take 序号 `<< 16`）。
    sub: u32,
    /// 记录头之后的载荷。
    payload: &'a [u8],
}

/// 按载荷长度走完 `ProjectData` 的记录流，要求**恰好到 EOF**。
fn walk_records(bytes: &[u8]) -> Result<Vec<RecordView<'_>>, String> {
    if bytes.len() < LOGIC_ROOT_HEADER {
        return Err(format!("短于根头 {} 字节", LOGIC_ROOT_HEADER));
    }
    if bytes[..4] != LOGIC_ROOT_MAGIC {
        return Err(format!("根魔数不符: {:02X?}", &bytes[..4]));
    }
    let declared =
        u32::from_le_bytes([bytes[0x10], bytes[0x11], bytes[0x12], bytes[0x13]]) as usize;
    if declared.checked_add(LOGIC_ROOT_HEADER) != Some(bytes.len()) {
        return Err(format!(
            "声明载荷长 {declared} + 根头 {LOGIC_ROOT_HEADER} ≠ 文件长 {}",
            bytes.len()
        ));
    }

    let mut records = Vec::new();
    let mut at = LOGIC_FIRST_RECORD_OFFSET;
    while at < bytes.len() {
        let header_end = at
            .checked_add(LOGIC_RECORD_HEADER)
            .ok_or_else(|| format!("记录头偏移溢出: {at:#x}"))?;
        if header_end > bytes.len() {
            return Err(format!("记录头越过 EOF（偏移 {at:#x}）"));
        }
        let size = u32::from_le_bytes([
            bytes[at + LOGIC_RECORD_SIZE_OFFSET],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 1],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 2],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 3],
        ]) as usize;
        let end = header_end
            .checked_add(size)
            .ok_or_else(|| format!("载荷长度溢出（记录 {at:#x}，长度 {size}）"))?;
        if end > bytes.len() {
            return Err(format!("载荷越过 EOF（记录 {at:#x}，长度 {size}）"));
        }
        let object = u32::from_le_bytes([
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 1],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 2],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 3],
        ]);
        let sub = u32::from_le_bytes([
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 4],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 5],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 6],
            bytes[at + LOGIC_RECORD_CLUSTER_OFFSET + 7],
        ]);
        records.push(RecordView {
            tag: [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]],
            object,
            sub,
            payload: &bytes[header_end..end],
        });
        at = end;
    }
    if at != bytes.len() {
        return Err("记录流没有恰好铺满文件".to_owned());
    }
    Ok(records)
}

/// 本模块用到的 plist 取值子集。
#[derive(Debug, Clone, PartialEq)]
enum PlistValue {
    /// `true` / `false`（marker `0x08` / `0x09`）。
    Bool(bool),
    /// 有符号整数（marker `0x1*`；8 字节按二进制补码解释）。
    Int(i64),
    /// IEEE-754 浮点（marker `0x2*`；4 或 8 字节）。
    Real(f64),
    /// ASCII 或 UTF-16BE 字符串。
    String(String),
    /// 二进制 data（marker `0x4*`）。
    Data(Vec<u8>),
    /// 数组（marker `0xA*`）。
    Array(Vec<PlistValue>),
    /// 字典（marker `0xD*`；键必须是字符串）。
    Dict(BTreeMap<String, PlistValue>),
    /// `null`（marker `0x00`）。
    Null,
}

impl PlistValue {
    /// 取整数；`Int` 之外返回 `None`（不把 real 静默截成 int）。
    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    /// 取浮点；`Int` 精确提升，`Real` 原样（只在这两处需要数值时用）。
    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Real(value) => Some(*value),
            _ => None,
        }
    }

    /// 取字符串。
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// 要求顶层是字典（plist 的根对象）。
    fn as_dict(&self, what: &str) -> Result<&BTreeMap<String, PlistValue>, String> {
        match self {
            Self::Dict(dict) => Ok(dict),
            other => Err(format!("{what} 的根对象不是字典: {other:?}")),
        }
    }
}

/// 读一个 bplist00 文件的根对象。
fn read_plist(path: &Path) -> Result<PlistValue, String> {
    let bytes = fs::read(path).map_err(|error| format!("读 {} 失败: {error}", path.display()))?;
    let plist = BinaryPlist::parse(&bytes)
        .map_err(|error| format!("{} 不是合法的 bplist00: {error}", path.display()))?;
    plist
        .root()
        .map_err(|error| format!("{} 的根对象不合法: {error}", path.display()))
}

/// 从 bplist00 的 trailer/偏移表得到一个对象图。
struct BinaryPlist<'a> {
    /// 原始文件字节。
    bytes: &'a [u8],
    /// 每个对象的绝对偏移。
    offsets: Vec<usize>,
    /// 对象引用的字节宽度（trailer[7]）。
    object_ref_size: usize,
    /// 根对象下标（trailer 的 top object）。
    top: usize,
}

impl<'a> BinaryPlist<'a> {
    /// 解析 trailer 与偏移表；不解析对象内容。
    fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        if bytes.len() < BPLIST_MAGIC.len() + BPLIST_TRAILER_LEN {
            return Err("短于 bplist00 头 + trailer".to_owned());
        }
        if &bytes[..BPLIST_MAGIC.len()] != BPLIST_MAGIC {
            return Err("缺少 bplist00 魔数".to_owned());
        }
        let trailer_at = bytes.len() - BPLIST_TRAILER_LEN;
        let trailer = &bytes[trailer_at..];
        let offset_int_size = usize::from(trailer[6]);
        let object_ref_size = usize::from(trailer[7]);
        if !(1..=8).contains(&offset_int_size) {
            return Err(format!("offset_int_size = {offset_int_size} 不在 1..=8"));
        }
        if !(1..=8).contains(&object_ref_size) {
            return Err(format!("object_ref_size = {object_ref_size} 不在 1..=8"));
        }
        let object_count = usize::try_from(be_uint(&trailer[8..16], 8))
            .map_err(|_| "对象数超出 usize".to_owned())?;
        let top = usize::try_from(be_uint(&trailer[16..24], 8))
            .map_err(|_| "根对象下标超出 usize".to_owned())?;
        let table = usize::try_from(be_uint(&trailer[24..32], 8))
            .map_err(|_| "偏移表位置超出 usize".to_owned())?;
        if object_count == 0 {
            return Err("对象数为 0".to_owned());
        }
        if top >= object_count {
            return Err(format!("根对象下标 {top} >= 对象数 {object_count}"));
        }
        let table_len = object_count
            .checked_mul(offset_int_size)
            .ok_or_else(|| "偏移表长度溢出".to_owned())?;
        let table_end = table
            .checked_add(table_len)
            .ok_or_else(|| "偏移表末尾溢出".to_owned())?;
        if table_end > trailer_at {
            return Err(format!(
                "偏移表末尾 {table_end} 越过 trailer 起点 {trailer_at}"
            ));
        }
        let mut offsets = Vec::with_capacity(object_count);
        for index in 0..object_count {
            let at = table + index * offset_int_size;
            let offset =
                usize::try_from(be_uint(&bytes[at..at + offset_int_size], offset_int_size))
                    .map_err(|_| "对象偏移超出 usize".to_owned())?;
            if offset < BPLIST_MAGIC.len() || offset >= trailer_at {
                return Err(format!("对象 {index} 的偏移 {offset} 越界"));
            }
            offsets.push(offset);
        }
        Ok(Self {
            bytes,
            offsets,
            object_ref_size,
            top,
        })
    }

    /// 解析根对象。
    fn root(&self) -> Result<PlistValue, String> {
        self.object_at(self.top, 0)
    }

    /// 解析一个对象；`depth` 是递归深度护栏。
    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn object_at(&self, index: usize, depth: usize) -> Result<PlistValue, String> {
        if depth > BPLIST_MAX_DEPTH {
            return Err(format!("对象嵌套超过 {BPLIST_MAX_DEPTH} 层"));
        }
        let at = *self
            .offsets
            .get(index)
            .ok_or_else(|| format!("对象下标 {index} 越界"))?;
        let marker = *self
            .bytes
            .get(at)
            .ok_or_else(|| format!("对象 {index} 在偏移 {at} 处越过 EOF"))?;
        let body = at + 1;
        match marker >> 4 {
            0x0 => match marker {
                0x00 => Ok(PlistValue::Null),
                0x08 => Ok(PlistValue::Bool(false)),
                0x09 => Ok(PlistValue::Bool(true)),
                other => Err(format!("未知的简单标记 {other:#04x}")),
            },
            0x1 => {
                let size = 1usize << (marker & 0x0f);
                if size > 8 {
                    return Err(format!("整数宽度 {size} 字节不受支持"));
                }
                let raw = be_uint(self.slice(body, size)?, size);
                Ok(PlistValue::Int(raw as i64))
            }
            0x2 => {
                let size = 1usize << (marker & 0x0f);
                let raw = self.slice(body, size)?;
                match size {
                    4 => Ok(PlistValue::Real(f64::from(f32::from_bits(
                        be_uint(raw, 4) as u32
                    )))),
                    8 => Ok(PlistValue::Real(f64::from_bits(be_uint(raw, 8)))),
                    other => Err(format!("实数宽度 {other} 字节不受支持")),
                }
            }
            0x3 => {
                let size = 1usize << (marker & 0x0f);
                if size != 8 {
                    return Err(format!("日期宽度 {size} 字节不受支持"));
                }
                Ok(PlistValue::Real(f64::from_bits(be_uint(
                    self.slice(body, 8)?,
                    8,
                ))))
            }
            0x4 => {
                let (count, at) = self.length(marker, body)?;
                Ok(PlistValue::Data(self.slice(at, count)?.to_vec()))
            }
            0x5 => {
                let (count, at) = self.length(marker, body)?;
                let raw = self.slice(at, count)?;
                let text = str::from_utf8(raw)
                    .map_err(|error| format!("ASCII 字符串不是合法 UTF-8: {error}"))?;
                Ok(PlistValue::String(text.to_owned()))
            }
            0x6 => {
                let (count, at) = self.length(marker, body)?;
                let bytes = self.slice(at, count.saturating_mul(2))?;
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                    .collect();
                let text = String::from_utf16(&units)
                    .map_err(|error| format!("UTF-16 字符串非法: {error}"))?;
                Ok(PlistValue::String(text))
            }
            0xA => {
                let (count, at) = self.length(marker, body)?;
                let refs = self.slice(at, count.saturating_mul(self.object_ref_size))?;
                let mut items = Vec::with_capacity(count);
                for index in 0..count {
                    let child = be_uint(&refs[index * self.object_ref_size..], self.object_ref_size)
                        as usize;
                    items.push(self.object_at(child, depth + 1)?);
                }
                Ok(PlistValue::Array(items))
            }
            0xD => {
                let (count, at) = self.length(marker, body)?;
                let ref_bytes = count
                    .checked_mul(self.object_ref_size)
                    .and_then(|value| value.checked_mul(2))
                    .ok_or_else(|| "字典引用表长度溢出".to_owned())?;
                let refs = self.slice(at, ref_bytes)?;
                let mut dict = BTreeMap::new();
                for index in 0..count {
                    let key_ref =
                        be_uint(&refs[index * self.object_ref_size..], self.object_ref_size)
                            as usize;
                    let value_ref = be_uint(
                        &refs[(count + index) * self.object_ref_size..],
                        self.object_ref_size,
                    ) as usize;
                    let key = match self.object_at(key_ref, depth + 1)? {
                        PlistValue::String(key) => key,
                        other => {
                            return Err(format!("字典键不是字符串: {other:?}"));
                        }
                    };
                    let value = self.object_at(value_ref, depth + 1)?;
                    if dict.insert(key.clone(), value).is_some() {
                        return Err(format!("字典键重复: {key}"));
                    }
                }
                Ok(PlistValue::Dict(dict))
            }
            other => Err(format!("未知的 plist 标记族 {other:#x}")),
        }
    }

    /// 读一个对象的"长度"：低半字节 ≠ `0xF` 时就是它；否则后面跟一个整型对象。
    fn length(&self, marker: u8, at: usize) -> Result<(usize, usize), String> {
        let info = usize::from(marker & 0x0f);
        if info != 0x0f {
            return Ok((info, at));
        }
        let int_marker = *self
            .bytes
            .get(at)
            .ok_or_else(|| "扩展长度越过 EOF".to_owned())?;
        if int_marker >> 4 != 0x1 {
            return Err(format!("扩展长度的前缀不是整数: {int_marker:#04x}"));
        }
        let size = 1usize << (int_marker & 0x0f);
        if size > 8 {
            return Err(format!("扩展长度整数宽度 {size} 字节不受支持"));
        }
        let raw = be_uint(self.slice(at + 1, size)?, size);
        let count = usize::try_from(raw).map_err(|_| "长度超出 usize".to_owned())?;
        Ok((count, at + 1 + size))
    }

    /// 按绝对偏移取一段字节，越界即错误。
    fn slice(&self, at: usize, len: usize) -> Result<&'a [u8], String> {
        let end = at
            .checked_add(len)
            .ok_or_else(|| "对象范围溢出".to_owned())?;
        self.bytes
            .get(at..end)
            .ok_or_else(|| format!("对象范围 {at}..{end} 越过 EOF"))
    }
}

/// 大端无符号整数（bplist00 的偏移/计数都是大端）。
fn be_uint(bytes: &[u8], size: usize) -> u64 {
    let mut value = 0u64;
    for byte in bytes.iter().take(size) {
        value = (value << 8) | u64::from(*byte);
    }
    value
}

/// 取字典里的必需键；缺失时报出**是哪个文件**的哪个键。
fn required<'a>(
    dict: &'a BTreeMap<String, PlistValue>,
    key: &str,
    path: &Path,
) -> Result<&'a PlistValue, String> {
    dict.get(key)
        .ok_or_else(|| format!("{}: 缺少必需键 {key}", path.display()))
}
