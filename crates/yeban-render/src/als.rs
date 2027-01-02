//! 实验性 Ableton Live Set (`.als`) 导出 [ARCH-FMT-002] [ROAD-M4-007]。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use yeban_model::{
    ClipContent, ClipPlacement, EntityId, MidiNote, PPQ, RoutingKind, TrackKind, TrackV3,
    YebanProjectV1,
};

/// Gzip 成员头的两个魔数字节（RFC 1952 的 `ID1` / `ID2`）。
pub const ALS_GZIP_MAGIC: [u8; 2] = [0x1F, 0x8B];

/// `.als` 文档的 XML 声明（文档一律 UTF-8）。
pub const ALS_XML_DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

/// 写进 `<Ableton>` 根元素的 `MajorVersion`。
pub const ABLETON_MAJOR_VERSION: u8 = 5;

/// 写进 `<Ableton>` 根元素的 `MinorVersion`（目标子集 = Live 11/12）。
pub const ABLETON_MINOR_VERSION: &str = "11.0";

/// 写进 `<Ableton>` 根元素的 `SchemaChangeCount`。
pub const ABLETON_SCHEMA_CHANGE_COUNT: u8 = 3;

/// 一拍等于多少 tick（= `yeban_model::PPQ` 的 960）。
pub const TICKS_PER_BEAT: u64 = PPQ;

/// `未映射:` —— 该构造在产出的 XML 里没有任何表示（被丢掉或被近似替代）。
pub const LOSS_UNMAPPED_PREFIX: &str = "未映射:";

/// `非等价:` —— 该构造有表示, 但等价性未经证实（词汇表 / 参数曲线未对账）。
pub const LOSS_NOT_EQUIVALENT_PREFIX: &str = "非等价:";

/// 每一次导出都会记录的那条"元素词汇表未对账"警告的 `reason` 文本（`[ARCH-FMT-002]`）。
pub const ELEMENT_VOCABULARY_CAVEAT: &str = concat!(
    "非等价: 元素词汇表 —— 本模块的 .als 元素名/属性名是公开 .als 形态的最小重构",
    "（`find . -name '*.als'` 在本仓库命中 0, 无参考文件可对账）, ",
    "因此不声称产物可被 Live 11/12 直接打开；",
    "涉及的元素族：Tracks/MidiTrack/AudioTrack/ReturnTrack/MasterTrack、",
    "ArrangerAutomation/Events/MidiClip/AudioClip、Notes/KeyTracks/KeyTrack/MidiNoteEvent、",
    "MixerDevice/Volume/Pan/Speaker、Scenes/Scene、Locators/Locator"
);

/// 一条"无法等价映射"的记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlsLoss {
    /// 被降级的夜半实体的**稳定文本寻址**（与 XML 里的 `yeban-loss` 注释逐字一致）。
    pub entity: String,
    /// 人话解释。**前缀**是机器可读的两分法：`未映射:` 或 `非等价:`（见模块头）。
    pub reason: String,
    /// `true` = 该构造唯一可能的等价映射是"音频冻结 (Audio Freeze)"。
    pub bounced_to_audio: bool,
}

/// 一条**已真实烘焙**到 sidecar WAV 的音轨（T-FIX-2005091）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakedTrackAudio {
    /// 被烘焙的音轨身份。
    pub track_id: EntityId,
    /// 相对 `.als` 的 sidecar 路径（如 `set.als.baked/0001.Lead.wav`）。
    pub relative_path: String,
    /// 这条烘焙音频覆盖的时长（tick，写到 `<AudioClip Duration>`）。
    pub duration_ticks: u64,
}

/// 导出的产物：Gzip 字节 + 损失表 + 映射计数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlsExport {
    /// Gzip 压缩后的 XML —— 即 `.als` 文件字节。
    pub bytes: Vec<u8>,
    /// 映射损失表。对任何含未映射构造的工程都非空（且从不静默为空）。
    pub losses: Vec<AlsLoss>,
    /// 写进 XML 的音轨条数（含 Master）。
    pub mapped_tracks: usize,
    /// 写进 XML 的片段条数（= 成功映射的摆放数）。
    pub mapped_clips: usize,
    /// 写进 XML 的音符事件数。
    pub mapped_notes: usize,
}

/// 未压缩的中间产物。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlsDocument {
    /// 完整的 `LiveSet` XML 文本。
    pub xml: String,
    /// 映射损失表（与 [`AlsExport::losses`] 同一份实现产物）。
    pub losses: Vec<AlsLoss>,
    /// 同 [`AlsExport::mapped_tracks`]。
    pub mapped_tracks: usize,
    /// 同 [`AlsExport::mapped_clips`]。
    pub mapped_clips: usize,
    /// 同 [`AlsExport::mapped_notes`]。
    pub mapped_notes: usize,
}

/// 导出失败的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlsExportError {
    /// Gzip 封装失败（写入内存缓冲对内核无 I/O, 只可能来自压缩器自身）。
    Gzip(String),
}

impl fmt::Display for AlsExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gzip(message) => write!(f, "Gzip 封装失败: {message}"),
        }
    }
}

impl std::error::Error for AlsExportError {}

/// 把工程导出为 `.als` 字节, 并**同时**返回映射损失表。
pub fn export_project(project: &YebanProjectV1) -> Result<AlsExport, AlsExportError> {
    export_project_with_baked(project, &[])
}

/// 同 [`export_project`]，但把**已烘焙好的分轨音频**注入映射（T-FIX-2005091）。
pub fn export_project_with_baked(
    project: &YebanProjectV1,
    baked: &[BakedTrackAudio],
) -> Result<AlsExport, AlsExportError> {
    let document = build_live_set_xml_with_baked(project, baked);
    let bytes = gzip(document.xml.as_bytes())?;
    Ok(AlsExport {
        bytes,
        losses: document.losses,
        mapped_tracks: document.mapped_tracks,
        mapped_clips: document.mapped_clips,
        mapped_notes: document.mapped_notes,
    })
}

/// 把工程映射成 `LiveSet` XML（未压缩）与映射损失表。
#[must_use]
pub fn build_live_set_xml(project: &YebanProjectV1) -> AlsDocument {
    build_live_set_xml_with_baked(project, &[])
}

/// 同 [`build_live_set_xml`]，带烘焙音频注入（见 [`export_project_with_baked`]）。
#[must_use]
pub fn build_live_set_xml_with_baked(
    project: &YebanProjectV1,
    baked: &[BakedTrackAudio],
) -> AlsDocument {
    let estimated_notes: usize = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values())
        .filter_map(|placement| project.clip_pool.get(&placement.clip_id))
        .filter_map(|entry| entry.content.notes())
        .map(BTreeMap::len)
        .sum();
    let mut builder = AlsBuilder {
        baked: baked
            .iter()
            .map(|audio| (audio.track_id, audio.clone()))
            .collect(),
        out: String::with_capacity(4096usize.saturating_add(estimated_notes.saturating_mul(84))),
        ..AlsBuilder::default()
    };

    builder.out.push_str(ALS_XML_DECLARATION);
    builder.out.push('\n');
    builder.comment(&format!(
        "yeban-project id=\"{}\" writer=\"{}\" schema-version=\"{}\" feature=\"experimental-als-export\"",
        project.id.to_canonical_string(),
        project.writer_version,
        project.schema_version
    ));

    let opening = format!(
        r#"<Ableton MajorVersion="{ABLETON_MAJOR_VERSION}" MinorVersion="{ABLETON_MINOR_VERSION}" SchemaChangeCount="{ABLETON_SCHEMA_CHANGE_COUNT}" Creator="Yeban" Revision="1">"#
    );
    builder.open_with(&opening);
    builder.open("LiveSet");

    let title = project.title.clone();
    builder.leaf("Name", &title);
    let tempo = num(project.bpm);
    builder.leaf("Tempo", &tempo);
    let numerator = project.time_signature.numerator.to_string();
    let denominator = project.time_signature.denominator.to_string();
    builder.event(
        "TimeSignature",
        &[("Numerator", &numerator), ("Denominator", &denominator)],
    );

    builder.write_project_losses(project);
    builder.write_scenes(project);
    builder.write_locators(project);

    builder.open("Tracks");
    for (track_id, track) in &project.tracks {
        if track.kind != TrackKind::Master {
            builder.write_channel_track(project, *track_id, track);
        }
    }
    builder.close("Tracks");
    for (track_id, track) in &project.tracks {
        if track.kind == TrackKind::Master {
            builder.write_channel_track(project, *track_id, track);
        }
    }

    builder.close("LiveSet");
    builder.close("Ableton");

    AlsDocument {
        xml: builder.out,
        losses: builder.losses,
        mapped_tracks: builder.mapped_tracks,
        mapped_clips: builder.mapped_clips,
        mapped_notes: builder.mapped_notes,
    }
}

