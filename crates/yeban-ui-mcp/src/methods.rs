//! UI 控制面的 **JSON-RPC 方法集**：名字、参数、所需 scope 与规范出处。

use serde_json::{Map, Value};

use yeban_mcp::security::Scope;
use yeban_ui_test_port::port::Operation;

use crate::dry_run::DRY_RUN_PARAM;
use crate::ime::IME_FIELD;

/// 方法名：能力发现（列出本服务的方法集）。
pub const METHOD_METHODS: &str = "ui/methods";
/// 方法名：读控件树。
pub const METHOD_TREE: &str = "ui/tree";
/// 方法名：按语义 ID 查单个节点（`[UI-TEST-001]` §12.2）。
pub const METHOD_NODE: &str = "ui/node";
/// 方法名：读响应式属性（`[UI-MCP-001]` §12.3 只读层第三件事）。
pub const METHOD_PROPERTY: &str = "ui/property";
/// 方法名：列出动态区（`[UI-MCP-002]` §12.5）。
pub const METHOD_DYNAMIC_REGIONS: &str = "ui/dynamic_regions";
/// 方法名：抓 Tier-1 截图（`[MUST-GATE-015]`）。
pub const METHOD_SCREENSHOT: &str = "ui/screenshot";
/// 方法名：运行时树与注册表的双向覆盖（`[UI-TEST-001]`）。
pub const METHOD_COVERAGE: &str = "ui/coverage";
/// 方法名：§12.4 的 `dispatch_pointer_down`。
pub const METHOD_DISPATCH_POINTER_DOWN: &str = "ui/dispatch_pointer_down";
/// 方法名：§12.4 的 `dispatch_pointer_move`。
pub const METHOD_DISPATCH_POINTER_MOVE: &str = "ui/dispatch_pointer_move";
/// 方法名：§12.4 的 `dispatch_pointer_up`。
pub const METHOD_DISPATCH_POINTER_UP: &str = "ui/dispatch_pointer_up";
/// 方法名：`PointerEventKind.cancel` 的注入入口（`ui/dispatch_pointer_up` 的**取消孪生**）。
pub const METHOD_DISPATCH_POINTER_CANCEL: &str = "ui/dispatch_pointer_cancel";
/// 方法名：滚轮注入（`WindowEvent::PointerScrolled`）的入口。
pub const METHOD_DISPATCH_WHEEL: &str = "ui/dispatch_wheel";
/// 方法名：§12.4 的 `dispatch_key_press`。
pub const METHOD_DISPATCH_KEY_PRESS: &str = "ui/dispatch_key_press";
/// 方法名：键盘释放（`WindowEvent::KeyReleased`）的注入入口。
pub const METHOD_DISPATCH_KEY_RELEASE: &str = "ui/dispatch_key_release";
/// 方法名：§12.3 `Administrative` 的"切换工作区主视图"。
pub const METHOD_SWITCH_MAIN_VIEW: &str = "ui/switch_main_view";
/// 方法名：§12.3 `Administrative` 的"强制执行工程保存"。
pub const METHOD_FORCE_SAVE: &str = "ui/force_save";
/// 方法名：§12.3 `Administrative` 的"重载音频引擎"。
pub const METHOD_RELOAD_ENGINE: &str = "ui/reload_engine";
/// 方法名：`§12.4` `dispatch_key_press` 表达不了的**修饰键组合**（chord）的注入入口。
pub const METHOD_DISPATCH_KEY_CHORD: &str = "ui/dispatch_key_chord";
/// 方法名：往焦点处输入一串文本（窗口的 `type_char`）的入口。
pub const METHOD_TYPE_CHAR: &str = "ui/type_char";
/// 方法名：`ADR-0004` S1 的**纵向入口**（轨道头拖拽手势）在控制面上的孪生。
pub const METHOD_SET_TRACK_HEIGHT: &str = "ui/set_track_height";

/// 方法名：CLI `--open` 在控制面上的孪生 —— **在正在运行的执行面上换一份当前工程**。
pub const METHOD_OPEN_PROJECT: &str = "ui/open_project";

/// 「未知参数一律拒绝」的例外前缀（MCP 保留键），与 `yeban-mcp` 的口径一致。
pub const RESERVED_PARAM_PREFIX: char = '_';

