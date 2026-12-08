//! 语义控件树查询的 **JSON 形态**（稳定键序）—— `[UI-TEST-001]` / `[UI-MCP-001]` / `[UI-MCP-002]`。

use serde::{Deserialize, Serialize};

use yeban_ui_test_port::image::Rect;
use yeban_ui_test_port::tree::ControlTree;

/// 这棵树的来源 —— 调用方据此知道自己拿到的**证据有多强**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TreeSource {
    /// 运行时遍历（`i-slint-backend-testing` 的 `ElementHandle`）。
    Runtime,
    /// 静态注册表投影（`yeban-app::elements::ElementRegistry` 一类，无窗口也能跑）。
    Registry,
}

impl TreeSource {
    /// 线格式字面值。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Registry => "registry",
        }
    }
}

/// 一个语义节点的 JSON 投影。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNode {
    /// 语义 ID（`[UI-TEST-001]` §12.2 的四个族：`track-{i}-fader` / `note-{ulid}-rect` /
    pub id: String,
    /// `accessible-role`（kebab-case，取值集合见 `yeban_ui_test_port::tree::KNOWN_ROLES`）。
    pub role: String,
    /// `accessible-label`（无人可读标签时是空串，不是 `null`）。
    pub label: String,
    /// 几何包围盒；无几何证据时为 `null`。
    pub bounds: Option<Rect>,
    /// 当前帧是否可寻址 —— `null` 表示**不可断定**（见模块文档的表）。
    pub visible: Option<bool>,
    /// `[UI-MCP-002]` 高频刷新区（VU 表 / 走带光标 / RTA / 时间码），截图比对前必须置黑。
    pub dynamic_region: bool,
    /// 该节点是否**当前可遮罩**：动态区 **且** 有包围盒。
    pub maskable: bool,
    /// 父节点的语义 ID（`null` 表示根，或该来源给不出层级）。
    pub parent: Option<String>,
    /// `accessible-value` 的原文（`[ARCH-UI-004]` 的"自定义绑定状态（如推子电平）"）。
    pub value: Option<String>,
    /// `accessible-checked`（开关 / 复选 / 可勾选按钮的当前态）。
    pub checked: Option<bool>,
}

/// 整棵树的 JSON 投影。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTree {
    /// 来源（决定 `visible` 的证据强度）。
    pub source: TreeSource,
    /// 节点数（等于 `nodes.len()`，冗余但让调用方不必先解析数组）。
    pub count: usize,
    /// 节点，**按语义 ID 升序**。
    pub nodes: Vec<UiNode>,
}

/// 投影失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    /// 动态刷新区没有包围盒 —— `[UI-MCP-002]` 的遮罩无从执行。
    #[error("动态刷新区 `{id}` 没有包围盒: [UI-MCP-002] 的遮罩无法执行")]
    DynamicRegionWithoutBounds {
        /// 出错的语义 ID。
        id: String,
    },
}

impl UiTree {
    /// 从**运行时**控件树投影（有几何 ⇒ `visible: true`）。
    #[must_use]
    pub fn from_runtime(tree: &ControlTree) -> Self {
        Self::project(tree, TreeSource::Runtime)
    }

    /// 从**静态注册表**投影（无几何 ⇒ `visible: null`）。
    #[must_use]
    pub fn from_registry(tree: &ControlTree) -> Self {
        Self::project(tree, TreeSource::Registry)
    }

    fn project(tree: &ControlTree, source: TreeSource) -> Self {
        let nodes = tree
            .iter()
            .map(|node| UiNode {
                id: node.id.clone(),
                role: node.role.as_str().to_owned(),
                label: node.label.clone(),
                bounds: node.bounds,
                visible: match (source, node.bounds) {
                    (TreeSource::Runtime, Some(_)) => Some(true),
                    _ => None,
                },
                dynamic_region: node.dynamic_region,
                maskable: node.needs_masking(),
                parent: node.parent.clone(),
                value: node.value.clone(),
                checked: node.checked,
            })
            .collect::<Vec<_>>();
        Self {
            source,
            count: nodes.len(),
            nodes,
        }
    }

    /// 按语义 ID 精确查找（线性扫描 `nodes`，顺序稳定）。
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&UiNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// §12.2 的族查询 + `[UI-MCP-002]` 的动态区过滤（**保持 ID 升序**）。
    #[must_use]
    pub fn filtered(&self, prefix: Option<&str>, dynamic_only: bool) -> Self {
        let nodes = self
            .nodes
            .iter()
            .filter(|node| prefix.is_none_or(|prefix| node.id.starts_with(prefix)))
            .filter(|node| !dynamic_only || node.dynamic_region)
            .cloned()
            .collect::<Vec<_>>();
        Self {
            source: self.source,
            count: nodes.len(),
            nodes,
        }
    }

    /// `[UI-MCP-002]` 的全部动态区节点（按 ID 升序）。
    pub fn dynamic_regions(&self) -> impl Iterator<Item = &UiNode> + '_ {
        self.nodes.iter().filter(|node| node.dynamic_region)
    }

    /// `[UI-MCP-002]` 截图比对前必须置黑的矩形，**连同它是谁**一起返回。
    pub fn mask_rects(&self) -> Result<Vec<(&str, Rect)>, ProjectionError> {
        let mut rects = Vec::new();
        for node in self.dynamic_regions() {
            match node.bounds {
                Some(rect) => rects.push((node.id.as_str(), rect)),
                None => {
                    return Err(ProjectionError::DynamicRegionWithoutBounds {
                        id: node.id.clone(),
                    });
                }
            }
        }
        Ok(rects)
    }

    /// 稳定 JSON（美化 + 结尾换行）。
    #[must_use]
    pub fn to_json_pretty(&self) -> String {
        let mut out = serde_json::to_string_pretty(self).unwrap_or_else(|_| String::from("{}"));
        out.push('\n');
        out
    }

    /// 紧凑 JSON（线上形态：`ui/tree` 的 `result.tree` 就是这么出去的）。
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| String::from("{}"))
    }
}

/// 双向覆盖（`[UI-TEST-001]`）：运行时树与静态注册表**两个方向**的差异。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// 注册表登记了但运行时树里找不到的 ID（升序）。
    pub missing_at_runtime: Vec<String>,
    /// 运行时树里有但注册表没登记的 ID（升序）。
    pub unknown_at_runtime: Vec<String>,
    /// 运行时节点数。
    pub runtime_count: usize,
    /// 注册表节点数。
    pub registry_count: usize,
}

impl Coverage {
    /// 两个方向都为空才算闭合。
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.missing_at_runtime.is_empty() && self.unknown_at_runtime.is_empty()
    }

    /// 用一份注册表 ID 清单做交叉核对（线上形态：调用方把注册表快照传进来）。
    #[must_use]
    pub fn between(runtime: &UiTree, registry_ids: &[String]) -> Self {
        let mut missing = Vec::new();
        for id in registry_ids {
            if runtime.find(id).is_none() {
                missing.push(id.clone());
            }
        }
        let mut unknown = Vec::new();
        for node in &runtime.nodes {
            if !registry_ids.iter().any(|id| id == &node.id) {
                unknown.push(node.id.clone());
            }
        }
        missing.sort_unstable();
        unknown.sort_unstable();
        Self {
            missing_at_runtime: missing,
            unknown_at_runtime: unknown,
            runtime_count: runtime.count,
            registry_count: registry_ids.len(),
        }
    }
}