/// Gzip 封装。头部 `mtime` 显式钉为 `0`（不写入时间戳 ⇒ 可复现）。
fn gzip(xml: &[u8]) -> Result<Vec<u8>, AlsExportError> {
    use std::io::Write as _;

    let mut encoder: GzEncoder<Vec<u8>> = GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::default());
    encoder
        .write_all(xml)
        .map_err(|error| AlsExportError::Gzip(error.to_string()))?;
    encoder
        .finish()
        .map_err(|error| AlsExportError::Gzip(error.to_string()))
}

/// tick → 拍的文本（960 tick = 1 拍）。
fn beats(ticks: u64) -> String {
    num(ticks as f64 / TICKS_PER_BEAT as f64)
}

/// `f64` → 最短往返文本（不引入任何本地化/分组）。
fn num(value: f64) -> String {
    format!("{value}")
}

/// XML 属性值转义（直接写入 `out`，零临时分配）。
fn push_escaped_attr(out: &mut String, value: &str) {
    let bytes = value.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        if start < idx {
            out.push_str(&value[start..idx]);
        }
        out.push_str(replacement);
        start = idx + 1;
    }
    if start < value.len() {
        out.push_str(&value[start..]);
    }
}

/// XML 注释体：只禁连续 `--`，单遍线性扫描直接写入 `out`（零临时分配）。
fn push_comment_body(out: &mut String, value: &str) {
    let bytes = value.as_bytes();
    let mut start = 0usize;
    let mut prev_hyphen = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-' {
            if prev_hyphen {
                if start < idx {
                    out.push_str(&value[start..idx]);
                }
                out.push(' ');
                start = idx;
            }
            prev_hyphen = true;
        } else {
            prev_hyphen = false;
        }
    }
    if start < value.len() {
        out.push_str(&value[start..]);
    }
}

#[cfg(test)]
fn comment_body(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    push_comment_body(&mut out, value);
    out
}

/// 逐行拼 XML 的小工具（缩进 + 损失表 + 身份编号，直写 `out` 零临时行分配）。
#[derive(Default)]
struct AlsBuilder {
    /// task_id -> 已烘焙 sidecar（空 = 没有任何烘焙；设备损失据此如实分段）。
    baked: std::collections::BTreeMap<EntityId, BakedTrackAudio>,
    out: String,
    losses: Vec<AlsLoss>,
    depth: usize,
    next_id: u32,
    mapped_tracks: usize,
    mapped_clips: usize,
    mapped_notes: usize,
}

impl AlsBuilder {
    /// 下一个 XML 身份编号（`.als` 的 `Id` 属性要求工程内唯一）。
    fn next_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    #[inline]
    fn push_indent(&mut self) {
        const SPACES: &str = "                                ";
        let mut remaining = self.depth.saturating_mul(2);
        while remaining >= SPACES.len() {
            self.out.push_str(SPACES);
            remaining -= SPACES.len();
        }
        if remaining > 0 {
            self.out.push_str(&SPACES[..remaining]);
        }
    }

