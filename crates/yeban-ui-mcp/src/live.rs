//! **真实界面上的** UI 控制面：装配 + 端到端读数（`ui/tree` → `ui/node` → `ui/screenshot`）。

use serde_json::{Map, Value};
use yeban_mcp::jsonrpc::Id;
use yeban_mcp::security::{BearerToken, Channel, RunMode, Scope, ScopeSet};

use yeban_ui_test_port::png::PNG_SIGNATURE;

use crate::base64;
use crate::service::UiService;
use crate::surface::{UiSurface, fnv1a64};
use crate::tree::{Coverage, UiNode, UiTree};

/// 本模块默认注入的只读作用域（§12.3 的 ReadOnly 层：树 / 属性 / 截图）。
pub const READ_ONLY_SCOPES: [Scope; 2] = [Scope::UiRead, Scope::UiScreenshot];

/// `[UI-MCP-001]` §12.3 的三级权限 → 作用域集合。
#[must_use]
pub fn scopes_for_permission(permission: yeban_ui_test_port::port::Permission) -> ScopeSet {
    use yeban_ui_test_port::port::Permission;
    match permission {
        Permission::ReadOnly => ScopeSet::from_scopes(READ_ONLY_SCOPES),
        Permission::Interactive => {
            ScopeSet::from_scopes([Scope::UiRead, Scope::UiScreenshot, Scope::UiInject])
        }
        Permission::Administrative => ScopeSet::from_scopes([
            Scope::UiRead,
            Scope::UiScreenshot,
            Scope::UiInject,
            Scope::AppSave,
            Scope::AppReloadEngine,
            Scope::AppAdmin,
        ]),
    }
}

/// 一次调用的结果（**不 leak** `yeban-mcp` 的类型，接线方因此不必依赖它）。
#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    /// HTTP 形态的状态码（stdio 形态忽略它）。
    pub status: u16,
    /// 回显的 `id`（规范化为 JSON 文本：`1` / `"a"` / `null`）。
    pub id_echo: String,
    /// 错误码（成功时为 `None`）。
    pub code: Option<i64>,
    /// 错误消息（成功时为 `None`）。
    pub message: Option<String>,
    /// 机器可读的拒绝种类（`error.data.kind`，例如 `forbidden-in-production` /
    pub kind: Option<String>,
    /// 成功结果（失败时为 `None`）。
    pub result: Option<Value>,
}

impl CallResult {
    /// 是否是错误响应。
    #[must_use]
    pub const fn is_error(&self) -> bool {
        self.code.is_some()
    }

    /// 变成 `Result`（`method` 只用于错误消息）。
    fn into_result(self, method: &str) -> Result<Value, ProbeError> {
        match (self.code, self.result) {
            (Some(code), _) => Err(ProbeError::RpcFailed {
                method: method.to_owned(),
                status: self.status,
                code,
                message: self.message.unwrap_or_default(),
            }),
            (None, Some(result)) => Ok(result),
            (None, None) => Err(ProbeError::Malformed {
                method: method.to_owned(),
                detail: "成功响应里没有 `result`（`result` 与 `error` 必须恰好一个）".to_owned(),
            }),
        }
    }
}

