//! 控制面管线：**方法解析 → 授权（生产硬禁 → token → scope）→ 参数校验 → 执行 → 返回**。
//!
//! `[UI-MCP-001]` §12.3 / `[ARCH-UI-004]` / `[ARCH-SEC-002]`。
//!
//! ## 管线顺序本身就是判据
//!
//! ```text
//! handle_line (原始文本入口, stdio 与 HTTP body 共用)
//!   0. token 鉴权        缺 / 形状非法 / 不匹配 → 401 (id=null, **请求体一个字节都不解析**)
//!   1. JSON 解析         非法 → -32700
//!   ──> handle (已解析)
//!        2. 方法解析      不在注册表 → -32601
//!        3. authorize     ui:inject 生产硬禁(403) → token(401) → scope(403)
//!        4. 参数校验      未知/缺失/类型/白名单 → -32602
//!        5. dryRun 短路   只读计划 → dry_run::payload（ADR-0001 D48；**不改一个状态位**）
//!        6. 执行          经 [`UiSurface`] 落到 `yeban-ui-test-port`
//! ```
//!
//! ### `dryRun` 为什么排在**参数校验之后、执行之前**
//!
//! 与领域侧逐字相同的位置（`crates/yeban-mcp/src/dispatch.rs:325-334`：鉴权 → scope →
//! **解析/校验** → dryRun 短路 → 幂等 → 执行）。三条推论，都有判据：
//!
//! - `dryRun` **不绕过授权**：scope 不够时它同样拿 `403`（"先问后做"不是"先问免权限"）；
//! - `dryRun` **共享参数校验**：坏参数拿 `-32602`，不会"因为只是模拟就宽松"；
//! - `dryRun` **不消耗一次性资源**：本服务没有幂等缓存/一次性令牌，唯一的计数是
//!   `handled`（请求数，不是令牌），judged by `dry_run_consumes_no_scope_and_no_token`。
//!
//! ### 为什么 `authorize` 是**同一个函数**而不是"照抄一遍"
//!
//! 第 3 步调用的是 `yeban_mcp::security::authorize` —— `mcp-core` 那条线用的**同一个**
//! 纯函数。它内部的三步顺序（生产硬禁 → 鉴权 → scope）就是 `ARCH-SEC-002` 的
//! "生产环境硬编码封禁 `ui:inject`"的落点。**不重写**是刻意的：
//! 两套 MCP 若各写一遍顺序，"顺手把硬禁挪到 token 后面"这种改动只会在一侧发生，
//! 而另一侧看起来仍然是对的。
//!
//! ### 判据 ③"注入硬禁先于 token 校验"落在哪
//!
//! 在**已解析**入口上，`ui:inject` 在生产模式下即便是**没有 token**的请求也会拿到
//! `403 forbidden-in-production`（而不是 `401`）—— 因为 `authorize` 的第一件事就是硬禁。
//! 判据 `event_injection_is_hard_denied_in_production_before_token_check` 用三种凭据
//! （无 / 错 / 合法）逐一钉住这件事。
//!
//! ### 两道入口的差异（**这是有意的**，不是不一致）
//!
//! | 入口 | 未鉴权调用方能得到什么 |
//! | :--- | :--- |
//! | [`UiService::handle_line`]（stdio / HTTP，外部可达） | 只有 `401`。方法名不会被解析，因此**没有方法集探测面**（与 `mcp-core` 的 M3 同口径） |
//! | [`UiService::handle`]（进程内 / 库形态） | `403`/`404` 都可能 —— 调用方**已经在本进程里**，信息面不是安全边界；换来的是"硬禁先于 token 校验"这条可判定的性质 |
//!
//! 判据 `raw_entry_point_never_leaks_the_method_set` 把第一条钉住：
//! 不带 token 调一个**不存在**的方法，必须拿到 `401` 而不是 `-32601`。
//!
//! ## 错误码（哪些是复用的、哪些是本线新增的）
//!
//! 复用 `yeban_mcp::jsonrpc` 的常量（**不重新定义**，否则两套 MCP 会漂移）：
//! `-32700` / `-32600` / `-32601` / `-32602` / `-32603` / `-32001`（未鉴权）/
//! `-32003`（已鉴权未授权）/ `-32005`（能力尚未接线）。
//! 本线新增三个（JSON-RPC 的 `-32000..=-32099` 是服务自定义区）：
//!
//! | 码 | 常量 | 含义 | HTTP |
//! | :--- | :--- | :--- | ---: |
//! | `-32006` | [`ELEMENT_NOT_FOUND`] | 语义 ID 不在控件树里（§12.2：找不到就是找不到） | 400 |
//! | `-32008` | [`CAPTURE_FAILED`] | Tier-1 光栅化/编码失败（含 `[MUST-GATE-015]` 的尺寸非零且非全黑门槛） | 500 |
//! | `-32009` | [`GEOMETRY_UNAVAILABLE`] | 元素存在但没有几何包围盒（`[UI-MCP-002]` 的遮罩无从执行） | 400 |
//!
//! **绝不**把这三个塞进 `schemas/mcp-tools.schema.json` 的 `ToolResponse.error.code`：
//! 那是**领域**契约的闭合 enum（ADR-0001 D25），UI 控制面的实现级状况不属于它
//! （与 `mcp-core` notes §2 M10 同一口径）。

use serde_json::{Map, Value};

use yeban_mcp::dispatch::Outcome;
use yeban_mcp::jsonrpc::{self, ErrorObject, FORBIDDEN, Id, NOT_IMPLEMENTED, Request, Response};
use yeban_mcp::security::{
    AuthContext, BearerToken, Channel, Denial, RunMode, ScopeSet, authenticate, authorize,
};
use yeban_ui_test_port::port::{
    ChordKey, KeyChord, KeyChordModifiers, KeyCode, PointerButton, PortError,
};
use yeban_ui_test_port::{image::Rect, mask};

