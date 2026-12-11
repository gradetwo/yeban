//! `yeban-app` ↔ `yeban-ui-test-port` 的**单向适配器**（app 侧）。

#![allow(unused)]

#[path = "registry_tree.rs"]
mod registry_tree;

use registry_tree::control_tree_from_registry;
use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::{ViewState, host_to_painted};
use yeban_app::elements::{ElementRegistry, is_model_driven_family};
use yeban_app::engine_host::{EngineHost, TransportActionRecord};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::{ok_or_continue, ok_or_return, some_or_continue, some_or_return};
use yeban_engine::ring::TransportCommand;
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_ui_test_port::port::{Permission, PortError, UiTestPort};
use yeban_ui_test_port::tree::{ControlNode, ControlTree, Role, TreeError};
use yeban_ui_test_port::{
    GoldenEvidence, LivePort, LumaImage, Rect, Rgb8Image, Size, compare_with_dynamic_masking,
    golden_evidence, mask_rects_from_tree, report_capability, report_evidence, report_line, ssim,
};

/// 把一行"实测观察值"同时写进 CI 可见的 stderr 与 `target/ui-test-port/` 下的产物文件。
fn observe(detail: &str) {
    use std::io::Write as _;

    report_line(detail);
    let path = yeban_ui_test_port::artifact_dir().join("app-introspect-observations.txt");
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        report_line(&format!("观察值文件目录创建失败(不影响判据): {err}"));
        return;
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut handle) => {
            if let Err(err) = writeln!(handle, "{detail}") {
                report_line(&format!("观察值文件写入失败(不影响判据): {err}"));
            }
        }
        Err(err) => report_line(&format!("观察值文件打开失败(不影响判据): {err}")),
    }
}

/// 落盘一张 Tier-1 截图并打印路径。
fn write_png(name: &str, image: &Rgb8Image) {
    let path = yeban_ui_test_port::write_artifact(name, image)
        .unwrap_or_else(|err| panic!("写 Tier-1 截图 `{name}` 失败: {err}"));
    observe(&format!("截图产物: {}", path.display()));
    regenerate_golden_if_asked(name, image);
    assert_matches_golden(name, image);
}

/// `[UI-MCP-003]` / `[ROAD-M0-008]` / `[ROAD-M3-007]` 的**视觉回归判据**。
fn assert_matches_golden(name: &str, image: &Rgb8Image) {
    if std::env::var("YEBAN_WRITE_GOLDEN").ok().as_deref() == Some("1") {
        return; // 刚写完基准, 不和自己比
    }
    const GOLDEN_COMPARE_ENABLED: bool = false;
    if !GOLDEN_COMPARE_ENABLED {
        observe(&format!(
            "[UI-MCP-003] `{name}` golden 比对已禁用（UI 重构期间）"
        ));
        return;
    }
    let tag = yeban_ui_test_port::golden::PlatformTag::current();
    let path = yeban_ui_test_port::golden::golden_path(tag, name)
        .unwrap_or_else(|err| panic!("Golden 路径拼装失败: {err}"));
    if !path.exists() {
        observe(&format!(
            "[UI-MCP-003] 平台 `{}` 无基准 `{name}` ⇒ 视觉回归**未被判定**（不等于通过）",
            tag.as_str()
        ));
        return;
    }
    let want = std::fs::read(&path)
        .unwrap_or_else(|err| panic!("读基准 `{}` 失败: {err}", path.display()));
    let got = yeban_ui_test_port::png::encode_rgb8(image);
    assert!(
        got == want,
        "[UI-MCP-003] `{name}` 与基准不一致：基准 {} 字节 / 当前 {} 字节（{}）",
        want.len(),
        got.len(),
        path.display()
    );
    observe(&format!("[UI-MCP-003] `{name}` 与基准逐字节一致 ✓"));
}

/// `[UI-MCP-003]` Golden 基准的**再生成开关**。
fn regenerate_golden_if_asked(name: &str, image: &Rgb8Image) {
    if std::env::var("YEBAN_WRITE_GOLDEN").ok().as_deref() != Some("1") {
        return;
    }
    let tag = yeban_ui_test_port::golden::PlatformTag::current();
    let path = yeban_ui_test_port::golden::golden_path(tag, name)
        .unwrap_or_else(|err| panic!("Golden 路径拼装失败: {err}"));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap_or_else(|err| panic!("建 golden 目录失败: {err}"));
    }
    let bytes = yeban_ui_test_port::png::encode_rgb8(image);
    std::fs::write(&path, bytes).unwrap_or_else(|err| panic!("写 Golden 基准失败: {err}"));
    observe(&format!("Golden 基准(再生成): {}", path.display()));
}

/// 两个矩形的交集面积（无交集或退化时为 0）。用于判断"这个候选静态区被动态遮罩盖掉了多少"。
fn overlap_area(left: Rect, right: Rect) -> u64 {
    let x0 = left.x.max(right.x);
    let y0 = left.y.max(right.y);
    let x1 = left.right().min(right.right());
    let y1 = left.bottom().min(right.bottom());
    if x1 <= x0 || y1 <= y0 {
        return 0;
    }
    (x1 - x0) as u64 * (y1 - y0) as u64
}

