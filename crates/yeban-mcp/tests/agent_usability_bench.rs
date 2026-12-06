//! Agent 易用性基准（T-FIX-564）：固定 8 个 MCP 任务，量调用步数 / 字节 / token。
//!
//! 一条命令复跑（`--nocapture` 才看得到表与结构化 JSON）：
//!
//! ```text
//! cargo test -p yeban-mcp --test agent_usability_bench -- --nocapture
//! ```
//!
//! 口径（刻意写死，避免"看着像基准"）：
//!
//! - 每个任务从**已关闭**的会话开始，`yeban_open_project` 也算一步；
//! - 需要身份的任务再走一次 `yeban_query_project` 发现 `trackId` / `clipId` / `noteId`，
//!   ⛔ 不把夹具内部 ID 直接喂给工具（那会把发现成本抹成 0）；
//! - `请求字节` = `tools/call` 的 JSON 请求行长度；`响应字节` = JSON-RPC 响应（含
//!   `result` 或 `error`）的序列化长度；两者相加；
//! - `估算 token` = `ceil((请求字节 + 响应字节) / 4)`，**只是近似**，不是分词器读数；
//! - `首次成功` = 该任务所有调用都没有带内失败；
//! - `恢复步数` = 最终成功之前，最后一次失败之后的工具调用数（正常任务为 0）；
//! - `tools/list` 单列，**不计入** 8 个任务的调用字节。
//!
//! 预算表是按当前实测设的基线（2026-11-26）；后续简化改动只能 ≤ 这条线。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::str::FromStr as _;

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_mcp::tools;
use yeban_model::{CommitGraph, EntityId, YebanProjectV1, samples};

const CELLO_PRESET: &str = "sys:karoryfer-bigcat-cello:cello-warm-hall";
const SFZ_BODY: &str = "<region> sample=*silence key=60 pitch_keycenter=60\n";

/// 每条任务预算：`(任务名, tools/call 上限, 请求+响应字节上限, 估算 token 上限, 恢复步数上限)`。
///
/// 数值来自本文件首次真跑读数；单位见 [`TaskReading`]。改产品行为/简化线若让任一
/// 任务超过这里，判据当场红。
const BUDGETS: &[(&str, usize, usize, usize, usize)] = &[
    // 2026-11-30 合入后复测：open_project/propose_section 响应随批量合入
    // 增长 12_717 -> 15_965 字节（token 估算随之 3_180 -> 3_992），按实测重钉。
    // 2026-11-30 CI 修复复测：Windows 腿实测 16_104 字节（Linux 15_987），
    // 按跨平台实测重钉 16_200 / 4_050。
    // 2026-11-30 CI 第五轮：macOS 腿实测「绑 SFZ 音源」11_273 字节，
    // 预算表整体留跨平台余量重钉（临时路径长度随平台变化）。
    // 2026-12-04 复测：`open_project` 响应从 16,535 增至 18,387（+1,852），拆分为：
    //   +1,579 = structuredContent 由 148 字节紧凑摘要变为完整 data（1,727）
    //            —— T-FIX-2004876 为兼容标准 MCP 客户端，探索型工具必须全量回传；
    //   +273   = seed 回执 497 -> 770（seedClips/seedTracks 的 trackId/clipId/
    //            placementId 身份，T-FIX-2004870，调用方免二次 query 直接寻址）。
    // `propose_section` 响应 14,227 字节未变；两条增长都是 ID/计数，无描述可压缩。
    // 这两项是 open/query 的强制契约，因此**所有**调用 open/query 的任务都同比变长；
    // 判据在首个超预算任务就短路，任务报告只看到「新建工程并生成段落」，实际后续
    // 任务的红是同一根因。各行按 2026-12-04 实测 + 原行绝对余量重钉（保留原强度），
    // 调用数 / 恢复步数一律未动；生成鼓型仍远低于原预算，不改。
    // 首轮 trace 实测：18,387 / 14,151 / 14,992 / 23,936 / 15,884 / 25,479 / 13,431 / 15,736；
    // 重跑有 ±2 字节抖动，各行保留原绝对余量吸收。
    // 2026-12-06 复测（T-FIX-2012551）：macOS 腿实测 18,607 > 预算 18,550（超 57）；
    // Linux 同基线复测 18,393，与 2026-12-04 的 18,387 仅差 6 字节抖动。根因不是新增
    // 字段——工程临时路径在该任务计数中共出现 5 处：TMPDIR 加长 101 字节实测总字节
    // +505（5×101）；macOS $TMPDIR 比 /tmp 长约 43 字节，5×43 ≈ 215 > 原 163 字节余量。
    // 按跨平台实测最大值 + 原绝对余量重钉：18,607+163=18,770，token 4,652+53=4,705。
    // 其余各行余量 ≥299 字节，均大于约 214 字节跨平台差，不动。
    ("新建工程并生成段落", 2, 18_770, 4_705, 0),
    ("改已有音符", 3, 14_550, 3_650, 0),
    ("批量静音/调音", 3, 15_450, 3_860, 0),
    ("套预制", 4, 25_400, 6_350, 0),
    ("绑 SFZ 音源", 4, 16_450, 4_110, 0),
    ("生成鼓型", 2, 273_600, 68_400, 0),
    ("渲染并保存", 3, 14_100, 3_525, 0),
    ("错误恢复", 4, 16_300, 4_070, 1),
];