use crate::dry_run;
use crate::ime;
use crate::methods::{self, MethodSpec};
use crate::surface::{
    AdminReport, DEFAULT_MAX_PNG_BYTES, PreviewArguments, ShotEvidence, UiSurface,
    encode_with_evidence,
};
use crate::tree::{Coverage, UiTree};

/// 语义 ID 不在控件树里（本线新增；见模块文档的错误码表）。
pub const ELEMENT_NOT_FOUND: i64 = -32006;
/// Tier-1 抓帧 / PNG 编码失败（本线新增）。
pub const CAPTURE_FAILED: i64 = -32008;
/// 元素存在但没有几何包围盒（本线新增）。
pub const GEOMETRY_UNAVAILABLE: i64 = -32009;

/// 服务标识（进 `ui/methods` 与日志）。
pub const SERVICE_NAME: &str = "yeban-ui-mcp";

/// UI 控制面服务：一个执行面 + 一套凭据/作用域/模式。
pub struct UiService {
    surface: Box<dyn UiSurface>,
    expected_token: BearerToken,
    granted: ScopeSet,
    mode: RunMode,
    handled: u64,
    denied: u64,
}

impl UiService {
    /// 构造。
    #[must_use]
    pub fn new(
        expected_token: BearerToken,
        granted: ScopeSet,
        mode: RunMode,
        surface: Box<dyn UiSurface>,
    ) -> Self {
        Self {
            surface,
            expected_token,
            granted,
            mode,
            handled: 0,
            denied: 0,
        }
    }

    /// 期望的令牌（**唯一**的凭据比对对象）。
    #[must_use]
    pub fn expected_token(&self) -> &BearerToken {
        &self.expected_token
    }

    /// 授予的作用域。
    #[must_use]
    pub fn granted(&self) -> &ScopeSet {
        &self.granted
    }

    /// 运行模式（生产是默认）。
    #[must_use]
    pub const fn mode(&self) -> RunMode {
        self.mode
    }

    /// 已处理的请求数。
    #[must_use]
    pub const fn handled(&self) -> u64 {
        self.handled
    }

    /// 被拒的请求数。
    #[must_use]
    pub const fn denied(&self) -> u64 {
        self.denied
    }