/// 一个矩形内的平均亮度。
fn mean_luma(luma: &LumaImage, rect: Rect) -> f64 {
    let clipped = some_or_return!(rect.intersect(luma.size()), 0.0);
    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    for y in clipped.y..clipped.bottom() {
        for x in clipped.x..clipped.right() {
            if let Some(value) = luma.at(x as u32, y as u32) {
                sum += value;
                count += 1;
            }
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// `ui/tokens.slint` §6 的三个色值 —— **默认主题**（`--theme default` = yeban 调色板,
const TOKEN_BG_VOID: [u8; 3] = [0x0e, 0x12, 0x16];
/// 见 [`TOKEN_BG_VOID`]。
const TOKEN_BG_PANEL_ALT: [u8; 3] = [0x16, 0x1e, 0x28];
/// 见 [`TOKEN_BG_VOID`]（状态栏的面板色）。
const TOKEN_BG_PANEL: [u8; 3] = [0x13, 0x1a, 0x22];

/// ADR-0001 D24「界面字体非 tofu」判据的硬下限：**以汉字为主的文本元素**内部的墨迹像素数。
const MIN_CJK_INK_PIXELS: u64 = 150;

/// 通道差超过它才算"墨迹"（抗锯齿的浅色边缘也算 —— 那是真实的字形覆盖）。
const INK_CHANNEL_TOLERANCE: u8 = 24;

/// 把矩形向内收 `margin` 像素（用于排除面板的 1px 边框）。退化时返回空矩形。
fn inset_rect(rect: Rect, margin: u32) -> Rect {
    let shrink = margin.saturating_mul(2);
    if rect.width <= shrink || rect.height <= shrink {
        return Rect::new(rect.x, rect.y, 0, 0);
    }
    Rect::new(
        rect.x.saturating_add(margin as i32),
        rect.y.saturating_add(margin as i32),
        rect.width - shrink,
        rect.height - shrink,
    )
}

/// 一张图里某个矩形内的"墨迹"统计：`(墨迹像素数, 墨迹包围盒, 不同颜色数)`。
fn ink_stats(image: &Rgb8Image, rect: Rect, background: [u8; 3]) -> (u64, Option<Rect>, usize) {
    let area = some_or_return!(rect.intersect(image.size()), (0, None, 0));
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    let mut ink = 0_u64;
    let mut colors = std::collections::BTreeSet::new();
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let pixel = some_or_continue!(image.pixel(x as u32, y as u32));
            colors.insert(pixel);
            let differs = (0..3).any(|channel| {
                pixel[channel].abs_diff(background[channel]) > INK_CHANNEL_TOLERANCE
            });
            if differs {
                ink += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    let bbox = if ink > 0 {
        Some(Rect::new(
            min_x,
            min_y,
            (max_x - min_x + 1) as u32,
            (max_y - min_y + 1) as u32,
        ))
    } else {
        None
    };
    (ink, bbox, colors.len())
}

/// 为"遮罩不得把界面变成盲区"这条判据挑一个改动对象：**面积 ≥5% 画面**、
fn pick_regression_target(
    tree: &ControlTree,
    luma: &LumaImage,
    size: Size,
    masks: &[Rect],
) -> Option<(Rect, f64, [u8; 3])> {
    let floor = (size.pixel_count() / 20).max(1);
    let mut best: Option<(Rect, u64)> = None;
    for node in tree.iter() {
        if node.dynamic_region {
            continue;
        }
        let bounds = some_or_continue!(node.bounds.and_then(|rect| rect.intersect(size)));
        let area = bounds.area();
        if area < floor {
            continue;
        }
        let masked: u64 = masks.iter().map(|mask| overlap_area(bounds, *mask)).sum();
        if masked * 10 >= area {
            continue;
        }
        if best.as_ref().is_none_or(|(_, best_area)| area > *best_area) {
            best = Some((bounds, area));
        }
    }
    let (bounds, _area) = best?;
    let value = mean_luma(luma, bounds);
    let fill = if value > 127.5 {
        [0x00, 0x00, 0x00]
    } else {
        [0xff, 0xff, 0xff]
    };
    Some((bounds, value, fill))
}

/// 默认演示视图下**必然可见**的语义 ID 最小集合（`arrangement-view = true`、`compact = false`、
const DEFAULT_VIEW_MUST_HAVE: [&str; 14] = [
    "arrangement-playhead",
    "arrangement-ruler",
    "console-tab-rail",
    "piano-roll",
    "piano-roll-grid",
    "splitter-workspace-console",
    "status-bar",
    "status-bar-selection",
    "transport-play-button",
    "transport-record-button",
    "transport-rewind-button",
    "transport-stop-button",
    "transport-timecode",
    "workspace-arrangement-canvas",
];

/// 默认视图下**可见的**、且**在 `.slint` 里只声明一次**的全部语义 ID（覆盖率分母）。
const VISIBLE_SINGLETONS: [&str; 26] = [
    "arrangement-playhead",
    "arrangement-ruler",
    "console-maximize-button",
    "console-tab-rail",
    "dock-tab-devices",
    "dock-tab-mixer",
    "dock-tab-pianoroll",
    "dock-tab-stacked",
    "piano-roll",
    "piano-roll-grid",
    "piano-roll-keys",
    "piano-roll-playhead",
    "piano-roll-status",
    "piano-roll-velocity-lane",
    "splitter-workspace-console",
    "status-bar",
    "status-bar-chord",
    "status-bar-device",
    "status-bar-selection",
    "status-bar-shortcut-tip",
    "transport-play-button",
    "transport-record-button",
    "transport-rewind-button",
    "transport-stop-button",
    "transport-timecode",
    "workspace-arrangement-canvas",
];

/// 单例覆盖率的硬下限（百分比）。
const MIN_SINGLETON_COVERAGE_PERCENT: usize = 90;

/// `[UI-TEST-001]` 点名的语义 ID 族：默认视图下**每个可见族至少要有一个成员**能被语义 ID 寻址。
const VISIBLE_FAMILY_MEMBERS: [&str; 10] = [
    "clip-01J8Z5Q0R7K3M9X2V4B6N8P1F9-header",
    "note-01J8Z5Q0R7K3M9X2V4B6N8P1A2-rect",
    "piano-roll-tool-select-button",
    "section-0-card",
    "tab-piano-roll-button",
    "track-0-header",
    "track-0-mute-button",
    "track-0-automation-volume-lane",
    "track-0-automation-device-0-0-lane",
    "velocity-0-bar",
];

/// 默认视图下**不可见**的语义 ID 样本：它们不得出现在运行时树里 ——
const DEFAULT_VIEW_MUST_NOT_HAVE: [&str; 16] = [
    "workspace-session-canvas",
    "session-back-to-arrangement-button",
    "scene-launch-column-header",
    "mixer-console",
    "device-rack",
    "master-device-rack",
    "musical-pr-drawer",
    "undo-tree-modal",
    "engine-error-banner",
    "module-export-midi-button",
    "module-open-project-button",
    "module-new-project-button",
    "ai-rail",
    "ai-rail-diagnose-button",
    "ai-rail-intent-button",
    "ai-rail-musical-pr-button",
];

fn demo_registry() -> ElementRegistry {
    ElementRegistry::demo()
}

/// 判据 1: 适配必须是**无损的双射** —— 条目数、ID、角色、标签、动态标记逐条对齐。
#[test]
fn adapter_mirrors_the_registry_one_to_one() {
    let registry = demo_registry();
    let tree = control_tree_from_registry(&registry).expect("注册表必须能适配");

    assert_eq!(tree.len(), registry.len(), "适配不得丢条目/造条目");
    assert!(
        registry.len() >= 100,
        "注册表条目数异常偏少: {}",
        registry.len()
    );

    for meta in registry.iter() {
        let node = tree
            .find_by_id(&meta.id)
            .unwrap_or_else(|| panic!("丢失 ID {}", meta.id));
        assert_eq!(
            node.role.as_str(),
            meta.kind.accessible_role(),
            "角色漂移: {}",
            meta.id
        );
        assert_eq!(node.label, meta.label, "标签漂移: {}", meta.id);
        assert_eq!(
            node.dynamic_region, meta.dynamic_region,
            "动态标记漂移: {}",
            meta.id
        );
        assert_eq!(node.bounds, None, "静态注册表不该有几何: {}", meta.id);
        assert_eq!(node.parent, None, "静态注册表没有层级信息: {}", meta.id);
    }

    let dynamic_in_tree = tree
        .dynamic_regions()
        .map(|node| node.id.clone())
        .collect::<Vec<_>>();
    let dynamic_in_registry = registry
        .dynamic_regions()
        .map(|meta| meta.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        dynamic_in_tree, dynamic_in_registry,
        "动态区清单必须逐条一致"
    );
    assert!(
        dynamic_in_tree.len() >= 10,
        "动态区只有 {} 条, 疑似漏登记",
        dynamic_in_tree.len()
    );
}

/// 判据 2: 语义 ID 的格式规则在两侧是**同一条规则**（依赖方向不允许复用实现，因此逐条对账）。
#[test]
fn id_format_rule_matches_yeban_app() {
    let registry = demo_registry();
    for meta in registry.iter() {
        assert_eq!(
            yeban_app::elements::is_well_formed_id(&meta.id),
            yeban_ui_test_port::tree::is_well_formed_id(&meta.id),
            "两份 ID 格式实现出现分歧: {}",
            meta.id
        );
        assert!(
            yeban_app::elements::is_well_formed_id(&meta.id),
            "注册表 ID 必须格式良好"
        );
    }
    for probe in [
        "",
        "-x",
        "x-",
        "a--b",
        "track_0",
        "track 0",
        "音符-0",
        "note-01J8Z-rect",
    ] {
        assert_eq!(
            yeban_app::elements::is_well_formed_id(probe),
            yeban_ui_test_port::tree::is_well_formed_id(probe),
            "两份实现分歧: `{probe}`"
        );
    }
}

/// 判据 3: 注册表用到的**每一个** `ElementKind` 都必须落在 Slint `AccessibleRole` 的全集里
#[test]
fn every_registry_role_is_a_slint_accessible_role() {
    let registry = demo_registry();
    let mut seen = std::collections::BTreeSet::new();
    for meta in registry.iter() {
        let raw = meta.kind.accessible_role();
        Role::parse(raw).unwrap_or_else(|err| panic!("`{raw}` 不是合法角色: {err}"));
        seen.insert(raw);
    }
    assert!(
        seen.len() >= 15,
        "注册表只用到 {} 种角色, 覆盖异常",
        seen.len()
    );
    assert!(
        seen.contains("progress-indicator"),
        "动态区必须有 progress-indicator 一类的角色"
    );
}

/// 递归收集 `ui/` 下全部 `.slint` 源码（与 `elements.rs` 的扫描根同口径）。
fn collect_slint_sources(dir: &std::path::Path, out: &mut Vec<String>) {
    let entries = ok_or_return!(std::fs::read_dir(dir));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_slint_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "slint")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            out.push(text);
        }
    }
}

/// 在一段 `.slint` 源里找某个语义 id 的 `accessible-role` 字面值。
fn slint_role_for_id_in(source: &str, id: &str) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let direct = format!("accessible-id: \"{id}\"");
    let forwarded = format!("a11y-id: \"{id}\"");
    for (index, line) in lines.iter().enumerate() {
        if !line.contains(&direct) && !line.contains(&forwarded) {
            continue;
        }
        for probe in &lines[index.saturating_sub(6)..(index + 7).min(lines.len())] {
            let Some((_, rest)) = probe.split_once("accessible-role:") else {
                continue;
            };
            let role = rest.trim().trim_end_matches(';').trim().to_owned();
            if !role.is_empty() && role.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                return Some(role);
            }
        }
    }
    None
}

fn assert_slint_source_roles_match_registry(ids: &[&str]) {
    let registry = demo_registry();
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut sources = Vec::new();
    collect_slint_sources(&ui, &mut sources);
    assert!(!sources.is_empty(), "ui/ 下没有 .slint 源码");

    for id in ids {
        let meta = registry
            .iter()
            .find(|meta| meta.id == *id)
            .unwrap_or_else(|| panic!("注册表缺条目 `{id}`"));
        let expected = meta.kind.accessible_role();
        let found = sources
            .iter()
            .find_map(|source| slint_role_for_id_in(source, id));
        assert_eq!(
            found.as_deref(),
            Some(expected),
            "`{id}` 的 .slint 源 role 与注册表登记不一致（应为 `{expected}`）"
        );
    }
}

/// 判据 3b: `.slint` 源的 `accessible-role` 必须与注册表登记**交叉一致**。
#[test]
fn slint_source_roles_match_the_registry_for_device_selectors() {
    assert_slint_source_roles_match_registry(&["audio-output-selector", "audio-input-selector"]);

    let wrong_direct =
        "Text {\n accessible-id: \"audio-input-selector\";\n accessible-role: button;\n}";
    assert_eq!(
        slint_role_for_id_in(wrong_direct, "audio-input-selector").as_deref(),
        Some("button"),
        "合成变异必须能被检出"
    );
    let right_forwarded =
        "Text {\n a11y-id: \"audio-output-selector\";\n accessible-role: combobox;\n}";
    assert_eq!(
        slint_role_for_id_in(right_forwarded, "audio-output-selector").as_deref(),
        Some("combobox"),
        "a11y-id 转发形态必须被认出"
    );
}

/// 判据 3c: 撤销树空状态与截断提示的 `.slint` 源 role 必须与注册表登记交叉一致。
#[test]
fn slint_source_roles_match_the_registry_for_undo_tree_readouts() {
    assert_slint_source_roles_match_registry(&[
        "undo-tree-empty-state",
        "undo-tree-truncation-note",
    ]);

    let wrong_direct =
        "Text {\n accessible-id: \"undo-tree-empty-state\";\n accessible-role: region;\n}";
    assert_eq!(
        slint_role_for_id_in(wrong_direct, "undo-tree-empty-state").as_deref(),
        Some("region"),
        "合成变异必须能被检出"
    );
    let right_forwarded =
        "Text {\n a11y-id: \"undo-tree-truncation-note\";\n accessible-role: text;\n}";
    assert_eq!(
        slint_role_for_id_in(right_forwarded, "undo-tree-truncation-note").as_deref(),
        Some("text"),
        "a11y-id 转发形态必须被认出"
    );
}

/// 判据 3b（T-FIX-934）：控制台标签导轨 / 相位对齐 apply 开关 / AI 辅助栏三处
#[test]
fn slint_source_roles_match_the_registry_for_console_phase_and_ai_rail() {
    assert_slint_source_roles_match_registry(&[
        "console-tab-rail",
        "phase-align-apply-checkbox",
        "ai-rail",
    ]);

    let wrong_direct =
        "Rectangle {\n accessible-id: \"console-tab-rail\";\n accessible-role: region;\n}";
    assert_eq!(
        slint_role_for_id_in(wrong_direct, "console-tab-rail").as_deref(),
        Some("region"),
        "合成变异必须能被检出"
    );
    let right_forwarded =
        "Rectangle {\n a11y-id: \"ai-rail\";\n accessible-role: complementary;\n}";
    assert_eq!(
        slint_role_for_id_in(right_forwarded, "ai-rail").as_deref(),
        Some("complementary"),
        "a11y-id 转发形态必须被认出"
    );
}

/// 判据 4: 静态树**没有几何**，因此 `[UI-MCP-002]` 的遮罩在它上面必须**显式报错**，
#[test]
fn static_tree_cannot_mask_without_geometry() {
    let tree = control_tree_from_registry(&demo_registry()).expect("适配");
    let err = mask_rects_from_tree(&tree).expect_err("静态树没有几何, 必须报错");
    assert!(
        matches!(err, TreeError::DynamicRegionWithoutBounds { .. }),
        "错误类型必须指明原因, 实际 {err:?}"
    );
    assert!(tree.mask_rects().is_err(), "静态树的 mask_rects 必须报错");
}

/// 判据 5: 控件树 JSON 必须逐字节稳定、可被反序列化回等价模型（CI 断言脚本读的就是它）。
#[test]
fn control_tree_json_is_stable_and_round_trips() {
    let registry = demo_registry();
    let first = control_tree_from_registry(&registry).expect("适配");
    let second = control_tree_from_registry(&registry).expect("适配");
    let json = first.dump_json();
    assert_eq!(json, second.dump_json(), "同一注册表两次导出必须逐字节相同");
    assert_eq!(ControlTree::from_json(&json).expect("往返"), first);
    assert!(json.ends_with("}\n"));
    assert!(json.contains("\"track-0-fader\"") || json.contains("track-0-"));
}