/// 一个参数声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamSpec {
    /// 线格式名字（camelCase）。
    pub name: &'static str,
    /// JSON 类型（`string` / `integer` / `number` / `boolean` / `array` / `object`）。
    pub json_type: &'static str,
    /// 是否必填。
    pub required: bool,
    /// 取值白名单（`None` = 不限制；只对字符串参数用）。
    pub allowed: Option<&'static [&'static str]>,
    /// 说明（进 `ui/methods` 的 `description`）。
    pub description: &'static str,
}

/// 一条方法声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodSpec {
    /// 线格式方法名。
    pub name: &'static str,
    /// 本方法实现的规范 ID（必须都能在 `docs/YEBAN_*.md` 里 grep 到）。
    pub spec_ids: &'static [&'static str],
    /// **网络层**要求的作用域（[`Scope`]）。
    pub scope: Scope,
    /// **进程内**对应的操作（由 `yeban-ui-test-port` 再判一次）；`None` = 该动作没有端口操作。
    pub port_operation: Option<Operation>,
    /// 参数声明（顺序 = 文档顺序；校验时不区分顺序）。
    pub params: &'static [ParamSpec],
    /// 规范里的原始签名 / 措辞（让"参数名从哪来"可逐字复核）。
    pub signature: &'static str,
    /// 一句话说明。
    pub description: &'static str,
    /// 是否属于"改变界面/工程状态"的一类（`true` 的都必须有 scope 兜着）。
    pub mutating: bool,
}