    /// 执行面标识。
    #[must_use]
    pub fn surface_name(&self) -> &'static str {
        self.surface.surface_name()
    }

    /// 借出执行面（只读判据与嵌入式用法）。
    #[must_use]
    pub fn surface(&self) -> &dyn UiSurface {
        self.surface.as_ref()
    }

    /// 借出执行面（可变）。
    pub fn surface_mut(&mut self) -> &mut dyn UiSurface {
        self.surface.as_mut()
    }

    /// **原始文本入口**（stdio 与 HTTP body 共用）：鉴权**先于**解析。
    ///
    /// 未鉴权的调用方不是 JSON-RPC 对端，因此拿到的 `401` 里 `id` 一定是 `null`
    /// （无从回显），而且请求体**一个字节都不会被解释**。这一条把"用错误码差异探测
    /// 本机注册了哪些方法"堵死（判据 `raw_entry_point_never_leaks_the_method_set`）。
    pub fn handle_line(
        &mut self,
        channel: Channel,
        authorization: Option<&str>,
        line: &str,
    ) -> Outcome {
        self.handled += 1;
        let context =
            AuthContext::from_headers(channel, authorization, self.granted.clone(), self.mode);
        if let Err(denial) = authenticate(&self.expected_token, context.credential, context.channel)
        {
            self.denied += 1;
            let (status, payload) = denied(&denial);
            return outcome(status, Id::Null, payload);
        }
        match Request::parse(line) {
            Ok(request) => {
                // 不要在两条入口上把同一个请求数成两次。
                self.handled -= 1;
                self.handle(channel, authorization, &request)
            }
            Err(error) => {
                self.denied += 1;
                let status = http_status_for(&error);
                outcome(status, Id::Null, Err(error))
            }
        }
    }

    /// **已解析入口**：方法解析 → `authorize` → 参数 → 执行。
    pub fn handle(
        &mut self,
        channel: Channel,
        authorization: Option<&str>,
        request: &Request,
    ) -> Outcome {
        self.handled += 1;
        let context =
            AuthContext::from_headers(channel, authorization, self.granted.clone(), self.mode);
        let (status, payload) = self.evaluate(&context, request);
        if request.is_notification() {
            // notification: 规范要求不产生响应。副作用照常发生 (JSON-RPC 的语义)。
            return Outcome::silent(status);
        }
        if payload.is_err() {
            self.denied += 1;
        }
        outcome(status, request.response_id(), payload)
    }

    /// 管线本体。
    fn evaluate(
        &mut self,
        context: &AuthContext<'_>,
        request: &Request,
    ) -> (u16, Result<Value, ErrorObject>) {
        // 2. 方法解析。
        let Some(spec) = methods::method(&request.method) else {
            let error = ErrorObject::method_not_found(&request.method);
            return (http_status_for(&error), Err(error));
        };
        // 3. 授权: 生产硬禁 → token → scope（`yeban_mcp::security::authorize` 的内部顺序）。
        if let Err(denial) = authorize(&self.expected_token, context, spec.scope) {
            return denied(&denial);
        }
        // 4. 参数校验。
        let params = match methods::validate_params(spec, request.params.as_ref()) {
            Ok(params) => params,
            Err(error) => {
                let error = ErrorObject::invalid_params(error.detail);
                return (http_status_for(&error), Err(error));
            }
        };
        // 5. 执行。
        let payload = self.execute(spec, &params);
        let status = match &payload {
            Ok(_) => 200,
            Err(error) => http_status_for(error),
        };
        (status, payload)
    }

    /// 读方法的新鲜度契约：**进入任何一个读运行时树的分支之前**，先让执行面把树缓存
    /// 更新到"当下"（[`UiSurface::refresh_runtime_tree`]）。
    ///
    /// 三条口径：
    /// 1. 失败的映射走**既有的只读上下文**（`PortContext::Read` ⇒ `-32602`，`D25`：
    ///    不新增 JSON-RPC 错误码）；
    /// 2. **不回退到旧缓存** —— 把一棵已知过期的树当成"当下的界面"发出去是最坏的一种成功；
    /// 3. 没有活窗口的执行面（默认实现）什么都不做，因此"零 Slint 假面"的行为逐字不变。
    fn refresh_before_read(&mut self) -> Result<(), ErrorObject> {
        self.surface
            .refresh_runtime_tree()
            .map_err(|error| port_error(PortContext::Read, error))
    }

    /// 方法实现（每一条都必须落到 [`UiSurface`]，**不允许**在这里编造数据）。
    ///
    /// ## `dryRun`（ADR-0001 **D48**）在这条函数里的位置
    ///
    /// `dryRun=true` 时，**会改状态**的 14 条方法在**调用执行面之前**返回
    /// [`dry_run::payload`]。计划（"将要落到哪个操作、带什么实参"）与真调用
    /// **共用同一段实参提取代码**，因此两者不可能描述出不同的东西
    /// —— 这是"同一个词同一个意思"在实现层的落点，不是靠两处各写一遍。
    ///
    /// 只读的 7 条方法**不接受** `dryRun`（第 4 步的参数校验就会拒绝，`-32602`）：
    /// 只读方法没有副作用可短路，理由见 [`crate::dry_run`] 的模块头。
    fn execute(
        &mut self,
        spec: &'static MethodSpec,
        params: &Map<String, Value>,
    ) -> Result<Value, ErrorObject> {
        // `dryRun` 只在**校验过**的参数上求值（`validate_params` 已把类型钉成 boolean）。
        let dry_run = dry_run::requested(params);
        match spec.name {
            methods::METHOD_METHODS => Ok(self.describe()),
            methods::METHOD_TREE => {
                self.refresh_before_read()?;
                let projection = UiTree::from_runtime(self.surface.tree());
                let prefix = text_param(params, "prefix");
                let dynamic_only = bool_param(params, "dynamicOnly").unwrap_or(false);
                let total = projection.count;
                let filtered = projection.filtered(prefix, dynamic_only);
                let mut filter = Map::new();
                filter.insert("prefix".to_owned(), prefix.map_or(Value::Null, Value::from));
                filter.insert("dynamicOnly".to_owned(), Value::from(dynamic_only));
                filter.insert("totalCount".to_owned(), Value::from(total));
                let mut root = Map::new();
                root.insert("filter".to_owned(), Value::Object(filter));
                root.insert("tree".to_owned(), json_of(&filtered));
                Ok(Value::Object(root))
            }
            methods::METHOD_NODE => {
                let id = required_text(params, "elementId");
                self.refresh_before_read()?;
                let projection = UiTree::from_runtime(self.surface.tree());
                let node = projection.find(&id).ok_or_else(|| element_not_found(&id))?;
                let mut root = Map::new();
                root.insert("node".to_owned(), json_of(node));
                Ok(Value::Object(root))
            }
            methods::METHOD_PROPERTY => {
                let id = required_text(params, "elementId");
                let name = required_text(params, "name");
                // 读之前先刷新：`ui/property` 的**值**本来就来自活组件，但它的
                // "这个 ID 在不在树里"那一问走的是同一棵缓存树
                // （`LivePort::read_property` 的第一行）⇒ 不刷新就会把
                // "刚刚出现的元素"报成 `-32006`。
                self.refresh_before_read()?;
                // `[UI-A11Y-002]` 的 IME 合成态是**虚拟属性**：它的载体是执行面的
                // IME 状态机，不是 Slint 的响应式属性，因此不走 `read_property`。
                if ime::is_ime_property(&name) {
                    return self.ime_property(&id, &name);
                }
                let value = self
                    .surface
                    .read_property(&id, &name)
                    .map_err(|error| port_error(PortContext::Read, error))?;
                let mut root = Map::new();
                root.insert("id".to_owned(), Value::from(id));
                root.insert("name".to_owned(), Value::from(name));
                root.insert("value".to_owned(), Value::from(value));
                Ok(Value::Object(root))
            }
            methods::METHOD_DYNAMIC_REGIONS => {
                self.refresh_before_read()?;
                let projection = UiTree::from_runtime(self.surface.tree());
                let rects = projection
                    .mask_rects()
                    .map_err(|error| geometry_unavailable(&error.to_string()))?;
                let regions = rects
                    .into_iter()
                    .map(|(id, bounds)| {
                        let mut entry = Map::new();
                        entry.insert("id".to_owned(), Value::from(id));
                        entry.insert("bounds".to_owned(), json_of(&bounds));
                        entry.insert("maskable".to_owned(), Value::from(true));
                        Value::Object(entry)
                    })
                    .collect::<Vec<_>>();
                let mut root = Map::new();
                root.insert("count".to_owned(), Value::from(regions.len()));
                root.insert("regions".to_owned(), Value::Array(regions));
                Ok(Value::Object(root))
            }
            methods::METHOD_SCREENSHOT => self.screenshot(params),
            methods::METHOD_COVERAGE => {
                let ids = registry_ids(params)?;
                self.refresh_before_read()?;
                let projection = UiTree::from_runtime(self.surface.tree());
                Ok(json_of(&Coverage::between(&projection, &ids)))
            }
            methods::METHOD_DISPATCH_POINTER_DOWN => {
                let id = required_text(params, "elementId");
                let x = required_number(params, "xOffset");
                let y = required_number(params, "yOffset");
                let button = button_param(params)?;
                if dry_run {
                    // 只读前置校验（"元素在树里 且 有几何"）：与
                    // `LivePort::dispatch_pointer_down_impl` 的两条前置**同码同句**
                    // （`crates/yeban-ui-test-port/src/render.rs:513-521`），
                    // 因此 `dryRun` 不会把一次注定失败的真调用描述成成功。
                    // 它**只**在 dryRun 路径上跑：真路径仍然把这条判定留给执行面
                    // （纵深防御；既有判据 `in_process_permission_is_a_second_independent_gate`
                    // 钉住"越权时先报端口权限"，不能被这里抢在前面）。
                    self.ensure_geometry(&id)?;
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_pointer_down(&id, x, y, button)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("pointer_down"));
                root.insert("elementId".to_owned(), Value::from(id));
                root.insert("xOffset".to_owned(), Value::from(x));
                root.insert("yOffset".to_owned(), Value::from(y));
                root.insert("button".to_owned(), Value::from(button.as_str()));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_POINTER_MOVE => {
                let x = required_number(params, "x");
                let y = required_number(params, "y");
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_pointer_move(x, y)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("pointer_move"));
                root.insert("x".to_owned(), Value::from(x));
                root.insert("y".to_owned(), Value::from(y));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_POINTER_UP => {
                let button = button_param(params)?;
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_pointer_up(button)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("pointer_up"));
                root.insert("button".to_owned(), Value::from(button.as_str()));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_POINTER_CANCEL => {
                // 与 `up` 逐字同形：没有实参可提（上游 `PointerExited` 无坐标无按键），
                // 因此 `dryRun` 的预览只有公共字段 —— 它⛔ 不编造"取消发生在某点"。
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_pointer_cancel()
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("pointer_cancel"));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_WHEEL => {
                let x = required_number(params, "x");
                let y = required_number(params, "y");
                let delta_x = required_number(params, "deltaX");
                let delta_y = required_number(params, "deltaY");
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_wheel(x, y, delta_x, delta_y)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("wheel"));
                root.insert("x".to_owned(), Value::from(x));
                root.insert("y".to_owned(), Value::from(y));
                // 位移原样回显（不取反）：调用方能逐字核对自己传的符号有没有被翻过。
                root.insert("deltaX".to_owned(), Value::from(delta_x));
                root.insert("deltaY".to_owned(), Value::from(delta_y));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_KEY_PRESS => {
                let raw = required_text(params, "keyCode");
                // 键名解析（`§12.4` 的 `key_code`）与真调用共用 ⇒ dryRun 对拼错的键名
                // 给出**同一个** `-32602`，不会假装"这一键会被分发"。
                let key =
                    KeyCode::parse(&raw).map_err(|error| port_error(PortContext::Inject, error))?;
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_key_press(key)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("key_press"));
                root.insert("keyCode".to_owned(), Value::from(key.as_str()));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_KEY_RELEASE => {
                let raw = required_text(params, "keyCode");
                // 与 `ui/dispatch_key_press` **同一条**解析（`KeyCode::parse`）：拼错的键名
                // 在 `dryRun` 与真调用上拿到**同一个** `-32602`。
                // 字符 / chord 没有可释放的键码 —— 端口侧如实拒绝（`-32005`），这里不替它编造。
                let key =
                    KeyCode::parse(&raw).map_err(|error| port_error(PortContext::Inject, error))?;
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .dispatch_key_release(key)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("key_release"));
                root.insert("keyCode".to_owned(), Value::from(key.as_str()));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_KEY_CHORD => {
                let raw = required_text(params, "keyName");
                // 键名解析与真调用**共用同一条**（与 `ui/dispatch_key_press` 同一取向）：
                // 拼错的键名在 `dryRun` 与真调用上拿到**同一个** `-32602`。
                let key = ChordKey::parse(&raw)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let chord = KeyChord::new(
                    key,
                    KeyChordModifiers {
                        shift: bool_param(params, "shift").unwrap_or(false),
                        ctrl: bool_param(params, "ctrl").unwrap_or(false),
                        alt: bool_param(params, "alt").unwrap_or(false),
                        meta: bool_param(params, "meta").unwrap_or(false),
                    },
                );
                if dry_run {
                    return self.preview(spec, params);
                }
                let consumed = self
                    .surface
                    .dispatch_key_chord(&chord)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("key_chord"));
                root.insert("chord".to_owned(), Value::from(chord.name()));
                // `consumed` 是**界面自己**的回答（`invoke_key_action` 的返回值）：
                // `false` = 这一组合没有绑定、被放行给焦点系统。⛔ 不是"调用失败"，
                // 也不是"成功"—— 一个只有 `accepted: true` 的回执会把"按键没绑任何东西"
                // 与"快捷键生效"写成同一句话，那正是自动化最容易被骗的地方。
                root.insert("consumed".to_owned(), Value::from(consumed));
                Ok(Value::Object(root))
            }
            methods::METHOD_TYPE_CHAR => {
                let text = required_text(params, "text");
                // 空串在执行分支拒绝（与 `ui/set_track_height` 的取值范围检查同一取向）：
                // `ParamSpec` 没有"非空字符串"这个面，而"非法取值"仍然用**既有**的
                // `-32602 INVALID_PARAMS`（D25：不发明新错误码）。检查在 `dryRun` 预览
                // 之前 —— 空串的预览会假装"将要输入 0 个字符"，那是一句空话。
                if text.is_empty() {
                    return Err(ErrorObject::invalid_params(
                        "`ui/type_char` 的 `text` 不能为空字符串".to_owned(),
                    ));
                }
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .type_char(&text)
                    .map_err(|error| port_error(PortContext::Inject, error))?;
                let mut root = Map::new();
                root.insert("dispatched".to_owned(), Value::from("type_char"));
                root.insert("text".to_owned(), Value::from(text.clone()));
                // 字符数按**字符**计（不是字节）：调用方能逐字核对自己传的串有没有被截断。
                root.insert("charCount".to_owned(), Value::from(text.chars().count()));
                Ok(Value::Object(root))
            }
            methods::METHOD_SET_TRACK_HEIGHT => {
                let id = required_text(params, "elementId");
                // `integer` 类型由第 4 步的校验钉住；这里把**取值范围**也钉住
                // （`as_u64` 对负数 / 超 `u64` 的整数返回 `None`）。
                //
                // 为什么范围检查在执行分支而不是 `validate_params`：`ParamSpec` 没有"数值下界"
                // 这个面（加它要改 `ui/methods` 的载荷形状，只为一个方法），而"非法取值"
                // 仍然用**既有**的 `-32602 INVALID_PARAMS`（D25：不发明新错误码）。
                let height_px = integer_param(params, "heightPx")
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or_else(|| {
                        ErrorObject::invalid_params(format!(
                            "`ui/set_track_height` 的 `heightPx` 必须是 0..=4294967295 的整数 \
                             （`0` = 取消这条覆盖），收到 {}",
                            params.get("heightPx").cloned().unwrap_or(Value::Null)
                        ))
                    })?;
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .set_track_height(&id, height_px)
                    .map_err(|error| port_error(port_context(spec), error))?;
                let mut root = Map::new();
                root.insert("accepted".to_owned(), Value::from(true));
                root.insert("operation".to_owned(), Value::from("set_track_height"));
                root.insert("elementId".to_owned(), Value::from(id));
                root.insert("heightPx".to_owned(), Value::from(height_px));
                attach_admin_report(&mut root, self.surface.take_admin_report());
                Ok(Value::Object(root))
            }
            methods::METHOD_SWITCH_MAIN_VIEW => {
                let view = required_text(params, "view");
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .switch_main_view(&view)
                    .map_err(|error| port_error(PortContext::Admin, error))?;
                let report = self.surface.take_admin_report();
                let mut root = Map::new();
                root.insert("accepted".to_owned(), Value::from(true));
                root.insert("operation".to_owned(), Value::from("switch_main_view"));
                root.insert("view".to_owned(), Value::from(view));
                attach_admin_report(&mut root, report);
                Ok(Value::Object(root))
            }
            methods::METHOD_FORCE_SAVE => {
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .force_save()
                    .map_err(|error| port_error(PortContext::Admin, error))?;
                Ok(accepted_with_report(
                    "force_save",
                    self.surface.take_admin_report(),
                ))
            }
            methods::METHOD_RELOAD_ENGINE => {
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .reload_engine()
                    .map_err(|error| port_error(PortContext::Admin, error))?;
                Ok(accepted_with_report(
                    "reload_engine",
                    self.surface.take_admin_report(),
                ))
            }
            methods::METHOD_OPEN_PROJECT => {
                let path = required_text(params, "path");
                // 默认值与 `yeban_close_project` 逐字相同（`saveFirst` 缺省 = true）。
                // 缺省值在**这里**算一次，并与 `dryRun` 的预览共用（下面的 `preview` 走
                // `preview_effect`，而 `preview_effect` 也从实参里取同一个缺省）——
                // 因此"预览说的"与"真做的"不可能对同一个请求给出不同的 `saveFirst`。
                let save_first = bool_param(params, "saveFirst").unwrap_or(true);
                if dry_run {
                    return self.preview(spec, params);
                }
                self.surface
                    .open_project(&path, save_first)
                    .map_err(|error| port_error(PortContext::Admin, error))?;
                let mut root = Map::new();
                root.insert("accepted".to_owned(), Value::from(true));
                root.insert("operation".to_owned(), Value::from("open_project"));
                root.insert("path".to_owned(), Value::from(path));
                root.insert("saveFirst".to_owned(), Value::from(save_first));
                attach_admin_report(&mut root, self.surface.take_admin_report());
                Ok(Value::Object(root))
            }
            // 注册表是 `const`，不可能走到这里；真走到了要**响亮报错**而不是返回空成功。
            other => Err(ErrorObject::new(
                jsonrpc::INTERNAL_ERROR,
                format!("方法 `{other}` 在注册表里但没有实现分支 (注册表与 execute 漂移)"),
            )),
        }
    }

    /// **`dryRun=true` 的响应**（ADR-0001 **D48**）：只回报"将要发生什么"。
    ///
    /// 两件事**必须**同时成立，否则就不是 dryRun：
    ///
    /// 1. **一个状态位都不许变**：本函数拿到的是 `&self`（执行面只能被**只读**地问），
    ///    而且它在**每个** mutating 分支里都排在 `*_impl` 调用**之前**返回 ——
    ///    "执行面一次都没被调用"由判据逐方法钉住（`dry_run_leaves_the_state_untouched_…`）；
    /// 2. **预览要真**：计划（操作 + 归一化实参）来自与真调用**同一段**实参提取代码；
    ///    执行面能报的"影响"由 [`UiSurface::preview_effect`] 只读算出；它报 `Err`
    ///    （"这次真调用一定会失败"）时，这里把**同一个**错误码原样交出去
    ///    （与领域侧"dryRun 只做参数与领域合法性校验、失败如实报"同口径）。
    fn preview(
        &self,
        spec: &'static MethodSpec,
        params: &Map<String, Value>,
    ) -> Result<Value, ErrorObject> {
        let arguments = dry_run::normalized_arguments(params);
        // 实参以 `PreviewArguments`（零 serde_json 的只读视图）交给执行面 —— 接线方
        // 不依赖 serde_json，接口就不该要求它出现。
        let view = PreviewArguments::from_arguments(&arguments);
        let effect = self
            .surface
            .preview_effect(spec.name, &view)
            .map_err(|error| port_error(port_context(spec), error))?
            .map(|effect| effect.to_json());
        // 操作名**从注册表派生**（`port_operation`），不在这里手写第二个名字。
        let operation = spec
            .port_operation
            .map_or("<none>", |operation| operation.as_str());
        Ok(dry_run::payload(spec, operation, arguments, effect))
    }

    /// `ui/property` 的**虚拟属性** `isComposing`（`[UI-A11Y-002]` 的 IME 合成态）。
    ///
    /// 三条口径：
    /// 1. `elementId` 仍然必须**真的在运行树里**（§12.2：只能按语义 ID 寻址，
    ///    找不到就是找不到）—— 拼错 ID 与"没有 IME 状态"是两件事，不能混成一个错误；
    /// 2. `value` 是**原生布尔**（载体是进程内的 IME 状态机，不是 Slint 属性，
    ///    见 [`crate::ime`] 的文件头）；
    /// 3. 执行面没有 IME 状态机时**如实报** `-32005`（`data.kind = not-implemented`），
    ///    **不编一个 `false`** —— 一个恒假的合成态位会让"IME 防护没被触发"变成假绿。
    fn ime_property(&self, id: &str, name: &str) -> Result<Value, ErrorObject> {
        if !self.surface.tree().contains(id) {
            return Err(element_not_found(id));
        }
        let Some(state) = self.surface.ime_state() else {
            let mut data = Map::new();
            data.insert("kind".to_owned(), Value::from("not-implemented"));
            data.insert(
                "detail".to_owned(),
                Value::from(format!(
                    "执行面 `{}` 没有 `[UI-A11Y-002]` 的 IME 状态机 \
                     (`UiSurface::ime_state` 返回 None)",
                    self.surface_name()
                )),
            );
            return Err(ErrorObject::new(
                NOT_IMPLEMENTED,
                format!("`{name}` 在这个执行面上没有载体（不是所有的执行面都有 IME 状态）"),
            )
            .with_data(Value::Object(data)));
        };
        let mut root = Map::new();
        root.insert("id".to_owned(), Value::from(id));
        root.insert("name".to_owned(), Value::from(name));
        root.insert("value".to_owned(), Value::from(state.composing));
        root.insert("focus".to_owned(), Value::from(state.focus_name()));
        root.insert("specId".to_owned(), Value::from(ime::SPEC_ID));
        Ok(Value::Object(root))
    }

    /// 只读前置校验：元素必须在运行树里、且必须有几何包围盒。
    ///
    /// 与 `LivePort::dispatch_pointer_down_impl` 的两条前置
    /// （`crates/yeban-ui-test-port/src/render.rs:513-521`）是**同一个错误码、
    /// 同一句消息**。它只在 `dryRun` 路径上跑，理由有两条：
    ///
    /// 1. `dryRun` 的规范语义是"只做参数与领域合法性校验"（领域侧口径），因此
    ///    "这次真调用一定会失败"必须在预览阶段就如实报出来；
    /// 2. 真调用路径**不**抢在执行面前面判它 —— 端口权限闸门必须仍然是第一道
    ///    能说话的闸门（既有判据 `in_process_permission_is_a_second_independent_gate`）。
    fn ensure_geometry(&self, id: &str) -> Result<(), ErrorObject> {
        let node = self
            .surface
            .tree()
            .find_by_id(id)
            .ok_or_else(|| element_not_found(id))?;
        if node.bounds.is_none() {
            return Err(geometry_unavailable(&format!("元素 `{id}` 没有几何包围盒")));
        }
        Ok(())
    }

    /// `ui/screenshot`：抓帧 → （可选）遮罩 → 证据 → PNG。
    ///
    /// ⚠ **进函数先刷新运行时树**：§12.5 的遮罩矩形来自树（`dynamic_region` + 几何），
    /// 不刷新就会出现"像素是新的、遮罩按旧几何置黑"这种更难查的不一致 ——
    /// 而 `ui/screenshot` 存在的唯一用途就是视觉回归比对。
    fn screenshot(&mut self, params: &Map<String, Value>) -> Result<Value, ErrorObject> {
        // 默认 **遮罩**：§12.5 把动态区遮罩写成 MUST，而本方法的唯一用途就是视觉回归比对
        // (AI Agent 拿它做断言)。要原始帧请显式 `maskDynamic: false`。
        let mask_dynamic = bool_param(params, "maskDynamic").unwrap_or(true);
        let max_bytes =
            integer_param(params, "maxBytes").map_or(DEFAULT_MAX_PNG_BYTES, |value| value as usize);

        self.refresh_before_read()?;
        let projection = UiTree::from_runtime(self.surface.tree());
        let mut image = self
            .surface
            .capture_image()
            .map_err(|error| port_error(PortContext::Capture, error))?;

        let mut masked_regions = 0_usize;
        let mut mask_effective = false;
        if mask_dynamic {
            // 动态区缺包围盒 ⇒ **报错**。静默跳过就等于把假阳性放进 CI
            // ([UI-MCP-002] 的 MUST 要求"强制遮罩", 做不到就必须说做不到)。
            let rects = projection
                .mask_rects()
                .map_err(|error| geometry_unavailable(&error.to_string()))?
                .into_iter()
                .map(|(_, rect)| rect)
                .collect::<Vec<Rect>>();
            masked_regions = rects.len();
            image = mask::masked(&image, &rects);
            // "遮罩是否真的生效"必须在**置黑之后**判定（`mask_is_effective` 检查的正是
            // 矩形内像素是否全是纯黑）—— 顺序反了会得到一个恒为 false 的假自检。
            mask_effective = mask::mask_is_effective(&image, &rects);
        }

        let (bytes, evidence) = encode_with_evidence(&image, max_bytes)
            .map_err(|error| port_error(PortContext::Capture, error))?;
        Ok(shot_payload(
            mask_dynamic,
            masked_regions,
            mask_effective,
            &evidence,
            &bytes,
        ))
    }

    /// `ui/methods` 的载荷：方法注册表 + 本进程的运行态（不含任何秘密）。
    fn describe(&self) -> Value {
        let mut payload = match methods::catalogue() {
            Value::Object(map) => map,
            other => {
                // `catalogue()` 恒为对象; 这条分支只是不给 panic 留位置。
                let mut map = Map::new();
                map.insert("catalogue".to_owned(), other);
                map
            }
        };
        payload.insert("service".to_owned(), Value::from(SERVICE_NAME));
        payload.insert("mode".to_owned(), Value::from(self.mode.as_str()));
        payload.insert(
            "grantedScopes".to_owned(),
            Value::from(self.granted.to_spec_string()),
        );
        payload.insert("surface".to_owned(), Value::from(self.surface_name()));
        payload.insert(
            "injectAllowed".to_owned(),
            Value::from(
                !self.mode.is_production()
                    && self.granted.grants(yeban_mcp::security::Scope::UiInject),
            ),
        );
        Value::Object(payload)
    }
}