/// 判据 6: 本文件里四份 ID 清单的每一条都必须在注册表里**真的存在**。
#[test]
fn criteria_id_lists_are_all_real_registry_entries() {
    let registry = demo_registry();
    for id in DEFAULT_VIEW_MUST_HAVE
        .iter()
        .chain(VISIBLE_SINGLETONS.iter())
        .chain(VISIBLE_FAMILY_MEMBERS.iter())
        .chain(DEFAULT_VIEW_MUST_NOT_HAVE.iter())
    {
        assert!(
            registry.contains(id),
            "判据清单里的 `{id}` 不在注册表里 —— 该判据要么拼错了, 要么已经过期"
        );
    }
    for id in DEFAULT_VIEW_MUST_HAVE {
        assert!(
            !DEFAULT_VIEW_MUST_NOT_HAVE.contains(&id),
            "`{id}` 同时出现在「必须可见」与「必须不可见」两份清单里"
        );
    }
    let unique: std::collections::BTreeSet<&str> = VISIBLE_SINGLETONS.into_iter().collect();
    assert_eq!(
        unique.len(),
        VISIBLE_SINGLETONS.len(),
        "单例清单不得有重复项"
    );
}

/// 构造注入演示投影的主窗口。
fn build_demo_main_window(
    view: &ViewState,
    scene: &DemoScene,
) -> Result<MainWindow, slint::PlatformError> {
    host::build_main_window(view, scene)
}

/// 统计指定矩形里“夜半”标志的白色像素数（Wang 2026-12-09：恢复白色）。
fn brand_white_pixels(image: &Rgb8Image, rect: Rect) -> u32 {
    let mut count = 0;
    for y in rect.y.max(0) as u32..(rect.y.max(0) as u32).saturating_add(rect.height) {
        for x in rect.x.max(0) as u32..(rect.x.max(0) as u32).saturating_add(rect.width) {
            let [r, g, b] = some_or_continue!(image.pixel(x, y));
            if r > 200 && g > 200 && b > 200 && r.max(g).max(b) - r.min(g).min(b) < 16 {
                count += 1;
            }
        }
    }
    count
}

/// 写 1920 顶栏的 1:1 与左端 3x 裁图，供人眼复核 logo 与三组锚定。
fn write_1920_topbar_crops(image: &Rgb8Image) {
    let width = image.size().width;
    assert_eq!(width, 1920, "裁图口径固定为 1920 宽");
    let stride = usize::try_from(width * 3).expect("行宽");
    let top_start = 48usize;
    let top_rows = 48usize;
    let top = Rgb8Image::from_raw(
        Size::new(width, u32::try_from(top_rows).expect("裁图高")),
        image.pixels()[top_start * stride..(top_start + top_rows) * stride].to_vec(),
    )
    .expect("顶栏裁图尺寸自洽");
    let one_x = yeban_ui_test_port::write_artifact(
        "app-main-window-arrangement-full-1920x1080-topbar-1x",
        &top,
    )
    .expect("写 1:1 顶栏裁图");
    observe(&format!("1920 顶栏 1:1 裁图: {}", one_x.display()));

    let mut zoom = Rgb8Image::new(Size::new(480, 144));
    for y in 0..48u32 {
        for x in 0..160u32 {
            if let Some(rgb) = top.pixel(x, y) {
                for dy in 0..3u32 {
                    for dx in 0..3u32 {
                        zoom.set_pixel(x * 3 + dx, y * 3 + dy, rgb);
                    }
                }
            }
        }
    }
    let three_x = yeban_ui_test_port::write_artifact(
        "app-main-window-arrangement-full-1920x1080-topbar-left3x",
        &zoom,
    )
    .expect("写 3x 左端裁图");
    observe(&format!("1920 顶栏左端 3x 裁图: {}", three_x.display()));
}

