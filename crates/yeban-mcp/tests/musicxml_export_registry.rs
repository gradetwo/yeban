//! 判据（T-FIX-2019758）：`yeban_export_musicxml` 的**登记**与实现同集。
//!
//! 三条红对照，任一漂移即红：
//!
//! 1. `yeban-midi` 侧每写一个 `count(&mut counts, "…")` / `count_unsupported("…")`
//!    计数键，都必须出现在 `domain::export_musicxml::UNSUPPORTED_KEYS` 里
//!    （新增计数键未登记 ⇒ 红）。
//! 2. `tools.rs` 的登记摘要必须逐字点名每个登记键，且键数口径（34）一致
//!    （摘要漏键 / 键表多键 ⇒ 红）。
//! 3. `data()` 的 inline 契约：不给 `path` 时 `inline:true`/`landed:false`；
//!    给 `path` 时 `inline:false`/`landed:true`，但 `content` **两种模式都在**
//!    （登记写「落盘不省正文」，此处即那句话的判据）。
//!
//! 另加后缀口径：`.MUSICXML`（大写）必须被接受，`.mxl` 必须被点名拒绝。

use std::path::{Path, PathBuf};

use yeban_mcp::domain::export_musicxml::{
    MusicXmlExportArtifact, UNSUPPORTED_KEYS, UTF8_ENCODING, unsupported_keys,
};
use yeban_mcp::tools::tool;

/// 与 `crates/yeban-midi/src/musicxml_export.rs` 的**源码**同源：直接扫两个计数形状。
const MIDI_EXPORT_SRC: &str = include_str!("../../yeban-midi/src/musicxml_export.rs");