const NO_PARAMS: &[ParamSpec] = &[];
const PREFIX: ParamSpec = ParamSpec {
    name: "prefix",
    json_type: "string",
    required: false,
    allowed: None,
    description: "只返回语义 ID 以该前缀开头的节点（§12.2 的族查询, 例如 `track-`）",
};
const TREE_SOURCE: ParamSpec = ParamSpec {
    name: "source",
    json_type: "string",
    required: false,
    allowed: Some(&["runtime"]),
    description: "树来源; 目前只提供 `runtime`（静态注册表由调用方自己在本地投影）",
};
const DYNAMIC_ONLY: ParamSpec = ParamSpec {
    name: "dynamicOnly",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "只返回 `[UI-MCP-002]` 的高频刷新区",
};
const ELEMENT_ID: ParamSpec = ParamSpec {
    name: "elementId",
    json_type: "string",
    required: true,
    allowed: None,
    description: "目标语义 ID（§12.2 的四个族之一）",
};
const PROPERTY_NAME: ParamSpec = ParamSpec {
    name: "name",
    json_type: "string",
    required: true,
    allowed: None,
    description: "属性名（`yeban_ui_test_port::inspect::property_of` 支持的清单 —— 含 `[ARCH-UI-004]` 的 `value` = `accessible-value` 原文与 `checked` = `accessible-checked` 的 \"true\"/\"false\"; 这两个是**可选**属性, 元素没声明时如实报错, 而 `ui/node` 的对应字段是 null + 本控制面的虚拟属性 `isComposing` = `[UI-A11Y-002]` 的 IME 合成态, 返回原生布尔）",
};
const MASK_DYNAMIC: ParamSpec = ParamSpec {
    name: "maskDynamic",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "比对前是否按 `[UI-MCP-002]` 把动态区置黑（**默认 true**）",
};
const MAX_BYTES: ParamSpec = ParamSpec {
    name: "maxBytes",
    json_type: "integer",
    required: false,
    allowed: None,
    description: "PNG 体积上限（默认 10 MiB = 仓库单文件上限）",
};
const REGISTRY_IDS: ParamSpec = ParamSpec {
    name: "ids",
    json_type: "array",
    required: true,
    allowed: None,
    description: "静态注册表的语义 ID 清单（用于双向覆盖核对）",
};
const X_OFFSET: ParamSpec = ParamSpec {
    name: "xOffset",
    json_type: "number",
    required: true,
    allowed: None,
    description: "元素内 x 偏移（§12.4 的 `x_offset`）",
};
const Y_OFFSET: ParamSpec = ParamSpec {
    name: "yOffset",
    json_type: "number",
    required: true,
    allowed: None,
    description: "元素内 y 偏移（§12.4 的 `y_offset`）",
};
const X_ABS: ParamSpec = ParamSpec {
    name: "x",
    json_type: "number",
    required: true,
    allowed: None,
    description: "窗口坐标 x（§12.4 的 `x`）",
};
const Y_ABS: ParamSpec = ParamSpec {
    name: "y",
    json_type: "number",
    required: true,
    allowed: None,
    description: "窗口坐标 y（§12.4 的 `y`）",
};
const DELTA_X: ParamSpec = ParamSpec {
    name: "deltaX",
    json_type: "number",
    required: true,
    allowed: None,
    description: "滚轮横向位移（`WindowEvent::PointerScrolled` 的 `delta_x`，原样透传，不取反）",
};
const DELTA_Y: ParamSpec = ParamSpec {
    name: "deltaY",
    json_type: "number",
    required: true,
    allowed: None,
    description: "滚轮纵向位移（`WindowEvent::PointerScrolled` 的 `delta_y`，原样透传，不取反）",
};
const BUTTON: ParamSpec = ParamSpec {
    name: "button",
    json_type: "string",
    required: true,
    allowed: Some(&["left", "middle", "right", "other"]),
    description: "指针按键（§12.4 的 `button`）",
};
const KEY_CODE: ParamSpec = ParamSpec {
    name: "keyCode",
    json_type: "string",
    required: true,
    allowed: None,
    description: "键名（§12.4 的 `key_code`；解析口径 = `yeban_ui_test_port::port::KeyCode::parse`）",
};
const TEXT: ParamSpec = ParamSpec {
    name: "text",
    json_type: "string",
    required: true,
    allowed: None,
    description: "要输入的文本（逐字符走窗口的 `type_char`；空串报 `-32602`）",
};
/// `ui/dispatch_key_chord` 的键名（chord 的"哪个键"那一半）。
const KEY_NAME: ParamSpec = ParamSpec {
    name: "keyName",
    json_type: "string",
    required: true,
    allowed: None,
    description: "键名（`Space` / `Tab` / `Esc` / `Enter` / `Backspace` / `Delete` / `F5`–`F9` / \
                  `Up` / `Down` / `Left` / `Right` / 单个可打印字符；大小写不敏感。\
                  解析口径 = `yeban_ui_test_port::port::ChordKey::parse`）",
};
/// chord 的四个修饰位（各自一个可选布尔，默认 `false`；⛔ 不合并成一个字符串）。
const CHORD_SHIFT: ParamSpec = ParamSpec {
    name: "shift",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "按住 `Shift`（默认 false）",
};
const CHORD_CTRL: ParamSpec = ParamSpec {
    name: "ctrl",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "按住 `Ctrl`（默认 false）",
};
const CHORD_ALT: ParamSpec = ParamSpec {
    name: "alt",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "按住 `Alt`（默认 false）",
};
const CHORD_META: ParamSpec = ParamSpec {
    name: "meta",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "按住 `Cmd` / `Super`（默认 false；macOS 上 Slint 把 `Cmd` 报到 `control` 位，\
                  宿主一律按 `Modifiers::command()` 问，见 `crates/yeban-app/src/input.rs`）",
};
const HEIGHT_PX: ParamSpec = ParamSpec {
    name: "heightPx",
    json_type: "integer",
    required: true,
    allowed: None,
    description: "这条轨道的**基准**行高（整数逻辑像素；`0` = 取消这条覆盖，回到默认 56）。\
                  生效值仍是投影的 `clamp(基准 × 百分比 / 100, 16, 320)`（无效的负值报 `-32602`）",
};
const VIEW: ParamSpec = ParamSpec {
    name: "view",
    json_type: "string",
    required: true,
    allowed: Some(&["arrangement", "session"]),
    description: "目标主视图名（`arrangement` = 线性编曲 / `session` = 触发矩阵）",
};
/// `ui/open_project` 的目标路径（`path`，必填）。
const PATH: ParamSpec = ParamSpec {
    name: "path",
    json_type: "string",
    required: true,
    allowed: None,
    description: "要打开的 `.yeban` 容器路径；不存在 / 不是容器 / 容器坏了 ⇒ 如实报错，\
                  当前工程**一位不动**",
};
/// `ui/open_project` 的 `saveFirst`（可选布尔，**默认 true**）。
const SAVE_FIRST: ParamSpec = ParamSpec {
    name: "saveFirst",
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "换工程之前先把当前工程落盘到它自己的路径（默认 true，与 `yeban_close_project` \
                  的 `saveFirst` 同义）；当前工程没有落点时必须显式给 false（拒绝静默丢弃）",
};
/// **`dryRun`（先问后做）** 的参数声明 —— ADR-0001 **D48**。
const DRY_RUN: ParamSpec = ParamSpec {
    name: DRY_RUN_PARAM,
    json_type: "boolean",
    required: false,
    allowed: None,
    description: "只读模拟校验（默认 false）: 与 `yeban_*` 工具同义 —— 只回报**将要发生什么**, \
                  不改任何状态、不消耗任何权限/幂等键",
};