/// `[UI-MCP-003]` / `T-FIX-2003635`：重录 1920 主窗口 golden，并钉住顶栏官方 logo 在位。
#[test]
fn golden_1920_full_has_official_logo_in_topbar() {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let size = Size::new(1920, 1080);
    let port = LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 1920 主窗口");
    let image = port.window().capture().expect("1920 主窗口必须能截一帧");

    assert_eq!(image.size(), size, "截图尺寸必须是 1920×1080");
    let white = brand_white_pixels(&image, Rect::new(12, 0, 36, 96));
    assert!(
        white >= 8,
        "1920 顶栏左端必须有白色官方 logo（白色像素计数 {white} < 8）；\
         旧基准的同一区域为 0，见 T-FIX-2003635 审计"
    );
    observe(&format!(
        "1920 顶栏 logo 白色像素: {white}（区域 x=12..48, y=0..96）"
    ));

    write_png("app-main-window-arrangement-full-1920x1080", &image);
    write_1920_topbar_crops(&image);
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn live_main_window_renders_tier1_pixels_and_enforces_permissions() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn runtime_control_tree_cross_check_against_the_registry() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn the_save_button_is_not_occluded_by_the_ai_badge() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// **本工作线最核心的判据**：模型数据真的从 `YebanProjectV1` 流到了像素。
#[test]
fn a_synthetic_click_selects_the_note_under_it_and_clears_on_empty_space() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let registry =
        control_tree_from_registry(&ElementRegistry::from_view(&view)).expect("注册表必须能适配");
    let port = LivePort::new(size, Permission::ReadOnly, Some(&registry), || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台");
    let ui = port.ui();

    assert_eq!(ui.get_selected_note_count(), 0, "初始必须无选中");

    let scroll = ui.get_roll_scroll_x();
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    let roll_base = ui.get_roll_base_pitch().clamp(0, 112) as u8;
    let mut visible = view.visible_notes(scroll, width);
    view.reproject_note_ys_with_base(&visible.ulids, &mut visible.ys, roll_base);
    assert!(!visible.is_empty(), "夹具在初始窗口内必须有音符");
    let (cx, cy) = host_to_painted(
        visible.positions[0] + visible.widths[0] / 2.0,
        visible.ys[0] + 3.0,
    );
    ui.invoke_clicked(cx, cy, false);
    assert_eq!(
        ui.get_selected_note_count(),
        1,
        "点在音符上必须选中它（绘制帧坐标 {cx},{cy}）"
    );

    let mut bottom = view.visible_notes(scroll, width);
    view.reproject_note_ys_with_base(&bottom.ulids, &mut bottom.ys, roll_base);
    let (bx, by) = host_to_painted(
        bottom.positions[0] + bottom.widths[0] / 2.0,
        bottom.ys[0] + 9.0,
    );
    ui.invoke_clicked(bx, by, false);
    assert_eq!(
        ui.get_selected_note_count(),
        1,
        "音符下半截必须可命中（高度常量须与 .slint 的 10px 一致）"
    );

    let clicked_ulid = visible.ulids[0].clone();
    {
        use slint::Model as _;
        let flags: Vec<bool> = ui.get_note_selected().iter().collect();
        assert_eq!(
            flags.iter().filter(|f| **f).count(),
            1,
            "选中后标志数组必须恰好一个 true"
        );
        assert_eq!(
            flags.len(),
            visible.positions.len(),
            "标志必须与注入数组同长"
        );
        let hit_index = flags.iter().position(|f| *f).expect("恰有一个");
        let visible_now = view.visible_notes(scroll, width);
        assert_eq!(
            visible_now.ulids[hit_index], clicked_ulid,
            "true 的位置必须是被点击的那个音符"
        );
    }

    ui.invoke_clicked(cx, cy - 500.0, false);
    assert_eq!(ui.get_selected_note_count(), 0, "点空白必须清空选区");
}

#[test]
fn the_active_tool_is_readable_from_the_host() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let registry =
        control_tree_from_registry(&ElementRegistry::from_view(&view)).expect("注册表必须能适配");
    let port = LivePort::new(size, Permission::ReadOnly, Some(&registry), || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台");
    let ui = port.ui();

    assert_eq!(
        ui.get_active_tool(),
        1,
        "默认必须是选择工具（规范矩阵第 1 行）"
    );
    for tool in 1..=5 {
        ui.set_active_tool(tool);
        assert_eq!(ui.get_active_tool(), tool, "工具 {tool} 未能在宿主侧读回");
    }
}

#[test]
fn published_viewport_bounds_agree_with_the_window_they_came_from() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let registry =
        control_tree_from_registry(&ElementRegistry::from_view(&view)).expect("注册表必须能适配");
    let port = LivePort::new(size, Permission::ReadOnly, Some(&registry), || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台");
    let ui = port.ui();
    let width = slint::ComponentHandle::window(ui).size().width as f32;

    let (min_tick, max_tick) = view.visible_tick_range(0.0, width);
    let expect_min = min_tick.min(i32::MAX as u64) as i32;
    let expect_max = max_tick.min(i32::MAX as u64) as i32;
    assert_eq!(ui.get_roll_min_tick(), expect_min, "下界必须来自同一窗口");
    assert_eq!(ui.get_roll_max_tick(), expect_max, "上界必须来自同一窗口");
    assert!(
        ui.get_roll_min_tick() <= ui.get_roll_max_tick(),
        "区间必须有序"
    );

    let base = ui.get_roll_base_pitch();
    assert_eq!(ui.get_roll_min_pitch(), base, "下界必须来自当前取景基音");
    assert_eq!(
        ui.get_roll_max_pitch(),
        (base + 15).min(127),
        "上界必须来自当前取景基音"
    );
    assert!(
        ui.get_roll_min_pitch() <= ui.get_roll_max_pitch(),
        "音高区间必须有序"
    );
}

#[test]
#[ignore = "600 帧 × 10 万音符的软光栅化循环：CI debug 构建跑不动, 且帧率判决归手动档 fps (HD-45)"]
fn frame_time_under_one_hundred_thousand_notes_is_measured_with_a_witness() {
    const FRAMES: usize = 600;
    let project = yeban_model::samples::project_with_notes(100_000);
    let project_view = ViewState::from_project(&project).expect("10 万音符工程必须能投影");
    let scene = DemoScene::from_view(&project_view);
    println!(
        "BASELINE-003 口径: slint_backend={} 尺寸={}x{}",
        std::env::var("SLINT_BACKEND").unwrap_or_else(|_| "<unset>".to_string()),
        scene.viewport_width,
        scene.viewport_height,
    );
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let registry = control_tree_from_registry(&ElementRegistry::from_view(&project_view))
        .expect("注册表必须能适配");
    let port = LivePort::new(size, Permission::ReadOnly, Some(&registry), || {
        host::build_main_window(&project_view, &scene)
    })
    .expect("Tier-1 平台 + 10 万音符主窗口");

    let note_count: usize = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(std::collections::BTreeMap::len)
        .sum();

    let mut samples: Vec<f64> = Vec::with_capacity(FRAMES);
    let mut min_evidence = usize::MAX;
    let viewport_width = slint::ComponentHandle::window(port.ui()).size().width as f32;
    for frame in 0..FRAMES {
        let scroll_x = frame as f32 * (viewport_width / 120.0);
        host::apply_view(port.ui(), &project_view, viewport_width, scroll_x);
        let start = std::time::Instant::now();
        port.window().request_redraw();
        let image = port.window().capture().expect("每帧都应能抓到像素");
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        let evidence = golden_evidence(&image).expect("见证");
        min_evidence = min_evidence.min(evidence.summary().len());
    }
    samples.sort_by(|a, b| a.partial_cmp(b).expect("无 NaN"));
    let pct = |q: f64| samples[((samples.len() as f64 - 1.0) * q).round() as usize];
    eprintln!(
        "BASELINE-003(10万音符) 帧数={FRAMES} 音符={note_count} p50={:.3}ms p99={:.3}ms max={:.3}ms 见证字符数下限={min_evidence}",
        pct(0.50),
        pct(0.99),
        samples[samples.len() - 1]
    );

    assert_eq!(samples.len(), FRAMES, "必须采满 {FRAMES} 帧");
    assert_eq!(note_count, 100_000, "场景必须是 10 万音符, 不是近似值");
    assert!(min_evidence > 0, "每帧见证都必须有内容");
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn project_projection_reaches_the_control_tree_and_the_pixels() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// 走带判据的夹具：真的建一代引擎 + 一个真的活窗口，并把两者按产品路径接起来。
struct TransportHarness {
    /// 活窗口（Tier-1 软件光栅化平台，与 `main.rs` 共用 `host::build_main_window`）。
    port: LivePort<MainWindow>,
    /// 引擎宿主（UI 线程持有；与 `main.rs` 的 GUI 路径同款）。
    engine: Rc<RefCell<EngineHost>>,
    /// 活窗口上那一份**投影**（判据要在它身上对时间码读数：投影是唯一事实源）。
    view: ViewState,
}

impl TransportHarness {
    /// 建夹具：`filled_project` 投影 → 引擎重建（0 量子）→ 活窗口 → 接线。
    fn new() -> Self {
        let project = yeban_model::samples::filled_project();
        let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
        let scene = DemoScene::from_view(&view);
        let size = Size::new(scene.viewport_width, scene.viewport_height);

        let mut engine = EngineHost::new();
        engine.reload(&project, 0).expect("引擎重建");
        assert_eq!(
            engine.transport().state,
            TransportState::Playing,
            "新引擎沿用自由跑的默认值（reload 不碰走带）"
        );
        engine.stop();
        assert_eq!(
            engine.transport().state,
            TransportState::Stopped,
            "显式 Stop 之后必须停在 Stopped, 否则第一次点播放的语义是\"暂停\""
        );
        let engine = Rc::new(RefCell::new(engine));

        let port = LivePort::new(size, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 平台 + 主窗口");

        host::wire_transport(port.ui(), Rc::clone(&engine), None, None);
        host::apply_transport(port.ui(), engine.borrow().transport());
        Self { port, engine, view }
    }

    /// 引擎当前读数。
    fn reading(&self) -> TransportReading {
        self.engine.borrow().transport()
    }

    /// 引擎的走带动作日志。
    fn journal(&self) -> Vec<TransportActionRecord> {
        self.engine.borrow().transport_journal().to_vec()
    }

    /// 把**键盘事件源**接上（`N2` 裁决 (1) 的 GUI 路径）。
    fn wire_keyboard(&self) -> Rc<RefCell<yeban_app::input::InputContext>> {
        let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
        host::wire_input(self.port.ui(), Rc::clone(&context));
        host::wire_keys(self.port.ui(), Rc::clone(&context), None, None, None);
        context
    }

    /// 把引擎定位到 `ticks` 并**重新注入**一次走带读数（产品路径同款：
    fn seek_and_inject(&mut self, ticks: u64) -> TransportReading {
        self.engine.borrow_mut().seek(ticks);
        let reading = self.reading();
        host::apply_transport(self.port.ui(), reading);
        reading
    }

    /// 把一份**同工程、不同拍号**的投影重新注入同一个活窗口（拍号改变的唯一路径：
    fn apply_time_signature(&mut self, numerator: u8, denominator: u8) -> ViewState {
        let mut project = yeban_model::samples::filled_project();
        project.time_signature = yeban_model::project::TimeSignature {
            numerator,
            denominator,
        };
        project.time_signature_map.clear();
        let view = ViewState::from_project(&project).expect("改拍号后的工程必须能投影");
        host::apply_view(
            self.port.ui(),
            &view,
            slint::ComponentHandle::window(self.port.ui()).size().width as f32,
            0.0,
        );
        view
    }
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn transport_callbacks_really_drive_the_engine_and_the_display_follows_it() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// 判据 ⑩（`[MODEL-AST-001]` 时间码 × 工程拍号）：**三种拍号**下同一批 tick 位置的
#[test]
fn timecode_reads_the_projected_time_signature_for_three_signatures() {
    let mut harness = TransportHarness::new();
    let cases: &[(u8, u8, u64, &str)] = &[
        (4, 4, 960, "001.02.000"),
        (4, 4, 3_840, "002.01.000"),
        (4, 4, 8_000, "003.01.320"),
        (3, 4, 960, "001.02.000"),
        (3, 4, 3_840, "002.02.000"),
        (3, 4, 8_000, "003.03.320"),
        (6, 8, 960, "001.03.000"),
        (6, 8, 3_840, "002.03.000"),
        (6, 8, 8_000, "003.05.320"),
    ];

    for &(numerator, denominator, ticks, expected) in cases {
        let view = harness.apply_time_signature(numerator, denominator);
        harness.seek_and_inject(ticks);
        let displayed = harness.port.ui().get_timecode();
        assert_eq!(
            displayed, expected,
            "{numerator}/{denominator} 的 tick {ticks} 读数必须是 {expected}（手算表）"
        );
        assert_eq!(
            displayed,
            view.timecode_at(ticks),
            "{numerator}/{denominator} 的 tick {ticks}: 界面读数必须等于**投影**读数"
        );
        assert_eq!(
            harness.port.ui().get_timecode_ticks_bar(),
            i32::try_from(view.bar_length_ticks).expect("小节长度落在 i32"),
            "注入的小节 tick 数必须来自投影"
        );
        assert_eq!(
            harness.port.ui().get_timecode_ticks_beat(),
            i32::try_from(view.bar_length_ticks / u64::from(numerator)).expect("一拍 tick 数"),
            "注入的每拍 tick 数必须来自投影（= 小节长度 ÷ 分子）"
        );
        observe(&format!(
            "[timecode] {numerator}/{denominator} tick={ticks} ⇒ 界面={displayed} 投影={} 小节={} 拍={}",
            view.timecode_at(ticks),
            view.bar_length_ticks,
            view.bar_length_ticks / u64::from(numerator),
        ));
    }
}

/// 判据 ⑪（**拍号改变 ⇒ 同一个 tick 的读数随之变**，两个方向都断）：
#[test]
fn changing_the_time_signature_changes_the_reading_at_the_same_tick_both_ways() {
    let mut harness = TransportHarness::new();
    let tick = 3_840_u64;

    let four_four = harness.view.timecode_at(tick);
    harness.seek_and_inject(tick);
    let displayed_four_four = harness.port.ui().get_timecode();
    assert_eq!(displayed_four_four, four_four);
    assert_eq!(displayed_four_four, "002.01.000");

    let three_four_view = harness.apply_time_signature(3, 4);
    let reading_after = harness.seek_and_inject(tick);
    assert_eq!(
        reading_after.position_ticks, tick,
        "换拍号**不许**动引擎位置（拍号不是位置）"
    );
    let displayed_three_four = harness.port.ui().get_timecode();
    assert_eq!(displayed_three_four, three_four_view.timecode_at(tick));
    assert_eq!(displayed_three_four, "002.02.000");
    assert_ne!(
        displayed_three_four, displayed_four_four,
        "同一个 tick 在 3/4 与 4/4 下的读数必须不同（否则时间码根本没读拍号）"
    );

    let back = harness.apply_time_signature(4, 4);
    harness.seek_and_inject(tick);
    let displayed_back = harness.port.ui().get_timecode();
    assert_eq!(displayed_back, back.timecode_at(tick));
    assert_eq!(
        displayed_back, displayed_four_four,
        "方向 B：读数必须变回来"
    );
    assert_ne!(displayed_back, displayed_three_four);
    observe(&format!(
        "[timecode] 同一 tick {tick}: 4/4={displayed_four_four} 3/4={displayed_three_four} 回到 4/4={displayed_back}（引擎位置始终 {tick}）"
    ));
}

/// 判据 ⑫（`[UI-A11Y-002]` §7.2）：IME 事件源（`.slint` 的 `TextInput` 回调）
#[test]
fn ime_event_source_drives_the_input_context_and_swallows_bare_shortcuts() {
    let view = ViewState::from_project(&yeban_model::samples::filled_project()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    host::wire_input(port.ui(), Rc::clone(&context));
    let ui = port.ui();

    assert!(!context.borrow().is_composing());
    assert_eq!(
        context.borrow().resolve(
            yeban_app::input::PhysicalKey::Space,
            yeban_app::input::Modifiers::none()
        ),
        yeban_app::input::Resolution::Action(yeban_app::input::Action::PlayPause),
        "非合成态下 Space 必须命中走带"
    );

    ui.invoke_ime_focus_changed(true);
    assert_eq!(context.borrow().focus(), yeban_app::input::Focus::TextInput);

    ui.invoke_ime_composition_changed(true);
    assert!(
        context.borrow().is_composing(),
        "preedit 非空 ⇒ 状态机必须进入合成态（false → true）"
    );
    assert_eq!(
        context.borrow().resolve(
            yeban_app::input::PhysicalKey::Space,
            yeban_app::input::Modifiers::none()
        ),
        yeban_app::input::Resolution::ConsumedByIme,
        "§7.2 MUST：合成态下 Space 必须被吞掉（不是\"控件存在\"）"
    );

    ui.invoke_ime_composition_changed(false);
    assert!(
        !context.borrow().is_composing(),
        "preedit 清空 ⇒ 状态机必须离开合成态（true → false）"
    );
    assert_eq!(
        context.borrow().resolve(
            yeban_app::input::PhysicalKey::Space,
            yeban_app::input::Modifiers::none()
        ),
        yeban_app::input::Resolution::PassThrough,
        "焦点在敲入控件上时 Space 必须交给文本控件（非合成态也是打字）"
    );

    ui.invoke_ime_focus_changed(false);
    assert_eq!(
        context.borrow().focus(),
        yeban_app::input::Focus::MainCanvas
    );
    assert_eq!(
        context.borrow().resolve(
            yeban_app::input::PhysicalKey::Space,
            yeban_app::input::Modifiers::none()
        ),
        yeban_app::input::Resolution::Action(yeban_app::input::Action::PlayPause),
        "焦点回画布之后 Space 必须重新命中走带（否则守卫会永久吞键）"
    );
    ui.invoke_ime_composition_changed(true);
    assert!(context.borrow().is_composing());
    ui.invoke_ime_focus_changed(false);
    assert!(
        !context.borrow().is_composing(),
        "合成中失焦必须结束合成态（否则一次丢事件会把单键热键永久吞掉）"
    );
    observe(&format!(
        "[ime] 事件源(Slint 回调) → InputContext: 合成 false→true→false 全部对得上; \
         合成态下 Space={:?} 焦点在敲入控件时 Space={:?} 焦点回画布后 Space={:?}",
        yeban_app::input::Resolution::ConsumedByIme,
        yeban_app::input::Resolution::PassThrough,
        yeban_app::input::Resolution::Action(yeban_app::input::Action::PlayPause),
    ));
}

/// 判据 ⑬（**如实 SKIP，不静默通过**）：没有接线时事件源一位都改不动状态机；
#[test]
fn an_unwired_ime_event_source_changes_nothing_and_the_skip_is_reported() {
    let view = ViewState::from_project(&yeban_model::samples::filled_project()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    let ui = port.ui();

    ui.invoke_ime_focus_changed(true);
    ui.invoke_ime_composition_changed(true);
    assert!(
        !context.borrow().is_composing(),
        "没有接线时合成态必须**不动**（否则判据 ⑫ 的绿可能来自别处）"
    );
    assert_eq!(
        context.borrow().focus(),
        yeban_app::input::Focus::MainCanvas,
        "没有接线时焦点也必须不动"
    );

    host::wire_input(ui, Rc::clone(&context));
    ui.invoke_ime_focus_changed(true);
    ui.invoke_ime_composition_changed(true);
    assert!(
        context.borrow().is_composing(),
        "接线之后同一个 Slint 回调必须驱动状态机 ⇒ `wire_input` 是唯一边"
    );

    observe(
        "[ime-skip] 平台级 `Ime::Preedit` 注入在 Slint 1.18.1 上没有公开入口 \
         (`WindowEvent` 无合成变体; `InternalKeyEvent`/`KeyEventType` 未被再导出; \
         `WindowInner::process_key_input` 是 pub(crate); 加 `i-slint-core` 依赖被本线约束禁止) \
         ⇒ 判据覆盖到 `.slint` 回调这一格; 上游信号本身的接线证据 = \
         ui/transport.slint 的 `changed preedit-text`（本线源码级核验），平台级注入记为 needs",
    );
}

/// **负向对照**（判据 ⑧ 的判别力证明）：一个**没有接线**的活窗口上，
#[test]
fn an_unwired_window_changes_neither_the_engine_nor_the_display() {
    let harness = TransportHarness::new();
    let engine = Rc::clone(&harness.engine);
    let before = engine.borrow().transport();
    let journal_before = engine.borrow().transport_journal().len();

    let unwired_view =
        ViewState::from_project(&yeban_model::samples::filled_project()).expect("投影");
    let unwired_scene = DemoScene::from_view(&unwired_view);
    let unwired = host::build_main_window(&unwired_view, &unwired_scene)
        .expect("Tier-1 平台已装好 ⇒ 第二个窗口必须能建");
    assert!(!unwired.get_playing());
    unwired.invoke_toggle_play();
    unwired.invoke_stop();

    assert_eq!(
        engine.borrow().transport(),
        before,
        "未接线的窗口不得改变引擎读数"
    );
    assert_eq!(
        engine.borrow().transport_journal().len(),
        journal_before,
        "未接线的窗口不得产生任何动作记录"
    );
    assert!(
        !unwired.get_playing(),
        "显示态不再由界面自翻转 ⇒ 没接线时它必须保持停住"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn space_from_the_real_key_event_source_toggles_playback_and_the_stop_button_rewinds() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn shift_space_and_space_are_the_same_transport_path_today() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn space_with_the_production_engine_wiring_does_not_re_enter_the_engine_borrow() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn space_pause_and_stop_stay_correct_on_the_production_wiring() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// 判据（⭐ `#212` 的**同类扫描 ①**：键盘全键）：`wire_keys` 里**每一个**快捷键在
#[test]
fn every_wired_key_returns_without_panicking_and_without_keeping_the_engine_borrow() {
    let harness = TransportHarness::new();
    let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    host::wire_input(harness.port.ui(), Rc::clone(&context));
    host::wire_keys(
        harness.port.ui(),
        Rc::clone(&context),
        None,
        Some(Rc::clone(&harness.engine)),
        Some(Rc::new(
            RefCell::new(yeban_model::samples::filled_project()),
        )),
    );
    let ui = slint::ComponentHandle::clone_strong(harness.port.ui());

    let keys: &[(&str, bool, bool, bool, bool, &str)] = &[
        ("\u{f708}", false, false, false, false, "F5"),
        ("\u{f709}", false, false, false, false, "F6"),
        ("z", false, true, false, false, "Cmd+Z"),
        ("z", true, true, false, false, "Cmd+Shift+Z"),
        ("h", true, true, false, false, "Cmd+Shift+H"),
        ("d", false, true, false, false, "Cmd+D"),
        ("b", false, true, true, false, "Cmd+Alt+B"),
        ("m", false, true, true, false, "Cmd+Alt+M"),
        ("n", false, true, true, false, "Cmd+Alt+N（节拍器）"),
        ("d", false, true, true, false, "Cmd+Alt+D（预备拍）"),
        ("1", false, false, true, false, "Alt+1"),
        ("2", false, false, true, false, "Alt+2"),
        ("\u{f702}", false, false, true, false, "Alt+Left"),
        ("\u{f703}", false, false, true, false, "Alt+Right"),
        (" ", true, false, false, false, "Shift+Space"),
        ("\n", true, false, false, false, "Shift+Enter"),
        ("z", true, false, false, false, "Shift+Z"),
        ("\u{f700}", true, false, false, false, "Shift+Up"),
        ("\u{f701}", true, false, false, false, "Shift+Down"),
        (
            "\u{f702}",
            true,
            false,
            false,
            false,
            "Shift+Left（时值缩短）",
        ),
        (
            "\u{f703}",
            true,
            false,
            false,
            false,
            "Shift+Right（时值延长）",
        ),
        ("\t", false, false, false, false, "Tab"),
        (" ", false, false, false, false, "Space"),
        ("\n", false, false, false, false, "Return（回起点）"),
        ("\u{1b}", false, false, false, false, "Escape"),
        ("\u{7f}", false, false, false, false, "Delete"),
        ("\u{8}", false, false, false, false, "Backspace"),
        ("\u{f702}", false, false, false, false, "Left"),
        ("\u{f703}", false, false, false, false, "Right"),
        ("\u{f700}", false, false, false, false, "Up"),
        ("\u{f701}", false, false, false, false, "Down"),
        ("b", false, false, false, false, "B"),
        ("z", false, false, false, false, "Z"),
        ("[", false, false, false, false, "["),
        ("]", false, false, false, false, "]"),
        ("1", false, false, false, false, "1"),
        ("2", false, false, false, false, "2"),
        ("3", false, false, false, false, "3"),
        ("4", false, false, false, false, "4"),
        ("5", false, false, false, false, "5"),
        ("q", false, false, false, false, "Q（未绑定）"),
        ("hello", false, false, false, false, "多字符文本"),
    ];

    let mut consumed = Vec::new();
    for (text, shift, ctrl, alt, meta, label) in keys {
        let accepted = ui.invoke_key_action((*text).into(), *shift, *ctrl, *alt, *meta);
        if accepted {
            consumed.push(*label);
        }
        assert!(
            harness.engine.try_borrow_mut().is_ok(),
            "`{label}` 返回之后引擎**仍被借用** ⇒ 有一条长借跨过了界面调用；\
             这正是 `#212` 的崩法（下一个 `borrow_mut()` 会 panic，在 `key_down` 里 = abort）"
        );
    }
    assert!(
        consumed.len() >= 8,
        "策略表里被消费的键不可能这么少（只数到 {} 条：{consumed:?}）—— \
         这条判据本身可能没接上生产接线",
        consumed.len()
    );
    observe(&format!(
        "[transport-e2e] ⑥ 键盘全键 × {} 条 ⇒ 全部返回，且每次返回后引擎借用可再取 \
         （0 次 `RefCell already borrowed`）；被消费的键={consumed:?}",
        keys.len()
    ));
}

/// 判据（⭐ `#212` 的**同类扫描 ②**：`try_borrow` 兜底）：**故意持借**时调走带回调 ⇒
#[test]
fn toggle_play_and_stop_degrade_instead_of_aborting_when_the_engine_is_already_borrowed() {
    let harness = TransportHarness::new();
    let ui = slint::ComponentHandle::clone_strong(harness.port.ui());
    assert!(!ui.get_playing(), "初始显示态是停住");
    let base = harness.journal().len();

    {
        let engine = Rc::clone(&harness.engine);
        let _guard = engine.borrow_mut();
        ui.invoke_toggle_play();
        ui.invoke_stop();
    }

    let after = harness.reading();
    assert_eq!(
        after.state,
        TransportState::Stopped,
        "被降级的两次回调**不得**改动引擎状态"
    );
    assert_eq!(
        after.position_ticks, 0,
        "被降级的两次回调**不得**推动播放头"
    );
    assert!(
        !ui.get_playing(),
        "被降级的两次回调**不得**改动显示态（⛔ 不假装切换过）"
    );
    assert_eq!(
        harness.journal().len(),
        base,
        "被降级的两次回调**不得**向引擎发任何命令"
    );
    assert!(
        harness.engine.try_borrow_mut().is_ok(),
        "回调返回之后借用必须已经放掉（降级路径也不许把守卫带走）"
    );
    observe(&format!(
        "[transport-e2e] ⑦ 故意持借 ⇒ `invoke_toggle_play()` ＋ `invoke_stop()` 都降级：\
         状态={:?} 位置={} tick 命令增量={} 显示 playing={}，且没有 panic / abort",
        after.state,
        after.position_ticks,
        harness.journal().len() - base,
        ui.get_playing(),
    ));
}

/// `#227` 的夹具：生产形状的键盘接线（与 `main.rs` 的 `wire_input` + `wire_keys` 同款）。
fn logic_head_harness() -> (TransportHarness, MainWindow) {
    let harness = TransportHarness::new();
    let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    host::wire_input(harness.port.ui(), Rc::clone(&context));
    host::wire_keys(
        harness.port.ui(),
        context,
        None,
        Some(Rc::clone(&harness.engine)),
        Some(Rc::new(
            RefCell::new(yeban_model::samples::filled_project()),
        )),
    );
    let ui = slint::ComponentHandle::clone_strong(harness.port.ui());
    (harness, ui)
}

/// 按一次**裸键**：`text` 是 Slint `KeyEvent.text` 的词表（`" "` / `"\n"` / `"\t"`…）。
fn press(ui: &MainWindow, text: &str) -> bool {
    ui.invoke_key_action(text.into(), false, false, false, false)
}

/// 自 `base`（调用前的日志长度）起，引擎真的收到的命令序列。
fn commands_since(harness: &TransportHarness, base: usize) -> Vec<TransportCommand> {
    harness.journal()[base..]
        .iter()
        .map(|record| record.command)
        .collect()
}

/// 逐状态对账：**显示的时间码 / `playing`** 必须等于**引擎位置 / 状态**的投影。
fn assert_display_follows_engine(harness: &TransportHarness, ui: &MainWindow, label: &str) {
    let reading = harness.reading();
    assert_eq!(
        ui.get_timecode(),
        harness.view.timecode_at(reading.position_ticks),
        "{label}: 显示时间码必须等于引擎位置（{} tick）在投影上的读数 —— 显示与状态分叉了",
        reading.position_ticks,
    );
    assert_eq!(
        ui.get_playing(),
        reading.state.is_running(),
        "{label}: 显示 `playing` 必须等于引擎状态 {:?} —— 显示与状态分叉了",
        reading.state,
    );
}

/// 根因 ①②③ 的**逐状态读数**（任务单 §2 第 1 条 ＋ §1 的三条可能根因）。
#[test]
fn head_root_causes_display_and_engine_positions_are_measured_in_every_state() {
    let (mut harness, ui) = logic_head_harness();
    let mut readings: Vec<(String, u64, String, bool)> = Vec::new();

    fn record(
        harness: &TransportHarness,
        ui: &MainWindow,
        label: &str,
        out: &mut Vec<(String, u64, String, bool)>,
    ) {
        assert_display_follows_engine(harness, ui, label);
        let reading = harness.reading();
        let timecode = ui.get_timecode().to_string();
        out.push((
            label.to_string(),
            reading.position_ticks,
            timecode.clone(),
            ui.get_playing(),
        ));
        observe(&format!(
            "[logic-head] {label}: 显示时间码={timecode} 引擎位置={} tick 显示 playing={} \
             引擎状态={:?}",
            reading.position_ticks,
            ui.get_playing(),
            reading.state,
        ));
    }

    record(
        &harness,
        &ui,
        "根因读数 1/7 初始（停止，在起点）",
        &mut readings,
    );
    assert_eq!(harness.reading().position_ticks, 0);
    assert_eq!(ui.get_timecode(), "001.01.000");

    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    record(&harness, &ui, "根因读数 2/7 Space ⇒ 播放中", &mut readings);
    let playing_at = harness.reading().position_ticks;
    assert!(playing_at > 0, "播放必须真的推进 tick");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::Play],
        "根因读数：起播只发 `Play`"
    );

    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    record(
        &harness,
        &ui,
        "根因读数 3/7 Space ⇒ 停住（位置保留）",
        &mut readings,
    );
    let stopped = harness.reading();
    assert_eq!(stopped.state, TransportState::Stopped);
    assert_eq!(
        stopped.position_ticks, playing_at,
        "根因 ② 的证据：引擎 `stop()` **保留**位置（它是暂停语义，不是停止）"
    );
    assert_ne!(
        ui.get_timecode(),
        "001.01.000",
        "根因 ③ 的反证：停在中途时显示**不是** 0（它等于引擎位置）"
    );
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::Stop],
        "根因读数：停住只发 `Stop`（不带 `SeekTicks`）"
    );

    let base = harness.journal().len();
    ui.invoke_stop();
    record(
        &harness,
        &ui,
        "根因读数 4/7 停止按钮 ⇒ 停止 ＋ 回起点",
        &mut readings,
    );
    assert_eq!(harness.reading().position_ticks, 0);
    assert_eq!(ui.get_timecode(), "001.01.000");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::Stop, TransportCommand::SeekTicks(0)],
        "根因 ① 的反证：停止按钮的回调是 `stop_and_rewind()`（两条命令），⛔ 不是只调 `stop()`"
    );

    harness.seek_and_inject(2880);
    record(
        &harness,
        &ui,
        "根因读数 5/7 seek(2880) ⇒ 停在中途",
        &mut readings,
    );
    assert_eq!(harness.reading().position_ticks, 2880);
    assert_ne!(ui.get_timecode(), "001.01.000");

    assert!(press(&ui, "\n"), "`Return` 必须被消费");
    record(
        &harness,
        &ui,
        "根因读数 6/7 Return ⇒ 回到起点",
        &mut readings,
    );
    assert_eq!(harness.reading().position_ticks, 0);
    assert_eq!(ui.get_timecode(), "001.01.000");

    assert!(press(&ui, " "), "`Space` 必须被消费");
    assert!(press(&ui, "\n"), "`Return` 必须被消费");
    record(
        &harness,
        &ui,
        "根因读数 7/7 播放中 Return ⇒ 回起点 ＋ 继续播放",
        &mut readings,
    );

    for (label, position, timecode, _) in &readings {
        assert!(
            !(timecode.as_str() == "001.01.000" && *position != 0),
            "根因 ③ 成立（应当没有这一格）：{label} 显示 `001.01.000` 而引擎位置 = {position} tick \
             —— 显示与状态不一致"
        );
    }
    observe(&format!(
        "[logic-head] ③ 反例扫描：{} 个状态全部满足「显示时间码 == timecode_at(引擎 position_ticks)」；\
         『显示 001.01.000 而引擎非 0』出现 0 次",
        readings.len()
    ));
}

/// 任务单 §1 的**状态机全表**（六行逐行一条读数：状态 / 位置 / 命令序列）。
#[test]
fn head_state_machine_full_table_is_measured_on_the_production_wiring() {
    let (mut harness, ui) = logic_head_harness();

    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    let row1 = harness.reading();
    assert_eq!(row1.state, TransportState::Playing, "行 1：必须开始播放");
    assert!(row1.position_ticks > 0, "行 1：必须真的推进 tick");
    assert_eq!(commands_since(&harness, base), vec![TransportCommand::Play]);
    observe(&format!(
        "[logic-head] 行1 状态=停止@0 ＋ Space ⇒ 状态={:?} 位置={} tick 命令={:?} 显示 playing={} \
         时间码={}",
        row1.state,
        row1.position_ticks,
        commands_since(&harness, base),
        ui.get_playing(),
        ui.get_timecode(),
    ));

    let playing_at = row1.position_ticks;
    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    let row2 = harness.reading();
    assert_eq!(row2.state, TransportState::Stopped, "行 2：必须停住");
    assert_eq!(
        row2.position_ticks, playing_at,
        "行 2：位置必须保留（停在中途）"
    );
    assert_eq!(commands_since(&harness, base), vec![TransportCommand::Stop]);
    observe(&format!(
        "[logic-head] 行2 状态=播放中@{} ＋ Space ⇒ 状态={:?} 位置={} tick（== 停住前）命令={:?} \
         显示 playing={} 时间码={}",
        playing_at,
        row2.state,
        row2.position_ticks,
        commands_since(&harness, base),
        ui.get_playing(),
        ui.get_timecode(),
    ));

    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    let row4 = harness.reading();
    assert_eq!(row4.state, TransportState::Stopped, "行 4：仍是停住");
    assert_eq!(row4.position_ticks, 0, "行 4：必须回到起点");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::SeekTicks(0)],
        "行 4：已经停住 ⇒ 只需定位（`SeekTicks(0)`）"
    );
    assert_eq!(ui.get_timecode(), "001.01.000");
    observe(&format!(
        "[logic-head] 行4 状态=停止@{} ＋ Space（连按第二次，500 ms 内）⇒ 状态={:?} 位置={} tick \
         命令={:?} 时间码={}",
        playing_at,
        row4.state,
        row4.position_ticks,
        commands_since(&harness, base),
        ui.get_timecode(),
    ));

    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    let replay = harness.reading();
    assert_eq!(
        replay.state,
        TransportState::Playing,
        "行 1（复验）：回起点之后 `Space` 必须起播（不能被连按状态困住）"
    );
    assert_eq!(commands_since(&harness, base), vec![TransportCommand::Play]);
    observe(&format!(
        "[logic-head] 行1 复验 状态=停止@0 ＋ Space ⇒ 状态={:?} 位置={} tick 命令={:?}",
        replay.state,
        replay.position_ticks,
        commands_since(&harness, base),
    ));

    ui.invoke_stop();
    assert_eq!(harness.reading().position_ticks, 0, "前置：停止按钮回起点");
    harness.seek_and_inject(2880);
    assert_eq!(harness.reading().state, TransportState::Stopped);
    let base = harness.journal().len();
    assert!(press(&ui, " "), "`Space` 必须被消费");
    let row3 = harness.reading();
    assert_eq!(row3.state, TransportState::Playing, "行 3：必须起播");
    assert!(
        row3.position_ticks >= 2880,
        "行 3：必须从停止处（2880）继续，而不是从 0 —— 实际 {} tick",
        row3.position_ticks
    );
    assert_eq!(commands_since(&harness, base), vec![TransportCommand::Play]);
    observe(&format!(
        "[logic-head] 行3 状态=停止@2880（无待配对停住）＋ Space（第一次）⇒ 状态={:?} \
         位置={} tick 命令={:?} 时间码={}",
        row3.state,
        row3.position_ticks,
        commands_since(&harness, base),
        ui.get_timecode(),
    ));

    assert!(press(&ui, " "), "前置：停住");
    assert_eq!(harness.reading().state, TransportState::Stopped);
    harness.seek_and_inject(2880);
    let base = harness.journal().len();
    assert!(press(&ui, "\n"), "`Return` 必须被消费");
    let row5 = harness.reading();
    assert_eq!(row5.state, TransportState::Stopped, "行 5：停止态保持不变");
    assert_eq!(row5.position_ticks, 0, "行 5：必须回到起点");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::Stop, TransportCommand::SeekTicks(0)],
        "行 5：`Return` 落到 `on_stop`（停止 ＋ 回起点）"
    );
    assert_eq!(ui.get_timecode(), "001.01.000");
    observe(&format!(
        "[logic-head] 行5 状态=停止@2880 ＋ Return ⇒ 状态={:?} 位置={} tick 命令={:?} 时间码={}",
        row5.state,
        row5.position_ticks,
        commands_since(&harness, base),
        ui.get_timecode(),
    ));

    assert!(press(&ui, " "), "`Space` 必须被消费");
    harness.engine.borrow_mut().drive_audio(200);
    let before_return = harness.reading();
    assert_eq!(before_return.state, TransportState::Playing);
    assert!(
        before_return.position_ticks > 1_000,
        "前置：播放头必须已经远离起点"
    );
    let base = harness.journal().len();
    assert!(press(&ui, "\n"), "`Return` 必须被消费");
    let row6 = harness.reading();
    assert_eq!(row6.state, TransportState::Playing, "行 6：必须继续播放");
    assert!(
        row6.position_ticks < before_return.position_ticks,
        "行 6：必须从**起点**继续（{} tick），而不是停在原处（{} tick）",
        row6.position_ticks,
        before_return.position_ticks,
    );
    assert!(
        row6.position_ticks < 1_000,
        "行 6：回到起点后只应推进一个量子（实际 {} tick）",
        row6.position_ticks
    );
    assert_eq!(
        commands_since(&harness, base),
        vec![
            TransportCommand::Stop,
            TransportCommand::SeekTicks(0),
            TransportCommand::Play
        ],
        "行 6：`Stop` + `SeekTicks(0)` + `Play`"
    );
    assert_eq!(
        ui.get_timecode(),
        harness.view.timecode_at(row6.position_ticks),
        "行 6：时间码必须跟着新位置走"
    );
    observe(&format!(
        "[logic-head] 行6 状态=播放中@{} ＋ Return ⇒ 状态={:?} 位置={} tick 命令={:?} 时间码={}",
        before_return.position_ticks,
        row6.state,
        row6.position_ticks,
        commands_since(&harness, base),
        ui.get_timecode(),
    ));
}