/// 控制面装配 / 端到端读数失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    /// 请求失败（JSON-RPC 错误）：状态码 + 错误码 + 消息。
    #[error("`{method}` 失败: HTTP {status} / 码 {code} / {message}")]
    RpcFailed {
        /// 方法名。
        method: String,
        /// HTTP 形态状态码。
        status: u16,
        /// JSON-RPC 错误码。
        code: i64,
        /// 错误消息。
        message: String,
    },
    /// 响应形状不对（缺字段 / 类型不对 / `id` 没回显）。
    #[error("`{method}` 响应形状不对: {detail}")]
    Malformed {
        /// 方法名。
        method: String,
        /// 具体是什么不对。
        detail: String,
    },
    /// 语义 ID 不在**运行时**控件树里。
    #[error(
        "语义 ID `{id}` 不在运行时控件树里（树 {tree_count} 个节点）—— [UI-TEST-001] §12.2 只允许按语义 ID 寻址, 找不到就是找不到"
    )]
    ElementNotInTree {
        /// 请求的语义 ID。
        id: String,
        /// 运行时树的节点数（帮助判断是"树空了"还是"ID 写错了"）。
        tree_count: usize,
    },
    /// 元素在树里，但标签里**没有**工程数据。
    #[error("`{id}` 的标签是 {actual:?}, 不含工程数据 {expected:?} —— 界面读的可能不是工程")]
    LabelMismatch {
        /// 语义 ID。
        id: String,
        /// 期望出现的工程文本。
        expected: String,
        /// 实际的 `accessible-label`。
        actual: String,
    },
    /// `ui/node` 与 `ui/tree` 报的同一节点不一致（两份事实源漂移）。
    #[error("`{id}`: `ui/tree` 与 `ui/node` 报的节点不一致（同一棵树的两条查询路径漂移了）")]
    NodeDisagreesWithTree {
        /// 语义 ID。
        id: String,
    },
    /// 截图证据链断裂（base64 不是真 PNG / 字节数或指纹或 IHDR 尺寸不符）。
    #[error("截图证据链断裂: {detail}")]
    EvidenceBroken {
        /// 具体是哪一条对不上。
        detail: String,
    },
    /// 截图尺寸与期望不符。
    #[error("[MUST-GATE-015] 截图尺寸不符: 期望 {expected_0}x{expected_1}, 实际 {actual_0}x{actual_1}", expected_0 = expected.0, expected_1 = expected.1, actual_0 = actual.0, actual_1 = actual.1)]
    SizeMismatch {
        /// 期望的 `(宽, 高)`。
        expected: (u32, u32),
        /// 实际拿到的 `(宽, 高)`。
        actual: (u32, u32),
    },
}

/// 一次 `ui/screenshot` 的读数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotProbe {
    /// 是否请求了动态区遮罩。
    pub mask_dynamic: bool,
    /// 被置黑的动态区个数。
    pub masked_regions: usize,
    /// 遮罩是否**真的**生效（矩形内像素全是纯黑）。
    pub mask_effective: bool,
    /// 宽（像素）。
    pub width: u32,
    /// 高（像素）。
    pub height: u32,
    /// 非黑像素数（证据字段）。
    pub non_black_pixels: u64,
    /// 不同颜色数（证据字段）。
    pub distinct_colors: usize,
    /// PNG 字节数（证据字段）。
    pub png_bytes: usize,
    /// PNG 字节的 FNV-1a 指纹，线上是 16 位小写十六进制文本。
    pub fingerprint: String,
    /// 本地从 base64 解出来的 PNG 字节长度。
    pub decoded_bytes: usize,
    /// 从 PNG 的 IHDR 里**独立读出**的宽（不是 `width` 字段的回显）。
    pub ihdr_width: u32,
    /// 从 PNG 的 IHDR 里**独立读出**的高。
    pub ihdr_height: u32,
    /// PNG 字节（真字节：接线方可以落盘做人眼复核）。
    pub png: Vec<u8>,
}

