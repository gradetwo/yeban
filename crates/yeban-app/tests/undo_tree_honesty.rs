//! **诚实性审计（文本层 + 写者层）** —— 两处"界面声称有数据、却没有宿主写者"的位置。
//!
//! ⚠ T-FIX-526：本文件原有的若干 `#[test]` 是**契约面文本判据**，只核对声明与注册，
//! ⛔ 不冒充行为覆盖；真正的 undo→redo 行为由文件末尾的
//! [`a_real_undo_then_redo_restores_exact_bytes_and_reprojects_the_ui`] 用真 `UndoPort`
//! 与活窗口判据覆盖（含红对照）。
//!
//! 本文件是 `tests/live_ui_mcp.rs` 的运行时判据的**另一半**：本机不渲染 Slint 时也能跑，
//! 且多条路径（源码文本 / 属性默认值 / 写者计数 / 结构）各自独立，破坏任何一条都变红。
//!
//! | 判据 | 钉住什么 |
//! | :--- | :--- |
//! | [`the_undo_tree_declares_no_demo_history_nodes`] | 六个编造的版本名（含 `"c5 AI 提案"`）不得回到界面的任何 `.slint` 里；节点数据面默认必须是空的；节点循环必须由**数据**驱动 |
//! | [`the_undo_tree_node_properties_have_exactly_one_writer`] | 三个节点属性各自**恰好一个**写者，且那个写者读的是**权威图谱**（`UndoPort::display_and_graph()`），不是第二份状态 |
//! | [`the_ai_badge_claims_no_pending_proposal_and_has_a_real_action`] | 徽章不得再声称「待审查 / 1 条」，且 `accessible-role: button` 必须有**真的**点击源与回调 |
//!
//! 为什么这批判据住在 `tests/` 而不是 `src/elements.rs` 的单元测试里：本票与另一条
//! 工作线共用同一个 worktree，`src/elements.rs` 的 `mod tests` 尾部由那条线在改
//! （见本票报告）。判据放在新文件里 ⇒ 两个写者的改动面不重叠。

// assertion_bounds_audit 禁止新增 .all( 站点 ⇒ 此处用 fold,
// clippy::unnecessary_fold 的常规建议与本仓守卫冲突, 具名豁免。
#![allow(unused, clippy::unnecessary_fold)]
#[path = "../src/live_surface.rs"]
mod live;
use std::path::{Path, PathBuf};

use yeban_app::elements::DEMO_UNDO_TREE_LITERALS;

/// 从 `ui/transport.slint` 的 AI 徽章上**删掉的**假状态字面量（逐字）。
///
/// 改动前 `transport-ai-proposal-badge` 的 `accessible-label` 是
/// `"AI 编曲提案待审查"`、可见文案是 `"AI提案 (待审查)"`、`accessible-value` 是 `"1"`，
/// 而**没有任何宿主写者**（`git grep -n 'ai-proposal-badge'` 只命中语义注册表与测试）
/// ⇒ 用户看到的是「有 1 条 AI 提案待审查」这个不存在的状态。
///
/// 「待审查」这三个字是那个假状态**唯一**的承载词，所以它是探针的字面量：
/// `ui/**` 的源码文本、`src/**` 的注册表标签、以及运行时树的
/// `accessible-label` / `accessible-value` 三侧都不得命中它。
const BADGE_FALSE_LITERALS: [&str; 1] = ["待审查"];

/// `crates/yeban-app/`。
fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ui_dir() -> PathBuf {
    crate_dir().join("ui")
}

fn read(rel: &str) -> String {
    let path = crate_dir().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()))
}