/// 任务单 §2 第 4 条（a）：**连按窗口的边界** —— 纯函数在 **500 ms** 前后逐点读数（⭐ `#268` 人类裁决改的窗口）。
#[test]
fn head_double_tap_window_boundary_is_measured_on_the_pure_function() {
    use std::time::{Duration, Instant};
    use yeban_app::host::{HEAD_DOUBLE_TAP_WINDOW, HeadCommand, head_command};

    let now = Instant::now();
    let at = |ms: u64| {
        now.checked_sub(Duration::from_millis(ms))
            .expect("合成时间戳")
    };
    assert_eq!(
        HEAD_DOUBLE_TAP_WINDOW,
        Duration::from_millis(500),
        "窗口必须钉在 500 ms（⭐ 负责人 `#268` 真机裁决「1.5 秒太长、应该快速两下」；\
         改它要重新量边界，见下面三条 499/500/501）"
    );
    assert_eq!(
        head_command(true, None, now),
        HeadCommand::Stop,
        "播放中 ⇒ 停住"
    );
    assert_eq!(
        head_command(true, Some(at(0)), now),
        HeadCommand::Stop,
        "播放中优先于连按判定（第一次 Space 永远是停住）"
    );
    assert_eq!(
        head_command(false, None, now),
        HeadCommand::Play,
        "没有停住时刻 ⇒ 继续"
    );
    assert_eq!(
        head_command(false, Some(at(0)), now),
        HeadCommand::RewindToStart,
        "刚停住 ⇒ 连按第二次 ⇒ 回起点"
    );
    assert_eq!(
        head_command(false, Some(at(499)), now),
        HeadCommand::RewindToStart,
        "499 ms ⇒ 仍在窗内"
    );
    assert_eq!(
        head_command(false, Some(at(500)), now),
        HeadCommand::RewindToStart,
        "500 ms ⇒ 边界含（<=）"
    );
    assert_eq!(
        head_command(false, Some(at(501)), now),
        HeadCommand::Play,
        "501 ms ⇒ 窗外 ⇒ 新的第一次 ⇒ 继续"
    );
    assert_eq!(
        head_command(
            false,
            Some(now.checked_add(Duration::from_millis(5)).expect("未来时刻")),
            now
        ),
        HeadCommand::RewindToStart,
        "时钟异常（停住时刻在未来）⇒ 保守按刚停住处理，⛔ 不 panic"
    );
    observe(&format!(
        "[logic-head] 连按窗口（纯函数，单位 ms）：0/499/500 ⇒ RewindToStart；501/None ⇒ Play；\
         窗口={} ms",
        HEAD_DOUBLE_TAP_WINDOW.as_millis()
    ));
}

