//! 冻结 S1 判据：`TrackV3::frozen` 模型 + schema（T-FIX-2005087）。
//!
//! ## 它补的是哪一格
//!
//! 修前模型里没有任何"轨道已冻结"的事实源：`TrackV3` 只有 `mute` / `solo` /
//! `solo_safe` / `armed`，`Op` 全集 72 变体里没有冻结/解冻，`schemas/project.schema.json`
//! 与 `schemas/ops.schema.json` 也都没有冻结条目。S4（MCP 冻结工具）在同一尖端上
//! 因此被标 blocked（T-FIX-2005090）：没有可调用的模型操作与 schema 支撑。
//!
//! 修后：`TrackV3::frozen`（`Option<bool>`，与 `armed` 同形）是唯一事实源，写入只走
//! `Op::SetTrackFrozen`，旧工程缺键读回即"未冻结"，默认工程逐字节不变。
//!
//! ## 五条判据
//!
//! | # | 断言 | 证什么 |
//! | :--- | :--- | :--- |
//! | ① | 契约的 `tracks[*].frozen` 分支形状 ⇔ 模型类型（`boolean`/`null`，可选、非 required） | schema 与模型同形 |
//! | ② | 默认不落盘、带值逐字节往返、归一回 `None` 后夹具字节不变 | 旧工程逐字节不变 |
//! | ③ | 缺 `frozen` 键的旧工程读回即未冻结（`is_frozen() == false`） | 旧工程可读 |
//! | ④ | `SetTrackFrozen` 应用/撤销精确还原，陈旧载荷被拒 | 可撤销、可事后判断 |
//! | ⑤ | `ops.schema.json` 声明 `SetTrackFrozen`，op 信封可序列化往返 | schema 守卫同步 |

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, Op, YebanProjectV1};

/// 仓库根（`<crate>/../../`）。
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

/// 相对仓库根的只读路径。
fn repo_path(rel: &str) -> PathBuf {
    repo_root().join(rel)
}

/// 读契约（**只读**）：本线不改 `schemas/**`。
fn load_schema(rel: &str) -> Value {
    let path = repo_path(rel);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读取 {} 失败: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} 不是合法 JSON: {error}", path.display()))
}

/// `tracks[*]` 的 `frozen` 分支：`tracks` 是 `BTreeMap`，元素 schema 住在
/// `additionalProperties`（见 `schemas/project.schema.json`）。
fn frozen_spec(schema: &Value) -> &Value {
    schema
        .pointer("/properties/tracks/additionalProperties/properties/frozen")
        .expect("契约里必须存在 tracks[*].frozen 分支（T-FIX-2005087 引入）")
}

/// `tracks[*]` 对象的 `required`（frozen 绝不能在里面，ADR-0001 D43）。
fn track_required(schema: &Value) -> Vec<String> {
    schema
        .pointer("/properties/tracks/additionalProperties/required")
        .and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// 第一条**可冻结**的轨：`filled_project` 的键序可能把主总线排在最前，
/// 而 `SetTrackFrozen` 明确拒绝主总线（它是输出，不是可冻结的源）。
/// 判据要验证的是普通轨道的冻结/撤销，因此跳过主总线与 nil id。
fn first_freezable_track_id(project: &YebanProjectV1) -> EntityId {
    *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id && !id.is_nil())
        .expect("夹具至少有一条非主总线轨道")
}