    fn line(&mut self, text: &str) {
        self.push_indent();
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// 打开一个**无属性**的元素：`open("Tracks")` ⇒ `<Tracks>`。
    fn open(&mut self, tag: &str) {
        self.push_indent();
        self.out.push('<');
        self.out.push_str(tag);
        self.out.push_str(">\n");
        self.depth = self.depth.saturating_add(1);
    }

    /// 打开一个**带属性**的元素（开标签文本由调用方拼好，必须自带尖括号）。
    fn open_with(&mut self, opening: &str) {
        debug_assert!(opening.starts_with('<') && opening.ends_with('>'));
        self.line(opening);
        self.depth = self.depth.saturating_add(1);
    }

    fn close(&mut self, tag: &str) {
        self.depth = self.depth.saturating_sub(1);
        self.push_indent();
        self.out.push_str("</");
        self.out.push_str(tag);
        self.out.push_str(">\n");
    }

    /// 自闭合元素 + 属性表（直写 `self.out`，零临时 `String` 分配）。
    fn event(&mut self, tag: &str, attrs: &[(&str, &str)]) {
        self.push_indent();
        self.out.push('<');
        self.out.push_str(tag);
        for &(name, value) in attrs {
            self.out.push(' ');
            self.out.push_str(name);
            self.out.push_str("=\"");
            push_escaped_attr(&mut self.out, value);
            self.out.push('"');
        }
        self.out.push_str("/>\n");
    }

    /// `<tag Value="..."/>` 形状的叶子元素。
    fn leaf(&mut self, tag: &str, value: &str) {
        self.event(tag, &[("Value", value)]);
    }

    fn name_block(&mut self, name: &str) {
        self.open("Name");
        self.leaf("EffectiveName", name);
        self.leaf("UserName", name);
        self.close("Name");
    }

    /// `<!-- ... -->`（注释体里的 `--` 会被拆开, 保证良构）。
    fn comment(&mut self, text: &str) {
        self.push_indent();
        self.out.push_str("<!-- ");
        push_comment_body(&mut self.out, text);
        self.out.push_str(" -->\n");
    }

    /// **记录一条损失**: 同时进损失表, 并在当前位置写一条 `yeban-loss` 注释。
    fn loss(&mut self, entity: String, reason: String, bounced_to_audio: bool) {
        let bounced = if bounced_to_audio { "true" } else { "false" };
        let mut comment = String::with_capacity(entity.len() + reason.len() + 64);
        comment.push_str("yeban-loss entity=\"");
        push_escaped_attr(&mut comment, &entity);
        comment.push_str("\" bounced-to-audio=\"");
        comment.push_str(bounced);
        comment.push_str("\" reason=\"");
        push_escaped_attr(&mut comment, &reason);
        comment.push('"');
        self.comment(&comment);
        self.losses.push(AlsLoss {
            entity,
            reason,
            bounced_to_audio,
        });
    }

    fn project_entity(project: &YebanProjectV1) -> String {
        format!("project:{}", project.id.to_canonical_string())
    }

    /// 工程级降级项（顺序固定 ⇒ 损失表顺序确定）。
    fn write_project_losses(&mut self, project: &YebanProjectV1) {
        let entity = Self::project_entity(project);

        for (&tick, &bpm) in &project.tempo_map {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 速度变化点 tick={tick} ⇒ {bpm} BPM —— LiveSet \
                     子集只写全局 `<Tempo>`（工程 bpm {}），多速度事件没有已对账的承载形态",
                    project.bpm
                ),
                false,
            );
        }
        for (&tick, signature) in &project.time_signature_map {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 拍号变化点 tick={tick} ⇒ {}/{} —— LiveSet \
                     子集只写全局 `<TimeSignature>`（工程拍号 {}/{}），多拍号事件没有已对账的承载形态",
                    signature.numerator,
                    signature.denominator,
                    project.time_signature.numerator,
                    project.time_signature.denominator
                ),
                false,
            );
        }

        if project.tracks.values().any(|track| track.volume_db != 0.0) {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 通道条音量 —— Live 的 Volume/Manual 归一化曲线\
                     不在仓库内（无参考 .als 可对账）, 本切片写入线性幅度 `10^(dB/20)`\
                     （`crate::render::db_to_linear` 的结果）, 与 Live 的取值口径未对账"
                ),
                false,
            );
        }

        self.loss(entity.clone(), ELEMENT_VOCABULARY_CAVEAT.to_owned(), false);

        let config = &project.audio_config;
        self.loss(
            entity.clone(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 工程音频配置（sample_rate={:?} / block_size={:?} / \
                 bit_depth={:?} / pan_law={:?}）不写入本子集",
                config.sample_rate, config.block_size, config.bit_depth, config.pan_law
            ),
            false,
        );

        self.loss(
            entity.clone(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 工程元数据（description / created_at_unix_ms={} / \
                 modified_at_unix_ms={} / {} 个标签）与 author 不写入本子集",
                project.metadata.created_at_unix_ms,
                // T-FIX-2019933：0 是「未记录」而非有效时间戳，不冒充导出。
                if project.metadata.modified_at_unix_ms == 0 {
                    "未记录".to_owned()
                } else {
                    project.metadata.modified_at_unix_ms.to_string()
                },
                project.metadata.tags.len()
            ),
            false,
        );

        self.loss(
            entity.clone(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 传输配置（metronome_enabled={} / count_in_bars={} / \
                 launch_quantization={:?}）不写入本子集",
                project.transport.metronome_enabled,
                project.transport.count_in_bars,
                project.transport.launch_quantization
            ),
            false,
        );

        if !project.sections.is_empty() {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 段落区间终点 —— Locator 只有起点, {} 个段落的 \
                     `end_tick` 未导出（下一段落的起点即上一段的终点）",
                    project.sections.len()
                ),
                false,
            );
        }

        // 播放标记不进 ALS：Locator 只承载段落起点，标记逐条计损（T-FIX-2019834）。
        for marker in &project.markers {
            self.loss(
                format!(
                    "marker:{}#{}",
                    marker.label,
                    marker.id.to_canonical_string()
                ),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 播放标记 tick={} 未导出 —— Locator 只承载段落起点, \
                     播放标记在本子集里没有对应物",
                    marker.tick
                ),
                false,
            );
        }

        if project_uses_note_probability(project) {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 工程 rng_seed={} —— 它决定 probability 的触发判定\
                     （[MODEL-AST-005]）, Live 侧无对应物, 未写入本子集",
                    project.rng_seed
                ),
                false,
            );
        }

        for edge in project.routing_graph.edges.values() {
            let direct = edge.gain_db.is_none()
                && edge.destination_node == project.master_bus_track_id
                && matches!(
                    edge.kind,
                    RoutingKind::TrackToBus | RoutingKind::BusToMaster
                );
            if direct {
                continue;
            }
            let source = edge.source_node.to_canonical_string();
            let destination = edge.destination_node.to_canonical_string();
            let reason = match edge.kind {
                RoutingKind::SendToAux => format!(
                    "{LOSS_UNMAPPED_PREFIX} 发送→辅助返回（{source} → {destination}, \
                     发送增益 {:?} dB）：本切片只映射直达主总线的立体声输出",
                    edge.gain_db
                ),
                RoutingKind::Sidechain => format!(
                    "{LOSS_UNMAPPED_PREFIX} 侧链边（{source} → {destination}）无法在 Live 子集里\
                     表达, 降级为直线立体声输出"
                ),
                RoutingKind::TrackToBus | RoutingKind::BusToMaster => format!(
                    "{LOSS_UNMAPPED_PREFIX} 非直线路由边（{source} → {destination}, \
                     类型 {:?}, 增益 {:?} dB）：本切片只映射直达主总线的无增益边",
                    edge.kind, edge.gain_db
                ),
            };
            self.loss(
                format!("routing-edge:{}", edge.id.to_canonical_string()),
                reason,
                false,
            );
        }

        for (hash, asset) in &project.assets {
            self.loss(
                format!("asset:{}", hash.as_str()),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} CAS 资产未打包到导出目录 —— 资产字节不在工程文档里, \
                     片段只写相对路径 `assets/{}`（原路径 {}, {} 字节, 许可 {}）",
                    hash.as_str(),
                    asset.original_path,
                    asset.byte_len,
                    asset.license
                ),
                false,
            );
        }

        let referenced: BTreeSet<EntityId> = project
            .tracks
            .values()
            .flat_map(|track| track.clips.values().map(|placement| placement.clip_id))
            .collect();
        for entry in project.clip_pool.values() {
            if referenced.contains(&entry.id) {
                continue;
            }
            self.loss(
                format!("clip:{}#{}", entry.name, entry.id.to_canonical_string()),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 片段池条目没有任何时间轴摆放引用它（池里 {}/{} 条\
                     被引用）⇒ 不导出",
                    referenced.len(),
                    project.clip_pool.len()
                ),
                false,
            );
        }
    }

    fn write_scenes(&mut self, project: &YebanProjectV1) {
        self.open("Scenes");
        for scene in project.scenes.values() {
            let scene_id = self.next_id();
            let opening = format!(r#"<Scene Id="{scene_id}">"#);
            self.open_with(&opening);
            self.name_block(&scene.name);
            let tempo = scene.tempo.unwrap_or(project.bpm);
            let tempo_text = num(tempo);
            self.leaf("Tempo", &tempo_text);
            if let Some(color) = &scene.color {
                self.loss(
                    format!("scene:{}#{}", scene.name, scene.id.to_canonical_string()),
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 场景色标 {color} 未导出（Live 的颜色整数编码\
                         不在仓库内）"
                    ),
                    false,
                );
            }
            if let Some(scene_tempo) = scene.tempo
                && (scene_tempo - project.bpm).abs() > f64::EPSILON
            {
                self.loss(
                    format!("scene:{}#{}", scene.name, scene.id.to_canonical_string()),
                    format!(
                        "{LOSS_NOT_EQUIVALENT_PREFIX} 场景独立速度 {scene_tempo}（工程 bpm 是 \
                         {}）写进了 `<Scene><Tempo>`, 但该元素的形状未对账",
                        project.bpm
                    ),
                    false,
                );
            }
            self.close("Scene");
        }
        self.close("Scenes");
    }

    fn write_locators(&mut self, project: &YebanProjectV1) {
        self.open("Locators");
        for section in project.sections.values() {
            let locator_id = self.next_id();
            let opening = format!(r#"<Locator Id="{locator_id}">"#);
            self.open_with(&opening);
            self.name_block(&section.name);
            let time = beats(section.start_tick);
            self.leaf("Time", &time);
            if let Some(color) = &section.color {
                self.loss(
                    format!(
                        "section:{}#{}",
                        section.name,
                        section.id.to_canonical_string()
                    ),
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 段落色标 {color} 未导出（Live 的颜色整数编码\
                         不在仓库内）"
                    ),
                    false,
                );
            }
            self.close("Locator");
        }
        self.close("Locators");
    }

    fn write_channel_track(
        &mut self,
        project: &YebanProjectV1,
        track_id: EntityId,
        track: &TrackV3,
    ) {
        let tag = match track.kind {
            TrackKind::Midi => "MidiTrack",
            TrackKind::Audio => "AudioTrack",
            TrackKind::AuxReturn => "ReturnTrack",
            TrackKind::Master => "MasterTrack",
        };
        self.mapped_tracks += 1;
        let xml_id = self.next_id();
        let opening = format!(r#"<{tag} Id="{xml_id}">"#);
        self.open_with(&opening);
        let track_entity = format!("track:{}#{}", track.name, track_id.to_canonical_string());
        self.name_block(&track.name);
        self.write_mixer(track);
        self.write_track_losses(&track_entity, track);
        let baked = self.baked.get(&track_id).cloned();
        self.write_device_chain(&track_entity, track, baked.as_ref());
        self.write_clips(project, track, baked.as_ref());
        self.close(tag);
    }

    fn write_mixer(&mut self, track: &TrackV3) {
        self.open("MixerDevice");
        self.open("Volume");
        let gain = crate::render::db_to_linear(track.volume_db).to_string();
        self.leaf("Manual", &gain);
        self.close("Volume");
        self.open("Pan");
        let pan = num(f64::from(track.pan));
        self.leaf("Manual", &pan);
        self.close("Pan");
        self.open("Speaker");
        let active = if track.mute { "false" } else { "true" };
        self.leaf("Manual", active);
        self.close("Speaker");
        self.close("MixerDevice");
    }

    fn write_track_losses(&mut self, track_entity: &str, track: &TrackV3) {
        if let Some(folder) = track.folder_id {
            self.loss(
                track_entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 折叠文件夹归属 folder_id={}（界面语义, Live 侧无对应物）",
                    folder.to_canonical_string()
                ),
                false,
            );
        }
        if let Some(color) = &track.color {
            self.loss(
                track_entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 音轨色标 {color} 未导出（Live 的颜色整数编码\
                     不在仓库内）"
                ),
                false,
            );
        }
        if track.solo {
            self.loss(
                track_entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 独奏标志 solo=true 未导出 —— Live 的 Solo 元素形状\
                     未在仓库内核实, 本切片不凭空发明它"
                ),
                false,
            );
        }
        if track.solo_safe {
            self.loss(
                track_entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 独奏安全 solo_safe=true 未导出（Live 子集里没有\
                     对应开关）"
                ),
                false,
            );
        }
        for (target, lane) in &track.automation_lanes {
            let label = automation_target_label(target);
            self.loss(
                format!("automation:{label}#{track_entity}"),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 自动化泳道 {label}（{} 个点, 读开关={}, \
                     写模式={:?}）未导出 —— 本切片不写 Live 的自动化包络",
                    lane.points.len(),
                    lane.read_enabled,
                    lane.write_mode
                ),
                false,
            );
        }
    }

    fn write_device_chain(
        &mut self,
        track_entity: &str,
        track: &TrackV3,
        baked: Option<&BakedTrackAudio>,
    ) {
        if track.devices.is_empty() && track.macros.is_empty() {
            return;
        }
        self.open("DeviceChain");
        for device in &track.devices {
            let device_entity =
                format!("device:{}#{}", device.name, device.id.to_canonical_string());
            let (reason, bounced) = if let Some(bake) = baked {
                (
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 设备 `{}`（{:?}）没有 Live 原生等价物 ⇒ 兜底\
                         为音频冻结 (Audio Freeze)，已烘焙到 sidecar `{}`（含 {} 个参数,\
                         bypassed={}）",
                        device.name,
                        device.kind,
                        bake.relative_path,
                        device.params.len(),
                        device.bypassed
                    ),
                    true,
                )
            } else {
                (
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 设备 `{}`（{:?}）没有 Live 原生等价物 ⇒ 兜底\
                         为音频冻结 (Audio Freeze)，但**本切片未烘焙**（调用层没有产出 sidecar\
                         文件；含 {} 个参数, bypassed={}）",
                        device.name,
                        device.kind,
                        device.params.len(),
                        device.bypassed
                    ),
                    false,
                )
            };
            self.loss(device_entity.clone(), reason, bounced);
            if device.latency_samples != 0 {
                self.loss(
                    device_entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} ARCH-PDC-001 设备延迟 {} 采样点未导出\
                         （Live 子集无设备延迟申报位）",
                        device.latency_samples
                    ),
                    false,
                );
            }
        }
        for macro_parameter in &track.macros {
            self.loss(
                format!("macro:{}#{track_entity}", macro_parameter.name),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 宏 `{}`（值 {}, {} 条映射）未导出 —— Live 的 \
                     Macro/Rack 映射不在本子集内",
                    macro_parameter.name,
                    macro_parameter.value,
                    macro_parameter.mappings.len()
                ),
                false,
            );
        }
        self.close("DeviceChain");
    }

    fn write_clips(
        &mut self,
        project: &YebanProjectV1,
        track: &TrackV3,
        baked: Option<&BakedTrackAudio>,
    ) {
        self.open("ArrangerAutomation");
        self.open("Events");
        if let Some(bake) = baked {
            self.write_baked_clip(bake);
        }
        for placement in track.clips.values() {
            self.write_placement(project, placement);
        }
        self.close("Events");
        self.close("ArrangerAutomation");
    }

    fn write_placement(&mut self, project: &YebanProjectV1, placement: &ClipPlacement) {
        let placement_entity = format!("clip-placement:{}", placement.id.to_canonical_string());
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            self.loss(
                placement_entity,
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 摆放指向的片段池条目 {} 不存在（悬挂引用）⇒ 该摆放\
                     不导出",
                    placement.clip_id.to_canonical_string()
                ),
                false,
            );
            return;
        };

        let start = beats(placement.start_tick);
        let duration = beats(placement.duration_ticks);
        let clip_entity = format!("clip:{}#{}", entry.name, entry.id.to_canonical_string());
        let xml_id = self.next_id();

        match &entry.content {
            ClipContent::Midi { notes } => {
                self.mapped_clips += 1;
                let opening =
                    format!(r#"<MidiClip Id="{xml_id}" Time="{start}" Duration="{duration}">"#);
                self.open_with(&opening);
                self.name_block(&entry.name);
                self.write_notes(&clip_entity, notes);
                self.close("MidiClip");
            }
            ClipContent::Audio { asset, gain_db, .. } => {
                self.mapped_clips += 1;
                let opening =
                    format!(r#"<AudioClip Id="{xml_id}" Time="{start}" Duration="{duration}">"#);
                self.open_with(&opening);
                self.name_block(&entry.name);
                self.open("FileRef");
                let relative = format!("assets/{}", asset.as_str());
                self.leaf("RelativePath", &relative);
                self.close("FileRef");
                self.loss(
                    clip_entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 音频片段增益 {gain_db} dB 未导出 —— Live 的\
                         片段增益元素形状未在仓库内核实, 本切片不凭空发明它"
                    ),
                    false,
                );
                self.close("AudioClip");
            }
        }

        if placement.solo {
            self.loss(
                placement_entity.clone(),
                format!("{LOSS_UNMAPPED_PREFIX} 独奏摆放标记 solo=true 未导出（Live 的片段独奏元素形状未在仓库内核实）"),
                false,
            );
        }
        if placement.muted {
            self.loss(
                placement_entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 静音摆放标记 muted=true 未导出（Live 的片段禁用\
                     元素形状未在仓库内核实）"
                ),
                false,
            );
        }
        let loop_config = placement.loop_config;
        let loop_covers_placement =
            loop_config.start_tick == 0 && loop_config.end_tick == placement.duration_ticks;
        if loop_config.enabled && !loop_covers_placement {
            self.loss(
                placement_entity,
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 循环区间 {}..{} tick 与摆放跨度 0..{} tick 不同 ⇒ \
                     Live 的 Loop 元素不在本切片子集内, 重复播放会丢",
                    loop_config.start_tick, loop_config.end_tick, placement.duration_ticks
                ),
                false,
            );
        }
    }

    /// 已烘焙音频在 Live 侧的落点：该轨 `ArrangerAutomation` 下一条从 0 起的
    fn write_baked_clip(&mut self, bake: &BakedTrackAudio) {
        let duration = beats(bake.duration_ticks);
        let xml_id = self.next_id();
        let opening = format!(r#"<AudioClip Id="{xml_id}" Time="0" Duration="{duration}">"#);
        self.open_with(&opening);
        self.name_block("Baked audio (Audio Freeze)");
        self.open("FileRef");
        self.leaf("RelativePath", &bake.relative_path);
        self.close("FileRef");
        self.close("AudioClip");
        self.mapped_clips += 1;
    }

    fn write_notes(&mut self, clip_entity: &str, notes: &BTreeMap<EntityId, MidiNote>) {
        use std::fmt::Write as _;

        let mut by_pitch: [Vec<&MidiNote>; 128] = std::array::from_fn(|_| Vec::new());
        let mut overflow: BTreeMap<u8, Vec<&MidiNote>> = BTreeMap::new();
        for note in notes.values() {
            if let Some(bucket) = by_pitch.get_mut(usize::from(note.pitch)) {
                bucket.push(note);
            } else {
                overflow.entry(note.pitch).or_default().push(note);
            }
        }

        let write_pitch_bucket = |builder: &mut Self, pitch: u8, mut events: Vec<&MidiNote>| {
            events.sort_unstable_by(|left, right| {
                left.start_tick
                    .cmp(&right.start_tick)
                    .then_with(|| left.id.cmp(&right.id))
            });
            builder.push_indent();
            let _ = writeln!(builder.out, r#"<KeyTrack MidiKey="{pitch}">"#);
            builder.depth = builder.depth.saturating_add(1);
            for note in events {
                builder.mapped_notes += 1;
                let time = note.start_tick as f64 / TICKS_PER_BEAT as f64;
                let duration = note.duration_ticks as f64 / TICKS_PER_BEAT as f64;
                builder.push_indent();
                let _ = writeln!(
                    builder.out,
                    r#"<MidiNoteEvent Time="{time}" Duration="{duration}" Velocity="{}"/>"#,
                    note.velocity
                );
            }
            builder.close("KeyTrack");
        };

        self.open("Notes");
        self.open("KeyTracks");
        for (pitch, events) in by_pitch.into_iter().enumerate() {
            if !events.is_empty() {
                write_pitch_bucket(self, pitch as u8, events);
            }
        }
        for (pitch, events) in overflow {
            write_pitch_bucket(self, pitch, events);
        }
        self.close("KeyTracks");
        self.close("Notes");

        let attributes = unsupported_note_attributes(notes);
        if !attributes.is_empty() {
            let affected = notes
                .values()
                .filter(|note| has_unsupported_note_attributes(note))
                .count();
            self.loss(
                clip_entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} {affected}/{} 个音符携带 Live 子集无法表达的\
                     表现属性（{}）—— 只导出 Time/Duration/Velocity",
                    notes.len(),
                    attributes.join(", ")
                ),
                false,
            );
        }
    }
}