/// 全部任务合计预算。
const TOTAL_CALL_BUDGET: usize = 25;
const TOTAL_BYTE_BUDGET: usize = 353_560;
const TOTAL_TOKEN_BUDGET: usize = 88_407;

/// 一个任务的读数；字段名与单位直接进 JSON / 表。
#[derive(Clone, Debug)]
struct TaskReading {
    task: &'static str,
    calls: usize,
    request_bytes: usize,
    response_bytes: usize,
    token_estimate: usize,
    first_try_success: bool,
    recovery_steps: usize,
    final_state_ok: bool,
}

impl TaskReading {
    fn total_bytes(&self) -> usize {
        self.request_bytes + self.response_bytes
    }

    fn json(&self) -> Value {
        json!({
            "task": self.task,
            "calls": self.calls,
            "requestBytes": self.request_bytes,
            "responseBytes": self.response_bytes,
            "totalBytes": self.total_bytes(),
            "estimatedTokens": self.token_estimate,
            "tokenEstimateRule": "bytes/4 (approx, not a tokenizer)",
            "firstTrySuccess": self.first_try_success,
            "recoverySteps": self.recovery_steps,
            "finalStateOk": self.final_state_ok,
        })
    }
}

/// 一次任务的调用计数器。
struct Bench {
    task: &'static str,
    calls: usize,
    request_bytes: usize,
    response_bytes: usize,
    failures: usize,
    last_failure_at: Option<usize>,
}

impl Bench {
    fn new(task: &'static str) -> Self {
        Self {
            task,
            calls: 0,
            request_bytes: 0,
            response_bytes: 0,
            failures: 0,
            last_failure_at: None,
        }
    }

    /// 发一次 `tools/call`，把请求/响应字节计入本任务。
    fn call(
        &mut self,
        dispatcher: &mut Dispatcher,
        auth: &str,
        tool: &str,
        arguments: Value,
    ) -> Value {
        self.calls += 1;
        let line = json!({
            "jsonrpc": "2.0",
            "id": "bench",
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        })
        .to_string();
        self.request_bytes += line.len();

        let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
        let response = outcome.response.unwrap_or_else(|| {
            panic!("{}: `{tool}` 必须有 JSON-RPC 响应", self.task);
        });
        let response_bytes = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": "bench",
            "result": response.result,
            "error": response.error,
        }))
        .expect("响应可序列化")
        .len();
        self.response_bytes += response_bytes;

        match (response.result, response.error) {
            (Some(result), None) => {
                if result["status"] == "error" {
                    self.failures += 1;
                    self.last_failure_at = Some(self.calls);
                }
                result
            }
            (None, Some(error)) => {
                self.failures += 1;
                self.last_failure_at = Some(self.calls);
                panic!("{}: `{tool}` JSON-RPC 层错误: {error:?}", self.task);
            }
            other => panic!("{}: result/error 必须恰好一个: {other:?}", self.task),
        }
    }

    fn finish(self, final_state_ok: bool) -> TaskReading {
        let recovery_steps = if final_state_ok {
            self.last_failure_at
                .map_or(0, |failure_at| self.calls - failure_at)
        } else {
            0
        };
        TaskReading {
            task: self.task,
            calls: self.calls,
            request_bytes: self.request_bytes,
            response_bytes: self.response_bytes,
            token_estimate: (self.request_bytes + self.response_bytes).div_ceil(4),
            first_try_success: self.failures == 0,
            recovery_steps,
            final_state_ok,
        }
    }
}

