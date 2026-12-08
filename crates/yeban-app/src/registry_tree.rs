//! `ElementRegistry` → `yeban_ui_test_port::tree::ControlTree` 的**唯一**转换实现。

use yeban_app::elements::ElementRegistry;
use yeban_ui_test_port::tree::{ControlNode, ControlTree, Role, TreeError};

/// 把 `yeban-app` 的静态语义元素注册表适配成 test-port 的控件树。
pub fn control_tree_from_registry(registry: &ElementRegistry) -> Result<ControlTree, TreeError> {
    let mut tree = ControlTree::new();
    for meta in registry.iter() {
        let role = Role::parse(meta.kind.accessible_role())?;
        let node = if meta.dynamic_region {
            ControlNode::new(meta.id.clone(), role, meta.label.clone()).as_dynamic()
        } else {
            ControlNode::new(meta.id.clone(), role, meta.label.clone())
        };
        tree.insert(node)?;
    }
    Ok(tree)
}