/// ① 契约分支形状 ⇔ 模型类型。
#[test]
fn frozen_branch_shape_matches_the_model_type() {
    let schema = load_schema("schemas/project.schema.json");
    let branch = frozen_spec(&schema);
    let object = branch.as_object().expect("frozen 分支必须是对象");
    // 只认本判据覆盖的关键字（与 schema_sampler_branch.rs 同口径）：
    // 出现 `enum` / `pattern` / `$ref` / `oneOf` 等 ⇒ 当场红，逼作者显式扩展。
    for keyword in object.keys() {
        assert!(
            matches!(keyword.as_str(), "type" | "description"),
            "frozen 分支出现本判据不支持的关键字 `{keyword}` —— 请显式扩展本判据"
        );
    }
    let types: Vec<&str> = object
        .get("type")
        .and_then(Value::as_array)
        .expect("frozen 分支必须有 type 数组")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        types,
        vec!["boolean", "null"],
        "frozen 分支的 type 必须是 [boolean, null]（Option<bool> 的 serde 形状）"
    );
    assert!(
        !track_required(&schema).contains(&"frozen".to_owned()),
        "frozen 是 D43 语义可选字段，绝不能进 tracks[*] 的 required"
    );
    // 由契约声明推导的接受/拒收（与模型 serde 行为同口径）。
    for (instance, ok) in [
        (json!(true), true),
        (json!(false), true),
        (Value::Null, true),
        (json!(1), false),
        (json!("frozen"), false),
    ] {
        let accepted = match object.get("type") {
            Some(Value::Array(types)) => types.iter().any(|type_name| {
                type_name.as_str()
                    == Some(match &instance {
                        Value::Null => "null",
                        Value::Bool(_) => "boolean",
                        Value::Number(_) => "number",
                        Value::String(_) => "string",
                        Value::Array(_) => "array",
                        Value::Object(_) => "object",
                    })
            }),
            _ => false,
        };
        assert_eq!(
            accepted, ok,
            "契约对实例 `{instance}` 的接受与否与模型类型不符"
        );
    }
}

/// ② 默认不落盘、带值逐字节往返、归一回 `None` 后夹具字节不变。
#[test]
fn frozen_is_absent_by_default_and_round_trips_verbatim() {
    // ① 默认：键**消失**（`skip_serializing_if`），不是写成 `null`。
    let default_track =
        serde_json::to_value(yeban_model::TrackV3::default()).expect("序列化默认音轨");
    assert!(
        default_track.get("frozen").is_none(),
        "默认音轨不得写出 `frozen` 键（`None` ⇒ `skip_serializing_if`）: {default_track}"
    );
    // ② 把字段显式设回 `None` ⇒ 整份夹具工程逐字节不变。
    let lead = first_freezable_track_id(&filled_project());
    let mut without = filled_project();
    without
        .track_mut(&lead)
        .expect("夹具的第一条轨必须在")
        .frozen = None;
    assert_eq!(
        serde_json::to_string(&without).expect("序列化"),
        serde_json::to_string(&filled_project()).expect("序列化"),
        "`frozen = None` 不得移动既有夹具工程的任何一个字节"
    );
    // ③ 带值：往返逐字节稳定。
    let mut project = filled_project();
    project.track_mut(&lead).expect("第一条轨在").frozen = Some(true);
    assert_eq!(project.validate(), Ok(()), "冻结态不得破坏工程合法性");
    let first = serde_json::to_string_pretty(&project).expect("序列化");
    let back: YebanProjectV1 = serde_json::from_str(&first).expect("读回");
    assert_eq!(back, project, "frozen = true 往返后必须逐字段相等");
    assert_eq!(
        serde_json::to_string_pretty(&back).expect("再序列化"),
        first,
        "frozen = true 往返必须**逐字节**相同"
    );
    assert_eq!(
        back.track(&lead).expect("第一条轨在").frozen,
        Some(true),
        "读回的 frozen 必须是 Some(true)"
    );
    // ④ 解冻归一到 `None` ⇒ 字节回到默认形状。
    let mut thawed = back;
    thawed.track_mut(&lead).expect("第一条轨在").frozen = None;
    assert_eq!(
        serde_json::to_string(&thawed).expect("序列化"),
        serde_json::to_string(&filled_project()).expect("序列化"),
        "解冻（frozen = None）之后工程字节必须回到默认形状"
    );
}

/// ③ 缺 `frozen` 键的旧工程读回即未冻结。
#[test]
fn old_project_without_frozen_key_reads_as_unfrozen() {
    let mut document = serde_json::to_value(filled_project()).expect("夹具序列化");
    // 模拟旧工程：删掉全部音轨上所有后加的 `Option` 键（`frozen` 只是其中之一），
    // 其余内容原样保留 —— 这样的文件必须读成功，且每条轨都读回未冻结。
    let optional_keys = [
        "delay_samples",
        "invert_polarity",
        "tune_offset_cents",
        "armed",
        "folder_id",
        "color",
        "sampler",
        "preset",
        "lane_chains",
        "frozen",
    ];
    let tracks = document
        .get_mut("tracks")
        .and_then(Value::as_object_mut)
        .expect("工程必须有 tracks");
    for (_, track) in tracks.iter_mut() {
        let object = track.as_object_mut().expect("音轨是对象");
        for key in optional_keys {
            object.remove(key);
        }
    }
    let back: YebanProjectV1 =
        serde_json::from_value(document).expect("缺 frozen 键的旧工程必须读成功");
    for (id, track) in &back.tracks {
        assert!(
            !track.is_frozen(),
            "旧工程的音轨 {id} 必须读回未冻结（缺键 ⇒ None ⇒ false）"
        );
    }
}