/// 固定临时目录（路径长度稳定 ⇒ 字节读数可重复）；测试开头清理，`Drop` 再清。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join("yeban-mcp-agent-bench");
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("清理旧基准目录");
        }
        fs::create_dir_all(&dir).expect("建基准目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn write_fixture(&self, name: &str, project: &YebanProjectV1) -> PathBuf {
        let history = serde_json::to_vec(&CommitGraph::new()).expect("空图谱 JSON");
        // 工程引用了音频资产时，容器必须带真实字节：保存守卫要求元数据与
        // CAS 字节两边都在，缺字节的容器打开后一保存就被响亮拒绝。
        let assets: BTreeMap<_, _> = samples::filled_project_assets()
            .into_iter()
            .filter(|(hash, _)| project.assets.contains_key(hash))
            .collect();
        let bytes = yeban_model::container::write_project_container(project, &history, &assets)
            .expect("写真容器");
        let path = self.join(name);
        fs::write(&path, bytes).expect("写夹具工程");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

fn active_project(dispatcher: &Dispatcher) -> &YebanProjectV1 {
    dispatcher.domain().active_project().expect("活跃工程")
}

fn object_entries<'a>(value: &'a Value, key: &str) -> Vec<(String, &'a Value)> {
    value[key]
        .as_object()
        .unwrap_or_else(|| panic!("`{key}` 必须是对象映射: {value}"))
        .iter()
        .map(|(id, entry)| (id.clone(), entry))
        .collect()
}

struct Discovered {
    /// 非主总线的音轨 `(id, name, kind)`。
    tracks: Vec<(String, String, String)>,
    /// 第一条 MIDI 片段的 `(clipId, noteId, startTick)`。
    first_midi_note: (String, String, u64),
    /// 片段所在的音轨（从 `tracks[].clips` 的摆放反查；找不到则取第一条 MIDI 轨）。
    note_track: String,
}

/// 一次 `yeban_query_project` 发现本任务要用的身份。
fn discover(bench: &mut Bench, dispatcher: &mut Dispatcher, auth: &str) -> Discovered {
    let view = bench.call(
        dispatcher,
        auth,
        "yeban_query_project",
        json!({"fields": ["tracks", "clip_pool.full"]}),
    );
    assert_eq!(view["status"], "success", "发现调用必须成功: {view}");
    let project = &view["data"]["project"];

    let mut tracks = Vec::new();
    for (id, track) in object_entries(project, "tracks") {
        if track["kind"] == "Master" {
            continue;
        }
        tracks.push((
            id,
            track["name"].as_str().unwrap_or_default().to_owned(),
            track["kind"].as_str().unwrap_or_default().to_owned(),
        ));
    }

    let mut first_midi: Option<(String, String, u64, Option<String>)> = None;
    for (clip_id, clip) in object_entries(project, "clip_pool") {
        let Some(notes) = clip["content"]["Midi"]["notes"].as_object() else {
            continue;
        };
        let Some((note_id, note)) = notes.iter().next() else {
            continue;
        };
        let start = note["start_tick"].as_u64().unwrap_or(0);

        // 哪条轨的 `clips` 摆放引用了这个片段？
        let placement_track = tracks.iter().find_map(|(track_id, _, _)| {
            let track = &project["tracks"][track_id];
            let clips = track["clips"].as_object()?;
            clips
                .values()
                .any(|placement| placement["clip_id"] == clip_id.as_str())
                .then(|| track_id.clone())
        });
        first_midi = Some((clip_id, note_id.clone(), start, placement_track));
        break;
    }

    let (clip_id, note_id, start_tick, placement_track) =
        first_midi.expect("filled_project 必须至少有一条带音符的 MIDI 片段");
    let note_track = placement_track.unwrap_or_else(|| {
        tracks
            .iter()
            .find(|(_, _, kind)| kind == "Midi")
            .map(|(id, _, _)| id.clone())
            .expect("至少有一条 MIDI 轨")
    });

    Discovered {
        tracks,
        first_midi_note: (clip_id, note_id, start_tick),
        note_track,
    }
}