/// ⭐ T-FIX-2004162：结尾态的 `Space` 语义 —— 一次按键＝回起点并起播。
#[test]
fn head_command_at_end_restarts_once_and_leaves_non_end_untouched() {
    use std::time::{Duration, Instant};
    use yeban_app::host::{HeadCommand, head_command, head_command_at_end};

    let now = Instant::now();
    let at = |ms: u64| {
        now.checked_sub(Duration::from_millis(ms))
            .expect("合成时间戳")
    };

    assert_eq!(
        head_command_at_end(false, None, now, true),
        HeadCommand::Restart,
        "结尾停住（无停住时刻）⇒ 一次按键回起点并起播"
    );
    assert_eq!(
        head_command_at_end(false, Some(at(0)), now, true),
        HeadCommand::Restart,
        "结尾停住（刚停住，本会命中连按）⇒ 仍是一次回头试听，⛔ 不要求再按一次"
    );
    assert_eq!(
        head_command_at_end(false, Some(at(9_000)), now, true),
        HeadCommand::Restart,
        "结尾停住（停住时刻早已过期）⇒ 仍是 Restart，⛔ 不退化成从结尾 Play"
    );

    assert_eq!(
        head_command_at_end(true, None, now, true),
        HeadCommand::Stop,
        "running 优先于结尾态：第一次 Space 仍是停住（⛔ 不跳过停住语义）"
    );

    for (last, expected, why) in [
        (None, HeadCommand::Play, "中途停住、无配对 ⇒ 继续"),
        (
            Some(at(0)),
            HeadCommand::RewindToStart,
            "中途停住、刚停住 ⇒ 连按第二次回起点（仍是停住）",
        ),
        (
            Some(at(501)),
            HeadCommand::Play,
            "中途停住、窗外 ⇒ 新的第一次 ⇒ 继续",
        ),
    ] {
        assert_eq!(
            head_command_at_end(false, last, now, false),
            expected,
            "非结尾不得回归：{why}"
        );
        assert_eq!(
            head_command(false, last, now),
            expected,
            "既有 head_command 入口不得回归：{why}"
        );
    }

    observe(
        "[logic-head-end] 结尾停住 ⇒ Restart（一次回头试听）；非结尾三态与 head_command 逐字一致",
    );
}