impl ScreenshotProbe {
    /// 解析并**校验**`ui/screenshot` 的结果。
    pub fn parse(result: &Value) -> Result<Self, ProbeError> {
        let method = crate::methods::METHOD_SCREENSHOT;
        let mask_dynamic =
            bool_field(result, "maskDynamic").ok_or_else(|| ProbeError::Malformed {
                method: method.to_owned(),
                detail: "缺 `maskDynamic`".to_owned(),
            })?;
        let mask_effective =
            bool_field(result, "maskEffective").ok_or_else(|| ProbeError::Malformed {
                method: method.to_owned(),
                detail: "缺 `maskEffective`".to_owned(),
            })?;
        let masked_regions = usize_field(result, "maskedRegions", method)?;
        let width = u32_field(result, "width", method)?;
        let height = u32_field(result, "height", method)?;
        let non_black_pixels = u64_field(result, "nonBlackPixels", method)?;
        let distinct_colors = usize_field(result, "distinctColors", method)?;
        let png_bytes = usize_field(result, "pngBytes", method)?;
        let fingerprint = text_field(result, "fingerprint", method)?;
        let encoded = text_field(result, "pngBase64", method)?;

        let png = base64::decode(&encoded).map_err(|error| ProbeError::EvidenceBroken {
            detail: format!("`pngBase64` 不是合法 base64: {error}"),
        })?;
        if !png.starts_with(&PNG_SIGNATURE) {
            return Err(ProbeError::EvidenceBroken {
                detail: "`pngBase64` 解出来的字节不是 PNG（魔数不符）".to_owned(),
            });
        }
        if png.len() != png_bytes {
            return Err(ProbeError::EvidenceBroken {
                detail: format!("`pngBytes`={png_bytes} 与解出的字节数 {} 不符", png.len()),
            });
        }
        let recomputed = format!("{:016x}", fnv1a64(&png));
        if recomputed != fingerprint {
            return Err(ProbeError::EvidenceBroken {
                detail: format!(
                    "`fingerprint`={fingerprint} 与对同一串字节重算的 {recomputed} 不符"
                ),
            });
        }
        let (ihdr_width, ihdr_height) =
            png_ihdr_size(&png).ok_or_else(|| ProbeError::EvidenceBroken {
                detail: "PNG 不到 24 字节或 IHDR 块头缺失，读不出尺寸".to_owned(),
            })?;
        if (ihdr_width, ihdr_height) != (width, height) {
            return Err(ProbeError::EvidenceBroken {
                detail: format!(
                    "IHDR 里的 {ihdr_width}x{ihdr_height} 与 `width`/`height` 的 {width}x{height} 不符"
                ),
            });
        }
        if width == 0 || height == 0 {
            return Err(ProbeError::EvidenceBroken {
                detail: "[MUST-GATE-015] 尺寸为零".to_owned(),
            });
        }
        if non_black_pixels == 0 || non_black_pixels > u64::from(width) * u64::from(height) {
            return Err(ProbeError::EvidenceBroken {
                detail: format!(
                    "[MUST-GATE-015] `nonBlackPixels`={non_black_pixels} 越出 1..={} 的合法区间 \
                     （全黑帧必须在服务侧就被拒）",
                    u64::from(width) * u64::from(height)
                ),
            });
        }
        Ok(Self {
            mask_dynamic,
            masked_regions,
            mask_effective,
            width,
            height,
            non_black_pixels,
            distinct_colors,
            png_bytes,
            fingerprint,
            decoded_bytes: png.len(),
            ihdr_width,
            ihdr_height,
            png,
        })
    }

    /// 非黑占比（百分比，1 位小数）。
    #[must_use]
    pub fn non_black_percent(&self) -> f64 {
        let total = u64::from(self.width) * u64::from(self.height);
        if total == 0 {
            return 0.0;
        }
        (self.non_black_pixels as f64 * 1000.0 / total as f64).round() / 10.0
    }

    /// 一行可记录的证据（`report_line` / artifact 用）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "ui/screenshot: {}x{} maskDynamic={} regions={} maskEffective={} 非黑 {}/{} ({}%) 颜色 {} 种 \
             PNG {} 字节 (解码 {} 字节) 指纹 {} IHDR {}x{}",
            self.width,
            self.height,
            self.mask_dynamic,
            self.masked_regions,
            self.mask_effective,
            self.non_black_pixels,
            u64::from(self.width) * u64::from(self.height),
            self.non_black_percent(),
            self.distinct_colors,
            self.png_bytes,
            self.decoded_bytes,
            self.fingerprint,
            self.ihdr_width,
            self.ihdr_height,
        )
    }
}

/// 一次「AI 看界面」的完整读数：树 → 节点 → 截图，三件证据来自**同一个执行面**。
#[derive(Debug, Clone, PartialEq)]
pub struct LiveProbe {
    /// 执行面标识（真实接线时是 `LivePort` 适配器的名字）。
    pub surface: &'static str,
    /// 被查询的语义 ID。
    pub requested_id: String,
    /// 期望出现在标签里的**工程**文本。
    pub expected_label_fragment: String,
    /// 运行时控件树的投影（由线上的 `result.tree` 反序列化而来）。
    pub tree: UiTree,
    /// `ui/tree` 给的那串原始 JSON（线上形态，键为字母序）。
    pub tree_json: String,
    /// 按语义 ID 查到的节点（`ui/tree` 与 `ui/node` 两条路必须一致）。
    pub node: UiNode,
    /// `ui/node` 给的那串原始 JSON。
    pub node_json: String,
    /// 截图读数。
    pub screenshot: ScreenshotProbe,
}

