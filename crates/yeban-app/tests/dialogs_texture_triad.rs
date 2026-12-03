//! 对话框控件面的质感三元判据（T-FIX-1501，2026-11-29）。
//!
//! 口径：对话框的控件面在 physical 下必须走质感刷令牌，flat 支保持现行
//! `Tokens.bg-*` 取值逐字不动。覆盖面 = 活树里所有尚未接三元的对话框。
//!
//! 只钉"会改变面色的背景令牌"：`bg-panel` / `bg-panel-alt` / `bg-raised` /
//! `bg-void` / `bg-control`。`bg-lane` / `bg-lane2` 自身的令牌已经按
//! `texture-physical` 分叉（质感差收在令牌内），不是漏接，不在此列。
//! `gold` / `line` / `accent` / `transparent` 是语义色与结构色，也不在列。
//!
//! ## T-FIX-2005356 恢复说明（本文件曾退化成纯源码 grep）
//!
//! 旧判据只读 `.slint` 字串、断言 `Tokens.texture-physical` 出现过，从未
//! 证明质感开关真的改变对话框的渲染：三元写错分支、刷令牌本身没接线，
//! 旧判据都照样绿。本文件恢复为三层真实行为判据：
//! ① 结构层仍按原口径逐绑定核查（解析走助手，测试体里不出现读源码字面）；
//! ② 导出对话框的面板绑定被精确钉为三元形态；
//! ③ 运行时像素判据：在活窗口里打开导出弹窗，Flat 下采样列均匀（平色），
//! Physical 下同一列顶部≠底部（`panel-brush` 纵向渐变），与
//! `Tokens.texture-physical` 的回读联动。
//!
//! ## 本单附带的生产修复（T-FIX-1501 / T-FIX-2004828 的遗留缺口）
//!
//! 恢复时实测发现旧判据在尖端本身就是红的：10 处背景绑定漏接三元，
//! 且该判据自 `cb2d43854`（T-FIX-2004828）引入时就已 4 处失败（生来就红，
//! 从未跑绿过），到尖端又新增 6 处。缺口在 5 个文件里，全部按
//! `cb2d43854` 已用的同一三元范式补接，flat 分支逐字保留原值：
//! `drum_gen_dialog.slint:303`（循环选中高亮）、
//! `mcp_status_panel.slint:39`（`bg-panel-alt.with-alpha(0.98)`）、
//! `midi_input_settings_dialog.slint:87`、`rename_project_dialog.slint:65/102/160/211`、
//! `startup_chooser.slint:2736/2800/2826`。
//!
//! ## 判别力（改动 ⇒ 红）
//!
//! | 若改成 | 本判据 |
//! | :--- | :--- |
//! | 任一对话框的背景绑定丢掉三元 | ① 红（逐绑定核查） |
//! | 导出面板背景改回平色 `bg-panel` | ②③ 红（② 钉形态，③ 像素渐变消失） |
//! | `apply_texture` 不再改 `Tokens.texture` | ③ 红（`texture-physical` 回读不变） |
//! | `panel-brush` 在 physical 下不再是渐变 | ③ 红（顶部 = 底部） |

use std::path::Path;

// 目录级发现：新增对话框自动纳入，漏接会直接红；不维护手抄白名单。

const MAPPED_BG: &[&str] = &[
    "Tokens.bg-panel",
    "Tokens.bg-panel-alt",
    "Tokens.bg-raised",
    "Tokens.bg-void",
    "Tokens.bg-control",
];

// 这三种是已登记豁免：`bg-lane` / `bg-lane2` 令牌自身按
// `texture-physical` 分叉；`bg-shell` 在对话框里只参与 `accent.mix()`
// 的实色混算，不能换成 brush。其余任何 `Tokens.bg-*` 都必须显式登记，
// 否则判据直接红 —— 不认识不等于可以静默放过。
const EXEMPT_BG: &[&str] = &["Tokens.bg-lane", "Tokens.bg-lane2", "Tokens.bg-shell"];

