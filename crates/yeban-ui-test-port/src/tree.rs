//! 语义控件树的数据模型与 JSON 序列化 —— `[UI-TEST-001]` / `[UI-MCP-001]` / `[UI-MCP-002]` 的数据底座。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::image::Rect;

/// Slint `AccessibleRole` 枚举的**全部**合法取值（kebab-case），共 30 个。
pub const KNOWN_ROLES: [&str; 30] = [
    "banner",
    "button",
    "checkbox",
    "combobox",
    "complementary",
    "content-info",
    "form",
    "groupbox",
    "image",
    "list",
    "list-item",
    "main",
    "navigation",
    "none",
    "progress-indicator",
    "radio-button",
    "radio-group",
    "region",
    "search",
    "slider",
    "spinbox",
    "switch",
    "tab",
    "tab-list",
    "tab-panel",
    "table",
    "text",
    "text-input",
    "tree",
    "window-title-bar",
];

/// 无障碍角色（`accessible-role` 的字面取值）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Role(String);

impl Role {
    /// 校验并构造。取值必须是 [`KNOWN_ROLES`] 之一。
    pub fn parse(raw: &str) -> Result<Self, TreeError> {
        if KNOWN_ROLES.contains(&raw) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(TreeError::UnknownRole {
                role: raw.to_owned(),
            })
        }
    }

    /// 字面取值。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for Role {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 控件树里的一个节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlNode {
    /// 语义 ID（`[UI-TEST-001]` §12.2 的四个族命名）。格式由 [`is_well_formed_id`] 校验。
    pub id: String,
    /// `accessible-role`。
    pub role: Role,
    /// `accessible-label`（无人可读标签时为空串，而不是 `null` —— 空串在 JSON 断言里更省心）。
    pub label: String,
    /// 几何包围盒（物理/逻辑像素由调用方统一；`[UI-MCP-002]` 的遮罩直接消费它）。
    pub bounds: Option<Rect>,
    /// `[UI-MCP-002]` 是否属于每帧跳变的高频刷新区（VU 表 / 走带光标 / RTA / 时间码）。
    pub dynamic_region: bool,
    /// 父节点的语义 ID（§12.2 的"组件层级选择器"需要它）。根节点为 `None`。
    pub parent: Option<String>,
    /// `accessible-value` 的**原文**（`[ARCH-UI-004]` 的"自定义绑定状态（如推子电平）"）。
    pub value: Option<String>,
    /// `accessible-checked`（开关 / 复选 / 可勾选按钮的当前态）。
    pub checked: Option<bool>,
}

impl ControlNode {
    /// 构造一个无几何、非动态区、**无值无勾选态**的节点（静态注册表路径的常见形态）。
    #[must_use]
    pub fn new(id: impl Into<String>, role: Role, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role,
            label: label.into(),
            bounds: None,
            dynamic_region: false,
            parent: None,
            value: None,
            checked: None,
        }
    }

    /// 标注几何包围盒。
    #[must_use]
    pub fn with_bounds(mut self, bounds: Rect) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// 标注 `accessible-value` 的原文（运行时才有；注册表读不到数值）。
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// 标注 `accessible-checked`。
    #[must_use]
    pub fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    /// 标注为动态刷新区（截图前必须置黑）。
    #[must_use]
    pub fn as_dynamic(mut self) -> Self {
        self.dynamic_region = true;
        self
    }

    /// 标注父节点。
    #[must_use]
    pub fn with_parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    /// 该节点在截图比对时是否需要被遮罩：**动态刷新区 + 有包围盒**。
    #[must_use]
    pub const fn needs_masking(&self) -> bool {
        self.dynamic_region && self.bounds.is_some()
    }
}