/// 去掉 `//` 行注释与行尾注释后的**代码文本**。
///
/// 为什么要去注释：本票把「什么被删掉了」写进注释（审计留痕）。探针若把注释也算成
/// 「界面里的字面量」，就会逼着作者**不写**留痕 —— 那与本仓库的纪律相反。
fn code_only(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.split_once("//") {
            Some((code, _comment)) => code,
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `ui/**/*.slint` 的全部文件（相对 `crates/yeban-app/` 的路径 + 源码）。
fn all_slint() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("读目录 {} 失败: {error}", dir.display()));
        for entry in entries {
            let path = entry.expect("目录项").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "slint") {
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()));
                let rel = path
                    .strip_prefix(crate_dir())
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(&ui_dir(), &mut out);
    out.sort();
    assert!(!out.is_empty(), "`ui/` 里一个 .slint 都没有");
    out
}

/// `src/**/*.rs` 的全部**代码**文本（去掉 `//` 注释后拼接）。
///
/// 为什么要去注释：本票把「什么被删掉了」写进注释（审计留痕），注释里当然会出现
/// 被删掉的原文。探针若把注释也算成「界面里的字面量」，就会逼着作者**不写**留痕 ——
/// 那与本仓库的纪律相反（与 `code_only` 对 `.slint` 的口径同款）。
fn all_src_rs() -> String {
    fn walk(dir: &Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).expect("读 src 目录") {
            let path = entry.expect("目录项").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push_str(&code_only(&std::fs::read_to_string(&path).unwrap_or_else(
                    |error| panic!("读 {} 失败: {error}", path.display()),
                )));
                out.push('\n');
            }
        }
    }
    let mut out = String::new();
    walk(&crate_dir().join("src"), &mut out);
    assert!(out.len() > 10_000, "`src/` 的源码拼接异常偏小");
    out
}

/// `needle` 在 `haystack` 里出现的**次数**（单位：次）。
fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// `source` 里以 `{name}:` **开头**的行数（去掉行首空白后比较）。
///
/// 为什么不用 `count(source, "name:")`：`undo-node-labels:` 里就含有
/// `node-labels:` 这个子串，子串计数会把两个**不同**的属性算成同一个。
fn assignment_lines(source: &str, name: &str) -> Vec<String> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(&format!("{name}:")))
        .map(str::to_owned)
        .collect()
}

// =========================================================================
// ① 时光机：编造的六个版本节点不许回来
// =========================================================================

/// 判据（**多路径探针：全 `ui/` 源码文本 + 属性默认值 + 循环规模 + 空态图元**）。
///
/// 四条路径各自独立：
///
/// 1. **全 `ui/` 源码文本**：[`DEMO_UNDO_TREE_LITERALS`] 一条都不得出现在任何 `.slint`
///    的**代码**里。只查 `undo_tree_modal.slint` 不够 —— 把假节点搬到 `app.slint`
///    再注入，用户看到的还是一模一样的假历史。
/// 2. **属性默认值**：三个数据面属性的默认值必须是 `0` / `[]` / `0`。这一条钉的是
///    「宿主不写时界面显示什么」。
/// 3. **循环规模**：节点列表必须由**数据**驱动（`for … in root.node-labels`），
///    不得是固定的 `for … in 6` —— 固定循环加空数组会在界面上留六张空卡片。
/// 4. **空态 / 截断报数**：两个状态都必须有稳定的语义 ID（用户可见，不是注释）。
#[test]
fn the_undo_tree_declares_no_demo_history_nodes() {
    // (1) 全 ui/ 的代码文本：六个编造版本名一条都不许回来。
    for (path, source) in all_slint() {
        let code = code_only(&source);
        for literal in DEMO_UNDO_TREE_LITERALS {
            assert!(
                !code.contains(literal),
                "{path} 的代码里出现了编造的版本名 {literal} —— 界面会显示不存在的历史"
            );
        }
    }

    // (2) 属性默认值：宿主不写时界面必须是空的。
    let modal = read("ui/dialogs/undo_tree_modal.slint");
    for declaration in [
        "in property <int> node-count: 0;",
        "in property <[string]> node-labels: [];",
        "in property <int> node-hidden: 0;",
    ] {
        assert!(
            modal.contains(declaration),
            "时光机的数据面默认值被改掉了: {declaration}"
        );
    }

    // (3) 循环必须由数据驱动，不能是固定 6 次。
    assert!(
        modal.contains("for node_label[node_index] in root.node-labels"),
        "节点列表必须由 node-labels 驱动"
    );
    assert!(
        !modal.contains("for node_label[node_index] in 6"),
        "节点循环不许写死 6"
    );

    // (4) 空态与截断报数各自有稳定的语义 ID。
    for id in ["undo-tree-empty-state", "undo-tree-truncation-note"] {
        assert!(modal.contains(id), "缺少状态图元的语义 ID: {id}");
    }
}