/// 全部方法，**注册表顺序 = 文档顺序**（不依赖任何容器迭代顺序）。
pub const METHODS: [MethodSpec; 21] = [
    MethodSpec {
        name: METHOD_METHODS,
        spec_ids: &["ARCH-UI-004", "MCP-DUAL-001"],
        scope: Scope::UiRead,
        port_operation: None,
        params: NO_PARAMS,
        signature: "架构 §1.3 [ARCH-UI-004]: AI Agent 可通过 JSON-RPC 查询控件树…",
        description: "列出本控制面的方法集、所需 scope 与参数（能力发现）",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_TREE,
        spec_ids: &["UI-MCP-001", "ARCH-UI-004", "UI-TEST-001"],
        scope: Scope::UiRead,
        port_operation: Some(Operation::ReadTree),
        params: &[PREFIX, TREE_SOURCE, DYNAMIC_ONLY],
        signature: "UI/UX §12.3 [UI-MCP-001] ReadOnly: 仅允许控件树结构检索…",
        description: "读语义控件树（稳定 JSON：节点按语义 ID 升序）",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_NODE,
        spec_ids: &["UI-TEST-001"],
        scope: Scope::UiRead,
        port_operation: Some(Operation::ReadTree),
        params: &[ELEMENT_ID],
        signature: "UI/UX §12.2 [UI-TEST-001]: 必须严格基于语义 Element ID 检索",
        description: "按语义 ID 查单个节点；找不到时报 ELEMENT_NOT_FOUND（不返回空成功）",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_PROPERTY,
        spec_ids: &["UI-MCP-001", "ARCH-UI-004"],
        scope: Scope::UiRead,
        port_operation: Some(Operation::ReadProperty),
        params: &[ELEMENT_ID, PROPERTY_NAME],
        signature: "UI/UX §12.3 [UI-MCP-001] ReadOnly: 响应式属性读取",
        description: "读一个响应式属性（值以字符串返回, 不把 UI 框架类型泄进协议）",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_DYNAMIC_REGIONS,
        spec_ids: &["UI-MCP-002"],
        scope: Scope::UiRead,
        port_operation: Some(Operation::ReadTree),
        params: NO_PARAMS,
        signature: "UI/UX §12.5 [UI-MCP-002]: 根据元素树元数据自动获取高频刷新组件的矩形包围盒",
        description: "列出 `[UI-MCP-002]` 的动态区及其**运行时包围盒**",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_SCREENSHOT,
        spec_ids: &[
            "UI-MCP-001",
            "UI-MCP-002",
            "MUST-GATE-015",
            "ARCH-SLINT-001",
        ],
        scope: Scope::UiScreenshot,
        port_operation: Some(Operation::CaptureScreenshot),
        params: &[MASK_DYNAMIC, MAX_BYTES],
        signature: "UI/UX §12.5: 调用渲染后端的 Framebuffer 捕获接口, 编码为 PNG 二进制流并返回",
        description: "抓 Tier-1 帧缓冲并返回 base64 PNG + 像素证据（尺寸非零且非全黑）",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_COVERAGE,
        spec_ids: &["UI-TEST-001", "ARCH-UI-005"],
        scope: Scope::UiRead,
        port_operation: Some(Operation::ReadTree),
        params: &[REGISTRY_IDS],
        signature: "UI/UX §12.2 [UI-TEST-001] + 架构 §1.3 [ARCH-UI-005] (Testing Backend 的行为边界)",
        description: "运行时树与静态注册表 ID 清单的双向覆盖核对",
        mutating: false,
    },
    MethodSpec {
        name: METHOD_DISPATCH_POINTER_DOWN,
        spec_ids: &["UI-TEST-002", "UI-MCP-001"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchPointer),
        params: &[ELEMENT_ID, X_OFFSET, Y_OFFSET, BUTTON, DRY_RUN],
        signature: "UI/UX §12.4: dispatch_pointer_down(element_id, x_offset, y_offset, button)",
        description: "在目标语义元素内的指定偏移处注入鼠标按下",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_POINTER_MOVE,
        spec_ids: &["UI-TEST-002", "UI-MCP-001"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchPointer),
        params: &[X_ABS, Y_ABS, DRY_RUN],
        signature: "UI/UX §12.4: dispatch_pointer_move(x, y)",
        description: "注入鼠标移动到窗口坐标",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_POINTER_UP,
        spec_ids: &["UI-TEST-002", "UI-MCP-001"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchPointer),
        params: &[BUTTON, DRY_RUN],
        signature: "UI/UX §12.4: dispatch_pointer_up(button)",
        description: "注入鼠标释放（复用最后一次按下/移动的位置）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_POINTER_CANCEL,
        spec_ids: &["UI-TEST-002", "UI-MCP-001"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchPointer),
        params: &[DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— 它是 §12.4 `dispatch_pointer_up(button)` 的\
                    **取消孪生**在控制面上的工程裁决：驱动 `.slint` 的 `PointerEventKind.cancel`\
                    收尾分支（指针离开窗口 / 控件被禁用 ⇒ 与 `up` 一样结束手势，但这一拖**不算数**）。\
                    上游事件无坐标无按键，故**不**照抄 `button`（一个被静默忽略的实参会假称\
                    '取消与哪个键有关'）；权限落在 Interactive 层，与 `ui/dispatch_pointer_*` 逐字相同",
        description: "注入指针取消（`PointerEventKind.cancel`）：与 `up` 一样收尾，但这一拖不算数",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_WHEEL,
        spec_ids: &["UI-TEST-002", "UI-MCP-001"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchWheel),
        params: &[X_ABS, Y_ABS, DELTA_X, DELTA_Y, DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— 它是 §12.4 `dispatch_pointer_*` 覆盖不了的\
                    滚轮注入在控制面上的工程裁决：驱动上游 `WindowEvent::PointerScrolled`\
                    （`i-slint-core-1.18.1/api.rs`）。坐标是窗口逻辑坐标（与 `dispatch_pointer_move`\
                    同口径）；`deltaX` / `deltaY` 原样透传、不取反（符号约定在 T-FIX-1512 定死）；\
                    权限落在 Interactive 层，与 `ui/dispatch_pointer_*` 逐字相同",
        description: "注入一次滚轮（`WindowEvent::PointerScrolled`）：滚动列表 / 画布",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_KEY_PRESS,
        spec_ids: &["UI-TEST-002", "UI-MCP-001", "UI-A11Y-002"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchKey),
        params: &[KEY_CODE, DRY_RUN],
        signature: "UI/UX §12.4: dispatch_key_press(key_code)；UI/UX §7.2 [UI-A11Y-002]: \
                    合成态 (is_composing == true) 下彻底拦截单键快捷键的冒泡分发",
        description: "注入键盘按键（`Tab` / `Shift+Enter` / `Esc` 等）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_KEY_RELEASE,
        spec_ids: &["UI-TEST-002", "UI-MCP-001", "UI-A11Y-002"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchKey),
        params: &[KEY_CODE, DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— 它是 §12.4 `dispatch_key_press(key_code)` 的\
                    释放孪生在控制面上的工程裁决：驱动上游 `WindowEvent::KeyReleased`。\
                    修饰键按下后修饰态会保持，普通键的按住移动也需要一条显式释放；\
                    `keyCode` 的解析口径与 `ui/dispatch_key_press` 逐字相同（`KeyCode::parse`）。\
                    字符与 chord 没有单一键码，端口侧如实拒绝（见 `UiTestPort::dispatch_key_release_impl`）；\
                    权限落在 Interactive 层，与 `ui/dispatch_key_press` 逐字相同",
        description: "注入键盘释放（`Tab` / `Shift` / 方向键等；字符与 chord 没有可释放的键码）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_DISPATCH_KEY_CHORD,
        spec_ids: &["UI-MCP-001", "UI-TEST-002", "UI-NOTE-005"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchKeyChord),
        params: &[
            KEY_NAME,
            CHORD_SHIFT,
            CHORD_CTRL,
            CHORD_ALT,
            CHORD_META,
            DRY_RUN,
        ],
        signature: "规范里没有这个方法名与签名 —— §12.4 的 `dispatch_key_press(key_code)` \
                    只有**一个键名**、没有修饰位，而 `slint::platform::WindowEvent::KeyPressed` \
                    本身**不带**修饰字段（`i-slint-core-1.18.1/api.rs`，只有 `text`）⇒ 平台事件\
                    那条路表达不了 `[UI-NOTE-005]` §3.5 的 `Shift+↑/↓`（整八度）与 `Shift+←/→`（\
                    时值一个吸附网格），也表达不了 `Shift+Z`（全曲总览）与 `Cmd/Ctrl+*` 全家。\
                    本方法是 §12.4 那条注入在**另一格**上的孪生：落点是 `.slint` 派发快捷键已在\
                    用的那一个回调 `MainWindow::invoke_key_action(text, shift, ctrl, alt, meta)`\
                    （`crates/yeban-app/src/host.rs` 的 `wire_keys`），`keyName` 换算成 `text` 的\
                    词表与宿主唯一的解析点 `input::LogicalKey::from_text` 同码位（往返由判据钉住）。\
                    人类裁决登记为 `docs/adr/ADR-0064-ui-dispatch-key-chord.md`（`Proposed`）；\
                    权限落在 Interactive 层，与 `ui/dispatch_key_press` 逐字相同",
        description: "注入带修饰键的组合（chord）：`Shift+Z` / `Shift+↑` / `Cmd+Shift+Z` 等；回执给出界面是否消费",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_TYPE_CHAR,
        spec_ids: &["UI-TEST-002", "UI-MCP-001", "UI-A11Y-002"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::DispatchKey),
        params: &[TEXT, DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— §12.4 的 `dispatch_key_press(key_code)` 只有\
                    **一个键名**、表达不了\"往焦点处打一串字\"，因此它是窗口 `type_char`\
                    （`WindowEvent::KeyPressed { text }`，一次一个字符）在控制面上的工程裁决。\
                    一次调用 = 一次端口调用（`text` 整串进端口，执行面逐字派发，调用日志里只记\
                    一条 `type_char:{text}`）；空串报 `-32602`。合成态（IME）下字符进合成，\
                    与单键被拦截是同一条 `[UI-A11Y-002]` 口径的不同面；\
                    权限落在 Interactive 层，与 `ui/dispatch_key_press` 逐字相同",
        description: "往焦点处输入一串文本（逐字符走窗口的 `type_char`）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_SWITCH_MAIN_VIEW,
        spec_ids: &["UI-MCP-001", "ARCH-UI-004"],
        scope: Scope::AppAdmin,
        port_operation: Some(Operation::SwitchMainView),
        params: &[VIEW, DRY_RUN],
        signature: "UI/UX §12.3 [UI-MCP-001] Administrative: 允许切换工作区主视图",
        description: "切换工作区主视图（Administrative 层）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_FORCE_SAVE,
        spec_ids: &["UI-MCP-001", "ARCH-SEC-002"],
        scope: Scope::AppSave,
        port_operation: Some(Operation::ForceSave),
        params: &[DRY_RUN],
        signature: "UI/UX §12.3 [UI-MCP-001] Administrative: 强制执行工程保存",
        description: "强制执行工程保存（Administrative 层；scope `app:save`）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_SET_TRACK_HEIGHT,
        spec_ids: &["UI-MCP-001", "UI-TEST-001", "ARCH-UI-004"],
        scope: Scope::UiInject,
        port_operation: Some(Operation::SetTrackHeight),
        params: &[ELEMENT_ID, HEIGHT_PX, DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— 它是 `ADR-0004` S1（轨道高度）的纵向入口在\
                    控制面上的工程裁决；寻址沿用 §12.2 [UI-TEST-001] 的语义 ID（`track-{i}-header`），\
                    参数名沿用 §12.3 [UI-MCP-001] 的 camelCase 风格，权限落在 Interactive 层",
        description: "设置一条轨道的基准行高（`0` = 取消覆盖）；回执里给出回读的行几何",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_RELOAD_ENGINE,
        spec_ids: &["UI-MCP-001", "ARCH-SEC-002"],
        scope: Scope::AppReloadEngine,
        port_operation: Some(Operation::ReloadEngine),
        params: &[DRY_RUN],
        signature: "UI/UX §12.3 [UI-MCP-001] Administrative: 重载音频引擎",
        description: "重载音频引擎（Administrative 层；scope `app:reload-engine`）",
        mutating: true,
    },
    MethodSpec {
        name: METHOD_OPEN_PROJECT,
        spec_ids: &["UI-MCP-001", "ARCH-SEC-002", "ARCH-UI-004"],
        scope: Scope::AppAdmin,
        port_operation: Some(Operation::OpenProject),
        params: &[PATH, SAVE_FIRST, DRY_RUN],
        signature: "规范里没有这个方法名与签名 —— 它是 CLI `--open`（`crates/yeban-app/src/open.rs`）\
                    在控制面上的工程裁决：在**正在运行的**执行面上换一份当前工程。它复用 CLI 那一条的\
                    **容器读取核心**（`crates/yeban-app/src/open.rs:357` 的 `open_project_file` ⇒ \
                    `read_capped` ＋ `open_project_archive`），不新造第二份读法。参数名沿用 \
                    §12.3 [UI-MCP-001] 的 camelCase 风格（`path` 与 `yeban_open_project` 同名同义；\
                    `saveFirst` 与 `yeban_close_project` 同名同义、默认值也相同），\
                    权限沿用 D29 给管理类动作的 `app:admin`",
        description: "在正在运行的执行面上换一份当前工程（`path`；`saveFirst` 默认 true）；\
                      回执里给出回读的轨道数与界面行数（长度契约为证）",
        mutating: true,
    },
];

/// 方法总数（注册表长度，供判据与文档引用）。
pub const METHOD_COUNT: usize = METHODS.len();

impl MethodSpec {
    /// 本方法是否声明了 **`dryRun`**（ADR-0001 **D48**）。
    #[must_use]
    pub fn supports_dry_run(&self) -> bool {
        self.params.iter().any(|param| param.name == DRY_RUN_PARAM)
    }
}

/// 按名字取方法声明。
#[must_use]
pub fn method(name: &str) -> Option<&'static MethodSpec> {
    METHODS.iter().find(|spec| spec.name == name)
}

/// 全部方法名（注册表顺序；判据用它做集合相等）。
#[must_use]
pub fn names() -> Vec<&'static str> {
    METHODS.iter().map(|spec| spec.name).collect()
}

/// 参数校验错误（人话，进 JSON-RPC 错误对象的 `data.detail`）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct ParamError {
    /// 说明。
    pub detail: String,
}

/// 校验并归一化参数。
pub fn validate_params(
    spec: &'static MethodSpec,
    params: Option<&Value>,
) -> Result<Map<String, Value>, ParamError> {
    let reject = |detail: String| Err(ParamError { detail });
    let object = match params {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(Value::Array(_)) => {
            return reject(format!(
                "`{}` 只接受**对象**形式的 params（收到数组）",
                spec.name
            ));
        }
        Some(other) => {
            return reject(format!(
                "`{}` 的 params 必须是对象, 收到 {}",
                spec.name,
                type_name(other)
            ));
        }
    };

    for key in object.keys() {
        if key.starts_with(RESERVED_PARAM_PREFIX) {
            continue;
        }
        if !spec.params.iter().any(|param| param.name == key) {
            return reject(format!(
                "`{}` 不接受参数 `{key}`（未知参数被拒绝, \
                 免得拼错的参数被静默忽略）; 合法参数: {}",
                spec.name,
                legal_params(spec)
            ));
        }
    }

    for param in spec.params {
        match object.get(param.name) {
            None => {
                if param.required {
                    return reject(format!(
                        "`{}` 缺少必填参数 `{}`（类型 {}）",
                        spec.name, param.name, param.json_type
                    ));
                }
            }
            Some(value) => {
                if !json_type_matches(param.json_type, value) {
                    return reject(format!(
                        "`{}` 的参数 `{}` 类型不符: 期望 {}, 收到 {}",
                        spec.name,
                        param.name,
                        param.json_type,
                        type_name(value)
                    ));
                }
                if let (Some(allowed), Some(text)) = (param.allowed, value.as_str())
                    && !allowed.contains(&text)
                {
                    return reject(format!(
                        "`{}` 的参数 `{}` 取值非法: `{text}`（合法值: {}）",
                        spec.name,
                        param.name,
                        allowed.join(", ")
                    ));
                }
            }
        }
    }
    Ok(object)
}

/// 合法参数清单（错误信息里用，顺序 = 声明顺序）。
fn legal_params(spec: &MethodSpec) -> String {
    if spec.params.is_empty() {
        return "<无>".to_owned();
    }
    spec.params
        .iter()
        .map(|param| param.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// `true` 表示 `value` 满足声明的 JSON 类型。
#[must_use]
pub fn json_type_matches(json_type: &str, value: &Value) -> bool {
    match json_type {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.as_f64().is_some_and(|number| number.is_finite()),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

/// JSON 值的类型名（错误信息里用）。
#[must_use]
pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `ui/methods` 的返回载荷：方法注册表的机器可读快照。
#[must_use]
pub fn catalogue() -> Value {
    let methods = METHODS
        .iter()
        .map(|spec| {
            let mut tool = Map::new();
            tool.insert("name".to_owned(), Value::from(spec.name));
            tool.insert(
                "specIds".to_owned(),
                Value::Array(spec.spec_ids.iter().map(|id| Value::from(*id)).collect()),
            );
            tool.insert("requiredScope".to_owned(), Value::from(spec.scope.as_str()));
            tool.insert(
                "portOperation".to_owned(),
                Value::from(spec.port_operation.map_or("<none>", Operation::as_str)),
            );
            tool.insert("mutating".to_owned(), Value::from(spec.mutating));
            tool.insert(
                "dryRunSupported".to_owned(),
                Value::from(spec.supports_dry_run()),
            );
            tool.insert("signature".to_owned(), Value::from(spec.signature));
            tool.insert("description".to_owned(), Value::from(spec.description));
            tool.insert(
                "params".to_owned(),
                Value::Array(
                    spec.params
                        .iter()
                        .map(|param| {
                            let mut entry = Map::new();
                            entry.insert("name".to_owned(), Value::from(param.name));
                            entry.insert("type".to_owned(), Value::from(param.json_type));
                            entry.insert("required".to_owned(), Value::from(param.required));
                            if let Some(allowed) = param.allowed {
                                entry.insert(
                                    "allowed".to_owned(),
                                    Value::Array(
                                        allowed.iter().map(|value| Value::from(*value)).collect(),
                                    ),
                                );
                            }
                            entry.insert("description".to_owned(), Value::from(param.description));
                            Value::Object(entry)
                        })
                        .collect(),
                ),
            );
            Value::Object(tool)
        })
        .collect::<Vec<_>>();

    let mut root = Map::new();
    root.insert("service".to_owned(), Value::from("yeban-ui-mcp"));
    root.insert("methodCount".to_owned(), Value::from(METHOD_COUNT));
    root.insert(
        "reservedParamPrefix".to_owned(),
        Value::from(RESERVED_PARAM_PREFIX.to_string()),
    );
    root.insert("dryRunParam".to_owned(), Value::from(DRY_RUN_PARAM));
    root.insert("imeProperty".to_owned(), Value::from(IME_FIELD));
    root.insert("methods".to_owned(), Value::Array(methods));
    Value::Object(root)
}