impl LiveProbe {
    /// 多行证据（每行都能进 CI 日志与 artifact）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "[live-port] surface={} 树 {} 节点 (source={}) 查 `{}` -> role={} label={:?} \
             (期望含 {:?})\n[live-port] {}",
            self.surface,
            self.tree.count,
            self.tree.source.as_str(),
            self.requested_id,
            self.node.role,
            self.node.label,
            self.expected_label_fragment,
            self.screenshot.summary(),
        )
    }
}

/// [`ControlPlane::probe`] 的参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOptions {
    /// 要查的语义 ID（`[UI-TEST-001]` §12.2：只能是语义 ID，不能是像素坐标）。
    pub element_id: String,
    /// 期望出现在该节点标签里的**工程数据**（例如 `filled_project()` 的轨道名 `Lead`）。
    pub expected_label_fragment: String,
    /// 是否让 `ui/screenshot` 遮掉动态区（默认 `true`，§12.5 的 MUST）。
    pub mask_dynamic: bool,
    /// 期望的截图像素尺寸（`[MUST-GATE-015]` 的"尺寸正确"）。
    pub expected_size: Option<(u32, u32)>,
}

impl ProbeOptions {
    /// 必填两项：语义 ID + 期望的工程文本。
    #[must_use]
    pub fn new(element_id: impl Into<String>, expected_label_fragment: impl Into<String>) -> Self {
        Self {
            element_id: element_id.into(),
            expected_label_fragment: expected_label_fragment.into(),
            mask_dynamic: true,
            expected_size: None,
        }
    }

    /// 要**原始帧**（不遮罩）—— `maskDynamic: false`。
    #[must_use]
    pub fn without_masking(mut self) -> Self {
        self.mask_dynamic = false;
        self
    }

    /// 钉住截图的像素尺寸。
    #[must_use]
    pub fn expecting_size(mut self, width: u32, height: u32) -> Self {
        self.expected_size = Some((width, height));
        self
    }
}

/// 把执行面装配成一个能应答 `ui/*` 的控制面（一个执行面 + 一套凭据/作用域/模式）。
pub struct ControlPlane {
    service: UiService,
    token: BearerToken,
}

impl ControlPlane {
    /// 只读控制面：**生产模式** + §12.3 的 ReadOnly 层（树 / 属性 / 截图）。
    #[must_use]
    pub fn read_only(surface: Box<dyn UiSurface>) -> Self {
        Self::with_scopes(surface, &READ_ONLY_SCOPES, RunMode::Production)
    }

    /// 测试模式的控制面：只读 + `ui:inject`（`RunMode::Test`）。
    #[must_use]
    pub fn interactive_for_tests(surface: Box<dyn UiSurface>) -> Self {
        Self::with_scopes(
            surface,
            &[Scope::UiRead, Scope::UiScreenshot, Scope::UiInject],
            RunMode::Test,
        )
    }

    /// 测试模式 + §12.3 的 **Administrative** 一级（`[UI-MCP-001]`）。
    #[must_use]
    pub fn administrative_for_tests(surface: Box<dyn UiSurface>) -> Self {
        Self::with_scope_set(
            surface,
            scopes_for_permission(yeban_ui_test_port::port::Permission::Administrative),
            RunMode::Test,
        )
    }

    /// 显式给出作用域与运行模式（其余构造点都走它）。
    #[must_use]
    pub fn with_scopes(surface: Box<dyn UiSurface>, scopes: &[Scope], mode: RunMode) -> Self {
        Self::with_scope_set(surface, ScopeSet::from_scopes(scopes.iter().copied()), mode)
    }

    /// 显式给出**作用域集合**与运行模式。
    fn with_scope_set(surface: Box<dyn UiSurface>, scopes: ScopeSet, mode: RunMode) -> Self {
        let generated = BearerToken::generate();
        let service = UiService::new(generated.token.clone(), scopes, mode, surface);
        Self {
            service,
            token: generated.token,
        }
    }

    /// **生产模式** + §12.3 的三级权限（`--enable-ui-mcp-http` 的**产品形态**）。
    #[must_use]
    pub fn production(
        permission: yeban_ui_test_port::port::Permission,
        surface: Box<dyn UiSurface>,
    ) -> Self {
        Self::with_scope_set(
            surface,
            scopes_for_permission(permission),
            RunMode::Production,
        )
    }

    /// 取走服务本体（环回 HTTP 传输按值持有它：
    #[must_use]
    pub fn into_service(self) -> UiService {
        self.service
    }