/// `PortError` 出现的上下文 —— 同一个 `Rejected` 在只读路径上是"参数问题"，
/// 在管理路径上是"这条能力尚未接线"，两者不该共用一个错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortContext {
    /// 只读（树 / 属性）。
    Read,
    /// 截图。
    Capture,
    /// 事件注入。
    Inject,
    /// 管理动作。
    Admin,
}

/// 从注册表的 scope 推出 [`PortContext`]（`dryRun` 预览里执行面报错时用它选错误码）。
///
/// 为什么按 **scope** 而不是按方法名：方法与 scope 的对应关系是注册表里的**一个字段**
/// （判据 `port_operation_tier_matches_scope` 钉住两张权限表不许漂移），
/// 在这里再抄一张"方法 → 上下文"的表就会多出第二个事实源。
fn port_context(spec: &MethodSpec) -> PortContext {
    match spec.scope {
        yeban_mcp::security::Scope::UiRead => PortContext::Read,
        yeban_mcp::security::Scope::UiScreenshot => PortContext::Capture,
        yeban_mcp::security::Scope::UiInject => PortContext::Inject,
        _ => PortContext::Admin,
    }
}

/// `PortError` → JSON-RPC 错误对象。
fn port_error(context: PortContext, error: PortError) -> ErrorObject {
    match error {
        PortError::PermissionDenied {
            operation,
            required,
            actual,
        } => {
            let mut data = Map::new();
            data.insert("kind".to_owned(), Value::from("port-permission-denied"));
            data.insert("operation".to_owned(), Value::from(operation.as_str()));
            data.insert("required".to_owned(), Value::from(required.as_str()));
            data.insert("actual".to_owned(), Value::from(actual.as_str()));
            ErrorObject::new(
                FORBIDDEN,
                format!(
                    "进程内权限不足: 操作 `{operation}` 需要 {required}, 当前 {actual} \
                     ([UI-MCP-001] §12.3 的三级模型)"
                ),
            )
            .with_data(Value::Object(data))
        }
        PortError::UnknownElement { id } => element_not_found(&id),
        PortError::MissingGeometry { id } => {
            geometry_unavailable(&format!("元素 `{id}` 没有几何包围盒"))
        }
        PortError::UnknownKey { key } => ErrorObject::invalid_params(format!(
            "无法解析的 `keyCode`: `{key}` (§12.4 的 key_code)"
        )),
        PortError::Capture { message } => {
            let mut data = Map::new();
            data.insert("kind".to_owned(), Value::from("capture-failed"));
            data.insert("detail".to_owned(), Value::from(message.clone()));
            ErrorObject::new(CAPTURE_FAILED, format!("Tier-1 截图失败: {message}"))
                .with_data(Value::Object(data))
        }
        PortError::Rejected { message } => match context {
            PortContext::Read => ErrorObject::invalid_params(message),
            _ => {
                let mut data = Map::new();
                data.insert("kind".to_owned(), Value::from("not-implemented"));
                data.insert("detail".to_owned(), Value::from(message.clone()));
                ErrorObject::new(NOT_IMPLEMENTED, message).with_data(Value::Object(data))
            }
        },
    }
}