fn require_success(value: &Value, context: &str) {
    assert_eq!(value["status"], "success", "{context}: {value}");
}

fn first_midi_track(discovered: &Discovered) -> String {
    discovered
        .tracks
        .iter()
        .find(|(_, _, kind)| kind == "Midi")
        .map(|(id, _, _)| id.clone())
        .expect("至少有一条 MIDI 轨")
}

fn track_named(discovered: &Discovered, name: &str) -> String {
    discovered
        .tracks
        .iter()
        .find(|(_, candidate, _)| candidate == name)
        .map(|(id, _, _)| id.clone())
        .unwrap_or_else(|| first_midi_track(discovered))
}

// ---------------------------------------------------------------------------
// 8 个固定任务
// ---------------------------------------------------------------------------

fn task_new_project_section(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("新建工程并生成段落");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.join("new-project.yeban");

    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "Agent Bench",
            "bpm": 120,
        }),
    );
    require_success(&opened, "新建工程");

    let proposed = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_propose_section",
        json!({
            "sectionName": "Chorus",
            "stylePreset": "pop",
            "materialSource": "theory",
            "bars": 2,
            "autoMerge": true,
        }),
    );
    require_success(&proposed, "生成段落");
    assert_eq!(proposed["data"]["autoMerged"], true, "{proposed}");

    let project = active_project(&dispatcher);
    let final_ok = project.title == "Agent Bench"
        && !project.sections.is_empty()
        && project
            .tracks
            .values()
            .any(|track| track.kind == yeban_model::TrackKind::Midi);
    bench.finish(final_ok)
}

fn task_edit_note(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("改已有音符");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("edit-note.yeban", &samples::filled_project());
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let discovered = discover(&mut bench, &mut dispatcher, &auth);
    let (clip_id, note_id, start_tick) = &discovered.first_midi_note;
    let track = &discovered.note_track;

    let edited = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{"kind": "move", "noteId": note_id, "deltaTick": 120, "deltaPitch": 2}],
        }),
    );
    require_success(&edited, "改音符");
    assert_eq!(edited["data"]["autoMerged"], true, "{edited}");

    let note = &active_project(&dispatcher).clip_pool
        [&EntityId::from_str(clip_id).expect("clip id")]
        .content
        .notes()
        .expect("MIDI 片段")[&EntityId::from_str(note_id).expect("note id")];
    let final_ok = note.start_tick == start_tick + 120;
    bench.finish(final_ok)
}

fn task_bulk_mix(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("批量静音/调音");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("bulk-mix.yeban", &samples::filled_project());
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let discovered = discover(&mut bench, &mut dispatcher, &auth);
    let track_a = &discovered.tracks[0].0;
    let track_b = &discovered.tracks[1].0;

    let edited = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track_a,
            "autoMerge": true,
            "ops": [
                {"kind": "setTrackMute", "trackId": track_a, "value": true},
                {"kind": "setTrackMute", "trackId": track_b, "value": true},
                {"kind": "setTrackTune", "trackId": track_a, "tuneCents": -12.0},
                {"kind": "setTrackTune", "trackId": track_b, "tuneCents": 12.0}
            ],
        }),
    );
    require_success(&edited, "批量改混音");
    assert_eq!(edited["data"]["autoMerged"], true, "{edited}");

    let project = active_project(&dispatcher);
    let first = &project.tracks[&EntityId::from_str(track_a).expect("track a")];
    let second = &project.tracks[&EntityId::from_str(track_b).expect("track b")];
    let final_ok = first.mute
        && second.mute
        && first.tune_offset_cents == Some(-12.0)
        && second.tune_offset_cents == Some(12.0);
    bench.finish(final_ok)
}

