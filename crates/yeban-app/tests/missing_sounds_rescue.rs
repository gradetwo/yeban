//! T-FIX-2016042：缺失音源弹窗的组装数据判据 —— 缺失路径、下载大小、推断类别。
//!
//! 覆盖点（纯数据层，不依赖界面）：
//! - `Suggestion` 携带清单登记的 `total_bytes`（下载建议在弹窗里显示大小的数据源）；
//! - `collect_from_specs` 对 ISS-MXFP3MM2-0D9831 的鼓组场景（轨名含 Drum、
//!   SFZ 路径对上 `body-percussion`）给出原包大小 + 3 件同类建议且每件都带大小；
//! - `format_size` 对 issue 里点名的三件包给出 58.9 / 422.5 / 674.1 MiB 的读数。

use yeban_app::builtin_sounds::BuiltinSound;
use yeban_app::missing_sounds::{Kind, SamplerTrackSpec, collect_from_specs, infer_kind, suggest};
use yeban_app::sfz_load::SfzRoots;
use yeban_app::sound_library::format_size;

fn fake_sound(id: &str, name: &str, total_bytes: u64) -> BuiltinSound {
    BuiltinSound {
        id: id.to_owned(),
        name: name.to_owned(),
        category: "Acoustic Drums".to_owned(),
        license: "CC0-1.0".to_owned(),
        author: String::new(),
        repo: String::new(),
        pin: String::new(),
        source_url: String::new(),
        total_bytes,
        file_count: 0,
        bundled: false,
        sfz: "Programs/test.sfz".to_owned(),
        archive_override: String::new(),
        release_zip: String::new(),
        release_sha256: String::new(),
        release_bytes: 0,
    }
}

/// 建议要带大小：`suggest` 不得把 `total_bytes` 丢在半路上。
#[test]
fn suggestion_carries_catalog_total_bytes() {
    let sounds = vec![
        fake_sound("tiny-drums", "Tiny Drums", 100),
        fake_sound("heavy-drums", "Heavy Drums", 200),
    ];
    let got = suggest(&sounds, Kind::Drums, SfzRoots::none(), 3);
    assert_eq!(got.len(), 2);
    // 体积轻的在前（与界面顺序同一条排序规则）。
    assert_eq!(got[0].id, "tiny-drums");
    assert_eq!(got[0].total_bytes, 100);
    assert_eq!(got[1].id, "heavy-drums");
    assert_eq!(got[1].total_bytes, 200);
}

/// 轨名推断仍是推断的输入：鼓组轨名 + 鼓组路径 ⇒ Drums（提示文案的推测口径见 host.rs）。
#[test]
fn infer_kind_drums_from_track_name() {
    assert_eq!(
        infer_kind("Drums", "assets/samples/body-percussion/Programs/body.sfz"),
        Kind::Drums
    );
}

/// issue 点名的三件包大小读数（与 `assets/samples/ATTRIBUTION.md` 对账）。
#[test]
fn format_size_for_the_three_drum_packs() {
    assert_eq!(format_size(61_733_852), "58.9 MiB");
    assert_eq!(format_size(443_075_501), "422.5 MiB");
    assert_eq!(format_size(706_834_873), "674.1 MiB");
}

/// 完整组装：鼓组轨缺失 `body-percussion` 的 SFZ 时，
/// 行里有原包大小 + 3 件带大小的同类建议 + 原始缺失路径。
#[test]
fn collect_drums_row_carries_path_and_sizes() {
    let specs = vec![SamplerTrackSpec {
        track_index: 0,
        track_name: "Drums".to_owned(),
        sampler_path: "assets/samples/body-percussion/Programs/body.sfz".to_owned(),
        embedded: None,
    }];
    let rows = collect_from_specs(&specs, None);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    // 实际缺失路径原文保留（弹窗第二行显示它，不只给名主干）。
    assert_eq!(row.path, "assets/samples/body-percussion/Programs/body.sfz");
    assert_eq!(row.kind, Kind::Drums);
    assert_eq!(row.pack_id.as_deref(), Some("body-percussion"));
    assert_eq!(row.pack_name.as_deref(), Some("Body Percussion"));
    assert_eq!(row.pack_total_bytes, Some(61_733_852));
    // 三件同类建议 = 清单里全部 Acoustic Drums，且每件都带登记大小。
    assert_eq!(row.suggestions.len(), 3);
    let catalog = yeban_app::builtin_sounds::load_builtin_sounds().unwrap();
    for suggestion in &row.suggestions {
        let sound = catalog
            .iter()
            .find(|sound| sound.id == suggestion.id)
            .unwrap_or_else(|| panic!("suggestion {} not in catalog", suggestion.id));
        assert_eq!(suggestion.total_bytes, sound.total_bytes);
        assert!(suggestion.total_bytes > 0, "suggestion must carry a size");
    }
    assert_eq!(row.suggestions[0].id, "body-percussion");
    assert_eq!(row.suggestions[0].total_bytes, 61_733_852);
}