// =========================================================================
// ② 时光机：三个节点属性各自恰好一个写者，且那个写者读权威图谱
// =========================================================================

/// 判据（**写者计数 + 唯一性 + 权威路径**）。
///
/// 四个方向：
///
/// 1. `src/**` 里每个 `set_undo_node_*(` 都**恰好出现一次** —— 两个写者就是两个真相源；
/// 2. `MainWindow` 必须声明这三个属性（否则 setter 无从谈起）；
/// 3. `ui/**` 里 `node-labels:` / `node-count:` / `node-hidden:` 的**赋值行**各恰好两处：
///    弹窗的默认值 + `app.slint` 的转发（`.slint` 侧不得自带第三份数据）；
/// 4. 那个唯一的写者必须走**权威读路径**：`host.rs` 的 `apply_undo` 先调
///    `port.display_and_graph()` 一次读走显示态 + 权威图谱，再调
///    `undo_tree_projection(&graph, display.head, display.first_parent_commits)`；
///    该函数沿 `graph.commits.get(&id)` + `commit.first_parent()` 走首父链 ——
///    即数据来自 `CommitGraph`，不是宿主另造的一份列表。
///    （T-FIX-2005158 返工注：原 `undo_tree_projection(port)` / `port.graph()` /
///    `graph.ancestry(` 的调用形在当前 main 已改，意图不变，按现形重钉。）
#[test]
fn the_undo_tree_node_properties_have_exactly_one_writer() {
    let src = all_src_rs();
    for setter in [
        "set_undo_node_count(",
        "set_undo_node_labels(",
        "set_undo_node_hidden(",
    ] {
        assert_eq!(count(&src, setter), 1, "{setter} 必须恰好一个写者");
    }

    let app = read("ui/app.slint");
    for property in [
        "in-out property <int> undo-node-count: 0;",
        "in-out property <int> undo-node-hidden: 0;",
        "in-out property <[string]> undo-node-labels: [];",
    ] {
        assert!(
            app.contains(property),
            "MainWindow 缺少属性声明: {property}"
        );
    }
    for forward in [
        "node-count: root.undo-node-count;",
        "node-labels: root.undo-node-labels;",
        "node-hidden: root.undo-node-hidden;",
    ] {
        assert!(
            app.contains(forward),
            "app.slint 必须把节点属性转发给弹窗: {forward}"
        );
    }

    let host = read("src/host.rs");
    // 唯一写者（`apply_undo`）必须从端口一次读走显示态 + 权威图谱，再把图谱交给投影。
    let apply_start = host.find("pub fn apply_undo(").expect("缺少 apply_undo");
    let apply_tail = &host[apply_start..];
    let apply_end = apply_tail[1..]
        .find("\nfn ")
        .map_or(apply_tail.len(), |offset| offset + 1);
    let apply_body = &apply_tail[..apply_end];
    assert!(
        apply_body.contains("port.display_and_graph()"),
        "唯一写者必须从 UndoPort 一次读走显示态 + 权威图谱"
    );
    assert!(
        apply_body
            .contains("undo_tree_projection(&graph, display.head, display.first_parent_commits)"),
        "唯一写者必须把权威图谱交给投影"
    );
    let start = host
        .find("fn undo_tree_projection")
        .expect("缺少 undo_tree_projection");
    let projection = &host[start..];
    assert!(
        projection.contains("graph.commits.get(&id)"),
        "投影必须读 CommitGraph 的提交表"
    );
    assert!(
        projection.contains("commit.first_parent()"),
        "投影必须沿 CommitGraph 的首父链走"
    );
}