/// 从源码里抠出所有计数键：`count(&mut counts, "k")` 与 `count_unsupported("k")`。
fn count_sites_in_midi_source() -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for marker in ["count(&mut counts, ", "count_unsupported("] {
        let mut from = 0usize;
        while let Some(offset) = MIDI_EXPORT_SRC[from..].find(marker) {
            let start = from + offset + marker.len();
            from = start;
            let rest = &MIDI_EXPORT_SRC[start..];
            let literal_start = start + (rest.len() - rest.trim_start_matches(' ').len());
            if !MIDI_EXPORT_SRC[literal_start..].starts_with('"') {
                continue;
            }
            let Some(close_offset) = MIDI_EXPORT_SRC[literal_start + 1..].find('"') else {
                continue;
            };
            let key = &MIDI_EXPORT_SRC[literal_start + 1..literal_start + 1 + close_offset];
            if !key.is_empty() && !key.contains('\\') {
                keys.push(key.to_owned());
            }
        }
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

#[test]
fn every_count_site_in_the_shared_mapping_is_registered() {
    let sites = count_sites_in_midi_source();
    assert!(
        sites.len() >= 34,
        "扫描到的计数键少于登记口径，判据本身失效: {sites:?}"
    );
    let mut registered: Vec<String> = UNSUPPORTED_KEYS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    registered.sort_unstable();
    registered.dedup();
    assert_eq!(
        sites, registered,
        "计数键与 UNSUPPORTED_KEYS 不同集：新增键必须先进登记（否则用户看到的 \
         data.unsupported 会出现未登记键名）"
    );
    assert_eq!(
        registered.len(),
        34,
        "登记口径是 34 键（映射层 26 + 写出层 8）"
    );
    assert_eq!(
        unsupported_keys().len(),
        34,
        "unsupported_keys() 视图必须同长"
    );
}

#[test]
fn registration_summary_names_every_registered_key() {
    let spec = tool("yeban_export_musicxml").expect("工具必须在注册表里");
    for key in UNSUPPORTED_KEYS {
        assert!(
            spec.summary.contains(key),
            "登记摘要没有点名计数键 `{key}` —— 用户从 tools/list 看不到它的语义"
        );
    }
    // F2：落盘模式仍内联，摘要必须写明这件事。
    assert!(
        spec.summary.contains("仍内联回传") && spec.summary.contains("landed:true"),
        "摘要必须写明落盘模式仍内联回传 content: {}",
        spec.summary
    );
    // F3：后缀大小写不敏感，摘要必须写明。
    assert!(
        spec.summary.contains("大小写不敏感") && spec.summary.contains(".MUSICXML"),
        "摘要必须写明 .musicxml 后缀大小写不敏感"
    );
    // F4：side_effect 的条件性。
    assert!(
        spec.summary.contains("条件性") && spec.summary.contains("只有给 `path` 时才真的写盘"),
        "摘要必须写明 side_effect:disk 的条件性"
    );
    // 参数说明同样补口径。
    let path_param = spec
        .params
        .iter()
        .find(|param| param.name == "path")
        .expect("path 参数必须在登记里");
    assert!(
        path_param.doc.contains("大小写不敏感") && path_param.doc.contains("仍内联回传"),
        "path 参数说明缺大小写/内联口径: {}",
        path_param.doc
    );
}

fn artifact(land: Option<&str>) -> MusicXmlExportArtifact {
    MusicXmlExportArtifact {
        xml: "<?xml version=\"1.0\"?><score-partwise/>".to_owned(),
        parts: 1,
        notes: 2,
        rests: 0,
        note_segments: 2,
        tempo_events: 1,
        time_signature_events: 0,
        unsupported: [("loop-not-unrolled".to_owned(), 3u64)].into(),
        sha256: "0".repeat(64),
        warnings: Vec::new(),
        land_path: land.map(PathBuf::from),
        range: None,
        slice_stats: None,
        end_tick: 0,
        duration_seconds: 0.0,
        measures: 1,
    }
}

#[test]
fn data_keeps_content_inline_in_both_modes() {
    let inline = artifact(None).data();
    assert_eq!(inline["inline"], true, "不给 path 必须 inline:true");
    assert_eq!(inline["landed"], false);
    assert_eq!(inline["readOnly"], true);
    assert_eq!(inline["encoding"], UTF8_ENCODING);
    assert!(
        inline["content"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "内联模式必须回传正文"
    );
    assert!(inline.get("path").is_none(), "内联模式不该有 path");

    let landed = artifact(Some("/tmp/yeban-export-registry.MUSICXML")).data();
    assert_eq!(landed["inline"], false, "落盘模式 inline:false");
    assert_eq!(landed["landed"], true);
    assert_eq!(landed["readOnly"], false);
    assert_eq!(
        landed["content"], inline["content"],
        "落盘模式仍内联回传**同一份**正文（登记写「落盘不省正文」）"
    );
    assert_eq!(landed["bytes"], inline["bytes"]);
    assert_eq!(
        landed["path"], "/tmp/yeban-export-registry.MUSICXML",
        "落盘模式回执 path 原样"
    );
    assert_eq!(
        landed["unsupportedCounts"]["loop-not-unrolled"], 3,
        "计数字典必须透传次数"
    );
    assert_eq!(landed["unsupported"][0], "loop-not-unrolled");
}

#[test]
fn musicxml_suffix_is_case_insensitive_and_mxl_is_named() {
    use yeban_midi::musicxml_export::musicxml_export_extension_rejection;

    assert!(
        musicxml_export_extension_rejection(Path::new("a.MUSICXML")).is_none(),
        ".MUSICXML 大写必须被接受"
    );
    assert!(
        musicxml_export_extension_rejection(Path::new("a.MusicXml")).is_none(),
        "混合大小写必须被接受"
    );
    let rejection = musicxml_export_extension_rejection(Path::new("a.mxl"))
        .expect(".mxl 必须被拒绝（压缩容器只进不出）");
    assert!(
        rejection.contains(".mxl") && rejection.contains("只接受 .musicxml"),
        ".mxl 的拒绝文案必须点名: {rejection}"
    );
}
