//! 控制面管线：**方法解析 → 授权（生产硬禁 → token → scope）→ 参数校验 → 执行 → 返回**。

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
        let Some(spec) = methods::method(&request.method) else {
            let error = ErrorObject::method_not_found(&request.method);
            return (http_status_for(&error), Err(error));
        };
        if let Err(denial) = authorize(&self.expected_token, context, spec.scope) {
            return denied(&denial);
        }
        let params = match methods::validate_params(spec, request.params.as_ref()) {
            Ok(params) => params,
            Err(error) => {
                let error = ErrorObject::invalid_params(error.detail);
                return (http_status_for(&error), Err(error));
            }
        };
        let payload = self.execute(spec, &params);
        let status = match &payload {
            Ok(_) => 200,
            Err(error) => http_status_for(error),
        };
        (status, payload)
    }

    /// 读方法的新鲜度契约：**进入任何一个读运行时树的分支之前**，先让执行面把树缓存
    fn refresh_before_read(&mut self) -> Result<(), ErrorObject> {
        self.surface
            .refresh_runtime_tree()
            .map_err(|error| port_error(PortContext::Read, error))
    }

    /// 方法实现（每一条都必须落到 [`UiSurface`]，**不允许**在这里编造数据）。
    fn execute(
        &mut self,
        spec: &'static MethodSpec,
        params: &Map<String, Value>,
    ) -> Result<Value, ErrorObject> {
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
                self.refresh_before_read()?;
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
                root.insert("deltaX".to_owned(), Value::from(delta_x));
                root.insert("deltaY".to_owned(), Value::from(delta_y));
                Ok(Value::Object(root))
            }
            methods::METHOD_DISPATCH_KEY_PRESS => {
                let raw = required_text(params, "keyCode");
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
                root.insert("consumed".to_owned(), Value::from(consumed));
                Ok(Value::Object(root))
            }
            methods::METHOD_TYPE_CHAR => {
                let text = required_text(params, "text");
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
                root.insert("charCount".to_owned(), Value::from(text.chars().count()));
                Ok(Value::Object(root))
            }
            methods::METHOD_SET_TRACK_HEIGHT => {
                let id = required_text(params, "elementId");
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
            other => Err(ErrorObject::new(
                jsonrpc::INTERNAL_ERROR,
                format!("方法 `{other}` 在注册表里但没有实现分支 (注册表与 execute 漂移)"),
            )),
        }
    }

    /// **`dryRun=true` 的响应**（ADR-0001 **D48**）：只回报"将要发生什么"。
    fn preview(
        &self,
        spec: &'static MethodSpec,
        params: &Map<String, Value>,
    ) -> Result<Value, ErrorObject> {
        let arguments = dry_run::normalized_arguments(params);
        let view = PreviewArguments::from_arguments(&arguments);
        let effect = self
            .surface
            .preview_effect(spec.name, &view)
            .map_err(|error| port_error(port_context(spec), error))?
            .map(|effect| effect.to_json());
        let operation = spec
            .port_operation
            .map_or("<none>", |operation| operation.as_str());
        Ok(dry_run::payload(spec, operation, arguments, effect))
    }

    /// `ui/property` 的**虚拟属性** `isComposing`（`[UI-A11Y-002]` 的 IME 合成态）。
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
    fn screenshot(&mut self, params: &Map<String, Value>) -> Result<Value, ErrorObject> {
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
            let rects = projection
                .mask_rects()
                .map_err(|error| geometry_unavailable(&error.to_string()))?
                .into_iter()
                .map(|(_, rect)| rect)
                .collect::<Vec<Rect>>();
            masked_regions = rects.len();
            image = mask::masked(&image, &rects);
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
        other => return other,
    };
    attach_admin_report(&mut root, report);
    Value::Object(root)
}

/// 把执行面的回执挂到结果载荷上（**唯一**的挂载点）。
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
#[must_use]
pub fn http_status_for(error: &ErrorObject) -> u16 {
    match error.code {
        ELEMENT_NOT_FOUND | GEOMETRY_UNAVAILABLE => 400,
        CAPTURE_FAILED => 500,
        _ => yeban_mcp::dispatch::http_status_for(error),
    }
}