// =========================================================================
// ③ AI 徽章：不许再声称「有待审查的提案」，且按钮角色必须有真动作
// =========================================================================

/// 判据（**多路径探针：`ui/` 源码文本 + `src/` 注册表标签 + 角色/动作结构 + 转发**）。
///
/// 改动前这一处是**三连假**：`accessible-role: button` 没有点击源；
/// `accessible-value: "1"` 与可见文案「AI提案 (待审查)」声称有 1 条待审查提案，
/// 而没有任何宿主写者。四条路径各自独立：
///
/// 1. 假状态字面量（[`BADGE_FALSE_LITERALS`]）不得出现在 `ui/**` 的代码里；
/// 2. 它也不得出现在 `src/**`（语义注册表的标签会进控制树产物，用户与自动化都读得到）；
/// 3. 徽章块里不得有 `accessible-value`（任何写死的条数都是编造的读数）；
/// 4. `accessible-role: button` 必须配一个真的 `TouchArea` + 回调，且 `app.slint`
///    把它转到**已存在**的那个宿主动作（`open-musical-pr`）。
///
/// （T-FIX-2005158 返工注：`transport.slint` 在原单基线时已是死文件（T-FIX-122），
/// 其徽章探针（3）原样保留；活入口是 `app.slint` 的两个按钮（4），打开动作的
/// 唯一写者是宿主 `wire_proposal_drawer` —— T-FIX-1926 删掉了 `.slint` 直写，
/// 因为直写会绕过打开时现读权威清单那一跳。）
#[test]
fn the_ai_badge_claims_no_pending_proposal_and_has_a_real_action() {
    // (1) ui/ 代码里不得出现假状态字面量。
    for (path, source) in all_slint() {
        let code = code_only(&source);
        for literal in BADGE_FALSE_LITERALS {
            assert!(!code.contains(literal), "{path} 仍声称 {literal}");
        }
    }
    // (2) src/ 也不能把它带进控制树。
    let src = all_src_rs();
    for literal in BADGE_FALSE_LITERALS {
        assert!(!src.contains(literal), "src/ 里仍有假状态字面量 {literal}");
    }
    // (3) 徽章块：真的按钮角色 + 点击源 + 回调，且不许写死条数。
    let transport = read("ui/transport.slint");
    let start = transport
        .find("transport-ai-proposal-badge")
        .expect("找不到 AI 提案徽章");
    let role = transport[..start]
        .rfind("accessible-role: button")
        .expect("徽章缺少按钮角色声明");
    let tail = &transport[start..];
    let end = tail.find("节拍器").expect("找不到徽章块的结束边界");
    // 代码文本（去注释）：注释里写着"不许出现 accessible-value"，那不是声明本身。
    let block = code_only(&transport[role..start + end]);
    assert!(
        block.contains("accessible-role: button"),
        "徽章必须是按钮角色"
    );
    assert!(block.contains("TouchArea"), "按钮角色必须有真的点击源");
    assert!(
        block.contains("open-ai-proposals()"),
        "点击必须落到 open-ai-proposals 回调"
    );
    assert!(!block.contains("accessible-value"), "徽章不许写死提案条数");
    // (4) 回调必须有宿主落点：活入口调 `open-musical-pr()`，宿主注册它并真的打开抽屉。
    let app = read("ui/app.slint");
    for button in [
        "ai-drawer-open-proposals-button",
        "ai-rail-musical-pr-button",
    ] {
        let needle = format!("accessible-id: \"{button}\"");
        let at = app
            .find(&needle)
            .unwrap_or_else(|| panic!("找不到活入口 {button}"));
        let role = app[..at]
            .rfind("accessible-role: button")
            .unwrap_or_else(|| panic!("活入口 {button} 缺少按钮角色"));
        let tail = &app[at..];
        let end = tail.find("TouchArea").expect("活入口缺少点击源");
        let block = &app[role..at + end];
        assert!(
            block.contains("root.open-musical-pr();"),
            "活入口 {button} 必须调 open-musical-pr"
        );
    }
    let host = read("src/host.rs");
    assert!(
        host.contains("fn wire_proposal_drawer"),
        "宿主必须接线提案抽屉"
    );
    let wire_start = host
        .find("pub fn wire_proposal_drawer")
        .expect("缺少 wire_proposal_drawer");
    let wire_body = &host[wire_start..];
    assert!(
        wire_body.contains("ui.on_open_musical_pr"),
        "宿主必须注册 open-musical-pr 回调"
    );
    assert!(
        wire_body.contains("ui.set_musical_pr_open(true)"),
        "宿主回调必须真的打开提案抽屉"
    );
}

