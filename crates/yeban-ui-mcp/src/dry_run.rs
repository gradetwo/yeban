//! **`dryRun`（先问后做）** 在 UI 控制面上的词表与语义 —— ADR-0001 **D48**。

use serde_json::{Map, Value};

use crate::methods::MethodSpec;

/// `dryRun` 的**参数名** —— 与领域侧**同一个常量**（不是照抄的字面量）。
pub use yeban_mcp::tools::DRY_RUN_PARAM;

/// `dryRun` 的**响应旗标名** —— 与领域侧**同一个常量**（不是照抄的字面量）。
pub use yeban_mcp::dispatch::DRY_RUN_FLAG;

/// "调用前后状态逐字段相同"的旗标（领域侧 `dispatch.rs:414` 的键名，逐字）。
pub const STATE_UNCHANGED: &str = "stateUnchanged";
/// "这条方法**在原则上**会改状态"的旗标（领域侧 `dispatch.rs:402` 的键名，逐字）。
pub const WOULD_CHANGE_STATE: &str = "wouldChangeState";
/// 网络层要求的 scope（领域侧 `dispatch.rs:406` 的键名，逐字）。
pub const REQUIRED_SCOPE: &str = "requiredScope";
/// 归一化实参（领域侧 `dispatch.rs:410` 的键名，逐字）。
pub const ARGUMENTS: &str = "arguments";
/// "将要发生什么"的结构化预览（领域侧 `dispatch.rs:415` 的键名，逐字）。
pub const PREVIEW: &str = "preview";
/// 线格式方法名（UI 控制面的身份字段；见模块头"两处有意的不同"）。
pub const METHOD: &str = "method";
/// 本方法实现的规范 ID 清单（UI 控制面的身份字段）。
pub const SPEC_IDS: &str = "specIds";
/// 预览里的动作名（`preview.operation`）。
pub const OPERATION: &str = "operation";
/// 预览里执行面报的**只读影响**（`preview.effect`；执行面给不出时为 `null`）。
pub const EFFECT: &str = "effect";

/// `dryRun` 是否为真。
#[must_use]
pub fn requested(params: &Map<String, Value>) -> bool {
    params
        .get(DRY_RUN_PARAM)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// `dryRun` **自身**不进实参快照（与领域侧 `ToolCall::domain_arguments()` 同口径：
#[must_use]
pub fn normalized_arguments(params: &Map<String, Value>) -> Map<String, Value> {
    let mut map = params.clone();
    map.remove(DRY_RUN_PARAM);
    map.retain(|key, _| !key.starts_with(crate::methods::RESERVED_PARAM_PREFIX));
    map
}

/// `dryRun=true` 的响应载荷。
#[must_use]
pub fn payload(
    spec: &MethodSpec,
    operation: &str,
    arguments: Map<String, Value>,
    effect: Option<Value>,
) -> Value {
    debug_assert!(
        spec.mutating,
        "`{}` 是只读方法, 不该走到 dryRun 载荷（注册表与执行分支漂移）",
        spec.name
    );
    let mut preview = Map::new();
    preview.insert(OPERATION.to_owned(), Value::from(operation));
    preview.insert(EFFECT.to_owned(), effect.unwrap_or(Value::Null));

    let mut root = Map::new();
    root.insert(DRY_RUN_FLAG.to_owned(), Value::from(true));
    root.insert(STATE_UNCHANGED.to_owned(), Value::from(true));
    root.insert(WOULD_CHANGE_STATE.to_owned(), Value::from(spec.mutating));
    root.insert(METHOD.to_owned(), Value::from(spec.name));
    root.insert(REQUIRED_SCOPE.to_owned(), Value::from(spec.scope.as_str()));
    root.insert(
        SPEC_IDS.to_owned(),
        Value::Array(spec.spec_ids.iter().map(|id| Value::from(*id)).collect()),
    );
    root.insert(ARGUMENTS.to_owned(), Value::Object(arguments));
    root.insert(PREVIEW.to_owned(), Value::Object(preview));
    Value::Object(root)
}