/// ④ `SetTrackFrozen` 应用/撤销精确还原，陈旧载荷被拒。
#[test]
fn set_track_frozen_applies_and_inverts_exactly() {
    let lead = first_freezable_track_id(&filled_project());
    let mut project = filled_project();
    assert_ne!(
        lead, project.master_bus_track_id,
        "判据必须冻结一条非主总线轨道"
    );
    assert!(!project.track(&lead).expect("第一条轨在").is_frozen());
    // 守卫不得放宽：同一枚 Op 指向主总线必须继续被拒。
    let master = project.master_bus_track_id;
    assert!(!master.is_nil(), "夹具必须有主总线身份");
    let master_freeze = Op::SetTrackFrozen {
        track_id: master,
        old_frozen: false,
        new_frozen: true,
    };
    assert!(
        master_freeze.apply(&mut project).is_err(),
        "主总线不可冻结的守卫不得因本判据修复而放宽"
    );
    let op = Op::SetTrackFrozen {
        track_id: lead,
        old_frozen: false,
        new_frozen: true,
    };
    op.precondition(&project).expect("前置条件在夹具上成立");
    op.apply(&mut project).expect("冻结应用");
    assert_eq!(
        project.track(&lead).expect("第一条轨在").frozen,
        Some(true),
        "应用后 frozen 必须是 Some(true)"
    );
    assert_eq!(project.validate(), Ok(()));
    // 撤销精确还原：`apply_inverse` 回到 `None`，工程与夹具逐字段相等。
    op.apply_inverse(&mut project).expect("解冻（撤销）");
    assert_eq!(
        project.track(&lead).expect("第一条轨在").frozen,
        None,
        "撤销后 frozen 必须回到 None"
    );
    assert_eq!(project, filled_project(), "撤销后工程必须与夹具逐字段相等");
    // 陈旧载荷被拒：`old_frozen` 与当前解出值不符。
    let stale = Op::SetTrackFrozen {
        track_id: lead,
        old_frozen: true,
        new_frozen: false,
    };
    assert!(
        stale.apply(&mut filled_project()).is_err(),
        "陈旧载荷（old_frozen 与当前值不符）必须被拒"
    );
    // 未知音轨被拒。
    let ghost = Op::SetTrackFrozen {
        track_id: EntityId::new(),
        old_frozen: false,
        new_frozen: true,
    };
    assert!(
        ghost.apply(&mut filled_project()).is_err(),
        "目标音轨不存在必须被拒"
    );
}

/// ⑤ `ops.schema.json` 声明 `SetTrackFrozen`，op 信封可序列化往返。
#[test]
fn ops_schema_declares_set_track_frozen() {
    let schema = load_schema("schemas/ops.schema.json");
    let one_of = schema
        .pointer("/properties/op/oneOf")
        .and_then(Value::as_array)
        .expect("ops.schema.json 的 op.oneOf 必须是数组");
    let found = one_of.iter().any(|branch| {
        branch
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|required| {
                required
                    .iter()
                    .any(|name| name.as_str() == Some("SetTrackFrozen"))
            })
    });
    assert!(
        found,
        "ops.schema.json 的 op.oneOf 必须声明 SetTrackFrozen 分支"
    );
    // op 信封往返：单键对象，键名 == 变体名。
    let op = Op::SetTrackFrozen {
        track_id: first_freezable_track_id(&filled_project()),
        old_frozen: false,
        new_frozen: true,
    };
    let value = serde_json::to_value(&op).expect("op 必须可序列化");
    let object = value.as_object().expect("op 必须是 JSON 对象");
    assert_eq!(object.len(), 1, "op 信封必须恰好有 1 个变体键");
    assert!(
        object.contains_key("SetTrackFrozen"),
        "op 信封的键必须是 SetTrackFrozen"
    );
    let back: Op = serde_json::from_value(value).expect("op 必须可反序列化");
    assert_eq!(back, op, "op 往返后必须相等");
    assert_eq!(back.name(), "SetTrackFrozen");
}