/// `ELEMENT_NOT_FOUND`（§12.2：按语义 ID 找不到就是找不到，**不返回空成功**）。
fn element_not_found(id: &str) -> ErrorObject {
    let mut data = Map::new();
    data.insert("kind".to_owned(), Value::from("element-not-found"));
    data.insert("id".to_owned(), Value::from(id));
    ErrorObject::new(
        ELEMENT_NOT_FOUND,
        format!("控件树里没有语义 ID `{id}` ([UI-TEST-001] §12.2 只允许按语义 ID 寻址)"),
    )
    .with_data(Value::Object(data))
}

/// `GEOMETRY_UNAVAILABLE`。
fn geometry_unavailable(detail: &str) -> ErrorObject {
    let mut data = Map::new();
    data.insert("kind".to_owned(), Value::from("geometry-unavailable"));
    data.insert("detail".to_owned(), Value::from(detail));
    ErrorObject::new(
        GEOMETRY_UNAVAILABLE,
        format!("{detail} ([UI-MCP-002] 的遮罩/寻址需要真实几何)"),
    )
    .with_data(Value::Object(data))
}

/// 截图响应载荷（键序固定；`pngBase64` 放最后，免得日志里一大坨 base64 挡在前面）。
fn shot_payload(
    mask_dynamic: bool,
    masked_regions: usize,
    mask_effective: bool,
    evidence: &ShotEvidence,
    bytes: &[u8],
) -> Value {
    let mut root = Map::new();
    root.insert("maskDynamic".to_owned(), Value::from(mask_dynamic));
    root.insert("maskedRegions".to_owned(), Value::from(masked_regions));
    root.insert("maskEffective".to_owned(), Value::from(mask_effective));
    root.insert("width".to_owned(), Value::from(evidence.width));
    root.insert("height".to_owned(), Value::from(evidence.height));
    root.insert(
        "nonBlackPixels".to_owned(),
        Value::from(evidence.non_black_pixels),
    );
    root.insert(
        "distinctColors".to_owned(),
        Value::from(evidence.distinct_colors),
    );
    root.insert("pngBytes".to_owned(), Value::from(evidence.png_bytes));
    root.insert(
        "fingerprint".to_owned(),
        Value::from(format!("{:016x}", evidence.fingerprint)),
    );
    root.insert(
        "pngBase64".to_owned(),
        Value::from(crate::base64::encode(bytes)),
    );
    Value::Object(root)
}