fn task_apply_preset(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("套预制");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("apply-preset.yeban", &samples::filled_project());
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let discovered = discover(&mut bench, &mut dispatcher, &auth);
    let bass = track_named(&discovered, "Bass");

    let listed = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_list_presets",
        json!({"kind": "system"}),
    );
    require_success(&listed, "列预制");
    assert!(
        listed["data"]["presets"]
            .as_array()
            .is_some_and(|presets| presets.iter().any(|preset| preset["id"] == CELLO_PRESET)),
        "系统预制表里必须有 {CELLO_PRESET}: {listed}"
    );

    let applied = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_apply_preset",
        json!({
            "trackId": bass,
            "presetId": CELLO_PRESET,
            "categories": ["strip", "effects"],
            "autoMerge": true,
        }),
    );
    require_success(&applied, "应用预制");
    assert_eq!(applied["data"]["autoMerged"], true, "{applied}");

    let track = &active_project(&dispatcher).tracks[&EntityId::from_str(&bass).expect("bass")];
    let final_ok = track
        .preset
        .as_ref()
        .and_then(|preset| preset.preset_id.as_deref())
        == Some(CELLO_PRESET);
    bench.finish(final_ok)
}

fn task_bind_sfz(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("绑 SFZ 音源");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("bind-sfz.yeban", &samples::filled_project());
    let sfz = scratch.join("one-region.sfz");
    fs::write(&sfz, SFZ_BODY).expect("写 SFZ");
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let discovered = discover(&mut bench, &mut dispatcher, &auth);
    let track = first_midi_track(&discovered);

    let loaded = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_load_sfz",
        json!({"path": sfz.display().to_string()}),
    );
    require_success(&loaded, "装载 SFZ");
    assert!(
        loaded["data"]["regions"].as_u64().unwrap_or(0) > 0,
        "单区域 SFZ 必须读到区域: {loaded}"
    );

    let bound = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "autoMerge": true,
            "ops": [{"kind": "setTrackSampler", "trackId": track, "sampler": sfz.display().to_string()}],
        }),
    );
    require_success(&bound, "绑采样器");
    assert_eq!(bound["data"]["autoMerged"], true, "{bound}");

    let track = &active_project(&dispatcher).tracks[&EntityId::from_str(&track).expect("track")];
    let final_ok = track
        .sampler
        .as_ref()
        .is_some_and(|sampler| sampler.path.ends_with("one-region.sfz"));
    bench.finish(final_ok)
}

fn task_generate_drums(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("生成鼓型");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("drums.yeban", &samples::filled_project());
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let tracks_before: BTreeSet<EntityId> =
        active_project(&dispatcher).tracks.keys().copied().collect();

    let generated = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({"style": "trap", "bars": 2, "seed": 7, "autoMerge": true}),
    );
    require_success(&generated, "生成鼓型");
    assert_eq!(generated["data"]["autoMerged"], true, "{generated}");

    let project = active_project(&dispatcher);
    let new_track = project
        .tracks
        .iter()
        .find(|(id, _)| !tracks_before.contains(id))
        .map(|(_, track)| track);
    let final_ok = new_track.is_some_and(|track| {
        track.clips.values().any(|placement| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .and_then(|clip| clip.content.notes())
                .is_some_and(|notes| !notes.is_empty())
        })
    });
    bench.finish(final_ok)
}

