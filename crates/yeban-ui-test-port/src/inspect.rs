//! 运行时控件树抓取（`i-slint-backend-testing` 的 `ElementHandle`）—— `[ARCH-UI-005]` / `[UI-TEST-001]`。

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};

use crate::image::Rect;
use crate::tree::{ControlNode, ControlTree, Role, TreeError, is_well_formed_id};

/// 安装官方 Testing Backend（无事件循环，每线程一次）。
pub fn install_testing_backend() {
    i_slint_backend_testing::init_no_event_loop();
}

/// 安装官方 Testing Backend，**并且带一个真的简单事件循环**（每进程一次）。
pub fn install_testing_backend_with_event_loop() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(i_slint_backend_testing::init_integration_test_with_mock_time);
}

/// Slint `AccessibleRole` → kebab-case 字面名。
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
pub fn tree_from_element_root(
    root: &impl ElementRoot,
    registry: Option<&ControlTree>,
) -> Result<ControlTree, TreeError> {
    let mut tree = ControlTree::new();
    let mut pending = Vec::new();
    let root_element = root.root_element();
    if let Some(node) = node_from_handle(&root_element)? {
        pending.push(node);
    }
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

/// 上游**没有** `find_by_accessible_id`（只有 `find_by_element_id`，键是 `组件名::局部名`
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
pub const OPTIONAL_PROPERTY_NAMES: [&str; 2] = ["value", "checked"];

/// 一个名字是不是上面那族的**可选属性**。
#[must_use]
pub fn is_optional_property(name: &str) -> bool {
    OPTIONAL_PROPERTY_NAMES.contains(&name)
}

/// 读一个元素的"属性投影"。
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
