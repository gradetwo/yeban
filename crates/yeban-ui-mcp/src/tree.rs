//! 语义控件树查询的 **JSON 形态**（稳定键序）—— `[UI-TEST-001]` / `[UI-MCP-001]` / `[UI-MCP-002]`。
//!
//! ## 这是**投影**，不是第二套模型
//!
//! 控件树的权威数据模型住在 `yeban_ui_test_port::tree`（[`ControlTree`] / [`ControlNode`] /
//! [`Role`] / [`Rect`]），由 `yeban-app` 的适配器与 `inspect::tree_from_element_root` 两条路填充。
//! 本模块**不重新定义节点**，只把那个模型投影成 JSON-RPC 的线格式。这样做的理由：
//!
//! 1. 依赖方向：`yeban-ui-test-port` 不知道 JSON-RPC，也不该知道（它连 `serde_json` 的
//!    用法都只限于 `dump_json`/`from_json` 的自有形状）；
//! 2. 线格式是**协议**而不是模型 —— 它需要一样模型里没有的东西：`visible` 的**证据强度**
//!    （见下）与 `source`（这棵树是从运行时遍历来的，还是在没有窗口时的静态投影）。
//!
//! 反过来，本模块**绝不**改 `yeban-ui-test-port` 的节点结构（那会让 `yeban-app` 的适配器
//! 与既有 47 条判据一起漂移）。若模型将来需要新字段，正确的做法是集成者裁决后改那一侧，
//! 本模块跟着投影 —— 而不是在这里长出一个第二事实源。
//!
//! ## `visible` 为什么是 `Option<bool>`（**不编造 false**）
//!
//! 上游 `visit_descendants` 的"可见"是**几何裁剪相交**的结论，不是读 `visible` 属性
//! （`i-slint-core-1.18.1/item_tree.rs:410-419`；见 `docs/ledger/ui-test-port-notes.md` §2 第 15 条）。
//! 因此本投影的规则是：
//!
//! | 来源 | `bounds` | `visible` | 含义 |
//! | :--- | :--- | :--- | :--- |
//! | [`TreeSource::Runtime`] | 有 | `true` | 有几何 ⇒ 它通过了上游的裁剪相交测试 ⇒ 当前帧可寻址 |
//! | [`TreeSource::Runtime`] | 无 | `null` | 有实例但拿不到几何 ⇒ **不可断定** |
//! | [`TreeSource::Registry`] | 无 | `null` | 静态注册表根本没有几何 ⇒ **不可断定** |
//!
//! 我们**永远不会**输出 `visible: false`：没有任何一条来源能给出"确定不可见"的正证据
//! （不可见的分支根本不会出现在运行时树里，而注册表不知道可见性）。
//! 编造 `false` 会让调用方以为"这个元素存在但被隐藏了" —— 那是错的。
//!
//! ## `value` / `checked` 为什么是 `Option`（同上，**不编造**）
//!
//! `[ARCH-UI-004]` 要求控件树能给出"自定义绑定状态（如推子电平）"。这两个字段来自
//! Slint 的 `accessible-value` / `accessible-checked`，在**元素没有声明它们**时是 `null`：
//! 空串会把"声明了空值"与"根本没有值"混成一件事，而恒假会把"开关关着"与
//! "这个控件不能勾选"混成一件事。`null` = 缺席，是本投影对"无值"的**唯一**表达。
//!
//! ## 稳定键序（红线 4 的精神）
//!
//! 节点按**语义 ID 升序**排列（`ControlTree` 内部是 `BTreeMap`，与插入顺序无关），
//! 每个节点的键序由结构体字段声明顺序固定。两条判据钉住它：
//! `json_is_byte_stable_regardless_of_insertion_order` 与
//! `tree_method_result_is_byte_stable_across_two_calls`（后者在 [`crate::service`] 里）。
//! CI 的 JSON 断言因此可以直接对字节断言，而不用排序后再比。

use serde::{Deserialize, Serialize};

use yeban_ui_test_port::image::Rect;
use yeban_ui_test_port::tree::ControlTree;