/// 自动化目标的**稳定文本标签**（损失表里用它寻址, 不用 `Debug` 的 `EntityId(Ulid(..))`）。
fn automation_target_label(target: &yeban_model::AutomationTarget) -> String {
    use yeban_model::AutomationTarget as Target;

    match target {
        Target::TrackVolume { track_id } => {
            format!("TrackVolume@{}", track_id.to_canonical_string())
        }
        Target::TrackPan { track_id } => {
            format!("TrackPan@{}", track_id.to_canonical_string())
        }
        Target::SendGain { track_id, edge_id } => format!(
            "SendGain@{}#{}",
            track_id.to_canonical_string(),
            edge_id.to_canonical_string()
        ),
        Target::DeviceParam {
            track_id,
            slot_index,
            param_index,
        } => format!(
            "DeviceParam@{}:slot={slot_index}:param={param_index}",
            track_id.to_canonical_string()
        ),
        Target::Macro {
            track_id,
            macro_index,
        } => format!(
            "Macro@{}:index={macro_index}",
            track_id.to_canonical_string()
        ),
        Target::MidiCc {
            track_id,
            controller,
            ..
        } => format!(
            "MidiCc@{}:controller={controller}",
            track_id.to_canonical_string()
        ),
    }
}

/// 工程里是否有音符使用 `probability`（决定 `rng_seed` 是否必须进损失表）。
fn project_uses_note_probability(project: &YebanProjectV1) -> bool {
    project
        .clip_pool
        .values()
        .any(|entry| match &entry.content {
            ClipContent::Midi { notes } => notes.values().any(|note| note.probability.is_some()),
            ClipContent::Audio { .. } => false,
        })
}