    /// 期望的令牌（判据要用它构造 `Authorization` 头）。
    #[must_use]
    pub fn token(&self) -> &BearerToken {
        &self.token
    }

    /// `Authorization: Bearer <token>` 头的值。
    #[must_use]
    pub fn authorization(&self) -> String {
        format!("Bearer {}", self.token.expose())
    }

    /// 执行面标识。
    #[must_use]
    pub fn surface_name(&self) -> &'static str {
        self.service.surface_name()
    }

    /// 内层服务（只读）。
    #[must_use]
    pub fn service(&self) -> &UiService {
        &self.service
    }

    /// 内层服务（可变）—— 例如判据要读 `handled()` / `denied()` 计数。
    pub fn service_mut(&mut self) -> &mut UiService {
        &mut self.service
    }

    /// 用**已鉴权**的一行 JSON-RPC 文本调用（与 stdio / HTTP body 同一条入口）。
    pub fn try_line(&mut self, line: &str) -> CallResult {
        let authorization = self.authorization();
        self.try_line_with_authorization(Some(&authorization), line)
    }

    /// 用**指定**凭据调用（`None` = 完全没有 `Authorization` 头）。
    pub fn try_line_with_authorization(
        &mut self,
        authorization: Option<&str>,
        line: &str,
    ) -> CallResult {
        let outcome = self.service.handle_line(Channel::Http, authorization, line);
        let status = outcome.http_status;
        let Some(response) = outcome.response else {
            return CallResult {
                status,
                id_echo: "notification".to_owned(),
                code: None,
                message: None,
                kind: None,
                result: None,
            };
        };
        let error = response.error_object();
        CallResult {
            status,
            id_echo: id_text(&response.id),
            code: error.map(|error| error.code),
            message: error.map(|error| error.message.clone()),
            kind: error
                .and_then(|error| error.data.as_ref())
                .and_then(|data| data.get("kind"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            result: response.result.clone(),
        }
    }

    /// 构造并发送一次方法调用（`id` 固定为 1，便于逐字节对账）。
    pub fn call(&mut self, method: &str, params: Option<Value>) -> Result<Value, ProbeError> {
        self.call_with_id(1, method, params)
    }

    /// 同 [`ControlPlane::call`]，但显式给 `id`（判据要验证回显）。
    pub fn call_with_id(
        &mut self,
        id: i64,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, ProbeError> {
        let line = request_line(id, method, params);
        let outcome = self.try_line(&line);
        if outcome.id_echo != id.to_string() {
            return Err(ProbeError::Malformed {
                method: method.to_owned(),
                detail: format!("`id` 没被回显: 期望 {id}, 实际 {}", outcome.id_echo),
            });
        }
        outcome.into_result(method)
    }

    /// `ui/methods`：能力发现（本进程注册了哪些方法、要什么 scope）。
    pub fn methods(&mut self) -> Result<Value, ProbeError> {
        self.call(crate::methods::METHOD_METHODS, None)
    }

    /// `ui/tree`：运行时语义控件树。
    pub fn tree(&mut self) -> Result<(UiTree, String), ProbeError> {
        let result = self.call(crate::methods::METHOD_TREE, None)?;
        let raw = field_string(&result, "tree", crate::methods::METHOD_TREE)?;
        let tree = parse_ui_tree(&raw)?;
        Ok((tree, raw))
    }

    /// `ui/coverage`：运行时树与一份注册表 ID 清单的**双向**覆盖。
    pub fn coverage(&mut self, registry_ids: &[String]) -> Result<Coverage, ProbeError> {
        let params = Value::Object(Map::from_iter([(
            "ids".to_owned(),
            Value::Array(registry_ids.iter().cloned().map(Value::from).collect()),
        )]));
        let result = self.call(crate::methods::METHOD_COVERAGE, Some(params))?;
        serde_json::from_value(result).map_err(|error| ProbeError::Malformed {
            method: crate::methods::METHOD_COVERAGE.to_owned(),
            detail: format!("`ui/coverage` 的结果无法反序列化: {error}"),
        })
    }

    /// **本工作线的端到端判据本体**：`ui/tree` → 按语义 ID 找节点 → `ui/node` →
    pub fn probe(&mut self, options: &ProbeOptions) -> Result<LiveProbe, ProbeError> {
        let surface = self.service.surface_name();
        let (tree, tree_json) = self.tree()?;
        if tree.count != tree.nodes.len() {
            return Err(ProbeError::Malformed {
                method: crate::methods::METHOD_TREE.to_owned(),
                detail: format!("`count`={} 与节点数 {} 不符", tree.count, tree.nodes.len()),
            });
        }
        let from_tree = find_semantic_node(&tree, &options.element_id)?.clone();

        let node_params = Value::Object(Map::from_iter([(
            "elementId".to_owned(),
            Value::from(options.element_id.clone()),
        )]));
        let node_result = self.call(crate::methods::METHOD_NODE, Some(node_params))?;
        let node_json = field_string(&node_result, "node", crate::methods::METHOD_NODE)?;
        let node = parse_ui_node(&node_json)?;
        if node != from_tree {
            return Err(ProbeError::NodeDisagreesWithTree {
                id: options.element_id.clone(),
            });
        }
        if !node.label.contains(&options.expected_label_fragment) {
            return Err(ProbeError::LabelMismatch {
                id: options.element_id.clone(),
                expected: options.expected_label_fragment.clone(),
                actual: node.label.clone(),
            });
        }

        let shot_params = Value::Object(Map::from_iter([(
            "maskDynamic".to_owned(),
            Value::from(options.mask_dynamic),
        )]));
        let shot_result = self.call(crate::methods::METHOD_SCREENSHOT, Some(shot_params))?;
        let screenshot = ScreenshotProbe::parse(&shot_result)?;
        if let Some(expected) = options.expected_size {
            let actual = (screenshot.width, screenshot.height);
            if actual != expected {
                return Err(ProbeError::SizeMismatch { expected, actual });
            }
        }

        Ok(LiveProbe {
            surface,
            requested_id: options.element_id.clone(),
            expected_label_fragment: options.expected_label_fragment.clone(),
            tree,
            tree_json,
            node,
            node_json,
            screenshot,
        })
    }
}

/// 在投影后的控件树里按语义 ID 精确查找（`[UI-TEST-001]` §12.2）。
pub fn find_semantic_node<'a>(tree: &'a UiTree, id: &str) -> Result<&'a UiNode, ProbeError> {
    tree.find(id).ok_or_else(|| ProbeError::ElementNotInTree {
        id: id.to_owned(),
        tree_count: tree.count,
    })
}