// =========================================================================
// ④ 时光机的 "Esc 关闭"：那句提示必须有一个**真的**落点
// =========================================================================

/// 判据（**配对探针：`.slint` 的可见承诺 + `src/host.rs` 的落点**）。
///
/// ## 缺陷的形状（为什么这条判据有判别力）
///
/// `ui/dialogs/undo_tree_modal.slint` 的底部提示行逐字写着 `… · Esc 关闭`。
/// 改动前 `host::apply_action` 的 `Action::Cancel` 分支只问两条拖拽手势
/// （`cancel_track_height_drag` 与窗口回调 `mixer-cancel-gesture`）⇒ 时光机开着时
/// `Escape` 返回 `false`（`reject`）⇒ **弹窗关不掉**，那句提示是假的。
/// 全仓另有更强的证据：**没有任何调用点**读 `UiAction::CloseUndoTree`
/// （改动前只有它的变体定义、`name()` 与 `undo.rs` 自己的判据）。
///
/// ## 两条路径为什么**必须配对**
///
/// 1. **承诺侧**：提示那句话在 `.slint` 的**代码**里（不是注释）；
/// 2. **落点侧**：`Action::Cancel` 分支必须**又**读运行态（`undo_tree_open`）、
///    **又**下发关闭动作（`UiAction::CloseUndoTree`）。
///
/// 只查一侧都能被骗：删掉提示能骗过"落点侧"单查，而只查提示就回到改动前
/// "源码里写着、行为上没有"的形态。两侧同时查 ⇒ 要么两边都在，要么至少一处红。
///
/// ⚠ 本判据是**结构**判据：它证明那段代码在，不证明它跑起来对。
/// 行为侧的端到端证据住在 `tests/live_ui_mcp.rs` 的
/// [`escape_closes_the_time_machine_modal_for_real`]（真事件源注入 `Escape`）。
#[test]
fn the_time_machine_escape_hint_matches_a_real_close_path() {
    // 承诺侧：提示行必须在 .slint 的代码里（不是注释）。
    let modal = code_only(&read("ui/dialogs/undo_tree_modal.slint"));
    assert!(
        modal.contains("Esc 关闭"),
        "时光机的底部提示行必须承诺 Esc 关闭"
    );

    // 落点侧：Action::Cancel 分支既读运行态，又真的下发关闭动作。
    let host = code_only(&read("src/host.rs"));
    let start = host
        .find("Action::Cancel =>")
        .expect("缺少 Action::Cancel 分支");
    let tail = &host[start..];
    let end = tail[1..]
        .find(
            "
        Action::",
        )
        .map_or(tail.len(), |offset| offset + 1);
    let arm = &tail[..end];
    assert!(
        arm.contains("undo_tree_open()"),
        "Esc 必须先读时光机的运行态（不许无条件关闭）"
    );
    assert!(
        arm.contains("UiAction::CloseUndoTree"),
        "Esc 必须真的下发关闭动作；只写提示不接线就是假承诺"
    );
}