/// 这棵树的来源 —— 调用方据此知道自己拿到的**证据有多强**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TreeSource {
    /// 运行时遍历（`i-slint-backend-testing` 的 `ElementHandle`）。
    ///
    /// 它已经被上游按"几何可见"过滤过，因此**有几何的节点就是当前帧真正可寻址的节点**。
    /// 代价：`visible: false` 的分支不在里面 ⇒ 覆盖全集要另配一份注册表（见 `coverage`）。
    Runtime,
    /// 静态注册表投影（`yeban-app::elements::ElementRegistry` 一类，无窗口也能跑）。
    ///
    /// 它覆盖**声明过的全集**，但**没有任何几何**，因此 `bounds` 恒为 `null`、
    /// `visible` 恒为 `null`。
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
///
/// **字段声明顺序 = JSON 键序**，不要为了"看起来顺眼"重排：那会改掉调用方断言的字节。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNode {
    /// 语义 ID（`[UI-TEST-001]` §12.2 的四个族：`track-{i}-fader` / `note-{ulid}-rect` /
    /// `clip-{ulid}-header` / `tab-{name}-button`）。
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
    ///
    /// 与 `dynamicRegion` 分开报出来，是因为"登记成动态区但没有几何"是一条必须显式
    /// 处理的状况（[`crate::tree::TreeError::DynamicRegionWithoutBounds`]）；把它藏进
    /// 一个布尔里会让调用方以为遮罩成功了。
    pub maskable: bool,
    /// 父节点的语义 ID（`null` 表示根，或该来源给不出层级）。
    pub parent: Option<String>,
    /// `accessible-value` 的原文（`[ARCH-UI-004]` 的"自定义绑定状态（如推子电平）"）。
    ///
    /// **`null` 就是"这个控件没有值"** —— 这是"无值"在 schema 里的**唯一**表达：
    /// 不是空串（空串是一个真实的值，`sidebar-search-field` 就声明了 `""`），
    /// 也不是缺席的键（缺席会让"没这个字段"与"字段为 null"无法区分）。
    /// 只有运行时来源能填它（静态注册表没有数值，恒 `null`，与 `bounds` 同款理由）。
    pub value: Option<String>,
    /// `accessible-checked`（开关 / 复选 / 可勾选按钮的当前态）。
    ///
    /// `null` = 该元素没有声明勾选态。**永不编造 `false`** —— 恒假会让
    /// "开关真的关着"与"这个控件没有勾选语义"变成同一件事（与 `visible` 同款口径）。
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
        // `ControlTree::iter` 是 `BTreeMap` 的值迭代 ⇒ 已经按 ID 升序。
        // 这里**不**再排序: 排序会掩盖"模型换了容器"这类改动 (红线 4 的精神是让顺序来自
        // 容器本身), 而且一条判据专门断言 `ids` 与 `sorted` 相等。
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
    ///
    /// 过滤只影响 `nodes`/`count`，不改变 `source` —— 调用方因此仍然知道
    /// "这些 `visible` 是哪种强度的证据"。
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
    ///
    /// 与 `yeban_ui_test_port::mask::mask_rects_from_tree` 的区别只有一处：
    /// 这里保留 `id`，因为 JSON 调用方需要把矩形映射回语义 ID（判据
    /// `dynamic_region_rects_come_from_the_runtime_bounds` 断言这条链路，
    /// 注入验证 D 就是把它改成硬编码坐标）。
    ///
    /// # Errors
    ///
    /// 有节点登记成动态区却没有包围盒 —— 拒绝静默放过。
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
    ///
    /// 不 panic：`serde_json` 序列化本类型不可能失败（无 NaN、无非常量键），
    /// 但生产代码里不留 `unwrap`；失败时退化为 `{}` —— 那会立刻被
    /// `json_is_byte_stable_regardless_of_insertion_order` 抓住。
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
///
/// 上游遍历是几何可见性过滤后的集合，所以：
/// - `missingAtRuntime`（注册表有、运行时没有）**必然非空**（`visible: false` 的分支不在树里）；
/// - `unknownAtRuntime`（运行时有、注册表没有）**必须为空**，否则就是"UI 加了 ID 忘了登记"。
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
        // 两个方向都排过序: 输入顺序不得影响输出 (稳定 JSON 的前提)。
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