/// 音符上"Live 子集表达不了"的属性名（升序、去重；空 = 全部音符都能无损表达）。
fn unsupported_note_attributes(notes: &BTreeMap<EntityId, MidiNote>) -> Vec<&'static str> {
    let mut found = Vec::new();
    for note in notes.values() {
        for name in unsupported_attributes_of(note) {
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found.sort_unstable();
    found
}

/// 某个音符是否携带 Live 子集表达不了的属性。
fn has_unsupported_note_attributes(note: &MidiNote) -> bool {
    !unsupported_attributes_of(note).is_empty()
}

/// 单个音符上的"表达不了"属性名。
fn unsupported_attributes_of(note: &MidiNote) -> Vec<&'static str> {
    let mut names = Vec::new();
    if note.probability.is_some() {
        names.push("probability");
    }
    if note.ratchet.is_some() {
        names.push("ratchet");
    }
    if note.micro_timing_ticks.is_some() {
        names.push("micro_timing_ticks");
    }
    if note.slide.is_some() {
        names.push("slide");
    }
    if !note.pitch_bend_curve.is_empty() {
        names.push("pitch_bend_curve");
    }
    if note.detune_cents.is_some_and(|c| c.is_finite() && c != 0.0) {
        names.push("detune_cents");
    }
    if note.syllable.is_some() {
        names.push("syllable");
    }
    if !note.phonemes.is_empty() {
        names.push("phonemes");
    }
    names
}

#[cfg(all(test, feature = "experimental-als-export"))]
mod tests {
    use super::*;
    use yeban_model::samples::{default_project, filled_project};

    /// 内存 gunzip（判据里**不碰文件系统**）。
    fn gunzip(bytes: &[u8]) -> String {
        use std::io::Read as _;

        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut xml = String::new();
        decoder.read_to_string(&mut xml).expect("gunzip 到内存");
        xml
    }

    /// 允许出现的实体引用（我们自己只产出前四个）。
    const ENTITIES: [&str; 5] = ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"];

