//! 鼓机 acoustic 风格的**可选采样库依赖**判据（T-FIX-2002234 / ISS-MX332IJC-CCED1D）。
//!
//! 事实：6 个 acoustic 风格引用 4 个 SFZ 程序，递归展开 `#include` 后共 3 094 条
//! 唯一采样路径（另 1 条 `*silence` 内建哨兵）；仓库只提交 SFZ 文本，没有对应媒体。
//!
//! 判据只走生产路径：`bridge::acoustic_kit_sample_inventory`（唯一路径解析 ＋
//! `sfz_load::sample_file_inventory` 的"文件在不在"盘点），⛔ 不解码 PCM。

use std::collections::BTreeSet;

use yeban_app::bridge::{
    AcousticKitSampleStatus, acoustic_kit_sample_inventory, acoustic_kit_sample_status,
};

#[test]
fn all_acoustic_factory_styles_reference_only_dangling_sample_files() {
    let styles = yeban_theory::factory_drum_styles().expect("出厂预置");
    let acoustic: Vec<_> = styles
        .iter()
        .filter(|preset| preset.kit_family == yeban_theory::KitFamily::Acoustic)
        .collect();
    assert_eq!(acoustic.len(), 6, "acoustic 出厂风格数");

    let mut union: BTreeSet<String> = BTreeSet::new();
    for preset in &acoustic {
        let inventory = acoustic_kit_sample_inventory(preset)
            .unwrap_or_else(|error| panic!("{} 的 SFZ 必须可读：{error}", preset.id));
        assert_eq!(
            inventory.missing, inventory.referenced,
            "{} 当前仓库内必须 100% 悬空（引用 {} 条，缺 {} 条）",
            preset.id, inventory.referenced, inventory.missing
        );
        assert!(inventory.referenced > 0, "{} 必须真的引用采样", preset.id);
        union.extend(inventory.paths);
        assert!(matches!(
            acoustic_kit_sample_status(preset),
            AcousticKitSampleStatus::Missing { .. }
        ));
    }
    assert_eq!(
        union.len(),
        3_094,
        "6 个风格的采样路径并集（去掉 *silence）"
    );
}

#[test]
fn electronic_factory_styles_do_not_require_the_sample_library() {
    let styles = yeban_theory::factory_drum_styles().expect("出厂预置");
    let electronic = styles
        .iter()
        .filter(|preset| preset.kit_family == yeban_theory::KitFamily::Electronic)
        .collect::<Vec<_>>();
    assert!(!electronic.is_empty(), "电子风格必须存在");
    for preset in electronic {
        assert_eq!(
            acoustic_kit_sample_status(preset),
            AcousticKitSampleStatus::NotAcoustic,
            "{} 不依赖 Virtuosity 采样库",
            preset.id
        );
    }
}
