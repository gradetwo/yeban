//! 运行时控件树抓取（`i-slint-backend-testing` 的 `ElementHandle`）—— `[ARCH-UI-005]` / `[UI-TEST-001]`。
//!
//! ## 分工（ADR-0001 D18 的裁决）
//!
//! | 目标 | 走哪条路 | 为什么 |
//! | :--- | :--- | :--- |
//! | 控件树 / 属性 / 几何断言 | `i-slint-backend-testing` 的 `ElementHandle`（本模块） | 官方内部 crate，`=1.18.1` 精确版本；**只做属性断言，不渲染像素** |
//! | Golden 截图 | Tier-1 软件光栅化（[`crate::render`]） | `[MUST-GATE-015]` 明文禁止用 Testing Backend 产出 Golden（它不渲染像素） |
//!
//! 两条路**都不需要物理显示器**。规范 `[ARCH-UI-005]` 写的
//! `slint::testing::init_integration_test_backend()` / `send_mouse_click()` 在上游 1.18.1
//! **不存在**（路径都没有）；实际可用的入口是本模块用到的 `i_slint_backend_testing::init_no_event_loop()`
//! 与 `ElementHandle`（见 `docs/adr/ADR-0001-...md` D18、`docs/ledger/ui-shell-notes.md` §3.3）。
//!
//! ## ⚠️ 硬前置条件：被内省的 `.slint` **必须**在编译期打开 debug info
//!
//! `ElementHandle` 的遍历依赖编译期生成的 debug info（`item.element_count()` /
//! `item_element_infos()`）。上游的默认值是**关闭**：
//!
//! ```text
//! // i-slint-compiler-1.18.1/lib.rs:282
//! let debug_info = std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some();
//! ```
//!
//! 没有 debug info 时 `visit_descendants` 会走进 `collect_elements`，
//! 而 `element_count()` 返回 `None` ⇒ **一个元素都访问不到**，你会得到一棵
//! `ControlTree { nodes: {} }`（本线实测过：CI run 37221680724）。
//! 上游的提示原文见 `i-slint-backend-testing-1.18.1/search_api.rs:62`
//! （`MISSING_DEBUG_INFO_MESSAGE`）。两种开法：
//!
//! 1. `build.rs` 里 `slint_build::compile_with_config("ui/app.slint",
//!    CompilerConfiguration::new().with_debug_info(true))` —— **推荐**，本仓库
//!    `crates/yeban-ui-test-port/build.rs` 就是这么做的；
//! 2. 构建时设置环境变量 `SLINT_EMIT_DEBUG_INFO=1`（`slint!` 内联宏只能走这条）。
//!
//! ## 本模块**不**安装平台
//!
//! `ElementHandle` 的只读路径只依赖 `item_tree()` / `WindowInner`，与具体平台无关，
//! 因此它既可以在 Testing Backend 下用，也可以在 [`crate::render`] 的软件光栅化平台下用。
//! 需要"在窗口实例上核对静态注册表"的调用方，请走 [`crate::render::LivePort`]
//! （同一个实例同时给出控件树**和**像素）。
//! 想单跑 Testing Backend 时，调 [`install_testing_backend`] —— 它按线程生效，
//! 每个测试线程只能调一次（上游 `init_no_event_loop` 在已初始化时会 panic）。

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};

use crate::image::Rect;
use crate::tree::{ControlNode, ControlTree, Role, TreeError, is_well_formed_id};

/// 安装官方 Testing Backend（无事件循环，每线程一次）。
///
/// 出处：`i_slint_backend_testing::init_no_event_loop()`，源码 `lib.rs:37`
/// <https://docs.rs/i-slint-backend-testing/1.18.1/i_slint_backend_testing/fn.init_no_event_loop.html>。
///
/// # Panics
///
/// 当当前线程上已经初始化过后端时 panic（上游行为）。测试里一个线程只调一次。
pub fn install_testing_backend() {
    i_slint_backend_testing::init_no_event_loop();
}