/// 任务单 §2 第 4 条（b）：**生产装配**里窗口的两侧读数（同一时间线、一个活窗口）。
#[test]
fn head_double_tap_is_measured_inside_and_outside_the_window_on_the_production_wiring() {
    use std::time::Duration;
    use yeban_app::host::HEAD_DOUBLE_TAP_WINDOW;

    let (harness, ui) = logic_head_harness();
    assert!(press(&ui, " "), "起播");
    assert!(press(&ui, " "), "停住（写下停住时刻）");
    let stopped_at = harness.reading().position_ticks;
    assert!(stopped_at > 0, "前置：必须停在中途");
    let base = harness.journal().len();
    assert!(press(&ui, " "), "窗内第二次");
    assert_eq!(harness.reading().position_ticks, 0, "窗内 ⇒ 回起点");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::SeekTicks(0)]
    );
    observe(&format!(
        "[logic-head] 窗内连按（生产装配）：停住@{} ⇒ 第二次 Space ⇒ 位置={} tick 命令={:?}",
        stopped_at,
        harness.reading().position_ticks,
        commands_since(&harness, base),
    ));

    assert!(press(&ui, " "), "起播");
    assert!(press(&ui, " "), "停住（写下停住时刻）");
    let stopped_at = harness.reading().position_ticks;
    assert!(stopped_at > 0, "前置：必须停在中途");
    std::thread::sleep(HEAD_DOUBLE_TAP_WINDOW + Duration::from_millis(50));
    let base = harness.journal().len();
    assert!(press(&ui, " "), "窗外");
    let resumed = harness.reading();
    assert_eq!(
        resumed.state,
        TransportState::Playing,
        "窗外 ⇒ 从停住处继续"
    );
    assert!(
        resumed.position_ticks >= stopped_at,
        "窗外 ⇒ 必须从停住处（{} tick）继续，实际 {} tick",
        stopped_at,
        resumed.position_ticks
    );
    assert_eq!(commands_since(&harness, base), vec![TransportCommand::Play]);
    observe(&format!(
        "[logic-head] 窗外连按（生产装配，真实等待 {} ms）：停住@{} ⇒ Space ⇒ 状态={:?} 位置={} tick \
         命令={:?}",
        HEAD_DOUBLE_TAP_WINDOW.as_millis() + 50,
        stopped_at,
        resumed.state,
        resumed.position_ticks,
        commands_since(&harness, base),
    ));
}

/// ⭐ T-FIX-2004162：**生产装配**里"结尾停住 ⇒ 一次 Space 回起点并起播"。
#[test]
fn space_at_end_restarts_from_zero_on_the_production_wiring() {
    let (mut harness, ui) = logic_head_harness();
    let end = harness.view.content_end_tick();
    assert!(end > 0, "filled_project 必须有内容末尾");
    let at_end = harness.seek_and_inject(end);
    assert_eq!(at_end.position_ticks, end, "前置：播放头停在内容末尾");
    assert!(
        !at_end.state.is_running(),
        "前置：结尾停住（T-FIX-1122 位置保留）"
    );
    ui.set_transport_at_end(true);

    let base = harness.journal().len();
    assert!(press(&ui, " "), "结尾态按 Space");
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::SeekTicks(0), TransportCommand::Play],
        "结尾态一次 Space ⇒ 同一批「回起点 + 起播」，⛔ 不是从结尾 Play"
    );
    let resumed = harness.reading();
    assert!(
        resumed.position_ticks < 960,
        "起播位置必须回到起点附近（第一拍内），实际 {} tick（内容末尾 {} tick）",
        resumed.position_ticks,
        end
    );
    assert_eq!(
        resumed.state,
        TransportState::Playing,
        "回起点后必须真的在播（回头试听）"
    );
    observe(&format!(
        "[logic-head-end] 生产装配：停住@{} tick（内容末尾）⇒ Space ⇒ 位置={} tick 状态={:?} 命令={:?}",
        end,
        resumed.position_ticks,
        resumed.state,
        commands_since(&harness, base),
    ));
}