/// 管理动作的通用"已接受"载荷。
fn accepted(operation: &str) -> Value {
    let mut root = Map::new();
    root.insert("accepted".to_owned(), Value::from(true));
    root.insert("operation".to_owned(), Value::from(operation));
    Value::Object(root)
}

/// [`accepted`] + 执行面交出来的结构化回执（没有回执时与 [`accepted`] 逐字节相同）。
fn accepted_with_report(operation: &str, report: Option<AdminReport>) -> Value {
    let mut root = match accepted(operation) {
        Value::Object(map) => map,
        // `accepted` 恒为对象；这条分支只是不给 panic 留位置。
        other => return other,
    };
    attach_admin_report(&mut root, report);
    Value::Object(root)
}

/// 把执行面的回执挂到结果载荷上（**唯一**的挂载点）。
///
/// 契约（有判据钉住）：
/// - 没有回执 ⇒ 载荷**一个字节都不变**（既有执行面的行为完全不变）；
/// - 有回执 ⇒ `result.report` 是 [`AdminReport::to_json`] 的原样输出；
/// - 回执里的 `operation` 必须与结果根的 `operation` **同名**（否则说明执行面报的是
///   另一个动作 —— 那种漂移比"没有回执"更危险，见判据
///   `admin_reports_name_the_operation_that_was_actually_run`）。
fn attach_admin_report(root: &mut Map<String, Value>, report: Option<AdminReport>) {
    let Some(report) = report else {
        return;
    };
    debug_assert_eq!(
        root.get("operation").and_then(Value::as_str),
        Some(report.operation),
        "回执的 operation 必须与结果根一致（执行面报错了动作）"
    );
    root.insert("report".to_owned(), report.to_json());
}