/// 在某个 `for` 循环展开的族里找**第一个**成员（ID 升序里的第一个）。
#[must_use]
pub fn find_family_member<'a>(tree: &'a UiTree, prefix: &str, suffix: &str) -> Option<&'a UiNode> {
    tree.nodes
        .iter()
        .find(|node| node.id.starts_with(prefix) && node.id.ends_with(suffix))
}

/// 族成员的个数（`prefix` + `suffix` 形状）。
#[must_use]
pub fn family_member_count(tree: &UiTree, prefix: &str, suffix: &str) -> usize {
    tree.nodes
        .iter()
        .filter(|node| node.id.starts_with(prefix) && node.id.ends_with(suffix))
        .count()
}

/// 把线上的 `result.tree` 解析回 [`UiTree`]。
pub fn parse_ui_tree(json: &str) -> Result<UiTree, ProbeError> {
    serde_json::from_str(json).map_err(|error| ProbeError::Malformed {
        method: crate::methods::METHOD_TREE.to_owned(),
        detail: format!("`result.tree` 无法反序列化: {error}"),
    })
}

/// 把线上的 `result.node` 解析回 [`UiNode`]。
pub fn parse_ui_node(json: &str) -> Result<UiNode, ProbeError> {
    serde_json::from_str(json).map_err(|error| ProbeError::Malformed {
        method: crate::methods::METHOD_NODE.to_owned(),
        detail: format!("`result.node` 无法反序列化: {error}"),
    })
}

/// 组一行 JSON-RPC 请求文本（**唯一**的线格式组装点）。
#[must_use]
pub fn request_line(id: i64, method: &str, params: Option<Value>) -> String {
    let mut object = Map::new();
    object.insert("jsonrpc".to_owned(), Value::from("2.0"));
    object.insert("id".to_owned(), Value::from(id));
    object.insert("method".to_owned(), Value::from(method));
    if let Some(params) = params {
        object.insert("params".to_owned(), params);
    }
    Value::Object(object).to_string()
}