// ============================================================================
// T-FIX-526 ① 真接线判据：undo → redo 后工程逐字节一致，且 UI 已重投影。
// T-FIX-2005158 返工注：UI 只注入可见音符（D1 音高窗 + D5 网格裁剪），行数相等已
// 不再成立；起点按初建可见集判，撤销/重做按回退/编辑版投影全集判（见函数内注释）。
// 探针 zz_probe2_2005158 证实：撤销重投影把初建时 D5 裁掉的 60 号音带回 UI
// （网格高 198、横滚 0 都不变，y=184/128/86/16 四条全在），所以撤销/重做后
// 可见集是 4 条，不是起点的 3 条。
#[test]
fn a_real_undo_then_redo_restores_exact_bytes_and_reprojects_the_ui() {
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use live::{LiveWiringOptions, build_live_ui_with};
    use slint::{ComponentHandle, Model};
    use yeban_app::bridge::ViewState;
    use yeban_app::undo::undo_session::wiring_fixture;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_model::Op;
    use yeban_ui_test_port::port::Permission;

    // UI 只注入**可见**音符（`host.rs` 的 D1 音高窗 + D5 网格高度裁剪），不是投影的
    // 全集：起点判据因此是**子集 + 被编音符在场 + 力度跟随**，不是行数相等。
    // 被编音符取夹具片段里音高最高的那条 —— 它落在默认音高窗内、行位在网格画布里；
    // 起点断言会响亮失败而不是静默放过（布局漂移会先红在“被编音符必须在场”）。
    fn ui_ulids(ui: &yeban_app::ui::MainWindow) -> BTreeSet<String> {
        ui.get_note_ulids()
            .iter()
            .map(|id| id.to_string())
            .collect()
    }
    fn ui_velocity(ui: &yeban_app::ui::MainWindow, ulid: &str) -> Option<f32> {
        let index = ui
            .get_note_ulids()
            .iter()
            .position(|id| id.as_str() == ulid)?;
        ui.get_note_velocities().iter().nth(index)
    }
    fn projection_ulids(project: &yeban_model::project::YebanProjectV1) -> BTreeSet<String> {
        ViewState::from_project(project)
            .expect("投影")
            .notes
            .iter()
            .map(|note| note.id.clone())
            .collect()
    }

    const NOW: u64 = 1_760_000_000_000;
    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t526-undo-redo>", "yeban-app", project.clone(), NOW).expect("会话"),
    ));

    let fixture = wiring_fixture(&project).expect("夹具");
    let clip_notes = project.clip_pool[&fixture.clip_id]
        .content
        .notes()
        .expect("片段音符");
    let target = clip_notes
        .values()
        .max_by_key(|note| note.pitch)
        .expect("片段里有音符");
    let old_vel = target.velocity;
    let new_vel = old_vel.wrapping_add(17).max(1);
    let edit = Op::ModifyNoteVelocity {
        track_id: fixture.track_id,
        clip_id: fixture.clip_id,
        note_id: target.id,
        old_vel,
        new_vel,
    };
    port.commit_ops(NOW + 1, "t526 真编辑", vec![edit])
        .expect("提交");
    let edited = port.project();
    let fp_edited = port.fingerprint().expect("编辑态指纹");
    let edited_ulids = projection_ulids(&edited);
    let target_ulid = target.id.to_string();

    let opts = LiveWiringOptions {
        permission: Permission::Interactive,
        console_tab: 0,
        save_path: None,
        engine_quanta: 4,
        undo: Some(Rc::clone(&port)),
        proposal_source: yeban_app::proposals::ProposalSource::none(),
    };
    let live = build_live_ui_with(&edited, &opts).expect("活窗口");
    let ui = ComponentHandle::clone_strong(live.ui());
    let start_ulids = ui_ulids(&ui);
    assert!(!start_ulids.is_empty(), "起点 UI 必须有可见音符");
    assert!(
        start_ulids.is_subset(&edited_ulids),
        "起点 UI 不许编造投影之外的音符"
    );
    assert!(
        start_ulids.contains(&target_ulid),
        "被编音符必须在起点 UI 里可见（否则力度跟随无从判）"
    );
    let shown_velocity = |expected: u8| {
        let shown = ui_velocity(&ui, &target_ulid).expect("被编音符在 UI 里");
        assert!(
            (shown - expected as f32 / 127.0).abs() < 0.001,
            "UI 力度必须跟随工程：显示 {shown}，应为 {expected}"
        );
    };
    shown_velocity(new_vel);

    ui.invoke_undo_step();
    assert_eq!(port.display().undone, 1, "undo 必须真改撤销游标");
    let fp_undone = port.fingerprint().expect("撤销态指纹");
    assert_ne!(fp_undone, fp_edited, "撤销必须改工程字节");
    let undone_ulids = projection_ulids(&port.project());
    // 撤销重投影注入回退版投影全集：起点只见 3 条是初建时 D5 网格裁剪掉了
    // 60 号音（y=184，网格 198），撤销后它回到 UI 里（探针证实网格高/横滚
    // 都不变）；可见集因此是 undone 全集，不是起点那 3 条。力度必须回退。
    assert_eq!(
        ui_ulids(&ui),
        undone_ulids,
        "撤销后 UI 必须重投影到回退版工程（全集在场，力度回退）"
    );
    shown_velocity(old_vel);

    ui.invoke_redo_step();
    assert_eq!(port.display().undone, 0, "redo 必须真改撤销游标");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(fp_edited.as_str()),
        "redo 后工程指纹必须与编辑后逐字节一致"
    );
    assert_eq!(
        ui_ulids(&ui),
        edited_ulids,
        "redo 后 UI 必须重投影回编辑后那版（全集在场，力度跟随）"
    );
    shown_velocity(new_vel);
}

