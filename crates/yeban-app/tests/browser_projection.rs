//! 左栏统一浏览器的**真实投影**判据（T-FIX-2012399）。
//!
//! 本单前的界面在 `left_panel.slint` 里内联了 5 条演示条目（Wavetable MPE /
//! Pro-QLinear / Cyberpunk Drum Kit / VCA Glue / Large Hall），没有宿主写者，
//! 也没有任何判据。这里钉住三件事：
//! 1. 条目只来自 `bridge::browser_projection`（库内乐器清单 + 工程素材池）；
//! 2. 演示条目已从界面删除，默认数组为空，宿主负责注入；
//! 3. 搜索过滤、标签计数与空态理由来自同一份投影，⛔ 界面不自造数据。

use yeban_app::bridge::{BROWSER_EMPTY_EFFECTS_REASON, ViewState, browser_projection};

const LEFT_PANEL: &str = include_str!("../ui/left_panel.slint");
const HOST: &str = include_str!("../src/host.rs");
const APP_SLINT: &str = include_str!("../ui/app.slint");

#[test]
fn browser_rows_come_from_asset_pool_and_library_not_demo_constants() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    assert!(!view.asset_pool.is_empty(), "演示工程素材池必须非空");

    let all = browser_projection(&view, "");
    assert_eq!(
        all.counts[2],
        view.asset_pool.len(),
        "采样条数 = 素材池行数"
    );
    assert!(
        all.rows.len() >= view.asset_pool.len(),
        "全部条目至少包含素材池全部行"
    );

    let sample_rows: Vec<_> = all.rows.iter().filter(|row| row.tag == "sample").collect();
    assert_eq!(sample_rows.len(), view.asset_pool.len());
    for (row, pool) in sample_rows.iter().zip(view.asset_pool.iter()) {
        assert_eq!(row.name, pool.name);
        assert_eq!(row.desc, pool.detail);
        assert_eq!(row.format, pool.kind);
    }

    // 搜索串只做过滤，⛔ 不重排、不换源：命中行仍逐条等于素材池里的同名行。
    let needle = view.asset_pool[0].name.to_lowercase();
    let filtered = browser_projection(&view, &needle);
    assert!(
        filtered
            .rows
            .iter()
            .all(|row| row.name.to_lowercase().contains(&needle)),
        "过滤后的每一行都必须命中搜索串"
    );
    assert!(filtered.counts[2] <= all.counts[2], "过滤只能减少条数");

    // 没有真实载体的标签必须响亮空态，⛔ 不用演示效果器填空。
    let effects = browser_projection(&view, "");
    assert_eq!(effects.counts[1], 0);
    assert!(effects.rows.iter().all(|row| row.tag != "effect"));
    assert_eq!(effects.empty_effect, BROWSER_EMPTY_EFFECTS_REASON);
    assert!(
        !effects.empty_preset.is_empty(),
        "预置空态必须给出模型缺口理由"
    );
}

#[test]
fn left_panel_has_no_demo_rows_and_host_is_the_only_injector() {
    for fake in [
        "Wavetable MPE Synth",
        "Pro-QLinear 8",
        "Cyberpunk 124BPM Drum Kit",
        "VCA Glue Bus Compressor",
        "Large Hall Verb",
    ] {
        assert!(
            !LEFT_PANEL.contains(fake),
            "左栏界面不得再内联演示条目 `{fake}`"
        );
    }
    assert!(
        LEFT_PANEL.contains("in property <[BrowserItemData]> browser-items: [];"),
        "浏览器条目必须是空默认、由宿主注入"
    );
    assert!(
        LEFT_PANEL.contains("root.browser-empty-visible")
            && LEFT_PANEL.contains("root.browser-empty-text"),
        "左栏必须画出投影给出的空态理由"
    );
    assert!(
        APP_SLINT.contains("browser-items: root.browser-items;"),
        "MainWindow 必须把投影数组传给左栏"
    );
    assert!(
        HOST.contains("crate::bridge::browser_projection(view, query)"),
        "宿主必须从唯一投影口取浏览器条目"
    );
    assert!(
        HOST.contains("ui.set_browser_items("),
        "宿主必须真的写 browser-items（否则界面仍是空壳）"
    );
}