/// `serde_json::to_value` 的**不 panic** 包装。
fn json_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// 可选字符串参数。
fn text_param<'a>(params: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    params.get(name).and_then(Value::as_str)
}

/// 必填字符串参数（校验已过；`unwrap_or_default` 是"不给 panic 留位置"的兜底）。
fn required_text(params: &Map<String, Value>, name: &str) -> String {
    text_param(params, name).unwrap_or_default().to_owned()
}

/// 可选布尔参数。
fn bool_param(params: &Map<String, Value>, name: &str) -> Option<bool> {
    params.get(name).and_then(Value::as_bool)
}

/// 可选整型参数。
fn integer_param(params: &Map<String, Value>, name: &str) -> Option<u64> {
    params.get(name).and_then(Value::as_u64)
}

/// 必填数值参数。
fn required_number(params: &Map<String, Value>, name: &str) -> f64 {
    params.get(name).and_then(Value::as_f64).unwrap_or_default()
}

/// `ui/coverage` 的参数：注册表 ID 清单（数组里必须全是字符串）。
fn registry_ids(params: &Map<String, Value>) -> Result<Vec<String>, ErrorObject> {
    let raw = params
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(|| ErrorObject::invalid_params("`ids` 必须是数组"))?;
    let mut ids = Vec::with_capacity(raw.len());
    for (index, value) in raw.iter().enumerate() {
        let text = value.as_str().ok_or_else(|| {
            ErrorObject::invalid_params(format!(
                "`ids[{index}]` 必须是字符串, 收到 {}",
                methods::type_name(value)
            ))
        })?;
        ids.push(text.to_owned());
    }
    Ok(ids)
}