// ============================================================================
// T-FIX-2005385 / T-WIN-VAL-20261204-92：连续撤销到空态时，弹窗按钮的步数
// 读数必须与端口逐次同步；不能出现"按钮仍写着 N 步可撤、按下却撤不动"。
//
// 判据只看**真实窗口属性**与**真实端口**：`undo-step` 是弹窗按钮的同一个回调
// （`wire_undo` 把它接到 `UndoPort::perform(UiAction::Undo)`），`undo-depth` /
// `undo-undone` / `undo-can-undo` 是弹窗标题与按钮的同一组输入。
#[test]
fn continuous_undo_clicks_keep_button_depth_and_port_in_lockstep_until_empty() {
    use std::rc::Rc;

    use live::{LiveWiringOptions, build_live_ui_with};
    use slint::ComponentHandle;
    use yeban_app::undo::undo_session::wiring_fixture;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_model::Op;
    use yeban_ui_test_port::port::Permission;

    const NOW: u64 = 1_760_000_000_000;
    const STEPS: usize = 8;

    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t2005385-button-depth>", "yeban-app", project.clone(), NOW)
            .expect("会话"),
    ));
    let pristine = port.fingerprint().expect("pristine 指纹");
    let fixture = wiring_fixture(&project).expect("夹具");
    let target = project.clip_pool[&fixture.clip_id]
        .content
        .notes()
        .expect("片段音符")
        .values()
        .max_by_key(|note| note.pitch)
        .cloned()
        .expect("有音符");

    // 8 次真实提交：每次都让目标音符的力度换一档（old/new 逐次串联）。
    let mut velocities = vec![target.velocity];
    for step in 1..=STEPS {
        let old_vel = *velocities.last().expect("上一档");
        let new_vel = if old_vel <= 119 {
            old_vel + 3
        } else {
            old_vel - 3
        };
        assert_ne!(new_vel, old_vel, "每档必须真的变化");
        port.commit_ops(
            NOW + u64::try_from(step).expect("小整数"),
            "t2005385 力度档",
            vec![Op::ModifyNoteVelocity {
                track_id: fixture.track_id,
                clip_id: fixture.clip_id,
                note_id: target.id,
                old_vel,
                new_vel,
            }],
        )
        .expect("提交");
        velocities.push(new_vel);
    }
    assert_eq!(port.display().undoable, STEPS, "起点必须正好 8 步可撤");

    let edited = port.project();
    let opts = LiveWiringOptions {
        permission: Permission::Interactive,
        console_tab: 0,
        save_path: None,
        engine_quanta: 4,
        undo: Some(Rc::clone(&port)),
        proposal_source: yeban_app::proposals::ProposalSource::none(),
    };
    let live = build_live_ui_with(&edited, &opts).expect("活窗口");
    let ui = ComponentHandle::clone_strong(live.ui());
    // 生产装配在这里调用 `host::apply_undo` 播种弹窗读数；活窗口夹具不会替宿主做这一步。
    yeban_app::host::apply_undo(&ui, &port);
    let depth =
        |ui: &yeban_app::ui::MainWindow| i32::try_from(port.display().undoable).expect("i32");
    assert_eq!(ui.get_undo_depth(), depth(&ui), "起点按钮步数必须等于端口");
    assert_eq!(ui.get_undo_undone(), 0, "起点已撤步数必须为 0");
    assert!(ui.get_undo_can_undo(), "起点按钮必须可用");

    let note_velocity = |port: &UndoPort| {
        port.project().clip_pool[&fixture.clip_id]
            .content
            .notes()
            .expect("片段音符")[&target.id]
            .velocity
    };

    for step in 0..STEPS {
        let remaining = STEPS - step;
        assert_eq!(
            port.display().undoable,
            remaining,
            "第 {step} 次点击前端口必须仍剩 {remaining} 步"
        );
        assert_eq!(
            ui.get_undo_depth(),
            i32::try_from(remaining).expect("i32"),
            "第 {step} 次点击前按钮必须显示同一剩余步数"
        );
        assert_eq!(
            ui.get_undo_undone(),
            i32::try_from(step).expect("i32"),
            "第 {step} 次点击前已撤计数必须同步"
        );
        assert!(ui.get_undo_can_undo(), "还有步数时按钮必须可用");
        let before_velocity = note_velocity(&port);

        ui.invoke_undo_step();

        let after = port.display();
        assert_eq!(after.undoable, remaining - 1, "点击必须真的撤一步");
        assert_eq!(after.undone, step + 1, "游标必须真的前移一步");
        assert_eq!(
            ui.get_undo_depth(),
            i32::try_from(remaining - 1).expect("i32"),
            "点击后按钮步数必须与端口同步"
        );
        assert_eq!(
            ui.get_undo_undone(),
            i32::try_from(step + 1).expect("i32"),
            "点击后已撤计数必须同步"
        );
        assert_eq!(
            ui.get_undo_can_undo(),
            remaining - 1 > 0,
            "按钮可用状态必须由同一个剩余步数派生"
        );
        let expected_velocity = velocities[STEPS - 1 - step];
        assert_ne!(
            note_velocity(&port),
            before_velocity,
            "撤销必须真的改工程内容"
        );
        assert_eq!(
            note_velocity(&port),
            expected_velocity,
            "第 {step} 次撤销必须回到上一档力度"
        );
    }

    assert_eq!(port.display().undoable, 0, "最终端口必须到空态");
    assert_eq!(port.display().undone, STEPS);
    assert!(!port.display().can_undo);
    assert_eq!(ui.get_undo_depth(), 0, "最终按钮步数必须为 0");
    assert_eq!(
        ui.get_undo_undone(),
        i32::try_from(STEPS).expect("i32"),
        "最终已撤计数必须等于总步数"
    );
    assert!(!ui.get_undo_can_undo(), "空态按钮必须不可用");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(pristine.as_str()),
        "撤到空态后工程必须逐字节回到提交前"
    );

    // 空态再点一次不能"偷偷成功"或让按钮步数回涨。
    ui.invoke_undo_step();
    assert_eq!(ui.get_undo_depth(), 0, "空态点击不得让步数回涨");
    assert!(!ui.get_undo_can_undo(), "空态点击后按钮仍必须不可用");
    assert_eq!(
        port.fingerprint().as_deref(),
        Some(pristine.as_str()),
        "空态点击不得改动工程"
    );
}