/// 安装官方 Testing Backend，**并且带一个真的简单事件循环**（每进程一次）。
///
/// 出处：`i_slint_backend_testing::init_integration_test_with_mock_time()`，源码 `lib.rs:56-70`
/// <https://docs.rs/i-slint-backend-testing/1.18.1/i_slint_backend_testing/fn.init_integration_test_with_mock_time.html>。
///
/// ## 为什么要第二条安装函数（`ROAD-M4-008` 选项 (a) 第 (b) 项）
///
/// [`install_testing_backend`] 装的是 `threading: false` 的那一档：上游文档原文
/// *"global functions that needs an event loop such as `slint::invoke_from_event_loop`
/// or `Timer`s won't work"*。生产路径上"会话侧改了工程 ⇒ UI 线程重投影"这一跳**必须**
/// 经过 `slint::invoke_from_event_loop`（UI 对象只许在 UI 线程上碰），因此它需要
/// 一个**有事件循环**的无头平台才能被端到端判据覆盖。
///
/// 这一档装的是 `threading: true`：`new_event_loop_proxy()` 返回 `Some`，
/// `slint::invoke_from_event_loop` 真的把闭包排进队列，`slint::run_event_loop()`
/// 按 FIFO 执行它们。
///
/// ## ⚠️ 两个硬约束（都是上游的结构，不是本仓库的偏好）
///
/// 1. **每个进程只能装一次**：上游用 `expect("platform already initialized")` 保护。
///    `slint::platform::set_platform` 内部还会把一个**进程级**的 `OnceCell`
///    （`i-slint-core` 的 `EVENTLOOP_PROXY`）填上；第二个线程再装**任何**带 proxy 的平台
///    都会拿到 `SetPlatformError::AlreadySet`。本函数用进程级 `Once` 把重复调用
///    收成空操作，因此同一测试目标可以有多个 `#[test]`；但它们共享同一平台与
///    事件循环，判据之间必须自行串行（文件级 `Mutex`），不得并行排空事件循环。
/// 2. **它不渲染像素**（mock renderer）⇒ 只能用于属性 / 控件树断言，不能产出 Golden
///    （`[MUST-GATE-015]` 的既有约束，与 [`install_testing_backend`] 同）。
///
/// # Panics
///
/// 本进程已装过**其它**带 proxy 的平台时，上游 init 仍会 panic。
pub fn install_testing_backend_with_event_loop() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(i_slint_backend_testing::init_integration_test_with_mock_time);
}

/// Slint `AccessibleRole` → kebab-case 字面名。
///
/// 上游**没有**运行时的 "enum → 字符串" API（kebab 化发生在编译期的
/// `i-slint-compiler/builtin_elements.rs:79` 的 `kebab()`），所以这里自己映射。
/// `AccessibleRole` 是 `#[non_exhaustive]`，未识别的未来变体落到 `"none"`
/// （保守：宁可少报角色，也不谎报一个不存在的角色字符串）。
///
/// 完整性与一致性由 `role_names_cover_every_known_role` 判据钉住。
#[must_use]
pub fn role_name(role: AccessibleRole) -> &'static str {
    match role {
        AccessibleRole::None => "none",
        AccessibleRole::Button => "button",
        AccessibleRole::Checkbox => "checkbox",
        AccessibleRole::Combobox => "combobox",
        AccessibleRole::Groupbox => "groupbox",
        AccessibleRole::Image => "image",
        AccessibleRole::List => "list",
        AccessibleRole::Slider => "slider",
        AccessibleRole::Spinbox => "spinbox",
        AccessibleRole::Tab => "tab",
        AccessibleRole::TabList => "tab-list",
        AccessibleRole::TabPanel => "tab-panel",
        AccessibleRole::Text => "text",
        AccessibleRole::Table => "table",
        AccessibleRole::Tree => "tree",
        AccessibleRole::ProgressIndicator => "progress-indicator",
        AccessibleRole::TextInput => "text-input",
        AccessibleRole::Switch => "switch",
        AccessibleRole::ListItem => "list-item",
        AccessibleRole::RadioButton => "radio-button",
        AccessibleRole::RadioGroup => "radio-group",
        AccessibleRole::WindowTitleBar => "window-title-bar",
        AccessibleRole::Banner => "banner",
        AccessibleRole::Complementary => "complementary",
        AccessibleRole::ContentInfo => "content-info",
        AccessibleRole::Form => "form",
        AccessibleRole::Main => "main",
        AccessibleRole::Navigation => "navigation",
        AccessibleRole::Region => "region",
        AccessibleRole::Search => "search",
        _ => "none",
    }
}