/// 控件树的构造 / 反序列化错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeError {
    /// 语义 ID 格式不合法（`[UI-TEST-001]` §12.2 的命名约定被破坏）。
    MalformedId {
        /// 出错的 ID。
        id: String,
    },
    /// 同一个语义 ID 被登记了两次 —— ID 必须唯一，否则自动化脚本会寻址到不确定的节点。
    DuplicateId {
        /// 重复的 ID。
        id: String,
    },
    /// 角色取值不在 [`KNOWN_ROLES`] 里。
    UnknownRole {
        /// 出错的取值。
        role: String,
    },
    /// 动态刷新区没有包围盒 —— `[UI-MCP-002]` 无法执行遮罩。
    DynamicRegionWithoutBounds {
        /// 出错的 ID。
        id: String,
    },
    /// JSON 解析或结构校验失败。
    Json {
        /// 底层错误消息。
        message: String,
    },
}

impl core::fmt::Display for TreeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::MalformedId { id } => write!(
                f,
                "语义 ID 格式不合法: `{id}` (约定: 由 ASCII 字母数字分段、单个 `-` 连接; \
                 见 [UI-TEST-001] UI/UX §12.2)"
            ),
            Self::DuplicateId { id } => write!(f, "语义 ID 重复: `{id}` (ID 必须唯一)"),
            Self::UnknownRole { role } => {
                write!(f, "未知的 accessible-role: `{role}` (不在 KNOWN_ROLES 中)")
            }
            Self::DynamicRegionWithoutBounds { id } => write!(
                f,
                "动态刷新区 `{id}` 没有包围盒 —— [UI-MCP-002] 的遮罩无法执行, 拒绝静默放过"
            ),
            Self::Json { message } => write!(f, "控件树 JSON 错误: {message}"),
        }
    }
}

impl core::error::Error for TreeError {}

/// 语义控件树：`BTreeMap<语义 ID, 节点>`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlTree {
    nodes: BTreeMap<String, ControlNode>,
}

impl ControlTree {
    /// 空树。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入节点。ID 格式不合法或重复一律返回 `Err` —— 静默覆盖会让"UI 改了但断言还是绿的"。
    pub fn insert(&mut self, node: ControlNode) -> Result<(), TreeError> {
        if !is_well_formed_id(&node.id) {
            return Err(TreeError::MalformedId { id: node.id });
        }
        if Role::parse(node.role.as_str()).is_err() {
            return Err(TreeError::UnknownRole {
                role: node.role.as_str().to_owned(),
            });
        }
        if self.nodes.contains_key(&node.id) {
            return Err(TreeError::DuplicateId { id: node.id });
        }
        self.nodes.insert(node.id.clone(), node);
        Ok(())
    }

    /// 按 ID 精确查找。
    #[must_use]
    pub fn find_by_id(&self, id: &str) -> Option<&ControlNode> {
        self.nodes.get(id)
    }