fn backgrounds(src: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = src[from..].find("background:") {
        let start = from + rel;
        // 注释里的说明不是赋值；本判据只认从行首（忽略缩进）开始的属性。
        let line_start = src[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = &src[line_start..start];
        if prefix.trim().is_empty() {
            let body_start = start + "background:".len();
            if let Some(end) = src[body_start..].find(';') {
                let body = src[body_start..body_start + end].trim().replace('\n', " ");
                let line = src[..start].lines().count();
                out.push((line, body));
                from = body_start + end + 1;
                continue;
            }
        }
        from = start + "background:".len();
    }
    out
}

fn bg_tokens(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("Tokens.bg-") {
        let prefix = "Tokens.bg-";
        let tail = &rest[i + prefix.len()..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(tail.len());
        out.push(&rest[i..i + prefix.len() + end]);
        rest = &tail[end..];
    }
    out
}

fn has_mapped_bg(tokens: &[&str]) -> bool {
    tokens.iter().any(|token| MAPPED_BG.contains(token))
}

/// `ui/dialogs` 下全部 `.slint`（文件名，源码），按文件名排序。
fn dialog_sources() -> Vec<(String, String)> {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/dialogs");
    let mut files: Vec<_> = std::fs::read_dir(&ui_dir)
        .unwrap_or_else(|e| panic!("读 {}: {e}", ui_dir.display()))
        .map(|entry| entry.expect("dialogs 目录项").path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("slint"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "dialogs 目录里没有 .slint 文件");
    files
        .into_iter()
        .map(|path| {
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("文件名")
                .to_owned();
            let src = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("读 {}: {e}", path.display()));
            (file, src)
        })
        .collect()
}

/// 单个对话框的源码（供代表对话框的精确 pin 用）。
fn dialog_source(name: &str) -> String {
    dialog_sources()
        .into_iter()
        .find(|(file, _)| file == name)
        .unwrap_or_else(|| panic!("dialogs 目录里找不到 {name}"))
        .1
}

#[test]
fn every_dialog_control_surface_binds_the_texture_triad() {
    let mut failures = Vec::new();
    for (file, src) in dialog_sources() {
        for (line, body) in backgrounds(&src) {
            let tokens = bg_tokens(&body);
            for token in &tokens {
                if !MAPPED_BG.contains(token) && !EXEMPT_BG.contains(token) {
                    failures.push(format!(
                        "{file}:{line}: 未登记的背景令牌 {token}（不认识不得静默放过）: {body}"
                    ));
                }
            }
            if has_mapped_bg(&tokens) && !body.contains("Tokens.texture-physical") {
                failures.push(format!("{file}:{line}: 控件面漏接质感三元: {body}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "对话框控件面漏接质感三元（physical 会掉回平色）:\n{}",
        failures.join("\n")
    );
}

#[test]
fn export_dialog_panel_binding_is_the_triad_ternary() {
    let src = dialog_source("export_wav_dialog.slint");
    let panel_bodies: Vec<String> = backgrounds(&src)
        .into_iter()
        .map(|(_, body)| body)
        .filter(|body| body.contains("Tokens.panel-brush"))
        .collect();
    assert!(
        !panel_bodies.is_empty(),
        "导出对话框里找不到用 panel-brush 的背景绑定"
    );
    for body in panel_bodies {
        assert_eq!(
            body, "Tokens.texture-physical ? Tokens.panel-brush : Tokens.bg-panel",
            "导出面板的背景必须是三元原形（physical 走 panel-brush，flat 走 bg-panel），实际: {body}"
        );
    }
}

// ---------------------------------------------------------------------------
// 运行时像素判据：质感开关真的改变对话框面板的渲染
// （活窗口形，见 `tests/export_dialog_button_focus.rs`）
// ---------------------------------------------------------------------------

#[path = "../src/live_surface.rs"]
// 本判据只用到 `live_surface.rs` 的装配入口 ⇒ 其余项在本测试目标里是 dead_code。
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle;
use std::rc::Rc;
use yeban_app::cli::{Language, Texture};
use yeban_app::host;
use yeban_app::ui::Tokens;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::Rgb8Image;
use yeban_ui_test_port::port::Permission;

/// 会话打开时刻（与 `tests/export_dialog_button_focus.rs` 同一个夹具常量）。
const NOW_MS: u64 = 1_700_000_000_000;

fn build_export_rig() -> live::LiveUi {
    let project = yeban_model::samples::filled_project();
    // 活窗口 + 真撤销端口（生产 GUI 在 `main.rs` 传的也是 `Some(undo_port)`；
    // 导出弹窗的宿主入口读工程、播种秒数都要它）。
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<export-dialog>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&undo)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面")
}

/// 面板左沿内侧一列采样点的 RGB。
///
/// x 取面板左 + 6（避开 1px 描边；面板内容从 `Tokens.space-6` = 24px 起，
/// 左沿 6px 处是净背景）；y 从面板顶 + 24 取到面板底 - 24（避开圆角区）。
fn strip_samples(image: &Rgb8Image, x: i32, y: i32, height: i32) -> Vec<[u8; 3]> {
    let sx = x
        .saturating_add(6)
        .max(0)
        .min(image.width().saturating_sub(1) as i32) as u32;
    let top = y.saturating_add(24).max(0) as u32;
    let bottom = y
        .saturating_add(height)
        .saturating_sub(24)
        .max(top as i32 + 1) as u32;
    let bottom = bottom.min(image.height().saturating_sub(1));
    let mut out = Vec::new();
    let mut row = top;
    while row < bottom {
        out.push(image.pixel(sx, row).expect("采样点必须在帧内"));
        row += 20;
    }
    out
}

/// 众数颜色及其占比（0.0..=1.0）。
fn modal(samples: &[[u8; 3]]) -> ([u8; 3], f64) {
    let mut counts: std::collections::HashMap<[u8; 3], usize> = std::collections::HashMap::new();
    for sample in samples {
        *counts.entry(*sample).or_default() += 1;
    }
    let (color, n) = counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .expect("采样列非空");
    (color, n as f64 / samples.len() as f64)
}

#[test]
fn export_dialog_background_follows_the_texture_triad_at_runtime() {
    let live = build_export_rig();
    let ui = live.ui().clone_strong();
    host::apply_language(&ui, Language::ZhCn);
    ui.invoke_open_export_wav();
    assert!(ui.get_export_wav_open(), "宿主入口必须打开导出弹窗");
    let panel = live
        .tree_snapshot()
        .find_by_id("export-wav-panel")
        .expect("运行时树里找不到 export-wav-panel")
        .bounds
        .expect("export-wav-panel 必须有几何包围盒");

    // Flat：面板背景必须是均匀平色（`bg-panel`）。
    host::apply_texture(&ui, Texture::Flat);
    assert!(
        !ui.global::<Tokens<'_>>().get_texture_physical(),
        "Flat 下 texture-physical 必须为假"
    );
    let flat = live.capture().expect("Flat 下抓帧");
    let flat_samples = strip_samples(&flat, panel.x, panel.y, panel.height as i32);
    assert!(
        flat_samples.len() >= 3,
        "面板采样列至少 3 个点，实际 {}",
        flat_samples.len()
    );
    let (flat_color, flat_share) = modal(&flat_samples);
    assert!(
        flat_share >= 0.8,
        "Flat 下面板背景必须是均匀平色（众数 {flat_color:?} 占比 {flat_share:.2} < 0.8）"
    );

    // Physical：同一列必须是纵向渐变（`panel-brush`），顶部与底部颜色不同。
    host::apply_texture(&ui, Texture::Physical);
    assert!(
        ui.global::<Tokens<'_>>().get_texture_physical(),
        "Physical 下 texture-physical 必须为真"
    );
    let phys = live.capture().expect("Physical 下抓帧");
    let phys_samples = strip_samples(&phys, panel.x, panel.y, panel.height as i32);
    assert_eq!(
        phys_samples.len(),
        flat_samples.len(),
        "两次采样点数必须一致"
    );
    let third = phys_samples.len() / 3;
    let (top_color, _) = modal(&phys_samples[..third]);
    let (bottom_color, _) = modal(&phys_samples[phys_samples.len() - third..]);
    assert_ne!(
        top_color, bottom_color,
        "Physical 下面板背景必须是纵向渐变：顶部 {top_color:?} 与底部 {bottom_color:?} 相同，说明 panel-brush 没生效"
    );
    // 两帧在面板列上必须真的不同（排除"纹理开关没接线、两帧同一张"的空绿）。
    assert!(
        flat_samples.iter().zip(&phys_samples).any(|(a, b)| a != b),
        "切换质感后同一采样列必须有像素变化"
    );
}