fn task_render_save(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("渲染并保存");
    let (mut dispatcher, auth) = dispatcher();
    let project_path = scratch.write_fixture("render-save.yeban", &samples::filled_project());
    let wav = scratch.join("master.wav");
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project_path.display().to_string()}),
    );
    require_success(&opened, "打开工程");

    let rendered = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48_000, "path": wav.display().to_string()}),
    );
    require_success(&rendered, "渲染母带");

    let saved = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_save_project",
        json!({"force": true}),
    );
    require_success(&saved, "保存工程");

    let wav_bytes = fs::metadata(&wav).map(|meta| meta.len()).unwrap_or(0);
    let project_bytes = fs::metadata(&project_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let final_ok = wav_bytes > 44 && project_bytes > 0;
    bench.finish(final_ok)
}

fn task_error_recovery(scratch: &Scratch) -> TaskReading {
    let mut bench = Bench::new("错误恢复");
    let (mut dispatcher, auth) = dispatcher();
    let path = scratch.write_fixture("error-recovery.yeban", &samples::filled_project());
    let opened = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": path.display().to_string()}),
    );
    require_success(&opened, "打开工程");
    let discovered = discover(&mut bench, &mut dispatcher, &auth);
    let (clip_id, note_id, start_tick) = &discovered.first_midi_note;
    let track = &discovered.note_track;

    let bad = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip_id,
            "ops": [{"kind": "move", "noteId": note_id, "deltaTick": "120", "deltaPitch": 0}],
        }),
    );
    assert_eq!(bad["status"], "error", "错参数必须先失败: {bad}");
    assert_eq!(
        bad["error"]["code"], "INVALID_PARAMETER_RANGE",
        "错参数的契约码: {bad}"
    );

    let fixed = bench.call(
        &mut dispatcher,
        &auth,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "clipId": clip_id,
            "autoMerge": true,
            "ops": [{"kind": "move", "noteId": note_id, "deltaTick": 120, "deltaPitch": 0}],
        }),
    );
    require_success(&fixed, "修正后重试");
    assert_eq!(fixed["data"]["autoMerged"], true, "{fixed}");

    let note = &active_project(&dispatcher).clip_pool
        [&EntityId::from_str(clip_id).expect("clip id")]
        .content
        .notes()
        .expect("MIDI 片段")[&EntityId::from_str(note_id).expect("note id")];
    let final_ok = note.start_tick == start_tick + 120;
    bench.finish(final_ok)
}

// ---------------------------------------------------------------------------
// tools/list 单列成本 + 主判据
// ---------------------------------------------------------------------------

/// `tools/list` 的成本（不计入 8 个任务）。
fn tools_list_cost(dispatcher: &mut Dispatcher, auth: &str) -> (usize, usize, usize, usize) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "list",
        "method": "tools/list",
        "params": {},
    })
    .to_string();
    let request_bytes = line.len();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("tools/list 响应");
    let response_bytes = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": "list",
        "result": response.result,
        "error": response.error,
    }))
    .expect("响应可序列化")
    .len();
    let tokens = (request_bytes + response_bytes).div_ceil(4);
    (1, request_bytes, response_bytes, tokens)
}

fn assert_budget(reading: &TaskReading) {
    let (_, calls, bytes, tokens, recovery) = BUDGETS
        .iter()
        .find(|(name, _, _, _, _)| *name == reading.task)
        .unwrap_or_else(|| panic!("预算表缺任务 `{}`", reading.task));
    assert!(
        reading.calls <= *calls,
        "{}: tools/call {} > 预算 {calls}",
        reading.task,
        reading.calls
    );
    assert!(
        reading.total_bytes() <= *bytes,
        "{}: bytes {} > 预算 {bytes}",
        reading.task,
        reading.total_bytes()
    );
    assert!(
        reading.token_estimate <= *tokens,
        "{}: tokens {} > 预算 {tokens}",
        reading.task,
        reading.token_estimate
    );
    assert!(
        reading.recovery_steps <= *recovery,
        "{}: recovery {} > 预算 {recovery}",
        reading.task,
        reading.recovery_steps
    );
    assert!(reading.final_state_ok, "{}: 最终状态不正确", reading.task);
}