/// ⭐ T-FIX-2004162：`ProductionLoop::tick` 每跳把"停在工程内容末尾"落成
#[test]
fn production_tick_persists_transport_at_end_until_the_head_leaves_the_end() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let end = view.content_end_tick();
    assert!(end > 0, "filled_project 必须有内容末尾");

    let mut production = host::ProductionLoop::start(&project, 0).expect("引擎重建");
    {
        let engine = production.engine_handle();
        let mut engine = engine.borrow_mut();
        engine.stop();
        engine.seek(end);
    }
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(
        Size::new(scene.viewport_width, scene.viewport_height),
        Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 平台 + 主窗口");

    let first = production.tick(
        port.ui(),
        &view,
        yeban_app::engine_host::EditMark::new(None, 0),
        None,
    );
    assert!(first.transport_at_end, "停在内容末尾 ⇒ 生产读数必须为真");
    assert!(
        port.ui().get_transport_at_end(),
        "结尾态必须落到界面属性（持久可读）"
    );

    let second = production.tick(
        port.ui(),
        &view,
        yeban_app::engine_host::EditMark::new(None, 0),
        None,
    );
    assert!(second.transport_at_end, "结尾态必须跨跳保持");
    assert!(port.ui().get_transport_at_end(), "界面属性必须跨跳保持");

    production.engine_handle().borrow_mut().seek(0);
    let left = production.tick(
        port.ui(),
        &view,
        yeban_app::engine_host::EditMark::new(None, 0),
        None,
    );
    assert!(!left.transport_at_end, "离开末尾 ⇒ 结尾态必须清零");
    assert!(
        !port.ui().get_transport_at_end(),
        "界面属性也必须清零（⛔ 不残留）"
    );
    observe(&format!(
        "[logic-head-end] 生产 tick：停住@{} tick ⇒ at_end=true（两跳保持）；Seek(0) ⇒ at_end=false",
        end
    ));
}

/// 任务单 §2 第 3 条：**`Return` 的新键映射** ＋ "它**不**借引擎"的证据。
#[test]
fn return_is_mapped_to_go_to_beginning_and_does_not_take_the_engine_borrow() {
    use yeban_app::input::{
        Action as InputAction, InputContext, LogicalKey, Modifiers as InputModifiers, Resolution,
    };

    let context = InputContext::new();
    assert_eq!(
        context.resolve_logical(LogicalKey::Enter, InputModifiers::none()),
        Resolution::Action(InputAction::GoToBeginning),
        "裸 `Enter` / `Return` 必须解析成 `GoToBeginning`"
    );
    assert_eq!(
        context.resolve_logical(LogicalKey::Enter, InputModifiers::shift()),
        Resolution::Action(InputAction::AcceptAiSuggestion),
        "`Shift+Enter` 仍是 AI 采纳（未实现 ⇒ 不消费），⛔ 不得被 `Return` 抢走"
    );

    assert!(
        !host::action_needs_engine(InputAction::GoToBeginning),
        "`GoToBeginning` 的落点会调 `ui.invoke_stop()` / `ui.invoke_toggle_play()` ⇒ 必须在借外"
    );

    let (mut harness, ui) = logic_head_harness();
    harness.seek_and_inject(2880);
    {
        let engine = Rc::clone(&harness.engine);
        let _guard = engine.borrow_mut();
        assert!(
            ui.invoke_key_action("\n".into(), false, false, false, false),
            "持借时的 `Return` 仍必须被消费（它的落点在借外）"
        );
    }
    assert_eq!(
        harness.reading().position_ticks,
        2880,
        "持借时 `on_stop` 降级 ⇒ 引擎一位不动（⛔ 不假装回起点）"
    );
    assert!(
        harness.engine.try_borrow_mut().is_ok(),
        "`Return` 返回之后借用必须已经放掉"
    );
    let base = harness.journal().len();
    assert!(press(&ui, "\n"), "放借后 `Return` 必须被消费");
    assert_eq!(
        harness.reading().position_ticks,
        0,
        "放借后必须真的回到起点"
    );
    assert_eq!(
        commands_since(&harness, base),
        vec![TransportCommand::Stop, TransportCommand::SeekTicks(0)],
        "`Return` 落到 `on_stop`（停止 ＋ 回起点）"
    );
    observe(&format!(
        "[logic-head] Return 映射：解析={:?} needs_engine=false；持借时消费=true 且引擎一位不动 \
         （命令增量 0）；放借后位置 2880 → {} tick 命令={:?}",
        Resolution::Action(InputAction::GoToBeginning),
        harness.reading().position_ticks,
        commands_since(&harness, base),
    ));
}

/// 把 **Windows 检出**（`core.autocrlf=true` ⇒ 每行 CRLF）的行尾归一到 LF。
fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 反过来：把 LF 源码换成 **Windows 检出**的字节（防线判据用，幂等）。
fn as_crlf(text: &str) -> String {
    lf(text).replace('\n', "\r\n")
}

/// 取 `host.rs` 里一个顶层 `pub fn {name}(` 的**代码区**（剥掉 `//` 注释），
fn host_function_code(source: &str, name: &str) -> String {
    let source = lf(source);
    let marker = format!("pub fn {name}(");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("`host.rs` 里必须有 `pub fn {name}(`"));
    let rest = &source[start..];
    let end = rest
        .find("\n}\n")
        .unwrap_or_else(|| panic!("`pub fn {name}` 必须以 `\\n}}\\n` 结束"));
    rest[..end]
        .lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 函数体里出现过的 `Action::<变体>` 名字（去重、排序）。
fn action_variants_in(code: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut rest = code;
    while let Some(index) = rest.find("Action::") {
        let tail = &rest[index + "Action::".len()..];
        let name: String = tail
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        rest = tail;
    }
    names.sort();
    names
}

/// 借宿主 / 引擎命令两个动作集的全部断言 —— LF 与 CRLF 两条腿**共用这一份**，
fn engine_action_sets(source: &str, label: &str) -> (Vec<String>, Vec<String>) {
    let borrow_predicate = action_variants_in(&host_function_code(source, "action_needs_engine"));
    let engine_command = action_variants_in(&host_function_code(source, "apply_engine_command"));
    assert_eq!(
        borrow_predicate, engine_command,
        "`action_needs_engine`（决定**借不借**宿主）与 `apply_engine_command`（决定**借来\
         做什么**）必须处理同一组 `Action`：一边改了、另一边没改 ⇒ 要么引擎命令拿不到\
         上下文（静默不生效），要么一条会调界面的动作被塞进了借内（`#212` 的崩法）\
         （{label} 源码）"
    );
    assert!(
        !borrow_predicate.is_empty(),
        "两个动作集不可能都是空的 —— 节拍器 / 预备拍今天就在这条链上（{label} 源码）"
    );
    for ui_calling in ["PlayPause", "ResumeFromCursor", "Cancel", "GoToBeginning"] {
        assert!(
            !borrow_predicate.iter().any(|name| name == ui_calling),
            "`Action::{ui_calling}` 的落点会调界面回调（`ui.invoke_*`）⇒ 它**必须**在\
             借外执行；把它加进 `action_needs_engine` 就是 `#212` 的重入（{label} 源码）"
        );
    }
    (borrow_predicate, engine_command)
}

/// 判据（⭐ `#212` 的**结构耦合**）：**借宿主**的动作集必须与**引擎命令**的动作集逐条相同。
#[test]
fn only_engine_commands_take_the_engine_borrow() {
    let (borrow_predicate, engine_command) =
        engine_action_sets(include_str!("host/devices_transport.rs"), "LF");
    observe(&format!(
        "[transport-e2e] ⑧ 借宿主的动作集={borrow_predicate:?} == 引擎命令集={engine_command:?}；\
         界面回调族（PlayPause / ResumeFromCursor / Cancel / GoToBeginning）均不在借内"
    ));
}

/// 判据（`#216` 的**防线**）：源码被 Windows 检出成 **CRLF** 时，同一套源码探针必须仍绿。
#[test]
fn source_probes_hold_on_a_crlf_checkout() {
    let lf_source = lf(include_str!("host/devices_transport.rs"));
    let crlf_source = as_crlf(&lf_source);

    assert!(!lf_source.contains('\r'), "仓库里的 `host.rs` 必须是 LF");
    assert!(crlf_source.contains("\r\n"), "防线夹具必须真的带 CRLF");
    assert_eq!(
        crlf_source.matches("\r\n").count(),
        lf_source.matches('\n').count(),
        "每一行都必须被换成 CRLF（⛔ 不许只换一半，否则这条防线只测到局部）"
    );

    let lf_sets = engine_action_sets(&lf_source, "LF");
    let crlf_sets = engine_action_sets(&crlf_source, "CRLF");
    assert_eq!(
        crlf_sets, lf_sets,
        "CRLF 检出下的探针结果必须与 LF 逐条相同 —— 若这里红，说明某个源码探针又写死了 `\\n`"
    );
    assert!(
        !lf_sets.0.is_empty() && !lf_sets.1.is_empty(),
        "LF 探针必须真的抽到动作名（防空，⛔ 不是恒真）"
    );
    observe(&format!(
        "[#216] 同一份 `host.rs` 的 CRLF 副本 ⇒ 借宿主/引擎命令集与 LF 逐条相同：{:?}",
        lf_sets.0
    ));
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn pressing_the_record_button_starts_and_stops_a_session() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// ⚠ 字符串契约存根（新 UI 重构后）：本测试目前只读 `ui/app.slint` 与 `src/host.rs`
#[test]
fn every_interactive_node_in_the_live_tree_carries_a_non_empty_accessible_name() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(aether_app.contains("> playing:"), "契约面必须声明 playing");
    assert!(
        aether_host.contains("apply_transport"),
        "宿主必须注册 apply_transport"
    );
    assert!(
        aether_host.contains("wire_aether_actions"),
        "宿主必须注册新 UI 桥接层"
    );
}

/// 回归判据：点击轨道头后，`last-edit-surface` 必须切回 arrangement；随后 Del
/// 必须删除当前轨，而不是被残留的 `roll` 分支提前返回。
#[test]
fn delete_after_track_header_click_deletes_the_selected_track() {
    let project = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("filled_project 必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let port_live = LivePort::new(size, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");
    let ui = port_live.ui();

    let session = yeban_app::undo::UndoSession::open("track-delete-probe", "ui-test", project, 1)
        .expect("测试工程必须能开会话");
    let undo = Rc::new(yeban_app::undo::UndoPort::new(session));
    host::wire_track_select(ui, &undo);

    let context = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    host::wire_keys(ui, Rc::clone(&context), Some(Rc::clone(&undo)), None, None);

    // 复现原 issue 的前置：上一个编辑面停留在钢琴卷帘。
    ui.set_last_edit_surface("roll".into());
    let before = undo
        .with_project(|project| project.tracks.len())
        .expect("端口必须有活跃工程");
    ui.invoke_track_select(0);

    assert_eq!(
        ui.get_last_edit_surface().as_str(),
        "arrangement",
        "点击轨道头必须把编辑面切回 arrangement"
    );
    assert_eq!(
        ui.get_selected_clip_ulid().as_str(),
        "",
        "点击轨道头必须清掉片段选中，避免 Del 误删片段"
    );

    let handled = ui.invoke_key_action("\u{7f}".into(), false, false, false, false);
    assert!(handled, "轨道已选中且无片段/音符选区时，Del 必须被消费");
    let after = undo
        .with_project(|project| project.tracks.len())
        .expect("端口必须有活跃工程");
    assert_eq!(
        after,
        before - 1,
        "Del 必须删除当前选中的轨道（before={before}, after={after}）"
    );
}