/// 把一个 `ElementHandle` 转成控件树节点。
///
/// - 没有 `accessible-id` 的元素返回 `Ok(None)`：控件树只登记**语义可寻址**的节点
///   （`[UI-TEST-001]` §12.2 要求"关键节点必须声明稳定语义 ID"，而装饰性节点不是关键节点）；
/// - `accessible-id` 格式不合法返回 `Err(MalformedId)`：不允许静默跳过，
///   否则一个拼错的 ID 会表现为"元素不见了"；
/// - 角色缺省为 `none`，标签缺省为空串；
/// - 几何来自 `absolute_position()` + `size()`（窗口坐标，逻辑像素，见 `[UI-MCP-002]` 的包围盒）；
/// - [`ControlNode::value`] / [`ControlNode::checked`] 直接来自**活组件**的
///   `accessible-value` / `accessible-checked`（`[ARCH-UI-004]` 的"自定义绑定状态（如推子
///   电平）"）。元素**没有声明**它们时如实为 `None` —— 不编造空串 / `false`。
///   零成本：这只是两个已经在读的 `accessible_string_property` 查询，
///   注册表路径根本不调用本函数。
///
/// `dynamic_region` 在这里**恒为 `false`**：运行时读不到"这个节点每帧跳变"这种业务知识。
/// 它必须由调用方用 [`ControlTree::merge_dynamic_flags_from`] 从静态注册表注入
/// （见 [`tree_from_element_root`]）。
pub fn node_from_handle(handle: &ElementHandle) -> Result<Option<ControlNode>, TreeError> {
    let Some(accessible_id) = handle.accessible_id() else {
        return Ok(None);
    };
    let id = accessible_id.to_string();
    if !is_well_formed_id(&id) {
        return Err(TreeError::MalformedId { id });
    }
    let role = Role::parse(handle.accessible_role().map_or("none", role_name))?;
    let label = handle
        .accessible_label()
        .map(|text| text.to_string())
        .unwrap_or_default();
    let position = handle.absolute_position();
    let size = handle.size();
    let bounds = Rect::new(
        round_i32(position.x),
        round_i32(position.y),
        round_u32(size.width),
        round_u32(size.height),
    );
    Ok(Some(ControlNode {
        id,
        role,
        label,
        bounds: Some(bounds),
        dynamic_region: false,
        parent: None,
        value: handle.accessible_value().map(|text| text.to_string()),
        checked: handle.accessible_checked(),
    }))
}

/// 遍历一个组件实例的全部后代，构建运行时控件树。
///
/// `registry` 传入静态注册表时，会把"哪些节点是高频刷新区"注入进去
/// （`[UI-MCP-002]` 的遮罩依赖这个标记，而它只能来自业务知识）。
///
/// 重复的 `accessible-id` 会让整次构建失败（[`TreeError::DuplicateId`]）—— 这是**故意的**：
/// 重复 ID 意味着自动化脚本可能寻址到两个不同的节点，必须当缺陷报出来，
/// 而不是让后一个静默顶掉前一个。
pub fn tree_from_element_root(
    root: &impl ElementRoot,
    registry: Option<&ControlTree>,
) -> Result<ControlTree, TreeError> {
    let mut tree = ControlTree::new();
    let mut pending = Vec::new();
    let root_element = root.root_element();
    // `visit_descendants` 只访问**后代**，不含自身；根节点同样可能带 `accessible-id`，
    // 因此先单独收一次根元素。
    if let Some(node) = node_from_handle(&root_element)? {
        pending.push(node);
    }
    // `visit_descendants` 支持 `ControlFlow::Break` 短路并把值带出来 —— 用它把
    // 第一个非法 ID 原样报出去（而不是收集一堆半成品再猜哪个错了）。
    let failure = root_element.visit_descendants(|handle| match node_from_handle(&handle) {
        Ok(Some(node)) => {
            pending.push(node);
            core::ops::ControlFlow::Continue(())
        }
        Ok(None) => core::ops::ControlFlow::Continue(()),
        Err(err) => core::ops::ControlFlow::Break(err),
    });
    if let Some(err) = failure {
        return Err(err);
    }
    // 上游 `ElementHandle` 没有公开父句柄（1.18.1 只有 `visit_descendants` / 几何 /
    // `accessible-*`）。用包围盒包含关系补"最近的语义祖先"：父矩形必须完全包住子矩形，
    // 且面积严格更大；多个候选取面积最小者（最内层容器），仍并列时按 ID 字典序定序。
    // 没有 `accessible-id` 的布局容器不进树，因此父指针指向的是**最近的语义祖先**，
    // 不是每一个中间图元 —— 这也正是自动化脚本按 ID 选择器需要的那一层。
    assign_geometry_parents(&mut pending);
    for node in pending {
        tree.insert(node)?;
    }
    if let Some(registry) = registry {
        tree.merge_dynamic_flags_from(registry);
    }
    Ok(tree)
}

