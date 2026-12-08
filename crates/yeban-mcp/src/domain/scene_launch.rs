//! `yeban_launch_scene` 的领域实现 —— 把一次**场景启动**交给宿主（`#290`）。

use std::str::FromStr as _;

use serde_json::{Map, Value};

use yeban_model::project::{MAX_BPM, MIN_BPM};
use yeban_model::{EntityId, LaunchQuantization, TimeSignature, YebanProjectV1};

use super::error::Fault;

/// 会话内**最多**积压多少条尚未被宿主取走的场景启动请求。
pub const MAX_PENDING_SCENE_LAUNCHES: usize = 64;

/// 一次**已经解析过**的场景启动请求（本 crate 的引擎无关形态）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneLaunchRequest {
    /// 目标场景身份（引擎只把它当读数；解析失败不阻止启动 —— 但本工具要求它**必须**在工程里）。
    pub scene_id: EntityId,
    /// 该场景的 tempo 覆盖（`SceneV3::tempo`）或工程速度（`None` 时）。
    pub tempo_bpm: f64,
    /// 工程配置的量化档（`transport.launch_quantization`）。
    pub quantization: LaunchQuantization,
    /// 工程拍号（引擎快照里没有 ⇒ 由控制面给）。
    pub time_signature: TimeSignature,
}

/// 解析后的场景读数（响应与 `dryRun` 预览**共用同一份**拼装）。
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedScene {
    /// 交给宿主的请求。
    pub request: SceneLaunchRequest,
    /// 场景在 `project.scenes` 里的**投影下标**（`BTreeMap` 迭代顺序；只作读数）。
    pub scene_index: usize,
    /// 场景显示名。
    pub scene_name: String,
    /// tempo 的来源：`"sceneOverride"`（场景自己的覆盖）或 `"project"`（跟随工程）。
    pub tempo_source: &'static str,
}

impl ResolvedScene {
    /// 成功响应 / `dryRun` 预览的 `data`。
    #[must_use]
    pub fn data(&self, queued: bool) -> Value {
        let mut data = Map::new();
        data.insert("queued".to_owned(), Value::from(queued));
        data.insert("applied".to_owned(), Value::from(false));
        data.insert(
            "sceneId".to_owned(),
            Value::from(self.request.scene_id.to_canonical_string()),
        );
        data.insert("sceneIndex".to_owned(), Value::from(self.scene_index));
        data.insert("sceneName".to_owned(), Value::from(self.scene_name.clone()));
        data.insert("tempoBpm".to_owned(), Value::from(self.request.tempo_bpm));
        data.insert("tempoSource".to_owned(), Value::from(self.tempo_source));
        data.insert(
            "quantization".to_owned(),
            serde_json::to_value(self.request.quantization).unwrap_or(Value::Null),
        );
        data.insert(
            "timeSignature".to_owned(),
            serde_json::json!({
                "numerator": self.request.time_signature.numerator,
                "denominator": self.request.time_signature.denominator,
            }),
        );
        data.insert("host".to_owned(), Value::from("in-process"));
        data.insert(
            "note".to_owned(),
            Value::from(
                "已交给宿主；引擎在量化点生效（本响应不代表已生效）。\
                 生效读数见 yeban_query_engine_state 的 engine.sceneLaunchesApplied。",
            ),
        );
        Value::Object(data)
    }
}

/// 从活跃工程解析 `sceneId`。
pub fn resolve(project: &YebanProjectV1, scene_id_text: &str) -> Result<ResolvedScene, Fault> {
    let scene_id = EntityId::from_str(scene_id_text).map_err(|error| {
        fault_json!(invalid_param, format!("`sceneId` 不是合法 ULID: {error}"), "reason": "invalidSceneId",
                "sceneId": scene_id_text,
                "hint": "`sceneId` 是 26 字符 ULID（与 yeban_query_project 的 entities[] 里 kind == \"scene\" 的 id 同形）",)
    })?;
    let Some(scene_index) = project.scenes.keys().position(|id| *id == scene_id) else {
        return Err(fault_json!(entity_not_found, format!(
                "场景 `{scene_id_text}` 不在当前工程里（共 {} 个场景）",
                project.scenes.len()
            ), "reason": "sceneNotFound",
                "sceneId": scene_id_text,
                "sceneCount": project.scenes.len(),
                "hint": "用 yeban_query_project 的 entities[] 读 kind == \"scene\" 的 id；⛔ 本工具不会回落到第一个场景",));
    };
    let scene = project.scenes.get(&scene_id).expect("下标来自同一张表");
    let (tempo_bpm, tempo_source) = match scene.tempo {
        Some(tempo) => (tempo, "sceneOverride"),
        None => (project.bpm, "project"),
    };
    if !tempo_bpm.is_finite() || !(MIN_BPM..=MAX_BPM).contains(&tempo_bpm) {
        return Err(
            fault_json!(out_of_range, format!("场景启动的 tempo 必须在 {MIN_BPM:?}..={MAX_BPM:?} 且有限（实测 {tempo_bpm}）"), "reason": "sceneTempoOutOfRange",
                "sceneId": scene_id_text,
                "tempoBpm": tempo_bpm,),
        );
    }
    Ok(ResolvedScene {
        request: SceneLaunchRequest {
            scene_id,
            tempo_bpm,
            quantization: project.transport.launch_quantization,
            time_signature: project.time_signature,
        },
        scene_index,
        scene_name: scene.name.clone(),
        tempo_source,
    })
}