    /// 是否登记了该 ID。
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.nodes.contains_key(id)
    }

    /// 节点总数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// 树是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// 按 ID 升序遍历（顺序稳定）。
    pub fn iter(&self) -> impl Iterator<Item = &ControlNode> + '_ {
        self.nodes.values()
    }

    /// 按 ID 升序返回全部语义 ID。
    pub fn ids(&self) -> impl Iterator<Item = &str> + '_ {
        self.nodes.keys().map(String::as_str)
    }

    /// `[UI-TEST-001]` §12.2 的族查询：ID 以 `prefix` 开头的全部节点。
    pub fn with_prefix<'a>(
        &'a self,
        prefix: &'a str,
    ) -> impl Iterator<Item = &'a ControlNode> + 'a {
        self.nodes
            .values()
            .filter(move |node| node.id.starts_with(prefix))
    }

    /// `[UI-MCP-002]` 全部高频刷新区。
    pub fn dynamic_regions(&self) -> impl Iterator<Item = &ControlNode> + '_ {
        self.nodes.values().filter(|node| node.dynamic_region)
    }

    /// 某个父节点下的直接子节点（按 ID 升序）。
    pub fn children_of<'a>(
        &'a self,
        parent: &'a str,
    ) -> impl Iterator<Item = &'a ControlNode> + 'a {
        self.nodes
            .values()
            .filter(move |node| node.parent.as_deref() == Some(parent))
    }

    /// `[UI-MCP-002]` 截图比对前必须置黑的矩形清单。
    pub fn mask_rects(&self) -> Result<Vec<Rect>, TreeError> {
        let mut rects = Vec::new();
        for node in self.dynamic_regions() {
            match node.bounds {
                Some(rect) => rects.push(rect),
                None => {
                    return Err(TreeError::DynamicRegionWithoutBounds {
                        id: node.id.clone(),
                    });
                }
            }
        }
        Ok(rects)
    }

    /// 稳定 JSON 转储：键序 = ID 升序（`BTreeMap` + `serde_json` 保序），末尾带换行。
    #[must_use]
    pub fn dump_json(&self) -> String {
        let mut out =
            serde_json::to_string_pretty(&self.nodes).unwrap_or_else(|_| String::from("{}"));
        out.push('\n');
        out
    }

    /// 从 JSON 反序列化并做与 [`Self::insert`] **同一套**结构校验。
    pub fn from_json(json: &str) -> Result<Self, TreeError> {
        let raw: BTreeMap<String, ControlNode> =
            serde_json::from_str(json).map_err(|err| TreeError::Json {
                message: err.to_string(),
            })?;
        let mut tree = Self::new();
        for (key, node) in raw {
            if key != node.id {
                return Err(TreeError::Json {
                    message: format!("JSON 键 `{key}` 与节点 id `{}` 不一致", node.id),
                });
            }
            tree.insert(node)?;
        }
        Ok(tree)
    }

    /// 从**静态注册表**继承"哪些是高频刷新区"（`[UI-MCP-002]`）。
    pub fn merge_dynamic_flags_from(&mut self, registry: &Self) -> usize {
        let mut marked = 0;
        for (id, node) in &mut self.nodes {
            let Some(source) = registry.nodes.get(id) else {
                continue;
            };
            if source.dynamic_region {
                node.dynamic_region = true;
                marked += 1;
            }
            if node.label.is_empty() && !source.label.is_empty() {
                node.label.clone_from(&source.label);
            }
        }
        marked
    }

    /// 与静态注册表交叉核对（`[UI-TEST-001]` 的"UI 与注册表双向覆盖"）。
    pub fn coverage_against(&self, registry: &Self) -> Coverage {
        let mut missing_at_runtime = Vec::new();
        for id in registry.nodes.keys() {
            if !self.nodes.contains_key(id) {
                missing_at_runtime.push(id.clone());
            }
        }
        let mut unknown_at_runtime = Vec::new();
        for id in self.nodes.keys() {
            if !registry.nodes.contains_key(id) {
                unknown_at_runtime.push(id.clone());
            }
        }
        Coverage {
            missing_at_runtime,
            unknown_at_runtime,
        }
    }
}

/// 运行时控件树与静态注册表的差异（两个方向都必须为空）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// 注册表登记了、但运行时树里**找不到**的 ID。含义：UI 声明了却不在无障碍树里
    pub missing_at_runtime: Vec<String>,
    /// 运行时树里有、但注册表**没登记**的 ID。含义：UI 加了 ID 却忘了登记到注册表。
    pub unknown_at_runtime: Vec<String>,
}

impl Coverage {
    /// 两个方向都为空才算闭合。
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.missing_at_runtime.is_empty() && self.unknown_at_runtime.is_empty()
    }
}

impl core::fmt::Display for Coverage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "注册表有而运行时缺 {} 条 {:?}; 运行时有而注册表缺 {} 条 {:?}",
            self.missing_at_runtime.len(),
            self.missing_at_runtime,
            self.unknown_at_runtime.len(),
            self.unknown_at_runtime
        )
    }
}

/// 校验语义 ID 的**形状**：ASCII 字母数字分段，用单个 `-` 连接。
#[must_use]
pub fn is_well_formed_id(id: &str) -> bool {
    if id.is_empty() || id.starts_with('-') || id.ends_with('-') || id.contains("--") {
        return false;
    }
    id.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}
