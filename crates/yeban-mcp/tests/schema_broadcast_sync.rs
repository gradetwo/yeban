//! T-ISS-MWXK1GWW：广播 schema 与登记 schema 的同步护栏。
//!
//! `tools/list` 的 `inputSchema` 由注册表派生（`crate::tools::ToolSpec::input_schema`），
//! 而 `schemas/mcp-tools.schema.json` 的 `RegisteredToolArguments.$defs` 是**手写副本**。
//! 两边曾各自更新（T-FIX-732 的 `device` 必填集 / `insertedDeviceIds` 回显），
//! 若只改一边，运行期广播与离线契约就会漂移而套件仍绿。本判据对结构骨架逐工具对账。

use serde_json::{Map, Value};

/// 仓库根的登记 schema。
fn registered_schema() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/mcp-tools.schema.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()));
    serde_json::from_str(&text).expect("schema 必须是合法 JSON")
}

/// 结构骨架：保留约束与形状键，剥掉叙述性文字（`description` / `title`）
/// 与生成侧不会写的元数据（`x-*`）；`required` 按字典序比，避免纯声明顺序漂移。
fn skeleton(value: &Value) -> Value {
    const SHAPE_KEYS: &[&str] = &[
        "type",
        "required",
        "properties",
        "items",
        "oneOf",
        "anyOf",
        "allOf",
        "enum",
        "const",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        // T-FIX-2014060（审计 340 A30）：`minItems` 也要同源比对 —— 它曾只在
        // Documented 面手写了一份，Registered 面与广播双双缺失而本护栏仍绿。
        "minItems",
    ];
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for key in SHAPE_KEYS {
                if let Some(value) = map.get(*key) {
                    out.insert((*key).to_owned(), skeleton(value));
                }
            }
            // 静态 extension 条目常省略 `required`（= 无可必填键），生成侧恒发
            // 或干脆不发；统一成数组缺席即空集，再按字典序排，避免纯声明顺序漂移。
            let required = out
                .entry("required".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(items) = required {
                items.sort_by(|left, right| {
                    left.as_str()
                        .unwrap_or_default()
                        .cmp(right.as_str().unwrap_or_default())
                });
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(skeleton).collect()),
        other => other.clone(),
    }
}

#[test]
fn registered_argument_schemas_match_the_runtime_broadcast() {
    let registered = registered_schema();
    // 两段共 48 个工具（10 个 documented + 38 个 extension）。
    // `DocumentedToolArguments.$defs` 只登记可选键的子集，不是完整参数形状，故不比对。
    let mut checked = 0;
    for section in ["RegisteredToolArguments", "ExtensionToolArguments"] {
        let defs = registered["definitions"][section]["$defs"]
            .as_object()
            .unwrap_or_else(|| panic!("{section}.$defs 必须是对象"));
        for (name, expected) in defs {
            let spec = yeban_mcp::tools::tool(name)
                .unwrap_or_else(|| panic!("登记 schema 里的工具 `{name}` 不在运行时注册表"));
            let actual = spec.input_schema();
            assert_eq!(
                skeleton(&actual),
                skeleton(expected),
                "`{name}` 的 tools/list inputSchema 与 schemas/mcp-tools.schema.json 漂移；\
                 修改工具参数时必须同步改登记 schema（或反过来）"
            );
            checked += 1;
        }
    }
    assert_eq!(
        checked,
        yeban_mcp::tools::tool_names().len(),
        "静态 schema 的工具条目数必须与运行时注册表一致"
    );
}

/// ⭐ T-FIX-956：`yeban_edit_automation` 的 `point` / `ticks` 必须广播嵌套约束，
/// 且上界与条数护栏直接读运行时常量（⛔ 不手抄 256 / u64::MAX）。
#[test]
fn automation_point_and_ticks_broadcast_nested_constraints() {
    let spec = yeban_mcp::tools::tool("yeban_edit_automation")
        .expect("edit_automation 必须在运行时注册表");
    let schema = spec.input_schema();
    let max_tick = u64::MAX;

    let point = &schema["properties"]["point"];
    assert_eq!(point["type"], "object");
    assert_eq!(point["properties"]["tick"]["type"], "integer");
    assert_eq!(point["properties"]["tick"]["minimum"], 0_u64);
    assert_eq!(point["properties"]["tick"]["maximum"], max_tick);
    assert_eq!(point["properties"]["value"]["type"], "number");
    assert_eq!(
        point["properties"]["curve"]["enum"],
        serde_json::json!(yeban_mcp::domain::extension_pure::CURVE_NAMES)
    );
    let required = point["required"].as_array().expect("point.required");
    assert!(
        required.iter().any(|v| v == "tick"),
        "point.required 缺 tick"
    );
    assert!(
        required.iter().any(|v| v == "value"),
        "point.required 缺 value"
    );

    let ticks = &schema["properties"]["ticks"];
    assert_eq!(ticks["type"], "array");
    assert_eq!(ticks["items"]["type"], "integer");
    assert_eq!(ticks["items"]["minimum"], 0_u64);
    assert_eq!(ticks["items"]["maximum"], max_tick);
    assert_eq!(
        ticks["maxItems"],
        serde_json::json!(yeban_mcp::domain::automation::MAX_READ_TICKS)
    );

    // 红对照：把 tools.rs 的 `extra_schema` 广播分支摘掉 ⇒ point.properties / ticks.items 缺席，
    // 本判据在 point.properties.tick.type 处红。
}