/// PNG 的 IHDR 尺寸：签名 8 字节 + 块长 4 字节 + 类型 4 字节 ⇒ 宽在 `[16,20)`、高在 `[20,24)`。
#[must_use]
pub fn png_ihdr_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

/// `Id` → JSON 文本（`1` / `"a"` / `null`）。
fn id_text(id: &Id) -> String {
    match id {
        Id::Number(number) => number.to_string(),
        Id::Text(text) => Value::from(text.as_str()).to_string(),
        Id::Null => "null".to_owned(),
    }
}

/// 取一个必须存在的对象字段并序列化成文本。
fn field_string(result: &Value, field: &str, method: &str) -> Result<String, ProbeError> {
    result
        .get(field)
        .map(Value::to_string)
        .ok_or_else(|| ProbeError::Malformed {
            method: method.to_owned(),
            detail: format!("`result` 里缺 `{field}`"),
        })
}

/// 取布尔字段。
fn bool_field(result: &Value, field: &str) -> Option<bool> {
    result.get(field).and_then(Value::as_bool)
}

/// 取字符串字段。
fn text_field(result: &Value, field: &str, method: &str) -> Result<String, ProbeError> {
    result
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ProbeError::Malformed {
            method: method.to_owned(),
            detail: format!("`{field}` 缺失或不是字符串"),
        })
}

/// 取 `u32` 字段（`serde_json` 的数字是 `u64`；越界即形状不对）。
fn u32_field(result: &Value, field: &str, method: &str) -> Result<u32, ProbeError> {
    let raw = result
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| ProbeError::Malformed {
            method: method.to_owned(),
            detail: format!("`{field}` 缺失或不是非负整数"),
        })?;
    u32::try_from(raw).map_err(|_| ProbeError::Malformed {
        method: method.to_owned(),
        detail: format!("`{field}`={raw} 超出 u32"),
    })
}

/// 取 `u64` 字段。
fn u64_field(result: &Value, field: &str, method: &str) -> Result<u64, ProbeError> {
    result
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| ProbeError::Malformed {
            method: method.to_owned(),
            detail: format!("`{field}` 缺失或不是非负整数"),
        })
}

/// 取 `usize` 字段。
fn usize_field(result: &Value, field: &str, method: &str) -> Result<usize, ProbeError> {
    let raw = u64_field(result, field, method)?;
    usize::try_from(raw).map_err(|_| ProbeError::Malformed {
        method: method.to_owned(),
        detail: format!("`{field}`={raw} 超出 usize"),
    })
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::ProbeError;

    #[test]
    fn probe_error_text_is_pinned() {
        let cases = [
            (
                ProbeError::RpcFailed {
                    method: "ui/tree".to_owned(),
                    status: 403,
                    code: -32001,
                    message: "no".to_owned(),
                },
                "`ui/tree` 失败: HTTP 403 / 码 -32001 / no",
            ),
            (
                ProbeError::Malformed {
                    method: "ui/tree".to_owned(),
                    detail: "缺 result".to_owned(),
                },
                "`ui/tree` 响应形状不对: 缺 result",
            ),
            (
                ProbeError::ElementNotInTree {
                    id: "play".to_owned(),
                    tree_count: 3,
                },
                "语义 ID `play` 不在运行时控件树里（树 3 个节点）—— [UI-TEST-001] §12.2 只允许按语义 ID 寻址, 找不到就是找不到",
            ),
            (
                ProbeError::LabelMismatch {
                    id: "title".to_owned(),
                    expected: "Song".to_owned(),
                    actual: "Other".to_owned(),
                },
                "`title` 的标签是 \"Other\", 不含工程数据 \"Song\" —— 界面读的可能不是工程",
            ),
            (
                ProbeError::NodeDisagreesWithTree {
                    id: "play".to_owned(),
                },
                "`play`: `ui/tree` 与 `ui/node` 报的节点不一致（同一棵树的两条查询路径漂移了）",
            ),
            (
                ProbeError::EvidenceBroken {
                    detail: "IHDR 不符".to_owned(),
                },
                "截图证据链断裂: IHDR 不符",
            ),
            (
                ProbeError::SizeMismatch {
                    expected: (800, 600),
                    actual: (640, 480),
                },
                "[MUST-GATE-015] 截图尺寸不符: 期望 800x600, 实际 640x480",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
            assert!(error.source().is_none());
        }
    }
}