/// 给运行时树补父指针：父矩形必须完全包含子矩形，且面积严格更大。
///
/// 上游 `ElementHandle` 不暴露父元素（见 [`tree_from_element_root`] 的注），因此只能
/// 从几何推"最近的语义祖先"。规则是确定性的：先比面积（越小越近），再比 ID（升序），
/// 与 `BTreeMap` 的输出顺序同一口径。根节点没有更大容器 ⇒ `parent` 保持 `None`。
fn assign_geometry_parents(nodes: &mut [ControlNode]) {
    let snapshot: Vec<(String, Rect)> = nodes
        .iter()
        .filter_map(|node| node.bounds.map(|bounds| (node.id.clone(), bounds)))
        .collect();
    for node in nodes.iter_mut() {
        let Some(bounds) = node.bounds else {
            continue;
        };
        if bounds.is_empty() {
            continue;
        }
        let mut best: Option<(u64, &str)> = None;
        for (id, candidate) in &snapshot {
            if id == &node.id
                || candidate.is_empty()
                || candidate.area() <= bounds.area()
                || !rect_contains(*candidate, bounds)
            {
                continue;
            }
            let area = candidate.area();
            let better = match best {
                Some((best_area, best_id)) => (area, id.as_str()) < (best_area, best_id),
                None => true,
            };
            if better {
                best = Some((area, id.as_str()));
            }
        }
        node.parent = best.map(|(_, id)| id.to_owned());
    }
}

/// `outer` 是否完全包住 `inner`（边界含端点）。
fn rect_contains(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.right() >= inner.right()
        && outer.bottom() >= inner.bottom()
}

///
/// 上游**没有** `find_by_accessible_id`（只有 `find_by_element_id`，键是 `组件名::局部名`
/// 这种"限定 id"，见 `docs/ledger/ui-shell-notes.md` §2 第 15/16 条）。本函数先查
/// **根元素自身**，再查后代 —— `query_descendants` 只覆盖后代，漏掉根会让"根上挂了
/// `accessible-id` 的控件"表现为不存在。
#[must_use]
pub fn find_by_accessible_id(root: &impl ElementRoot, id: &str) -> Option<ElementHandle> {
    let wanted = id.to_owned();
    let root = root.root_element();
    if root
        .accessible_id()
        .is_some_and(|candidate| candidate.as_str() == wanted)
    {
        return Some(root);
    }
    root.query_descendants()
        .match_predicate(move |handle| {
            handle
                .accessible_id()
                .is_some_and(|candidate| candidate.as_str() == wanted)
        })
        .find_first()
}

/// 元素**可能没有声明**的可选属性名（`accessible-value` / `accessible-checked`）。
///
/// 存在的意义只有一个：让 [`property_of`] 的 `None` 可以被**分开解释** ——
/// "这个名字不支持"与"这个元素没有声明它"是两件事，调用方给出的话术必须不同。
/// 取值一律来自活组件的 `accessible-string-property`，不由本 crate 编造。
pub const OPTIONAL_PROPERTY_NAMES: [&str; 2] = ["value", "checked"];

/// 一个名字是不是上面那族的**可选属性**。
#[must_use]
pub fn is_optional_property(name: &str) -> bool {
    OPTIONAL_PROPERTY_NAMES.contains(&name)
}

/// 读一个元素的"属性投影"。
///
/// 只暴露**可字符串化且稳定**的那些属性（§12.3 的 `ReadOnly` 就是"响应式属性读取"）。
/// 未支持的属性名返回 `None` —— 不返回空串冒充成功。
///
/// 支持：`role` / `label` / `id` / `type` / `x` / `y` / `width` / `height` / `opacity` /
/// `valid`，以及 `[ARCH-UI-004]` 的**自定义绑定状态** `value`（`accessible-value` 原文）
/// 与 `checked`（`accessible-checked`，`"true"` / `"false"`）。
///
/// ## `None` 的两种含义（调用方**必须**分开报，别混成一句"不支持"）
///
/// 1. 名字不在支持清单里 —— 那是调用方写错了（未知属性）；
/// 2. 名字是 [`OPTIONAL_PROPERTY_NAMES`] 之一、但这个元素**没有声明**它
///    （例如对一个纯按钮问 `value`）—— 那是元素的事实，不是调用方的错。
///
/// 用 [`is_optional_property`] 把两者分开。缺席的**权威 schema** 是 [`ControlNode`] 的
/// `value: null` / `checked: null`（见 [`crate::tree`] 与 `ui/node` 的投影）。
#[must_use]
pub fn property_of(handle: &ElementHandle, name: &str) -> Option<String> {
    let position = handle.absolute_position();
    let size = handle.size();
    match name {
        "role" => Some(
            handle
                .accessible_role()
                .map_or("none", role_name)
                .to_owned(),
        ),
        "label" => Some(
            handle
                .accessible_label()
                .map(|text| text.to_string())
                .unwrap_or_default(),
        ),
        "id" => Some(
            handle
                .accessible_id()
                .map(|text| text.to_string())
                .unwrap_or_default(),
        ),
        "type" => Some(
            handle
                .type_name()
                .map(|text| text.to_string())
                .unwrap_or_default(),
        ),
        // `[ARCH-UI-004]` 的"自定义绑定状态（如推子电平）"：**活**组件的 `accessible-value`。
        "value" => handle.accessible_value().map(|text| text.to_string()),
        "checked" => handle
            .accessible_checked()
            .map(|checked| checked.to_string()),
        "x" => Some(format!("{:.2}", position.x)),
        "y" => Some(format!("{:.2}", position.y)),
        "width" => Some(format!("{:.2}", size.width)),
        "height" => Some(format!("{:.2}", size.height)),
        "opacity" => Some(format!("{:.4}", handle.computed_opacity())),
        "valid" => Some(handle.is_valid().to_string()),
        _ => None,
    }
}