/// 取 schema 节点的 `description`；缺字段时响亮失败，而不是静默跳过。
fn description<'a>(node: &'a Value, label: &str) -> &'a str {
    node["description"]
        .as_str()
        .unwrap_or_else(|| panic!("{label} 缺 description"))
}

/// 在 `ops.items.oneOf` 里找指定 `kind` 的分支。
fn op_branch<'a>(ops: &'a Value, kind: &str) -> &'a Value {
    ops["items"]["oneOf"]
        .as_array()
        .unwrap_or_else(|| panic!("ops.items.oneOf 必须是数组"))
        .iter()
        .find(|branch| branch["properties"]["kind"]["const"] == kind)
        .unwrap_or_else(|| panic!("ops 分支缺 `{kind}`"))
}

/// T-FIX-1803：身份口径（谁给身份 / 能否派生 / 经哪条回传通道）必须在运行时广播
/// 与登记 schema 两侧逐字一致。`skeleton()` 会剥掉 `description`，本判据专门守住
/// 这类“描述腐烂”，不比对结构骨架。
///
/// 红对照：把旧断言「本工具面的身份一律由调用方给出」写回任一 `ops.description`，
/// 本判据在 `FORBIDDEN_ASSERTIONS` 处变红；还原后变绿。
#[test]
fn identity_provenance_descriptions_are_in_sync() {
    const IDENTITY_CLAUSE: &str = "身份口径：`sceneId` 仍由调用方给出；`clipId`（`create:true` 省略时）与 `deviceId`（`insertDevice` 省略时）可由服务端派生，派生值分别经 `willCreate.clipPoolEntries[].id` 与 `insertedDeviceIds` 回传。";
    const CLIP_ID_CLAUSE: &str = "省略 (含显式 `null`) ⇒ 服务端按 (`trackId`, 音符内容) 确定性派生 (`domain::notes::mint_create_clip_id`)，新身份经回执 `willCreate.clipPoolEntries[].id` 回传；同请求 dryRun 预览与真调用同一身份。";
    const DEVICE_ID_CLAUSE: &str = "省略时由服务端按目标轨 / 器件 / 批内序号确定性派生，并在响应的 insertedDeviceIds 回显实际值";
    const FORBIDDEN_ASSERTIONS: &[&str] =
        &["本工具面的身份一律由调用方给出", "服务端替你生成的身份"];

    let registered = registered_schema();
    let runtime = yeban_mcp::tools::tool("yeban_edit_notes")
        .expect("yeban_edit_notes 必须在运行时注册表")
        .input_schema();
    let registered_tool =
        &registered["definitions"]["RegisteredToolArguments"]["$defs"]["yeban_edit_notes"];

    let runtime_ops = description(&runtime["properties"]["ops"], "运行时 ops");
    let registered_ops = description(&registered_tool["properties"]["ops"], "登记 schema ops");
    assert!(
        runtime_ops.contains(IDENTITY_CLAUSE),
        "运行时 ops 缺身份口径: {runtime_ops}"
    );
    assert!(
        registered_ops.contains(IDENTITY_CLAUSE),
        "登记 schema ops 缺身份口径: {registered_ops}"
    );

    let runtime_clip = description(&runtime["properties"]["clipId"], "运行时 clipId");
    let registered_clip = description(
        &registered_tool["properties"]["clipId"],
        "登记 schema clipId",
    );
    assert!(
        runtime_clip.contains(CLIP_ID_CLAUSE),
        "运行时 clipId 缺派生回传口径: {runtime_clip}"
    );
    assert!(
        registered_clip.contains(CLIP_ID_CLAUSE),
        "登记 schema clipId 缺派生回传口径: {registered_clip}"
    );

    let runtime_device = &op_branch(&runtime["properties"]["ops"], "insertDevice")["properties"]["device"]
        ["properties"]["deviceId"];
    let registered_device = &op_branch(&registered_tool["properties"]["ops"], "insertDevice")["properties"]
        ["device"]["properties"]["deviceId"];
    assert_eq!(
        description(runtime_device, "运行时 insertDevice.deviceId"),
        description(registered_device, "登记 schema insertDevice.deviceId"),
        "两侧 insertDevice.deviceId 描述必须逐字一致"
    );
    assert!(
        description(runtime_device, "运行时 insertDevice.deviceId").contains(DEVICE_ID_CLAUSE),
        "运行时 insertDevice.deviceId 缺派生回传口径"
    );

    for (label, ops) in [
        ("运行时", &runtime["properties"]["ops"]),
        ("登记 schema", &registered_tool["properties"]["ops"]),
    ] {
        let scene = op_branch(ops, "setScene");
        assert!(
            scene["properties"]["scene"]["required"]
                .as_array()
                .is_some_and(|required| required
                    .iter()
                    .any(|value| value.as_str() == Some("sceneId"))),
            "{label} setScene 的 sceneId 必须仍是必填"
        );
    }

    let runtime_json = serde_json::to_string(&runtime).expect("运行时 schema 必须可序列化");
    let registered_json = serde_json::to_string(&registered).expect("登记 schema 必须可序列化");
    for marker in FORBIDDEN_ASSERTIONS {
        assert!(
            !runtime_ops.contains(marker),
            "运行时 ops 仍含旧身份断言 `{marker}`"
        );
        assert!(
            !registered_ops.contains(marker),
            "登记 schema ops 仍含旧身份断言 `{marker}`"
        );
        assert!(
            !runtime_json.contains(marker),
            "运行时 schema 仍含旧身份断言 `{marker}`"
        );
        assert!(
            !registered_json.contains(marker),
            "登记 schema 仍含旧身份断言 `{marker}`"
        );
    }
}