/// §12.4 的 `button` 参数。
fn button_param(params: &Map<String, Value>) -> Result<PointerButton, ErrorObject> {
    match required_text(params, "button").as_str() {
        "left" => Ok(PointerButton::Left),
        "middle" => Ok(PointerButton::Middle),
        "right" => Ok(PointerButton::Right),
        "other" => Ok(PointerButton::Other),
        // `validate_params` 的白名单已经拦过一遍; 这里是**第二道**,
        // 免得将来有人放宽白名单却忘了这里的 match。
        other => Err(ErrorObject::invalid_params(format!(
            "`button` 取值非法: `{other}`"
        ))),
    }
}

/// 把拒绝理由变成"状态码 + JSON-RPC 错误对象"（与 `mcp-core` 的 `denied` 同形状）。
fn denied(denial: &Denial) -> (u16, Result<Value, ErrorObject>) {
    let error = ErrorObject::new(denial.rpc_code(), denial.message()).with_data(denial.data());
    (denial.http_status(), Err(error))
}

/// 组装一个 `Outcome`（避免在几条返回路径上各写一遍）。
fn outcome(status: u16, id: Id, payload: Result<Value, ErrorObject>) -> Outcome {
    let response = match payload {
        Ok(result) => Response::success(id, result),
        Err(error) => Response::failure(id, error),
    };
    Outcome {
        http_status: status,
        response: Some(response),
    }
}

/// JSON-RPC 错误码 → HTTP 状态码。
///
/// 复用 `yeban_mcp::dispatch::http_status_for` 的既有映射，再补本线新增的三个码 ——
/// 两条 MCP 对 `-32700` / `-32601` / `-32001` / `-32003` / `-32005` 的状态码因此**逐字节相同**。
#[must_use]
pub fn http_status_for(error: &ErrorObject) -> u16 {
    match error.code {
        ELEMENT_NOT_FOUND | GEOMETRY_UNAVAILABLE => 400,
        CAPTURE_FAILED => 500,
        _ => yeban_mcp::dispatch::http_status_for(error),
    }
}