    /// 手写的**结构**检查器（刻意不引入 XML 依赖, 见 `crates/yeban-render/Cargo.toml`）。
    fn check_xml(xml: &str) -> Result<String, String> {
        let mut stack: Vec<String> = Vec::new();
        let mut root = String::new();
        let mut index = 0usize;
        let bytes = xml.as_bytes();
        while index < bytes.len() {
            if bytes[index] != b'<' {
                index += 1;
                continue;
            }
            let rest = &xml[index..];
            if rest.starts_with("<?") {
                let end = rest.find("?>").ok_or("未闭合的 <?...?>")?;
                index += end + 2;
                continue;
            }
            if rest.starts_with("<!--") {
                let end = rest.find("-->").ok_or("未闭合的注释")?;
                let body = &rest[4..end];
                if body.contains("--") {
                    return Err(format!("注释体含 `--`: {body}"));
                }
                index += end + 3;
                continue;
            }
            if rest.starts_with("<!") {
                let end = rest.find('>').ok_or("未闭合的 <!...>")?;
                index += end + 1;
                continue;
            }
            let end = rest.find('>').ok_or("未闭合的标签")?;
            let inner = &rest[1..end];
            index += end + 1;
            if let Some(name) = inner.strip_prefix('/') {
                let name = name.trim();
                match stack.pop() {
                    Some(open) if open == name => {}
                    other => return Err(format!("闭合标签 {name} 与 {other:?} 不匹配")),
                }
            } else if let Some(name) = inner.strip_suffix('/') {
                let name = name.trim();
                if name.is_empty() {
                    return Err("空的自闭合标签".to_owned());
                }
                if stack.is_empty() && root.is_empty() {
                    root = name.to_owned();
                }
            } else {
                let name = inner.split_whitespace().next().unwrap_or_default();
                if name.is_empty() {
                    return Err("空标签名".to_owned());
                }
                if stack.is_empty() && root.is_empty() {
                    root = name.to_owned();
                }
                stack.push(name.to_owned());
            }
        }
        if !stack.is_empty() {
            return Err(format!("未闭合的标签栈: {stack:?}"));
        }
        if root.is_empty() {
            return Err("没有根元素".to_owned());
        }
        check_escaping(xml)?;
        Ok(root)
    }

    /// 注释之外的每个 `&` 都必须是合法实体引用（转义没漏）。
    fn check_escaping(xml: &str) -> Result<(), String> {
        let mut rest = xml;
        while let Some(amp) = rest.find('&') {
            if let Some(comment_start) = rest.find("<!--")
                && comment_start < amp
            {
                let after = &rest[comment_start + 4..];
                let end = after.find("-->").ok_or("未闭合的注释")?;
                rest = &after[end + 3..];
                continue;
            }
            let tail = &rest[amp..];
            let matched =
                ENTITIES.iter().any(|entity| tail.starts_with(entity)) || tail.starts_with("&#");
            if !matched {
                let snippet: String = tail.chars().take(24).collect();
                return Err(format!("未转义的 `&`: {snippet}"));
            }
            rest = &tail[1..];
        }
        Ok(())
    }