#[test]
fn fixed_task_set_reports_calls_bytes_tokens_and_recovery() {
    let scratch = Scratch::new();
    let tasks: Vec<TaskReading> = vec![
        task_new_project_section(&scratch),
        task_edit_note(&scratch),
        task_bulk_mix(&scratch),
        task_apply_preset(&scratch),
        task_bind_sfz(&scratch),
        task_generate_drums(&scratch),
        task_render_save(&scratch),
        task_error_recovery(&scratch),
    ];

    let total_calls: usize = tasks.iter().map(|task| task.calls).sum();
    let total_bytes: usize = tasks.iter().map(TaskReading::total_bytes).sum();
    let total_tokens: usize = tasks.iter().map(|task| task.token_estimate).sum();
    assert!(
        total_calls <= TOTAL_CALL_BUDGET,
        "总调用 {total_calls} > 预算 {TOTAL_CALL_BUDGET}"
    );
    assert!(
        total_bytes <= TOTAL_BYTE_BUDGET,
        "总字节 {total_bytes} > 预算 {TOTAL_BYTE_BUDGET}"
    );
    assert!(
        total_tokens <= TOTAL_TOKEN_BUDGET,
        "总 token {total_tokens} > 预算 {TOTAL_TOKEN_BUDGET}"
    );
    for task in &tasks {
        assert_budget(task);
    }
    let recovery = tasks
        .iter()
        .find(|task| task.task == "错误恢复")
        .expect("固定任务集必须有错误恢复");
    assert!(!recovery.first_try_success, "错误恢复必须先注入一次失败");
    assert_eq!(recovery.recovery_steps, 1, "错参数后应恰好用一步修正");

    let (mut dispatcher, auth) = dispatcher();
    let (list_calls, list_request, list_response, list_tokens) =
        tools_list_cost(&mut dispatcher, &auth);

    let json = json!({
        "baseline": "2026-11-26",
        "unit": {
            "calls": "tools/call count",
            "bytes": "UTF-8 JSON request + response bytes",
            "tokens": "bytes/4 (approx)",
        },
        "tasks": tasks.iter().map(TaskReading::json).collect::<Vec<_>>(),
        "total": {
            "calls": total_calls,
            "bytes": total_bytes,
            "estimatedTokens": total_tokens,
        },
        "toolCount": tools::TOOLS.len(),
        "budget": BUDGETS
            .iter()
            .map(|(task, calls, bytes, tokens, recovery)| json!({
                "task": task,
                "maxCalls": calls,
                "maxBytes": bytes,
                "maxEstimatedTokens": tokens,
                "maxRecoverySteps": recovery,
            }))
            .collect::<Vec<_>>(),
        "totalBudget": {
            "maxCalls": TOTAL_CALL_BUDGET,
            "maxBytes": TOTAL_BYTE_BUDGET,
            "maxEstimatedTokens": TOTAL_TOKEN_BUDGET,
        },
        "toolsList": {
            "calls": list_calls,
            "requestBytes": list_request,
            "responseBytes": list_response,
            "estimatedTokens": list_tokens,
        },
    });
    println!("BENCH_JSON {}", serde_json::to_string(&json).expect("JSON"));

    println!("task\tcalls\treq_B\tresp_B\ttotal_B\ttokens\tfirst_ok\trecover\tfinal_ok");
    for task in &tasks {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            task.task,
            task.calls,
            task.request_bytes,
            task.response_bytes,
            task.total_bytes(),
            task.token_estimate,
            if task.first_try_success { "yes" } else { "no" },
            task.recovery_steps,
            if task.final_state_ok { "yes" } else { "no" }
        );
    }
    println!(
        "tools/list (single, not in task total)\t{}\t{}\t{}\t{}\t{}\tyes\t0\tyes",
        list_calls,
        list_request,
        list_response,
        list_request + list_response,
        list_tokens
    );
    println!(
        "TOTAL (8 tasks)\t{}\t\t\t{}\t{}",
        total_calls, total_bytes, total_tokens
    );
}