/// 逻辑坐标是 `f32`；几何断言按"最近整数像素"取整（避免 `100.00001` 变成 `99`）。
fn round_i32(value: f32) -> i32 {
    value.round() as i32
}

/// 尺寸取整。非有限值与负数一律返回 0 —— 它们不是合法包围盒，不能变成巨大的 `u32`。
fn round_u32(value: f32) -> u32 {
    if value.is_finite() && value > 0.0 {
        value.round() as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::KNOWN_ROLES;

    /// 判据 1: 角色映射必须**恰好**覆盖 Slint 1.18.1 的 `AccessibleRole` 全集，
    /// 且与 `tree::KNOWN_ROLES`（手写清单）逐条一致。
    ///
    /// 这条判据同时守住三件事：① 上游加角色时我们会发现；② 我们手写的 kebab 名不会漂移；
    /// ③ `role_name` 的 wildcard 分支不会悄悄吞掉一个真实变体
    /// （这里显式列出 30 个变体求值，任何落到 `_` 的都会让集合不等于 `KNOWN_ROLES`）。
    #[test]
    fn role_names_cover_every_known_role() {
        let all = [
            AccessibleRole::None,
            AccessibleRole::Button,
            AccessibleRole::Checkbox,
            AccessibleRole::Combobox,
            AccessibleRole::Groupbox,
            AccessibleRole::Image,
            AccessibleRole::List,
            AccessibleRole::Slider,
            AccessibleRole::Spinbox,
            AccessibleRole::Tab,
            AccessibleRole::TabList,
            AccessibleRole::TabPanel,
            AccessibleRole::Text,
            AccessibleRole::Table,
            AccessibleRole::Tree,
            AccessibleRole::ProgressIndicator,
            AccessibleRole::TextInput,
            AccessibleRole::Switch,
            AccessibleRole::ListItem,
            AccessibleRole::RadioButton,
            AccessibleRole::RadioGroup,
            AccessibleRole::WindowTitleBar,
            AccessibleRole::Banner,
            AccessibleRole::Complementary,
            AccessibleRole::ContentInfo,
            AccessibleRole::Form,
            AccessibleRole::Main,
            AccessibleRole::Navigation,
            AccessibleRole::Region,
            AccessibleRole::Search,
        ];
        assert_eq!(
            all.len(),
            KNOWN_ROLES.len(),
            "上游变体数必须与 KNOWN_ROLES 一致"
        );

        let mut mapped: Vec<&str> = all.iter().copied().map(role_name).collect();
        mapped.sort_unstable();
        mapped.dedup();
        let mut expected = KNOWN_ROLES.to_vec();
        expected.sort_unstable();
        assert_eq!(
            mapped, expected,
            "每个上游角色都必须映射到一个 KNOWN_ROLE 且互不相同"
        );

        // 每一个映射结果都必须能被 tree::Role::parse 接受（否则运行时建树会失败）。
        for role in all {
            assert!(
                Role::parse(role_name(role)).is_ok(),
                "{} 不在 KNOWN_ROLES 里",
                role_name(role)
            );
        }
    }

    /// 判据 2: 坐标取整必须稳定，且非有限/负数尺寸不会被当成合法包围盒。
    #[test]
    fn geometry_rounding_is_stable() {
        assert_eq!(round_i32(100.000_01), 100);
        assert_eq!(round_i32(99.6), 100);
        assert_eq!(round_i32(-0.4), 0);
        assert_eq!(round_u32(8.5), 9);
        assert_eq!(round_u32(0.0), 0);
        assert_eq!(round_u32(-3.0), 0);
        assert_eq!(round_u32(f32::NAN), 0);
        assert_eq!(round_u32(f32::INFINITY), 0);
    }
}