    fn losses_matching<'a>(export: &'a AlsExport, prefix: &str) -> Vec<&'a AlsLoss> {
        export
            .losses
            .iter()
            .filter(|loss| loss.entity.starts_with(prefix))
            .collect()
    }

    /// 取出某个元素名的**首个开标签**（`<Name ...>`，含 `>`）。
    fn opening_tag<'a>(xml: &'a str, name: &str) -> &'a str {
        let needle = format!("<{name} ");
        let start = xml
            .find(&needle)
            .unwrap_or_else(|| panic!("缺少元素 {name}"));
        let end = xml[start..].find('>').expect("标签必须闭合");
        &xml[start..=start + end]
    }

    /// 把注释属性文本里的 XML 实体引用**独立地**还原（不调用写入侧的 `escape_attr`）。
    fn unescape_entities(value: &str) -> String {
        const TABLE: [(&str, &str); 5] = [
            ("&amp;", "&"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&apos;", "'"),
        ];
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let tail = &rest[amp..];
            match TABLE.iter().find(|entry| tail.starts_with(entry.0)) {
                Some((entity, decoded)) => {
                    out.push_str(decoded);
                    rest = &tail[entity.len()..];
                }
                None => {
                    out.push('&');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// 取注释体里 ` name="value"` 的 `value`。
    fn loss_comment_attribute(body: &str, name: &str) -> String {
        let needle = format!("{name}=\"");
        let start = body
            .find(&needle)
            .unwrap_or_else(|| panic!("yeban-loss 注释缺少属性 {name}: {body}"));
        let after = &body[start + needle.len()..];
        let end = after
            .find('"')
            .unwrap_or_else(|| panic!("yeban-loss 注释的属性 {name} 没有闭合引号: {body}"));
        after[..end].to_owned()
    }

    /// 解析一条 `yeban-loss` 注释体（不含 `<!--` / `-->`）。
    fn parse_loss_comment(body: &str) -> (String, bool, String) {
        assert!(
            body.starts_with("yeban-loss "),
            "不是 yeban-loss 注释体: {body}"
        );
        let entity = unescape_entities(&loss_comment_attribute(body, "entity"));
        let bounced = match loss_comment_attribute(body, "bounced-to-audio").as_str() {
            "true" => true,
            "false" => false,
            other => panic!("bounced-to-audio 只能是 true/false, 得到 `{other}`: {body}"),
        };
        let reason = unescape_entities(&loss_comment_attribute(body, "reason"));
        (entity, bounced, reason)
    }

    /// 从 XML 本体里取出全部 `yeban-loss` 注释, 解析成 `(entity, bounced_to_audio, reason)`。
    fn embedded_loss_comments(xml: &str) -> Vec<(String, bool, String)> {
        let mut out = Vec::new();
        let mut rest = xml;
        while let Some(start) = rest.find("<!-- yeban-loss ") {
            let after = &rest[start + 5..];
            let end = after
                .find(" -->")
                .unwrap_or_else(|| panic!("yeban-loss 注释未闭合: {after}"));
            out.push(parse_loss_comment(&after[..end]));
            rest = &after[end + 4..];
        }
        out
    }

    /// 判据 A/B/C（本切片的主判据）：`filled_project()` → 导出 → **内存 gunzip** →
    #[test]
    fn filled_project_exports_gzip_xml_with_a_complete_loss_table() {
        let mut project = filled_project();
        let bass_id = project
            .tracks
            .values()
            .find(|track| track.name == "Bass")
            .expect("filled 样本必须有 Bass 轨")
            .id;
        project
            .tracks
            .get_mut(&bass_id)
            .expect("刚找到的 Bass 轨")
            .solo_safe = true;
        let export = export_project(&project).expect("导出");

        assert_eq!(export.bytes[..2], ALS_GZIP_MAGIC, "必须是 Gzip 成员");
        let xml = gunzip(&export.bytes);
        let root = check_xml(&xml).expect("XML 必须结构良构");
        assert_eq!(root, "Ableton");
        assert!(xml.contains("<LiveSet>"), "根下必须有 LiveSet");
        assert!(xml.contains(ALS_XML_DECLARATION), "必须以 XML 声明开头");

        for name in ["Master", "Lead", "Bass", "Aux Reverb"] {
            let needle = format!(r#"<EffectiveName Value="{name}"/>"#);
            assert!(xml.contains(&needle), "缺少音轨名: {name}");
        }
        assert_eq!(xml.matches("<MidiTrack ").count(), 1, "MIDI 轨数");
        assert_eq!(xml.matches("<AudioTrack ").count(), 1, "音频轨数");
        assert_eq!(xml.matches("<ReturnTrack ").count(), 1, "返回轨数");
        assert_eq!(xml.matches("<MasterTrack ").count(), 1, "主总线数");
        assert_eq!(export.mapped_tracks, 4, "映射音轨数（含 Master）");
        assert_eq!(export.mapped_clips, 2, "映射片段数（MIDI + 音频）");
        assert_eq!(export.mapped_notes, 4, "映射音符数");
        assert_eq!(xml.matches("<MidiNoteEvent ").count(), 4, "音符事件数");
        for pitch in [60, 64, 67, 72] {
            let needle = format!(r#"<KeyTrack MidiKey="{pitch}">"#);
            assert!(xml.contains(&needle), "缺少键轨: {pitch}");
        }
        assert!(
            xml.contains(r#"<MidiNoteEvent Time="1" Duration="0.5" Velocity="100"/>"#),
            "tick→拍 换算不对"
        );
        let midi_clip = opening_tag(&xml, "MidiClip");
        assert!(
            midi_clip.contains(r#"Time="0""#) && midi_clip.contains(r#"Duration="4""#),
            "MIDI 摆放起止/跨度不对: {midi_clip}"
        );
        let audio_clip = opening_tag(&xml, "AudioClip");
        assert!(
            audio_clip.contains(r#"Time="2""#) && audio_clip.contains(r#"Duration="1""#),
            "音频摆放起止/跨度不对: {audio_clip}"
        );
        let gain = crate::render::db_to_linear(-3.0).to_string();
        assert!(xml.contains(&format!(r#"<Manual Value="{gain}"/>"#)));
        assert!(xml.contains(r#"<Manual Value="-0.25"/>"#));
        assert!(xml.contains("<Speaker>"));

        assert!(
            export.losses.len() >= 15,
            "损失表太短, 说明有静默丢失: {}",
            export.losses.len()
        );
        for loss in &export.losses {
            assert!(!loss.entity.is_empty(), "损失条目必须有实体寻址");
            assert!(
                loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)
                    || loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX),
                "reason 必须以两分法前缀开头: {}",
                loss.reason
            );
        }

        let bounced: Vec<&AlsLoss> = export
            .losses
            .iter()
            .filter(|loss| loss.bounced_to_audio)
            .collect();
        assert!(
            bounced.is_empty(),
            "没有注入烘焙音频时⛔ 不得把 `bounced_to_audio` 写成 true 冒充已烘好"
        );
        assert!(xml.contains("yeban-loss"), "XML 本体必须带损失标记");

        let poly = losses_matching(&export, "device:Yeban PolySynth#");
        assert!(
            !poly.is_empty(),
            "R102/R111: 该设备的损失条目必须存在（否则下面的 `.any` 没有域）"
        );
        assert!(
            poly.iter().all(|loss| !loss.bounced_to_audio),
            "未烘焙的设备条目必须 bounced=false"
        );
        assert!(
            poly.iter().any(|loss| loss.reason.contains("未烘焙")),
            "未烘焙必须在损失表里说清（⛔ 静默）"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.entity.starts_with("device:") && loss.reason.contains("PDC-001")),
            "设备延迟未登记"
        );
        assert!(
            losses_matching(&export, "macro:Brightness#").len() == 1,
            "宏未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.entity.starts_with("automation:")),
            "自动化泳道未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.entity.starts_with("routing-edge:")),
            "发送边未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.entity.starts_with("asset:")),
            "资产未打包未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.entity.starts_with("clip:")
                    && loss.reason.contains("syllable")
                    && loss.reason.contains("probability")
                    && loss.reason.contains("ratchet")
                    && loss.reason.contains("micro_timing_ticks")),
            "音符表现属性未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.contains("音频片段增益")),
            "音频片段增益未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason == ELEMENT_VOCABULARY_CAVEAT),
            "元素词汇表保真度警告未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.contains("end_tick")),
            "段落终点未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.contains("solo_safe")),
            "solo_safe 未登记"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.contains("色标")),
            "色标未登记"
        );
    }

    /// T-FIX-2005091：注入真实烘焙 sidecar 后，XML 引用该文件且 `bounced_to_audio`
    #[test]
    fn baked_audio_is_referenced_and_only_baked_devices_claim_the_bounce() {
        let project = filled_project();
        let poly_id = project
            .tracks
            .values()
            .find(|track| {
                track
                    .devices
                    .iter()
                    .any(|device| device.name.contains("Yeban PolySynth"))
            })
            .expect("filled 样本必须有内置合成器轨")
            .id;
        let baked = [BakedTrackAudio {
            track_id: poly_id,
            relative_path: "demo.als.baked/0002.poly.wav".to_owned(),
            duration_ticks: 3840,
        }];
        let export = export_project_with_baked(&project, &baked).expect("导出");
        let xml = gunzip(&export.bytes);
        assert!(
            xml.contains(r#"<RelativePath Value="demo.als.baked/0002.poly.wav"/>"#),
            "烘焙 sidecar 必须被 XML 引用"
        );
        let device_losses = losses_matching(&export, "device:Yeban PolySynth#");
        assert!(
            device_losses.iter().any(|loss| loss.bounced_to_audio),
            "被注入烘焙的设备条目必须有一条 bounced=true: {device_losses:?}"
        );
        assert!(
            device_losses
                .iter()
                .any(|loss| loss.reason.contains("0002.poly.wav")),
            "损失表必须点名真实 sidecar 路径"
        );
        assert_eq!(
            export
                .losses
                .iter()
                .filter(|loss| loss.bounced_to_audio)
                .count(),
            1,
            "只有被烘焙的那条设备可以声称音频冻结已产出"
        );
    }

    /// 判据 D：输出逐字节可复现（无时间戳 / 无 `HashMap` 迭代序）。
    #[test]
    fn filled_project_export_is_byte_deterministic() {
        let project = filled_project();
        let first = export_project(&project).expect("第一次导出");
        let second = export_project(&project).expect("第二次导出");
        assert_eq!(first.bytes, second.bytes, "两次导出的字节必须相同");
        assert_eq!(first.losses, second.losses, "损失表也必须相同");
    }

    /// 判据 E：`bounced_to_audio` 不是恒真 —— 空工程没有任何"需要烘音频"的构造,
    #[test]
    fn empty_project_has_no_audio_freeze_and_only_project_losses() {
        let export = export_project(&default_project()).expect("导出");
        let xml = gunzip(&export.bytes);
        assert_eq!(check_xml(&xml).expect("良构"), "Ableton");
        assert!(export.losses.iter().all(|loss| !loss.bounced_to_audio));
        assert!(
            export
                .losses
                .iter()
                .all(|loss| loss.entity.starts_with("project:")),
            "空工程只该有工程级损失"
        );
        assert!(!export.losses.is_empty());
        assert_eq!(export.mapped_tracks, 1);
        assert_eq!(export.mapped_clips, 0);
        assert_eq!(export.mapped_notes, 0);
    }

    /// 判据 F：转义与注释消毒是**真的在做**（否则上面那条"良构"判据可能只是恒真）。
    #[test]
    fn escaping_and_comment_sanitising_are_not_vacuous() {
        let mut project = filled_project();
        project.title = "A & B <\"x\">".to_owned();
        for track in project.tracks.values_mut() {
            if track.kind == TrackKind::Midi {
                track.name = "Le--ad".to_owned();
            }
        }
        let document = build_live_set_xml(&project);

        assert!(
            document
                .xml
                .contains(r#"Value="A &amp; B &lt;&quot;x&quot;&gt;""#),
            "属性值未转义"
        );
        assert!(!document.xml.contains("A & B"));
        assert!(!document.xml.contains("<\"x\">"));
        assert!(document.xml.contains("- -"), "注释里的 `--` 未消毒");
        check_xml(&document.xml).expect("转义 + 消毒后必须仍然良构");

        assert_eq!(comment_body("a--b-"), "a- -b-");
        assert_eq!(comment_body("---"), "- - -");
        assert_eq!(comment_body("a----b"), "a- - - -b");
        assert!(!comment_body("---a----").contains("--"));
    }

    /// 判据 G：**报告出来的**损失表与 XML 本体里那串 `<!-- yeban-loss ... -->` 注释逐条相同。
    #[test]
    fn reported_loss_table_equals_the_embedded_comment_table_entry_for_entry() {
        let project = filled_project();
        let export = export_project(&project).expect("导出");
        let xml = gunzip(&export.bytes);

        assert!(!export.losses.is_empty(), "判据不得空转：损失表不能为空");
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)),
            "表里必须有 `未映射:` 条目，否则分类对账是空转"
        );
        assert!(
            export
                .losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX)),
            "表里必须有 `非等价:` 条目，否则分类对账是空转"
        );
        for loss in &export.losses {
            assert!(
                !loss.entity.contains("--") && !loss.reason.contains("--"),
                "损失文本含 `--`, 注释消毒会破坏逐字比较: {} / {}",
                loss.entity,
                loss.reason
            );
        }

        let embedded = embedded_loss_comments(&xml);
        assert_eq!(
            embedded.len(),
            export.losses.len(),
            "XML 里的 yeban-loss 注释条数必须等于报告表条数"
        );

        for (index, (comment, loss)) in embedded.iter().zip(&export.losses).enumerate() {
            let (entity, bounced, reason) = comment;
            assert_eq!(
                entity, &loss.entity,
                "第 {index} 条注释的 entity 与报告表不同（注释 `{entity}` / 报告 `{}`）",
                loss.entity
            );
            assert_eq!(
                reason, &loss.reason,
                "第 {index} 条注释的 reason 与报告表不同（注释 `{reason}` / 报告 `{}`）",
                loss.reason
            );
            assert_eq!(
                *bounced, loss.bounced_to_audio,
                "第 {index} 条注释的 bounced-to-audio 与报告表不同"
            );
            let classified = if loss.reason.starts_with(LOSS_UNMAPPED_PREFIX) {
                "未映射"
            } else if loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX) {
                "非等价"
            } else {
                panic!("第 {index} 条报告的损失没有可分类的前缀：`{reason}`");
            };
            assert_eq!(
                classified == "未映射",
                reason.starts_with(LOSS_UNMAPPED_PREFIX),
                "第 {index} 条（`{reason}`）的分类与报告表不同：报告是 `{classified}`，\
                 注释的 reason 里没有对应的前缀"
            );
            assert_eq!(
                format!("{entity}: {reason}"),
                format!("{}: {}", loss.entity, loss.reason),
                "第 {index} 条注释的内容与报告表不同"
            );
        }
    }

    /// 判据 (**上游契约的字节面 ＋ R60 的"两条契约"**): `.als` 的**压缩字节流**也要被钉住。
    #[test]
    fn the_filled_project_als_byte_stream_is_pinned() {
        let export = export_project(&filled_project()).expect("导出");
        assert_eq!(export.bytes.len(), ALS_FILLED_BYTES, "字节数");
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&export.bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(
            digest, ALS_FILLED_SHA256,
            "填充工程的 `.als` 字节流必须就是钉住的那一份"
        );
    }

    /// `filled_project()` 导出一次的**字节数**（实测, `stat` 口径: `Vec<u8>::len`）。
    const ALS_FILLED_BYTES: usize = 3017;
    /// 同一份字节流的 SHA-256（实测）。
    const ALS_FILLED_SHA256: &str =
        "ce1aecada9b3fa7f8ffbde21088f6ee240d37a786ec99da568c1f365300d25c4";

    /// 判据：LiveSet 子集写不出的速度 / 拍号变化点必须**逐项**进损失表。
    #[test]
    fn tempo_and_meter_map_points_are_registered_losses() {
        let mut project = filled_project();
        project.bpm = 120.0;
        project.tempo_map.clear();
        project.time_signature_map.clear();
        project.tempo_map.insert(960, 240.0);
        project.tempo_map.insert(1_440, 60.0);
        project.time_signature_map.insert(
            1_920,
            yeban_model::TimeSignature {
                numerator: 5,
                denominator: 8,
            },
        );
        let export = export_project(&project).expect("导出");
        let tempo: Vec<_> = export
            .losses
            .iter()
            .filter(|loss| loss.reason.contains("速度变化点"))
            .collect();
        assert_eq!(tempo.len(), 2, "两个速度变化点必须逐条登记");
        assert!(
            tempo
                .iter()
                .any(|loss| loss.reason.contains("tick=960") && loss.reason.contains("240 BPM")),
            "tick=960 ⇒ 240 BPM 未点名"
        );
        assert!(
            tempo
                .iter()
                .any(|loss| loss.reason.contains("tick=1440") && loss.reason.contains("60 BPM")),
            "tick=1440 ⇒ 60 BPM 未点名"
        );
        let meter: Vec<_> = export
            .losses
            .iter()
            .filter(|loss| loss.reason.contains("拍号变化点"))
            .collect();
        assert_eq!(meter.len(), 1, "一个拍号变化点必须逐条登记");
        assert!(
            meter[0].reason.contains("tick=1920") && meter[0].reason.contains("5/8"),
            "tick=1920 ⇒ 5/8 未点名"
        );
    }

    /// 判据（T-FIX-2019834 F2）：播放标记不进 ALS，必须**逐条**进损失表，
    /// 不许随段落 Locator 静默消失；无标记时不得凭空多出条目。
    #[test]
    fn playback_markers_are_registered_losses() {
        let mut project = filled_project();
        let plain = export_project(&project).expect("导出");
        assert!(
            losses_matching(&plain, "marker:").is_empty(),
            "无播放标记时不得有 marker 损失条目"
        );
        let first = yeban_model::PlaybackMarker {
            id: EntityId::new(),
            tick: 960,
            label: "Verse cue".to_owned(),
        };
        let second = yeban_model::PlaybackMarker {
            id: EntityId::new(),
            tick: 960,
            label: String::new(),
        };
        project.markers = vec![first.clone(), second.clone()];
        let export = export_project(&project).expect("导出");
        let marker_losses = losses_matching(&export, "marker:");
        assert_eq!(marker_losses.len(), 2, "两个播放标记必须逐条登记");
        for marker in [&first, &second] {
            let entity = format!(
                "marker:{}#{}",
                marker.label,
                marker.id.to_canonical_string()
            );
            let loss = marker_losses
                .iter()
                .find(|loss| loss.entity == entity)
                .unwrap_or_else(|| panic!("缺少播放标记损失条目 {entity}"));
            assert!(
                loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)
                    && loss.reason.contains("播放标记")
                    && loss.reason.contains("tick=960"),
                "损失原因必须点名播放标记与 tick: {}",
                loss.reason
            );
            assert!(!loss.bounced_to_audio, "播放标记不是烘焙降级");
        }
        let xml = gunzip(&export.bytes);
        assert!(
            xml.contains("yeban-loss entity=\"marker:Verse cue#"),
            "XML 本体必须带播放标记损失注释"
        );
    }
}
