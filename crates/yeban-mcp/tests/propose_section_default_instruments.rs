//! T-FIX-654：`yeban_propose_section` 生成的段落音轨必须带可发声的默认音源。
//!
//! 三条验收判据（量什么、单位、阈值）：
//! 1. 生成段落**非静默**：理论材料源 + 鼓 + 旋律生成后，`render_master` 的母带 WAV
//!    峰值（满刻度线性）> 0.01，且每条生成轨都在 `data.sources[]` 里、排程音符数 > 0、
//!    逐源峰值 > 0；
//! 2. 鼓轨是**鼓机、不是普通合成器**：合并后工程里鼓轨设备的五键映射完整
//!    （`incomplete_drum_note_map` 为 `None`）、键位逐字是 GM 打击乐键位
//!    （36/38/42/46/39 + ride 51），且设备**不带**合成器音源识别键；
//!    引擎侧同一结论由 `yeban-engine` 的
//!    `default_drum_device_is_recognised_as_a_drum_machine`
//!    （`DrumsParams::from_devices` 直认）钉住；
//! 3. 复用已有音源的轨**不重复装设备**；复用无音源的轨**补默认设备**（不是警告了事）。
//!
//! ⚠ 渲染层**分不清**鼓机与合成器：`sources[].kind` 对两者都是 `engine-instrument`
//! （鼓机是引擎轨渲染的一部分，不是独立源种类）⇒ 鼓机识别的证据在模型/引擎层
//! （判据 2），渲染层只证明"可闻"（判据 1）。
//!
//! 红控制（手工，见回执）：临时删掉装配相位 4b' 的设备插入 ⇒ 判据 1 变红
//! （母带峰值 0、生成轨不在 `sources[]` 里）；恢复 ⇒ 变绿。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::section_build::{PlanOptions, plan_with_options, preset_parts};
use yeban_mcp::output_schema::{for_tool, validate_complete};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::builtin_instrument::{BUILTIN_INSTRUMENT_PARAMS, is_synth_source_param};
use yeban_model::drums::{DRUM_GM_KEYS, incomplete_drum_note_map};
use yeban_model::project::DeviceDefinition;
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, Op, TrackKind, TrackV3};
use yeban_theory::{DrumKitSetup, factory_drum_style, kit_setup};

/// 夹具：4/4、`pop`（三和弦 ⇒ 3 个和声声部 + 鼓 + 旋律 = 5 条生成轨）。
const STYLE: &str = "pop";
/// 夹具小节数（2 小节 @120 BPM 4/4 ⇒ 4 秒 ⇒ 192_000 帧 @48 kHz）。
const BARS: u64 = 2;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-t-fix-654-{tag}-{nanos}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 一个**空**的分发器：工程只能经 `yeban_open_project` 建出来。
fn fresh_dispatcher() -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    (dispatcher, auth)
}

/// 走真实 `tools/call` 管线；工具路径上不允许 JSON-RPC 层错误。
fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t-fix-654",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert!(
        response.error.is_none(),
        "{name} 不该有 JSON-RPC 层错误: {:?}",
        response.error
    );
    response.result.expect("必须有 result")
}

/// `yeban_open_project` 建一个只有种子轨的空工程（种子片段是空的，不发声）。
fn open_fresh(dispatcher: &mut Dispatcher, auth: &str, path: &Path, track_count: u64) -> Value {
    let created = call(
        dispatcher,
        auth,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": "T-FIX-654 acceptance",
            "bpm": 120.0,
            "timeSignature": "4/4",
            "seed": {"trackCount": track_count, "clipName": "Seed", "notes": []},
        }),
    );
    assert_eq!(created["status"], "success", "建工程必须成功: {created}");
    assert_eq!(created["data"]["created"], true, "{created}");
    created
}

/// `yeban_query_project` 的**稀疏顶层视图**（`fields` 缺省），再显式补回全量片段池。
fn query_project(dispatcher: &mut Dispatcher, auth: &str) -> Value {
    let response = call(dispatcher, auth, "yeban_query_project", json!({}));
    assert_eq!(response["status"], "success", "{response}");
    let mut project = response["data"]["project"].clone();
    let full = call(
        dispatcher,
        auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    assert_eq!(full["status"], "success", "{full}");
    project["clip_pool"] = full["data"]["project"]["clip_pool"].clone();
    project
}

/// 从 `yeban_query_project` 的顶层视图里按名字找一条音轨身份。
fn track_named(project: &Value, name: &str) -> String {
    project["tracks"]
        .as_object()
        .unwrap_or_else(|| panic!("工程必须有 tracks: {project}"))
        .iter()
        .find_map(|(id, track)| (track["name"] == name).then(|| id.clone()))
        .unwrap_or_else(|| panic!("找不到音轨 {name}: {project}"))
}

/// `yeban_render_master` → 落盘 WAV；返回响应。
fn render_master(dispatcher: &mut Dispatcher, auth: &str, path: &Path, label: &str) -> Value {
    let response = call(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": 48_000,
            "path": path.display().to_string(),
        }),
    );
    assert_eq!(response["status"], "success", "{label}: {response}");
    response
}

/// 读 24-bit PCM WAV → `(交织样本, 声道数)`（独立解码器，⛔ 不用生产写入器的读数）。
fn read_master(path: &Path) -> (Vec<f32>, usize) {
    let bytes = fs::read(path).expect("读母带");
    let parsed = yeban_render::rf64::parse_container(&bytes).expect("母带必须是合法容器");
    let samples: Vec<f32> = bytes[parsed.data.clone()]
        .as_chunks::<3>()
        .0
        .iter()
        .map(|chunk| {
            let raw =
                i32::from(chunk[0]) | (i32::from(chunk[1]) << 8) | (i32::from(chunk[2]) << 16);
            let signed = (raw << 8) >> 8;
            #[allow(clippy::cast_precision_loss)]
            let value = signed as f32 / 8_388_608.0;
            value
        })
        .collect();
    (samples, usize::from(parsed.format.channels))
}

/// 交错样本的峰值（线性满刻度；1.0 = 0 dBFS）。
fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0f32, |acc, sample| acc.max(sample.abs()))
}

/// 找一个源报告（按路由节点身份）。
fn source_of<'a>(render: &'a Value, track_id: &str) -> &'a Value {
    render["data"]["sources"]
        .as_array()
        .unwrap_or_else(|| panic!("母带响应必须有 sources: {render}"))
        .iter()
        .find(|source| source["node"] == track_id)
        .unwrap_or_else(|| panic!("找不到音轨 {track_id} 的源报告: {render}"))
}

/// 一次 `yeban_propose_section` 调用（theory + 鼓 + 旋律，`autoMerge` 当场合并）。
fn propose_section(
    dispatcher: &mut Dispatcher,
    auth: &str,
    section_name: &str,
    part_tracks: Option<Vec<String>>,
    include_ops: bool,
) -> Value {
    let mut arguments = json!({
        "sectionName": section_name,
        "stylePreset": STYLE,
        "materialSource": "theory",
        "bars": BARS,
        "includeDrums": true,
        "includeMelody": true,
        "autoMerge": true,
        "includeOps": include_ops,
    });
    if let Some(tracks) = part_tracks {
        arguments["partTracks"] = json!(tracks);
    }
    let result = call(dispatcher, auth, "yeban_propose_section", arguments);
    assert_eq!(
        result["status"], "success",
        "propose_section 必须成功: {result}"
    );
    let data = result["data"].clone();
    assert_eq!(data["created"], json!(true), "{data}");
    data
}

/// 真实响应必须逐字符合广播的 outputSchema（含新增的 `soundSources`）。
fn assert_schema(data: &Value) {
    let schema = for_tool("yeban_propose_section").expect("必须有 propose_section 的 schema");
    validate_complete(&schema, data)
        .unwrap_or_else(|violation| panic!("真实响应必须通过 outputSchema: {violation}：{data}"));
}

/// `soundSources[]` 里找一个声部的记录（声部名经 `willCreate.tracks[]`
/// 的轨名以 `trackId` 连接，名册本身不重复声部名）。
fn sound_source_of<'a>(data: &'a Value, part: &str) -> &'a Value {
    let track_id = data["willCreate"]["tracks"]
        .as_array()
        .unwrap_or_else(|| panic!("响应必须有 willCreate.tracks: {data}"))
        .iter()
        .find(|track| {
            track["name"]
                .as_str()
                .is_some_and(|name| name == part || name.ends_with(&format!("· {part}")))
        })
        .unwrap_or_else(|| panic!("willCreate.tracks 必须有 {part} 轨: {data}"))["id"]
        .clone();
    data["soundSources"]
        .as_array()
        .unwrap_or_else(|| panic!("响应必须有 soundSources: {data}"))
        .iter()
        .find(|entry| entry["trackId"] == track_id)
        .unwrap_or_else(|| panic!("soundSources 必须有 {part} 声部: {data}"))
}

/// 判据 1 + 2（工具面）：新段落的每条生成轨都带默认音源，渲染非静默，鼓轨是鼓机。
#[test]
fn generated_section_tracks_carry_default_instruments_and_render_non_silent() {
    let scratch = Scratch::new("render");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let project_path = scratch.join("t-fix-654.yeban");
    open_fresh(&mut dispatcher, &auth, &project_path, 1);

    let data = propose_section(&mut dispatcher, &auth, "Verse", None, false);
    assert_schema(&data);
    // `pop` = 3 和声声部 + 鼓 + 旋律。
    assert_eq!(preset_parts(STYLE).expect("pop 必须是合法预设").len(), 3);
    let sources = data["soundSources"]
        .as_array()
        .expect("响应必须有 soundSources");
    assert_eq!(sources.len(), 5, "5 条生成轨必须逐条有音源说明: {data}");
    assert_eq!(
        data["willCreate"]["tracks"]
            .as_array()
            .expect("willCreate 必须有 tracks")
            .len(),
        5,
        "5 条生成轨: {data}"
    );
    for part in ["Bass", "Alto", "Soprano", "Melody"] {
        let entry = sound_source_of(&data, part);
        assert_eq!(
            entry["kind"], "default-instrument",
            "{part} 必须是默认乐器: {entry}"
        );
        assert!(
            entry["deviceId"].as_str().is_some_and(|id| !id.is_empty()),
            "{part} 必须有设备身份: {entry}"
        );
        assert_eq!(entry["detail"], "默认乐器", "{part} 的音源说明: {entry}");
    }
    let drums = sound_source_of(&data, "Drums");
    assert_eq!(drums["kind"], "drum-machine", "鼓轨必须是鼓机: {drums}");
    assert!(
        drums["deviceId"].as_str().is_some_and(|id| !id.is_empty()),
        "鼓轨必须有设备身份: {drums}"
    );
    assert_eq!(drums["detail"], "默认鼓机", "鼓轨的音源说明: {drums}");

    // 渲染：母带非静默，每条生成轨都在 sources[] 里、有音符、有峰值。
    let master_path = scratch.join("master.wav");
    let render = render_master(&mut dispatcher, &auth, &master_path, "生成段落母带");
    let (samples, _channels) = read_master(&master_path);
    let master_peak = peak(&samples);
    assert!(
        master_peak > 0.01,
        "母带必须非静默（峰值满刻度线性 > 0.01，实测 {master_peak}）"
    );
    let nonzero = samples.iter().filter(|sample| sample.abs() > 1e-6).count();
    assert!(
        nonzero > 0,
        "母带必须有非零样本（实测 {nonzero} / {} 个样本）",
        samples.len()
    );
    for entry in sources {
        let track_id = entry["trackId"]
            .as_str()
            .expect("soundSources 必须有 trackId");
        let source = source_of(&render, track_id);
        let notes = source["notes"].as_u64().expect("源报告必须有 notes");
        let source_peak = source["peak"].as_f64().expect("源报告必须有 peak");
        eprintln!(
            "T-FIX-654 渲染读数：{track_id} notes={} peak={:.6}",
            notes, source_peak
        );
        assert!(notes > 0, "生成轨 {track_id} 必须有排程音符: {source}");
        assert!(
            source_peak > 0.0,
            "生成轨 {track_id} 的逐源峰值必须 > 0: {source}"
        );
    }
    eprintln!(
        "T-FIX-654 渲染读数：母带峰值 peak={:.6}（满刻度线性），非零样本 {nonzero} / {} 个",
        master_peak,
        samples.len()
    );

    // 鼓轨设备：五键映射完整、键位逐字是 GM 打击乐键位、不带合成器识别键。
    let project = query_project(&mut dispatcher, &auth);
    let drum_track = track_named(&project, "Verse · Drums");
    let devices = project["tracks"][&drum_track]["devices"]
        .as_array()
        .expect("鼓轨必须有 devices");
    assert_eq!(devices.len(), 1, "鼓轨必须恰好一台设备: {devices:?}");
    let device: DeviceDefinition =
        serde_json::from_value(devices[0].clone()).expect("鼓轨设备必须能解析");
    assert!(
        incomplete_drum_note_map(&device).is_none(),
        "鼓轨设备的五键映射必须完整（否则引擎不认鼓机）"
    );
    for (name, pitch) in [
        ("kick_note", 36.0f32),
        ("snare_note", 38.0),
        ("closed_hat_note", 42.0),
        ("open_hat_note", 46.0),
        ("clap_note", 39.0),
        ("ride_note", 51.0),
    ] {
        let found = device
            .params
            .iter()
            .find(|param| param.name == name)
            .unwrap_or_else(|| panic!("鼓轨设备必须写 {name} 键位"));
        assert_eq!(found.value, pitch, "{name} 必须是 GM 音高 {pitch}");
    }
    assert!(
        !device
            .params
            .iter()
            .any(|param| is_synth_source_param(&param.name)),
        "鼓轨设备不得带合成器音源识别键（否则它是普通合成器，不是鼓机）"
    );
}

/// 判据 3a（工具面）：复用已有音源的轨不重复装设备。
#[test]
fn reused_track_with_a_sound_source_gets_no_duplicate_device() {
    let scratch = Scratch::new("reuse-with-source");
    let (mut dispatcher, auth) = fresh_dispatcher();
    let project_path = scratch.join("t-fix-654-reuse.yeban");
    open_fresh(&mut dispatcher, &auth, &project_path, 1);

    let first = propose_section(&mut dispatcher, &auth, "Verse", None, false);
    let track_ids: Vec<String> = first["soundSources"]
        .as_array()
        .expect("第一次响应必须有 soundSources")
        .iter()
        .map(|entry| {
            entry["trackId"]
                .as_str()
                .expect("soundSources 必须有 trackId")
                .to_owned()
        })
        .collect();
    assert_eq!(track_ids.len(), 5, "第一次生成必须是 5 条轨: {first}");

    // 第二段落复用同一批轨（起始 tick 自动接在第一段之后，不重叠）。
    let second = propose_section(&mut dispatcher, &auth, "Chorus", Some(track_ids), true);
    assert_schema(&second);
    assert_eq!(
        second["willCreate"]["tracks"]
            .as_array()
            .expect("willCreate 必须有 tracks")
            .len(),
        0,
        "复用轨不得新建音轨: {second}"
    );
    for entry in second["soundSources"]
        .as_array()
        .expect("第二次响应必须有 soundSources")
    {
        assert_eq!(
            entry["kind"], "existing",
            "复用已有音源的轨必须是 existing: {entry}"
        );
        assert!(
            entry["deviceId"].as_str().is_some_and(|id| !id.is_empty()),
            "existing 必须回显已有设备的身份: {entry}"
        );
    }
    let insert_devices = second["proposal"]["ops"]
        .as_array()
        .expect("includeOps:true 必须回传 proposal.ops")
        .iter()
        .filter(|stamped| stamped["op"]["InsertDevice"].is_object())
        .count();
    assert_eq!(
        insert_devices, 0,
        "复用已有音源的轨不得追加 InsertDevice（实测 {insert_devices} 条）: {second}"
    );
}

/// 判据 3b（领域面）：复用无音源的轨补默认设备（不是警告了事）。
#[test]
fn reused_track_without_a_sound_source_gets_a_default_device() {
    let mut project = filled_project();
    // 剥掉全部既有音源与摆放：只剩"复用无音源轨"这一种输入。
    for track in project.tracks.values_mut() {
        if track.kind == TrackKind::Midi {
            track.devices.clear();
            track.sampler = None;
            track.clips.clear();
        }
    }
    let midi_tracks: Vec<EntityId> = project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::Midi)
        .map(|track| track.id)
        .collect();
    // `filled_project` 只有 3 条 MIDI 轨；`pop` 要 5 个声部 ⇒ 补两条空 MIDI 轨。
    let mut part_tracks = midi_tracks;
    while part_tracks.len() < 5 {
        let id = EntityId::new();
        part_tracks.push(id);
        project.tracks.insert(
            id,
            TrackV3 {
                id,
                name: format!("Bare {}", part_tracks.len()),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
    }
    assert_eq!(part_tracks.len(), 5, "pop 的声部数必须是 5");

    let plan = plan_with_options(
        &project,
        "Verse",
        STYLE,
        BARS,
        Some("C minor"),
        PlanOptions {
            material_source: Some("theory"),
            progression: Some("i-VI-III-VII"),
            include_drums: Some(true),
            include_melody: Some(true),
            drum_density: None,
            voice_subdivision: None,
            voice_subdivisions: None,
            onsets_per_bar: None,
            velocity_min: None,
            velocity_max: None,
            melody_lower: None,
            melody_upper: None,
            melody_max_leap: None,
            harmony_max_voice_jump: None,
            swing_permille: None,
            drum_backbeat: None,
            drum_style: None,
            beat_grouping: None,
            melody_seed: None,
            harmony_seed: None,
            material_clip_ids: None,
            part_tracks: Some(&part_tracks),
        },
    )
    .expect("复用无音源轨的段落规划必须成功");
    assert_eq!(
        plan.ops
            .iter()
            .filter(|op| matches!(op, Op::AddTrack { .. }))
            .count(),
        0,
        "复用轨不得新建音轨"
    );
    let inserted: Vec<&DeviceDefinition> = plan
        .ops
        .iter()
        .filter_map(|op| match op {
            Op::InsertDevice { device, .. } => Some(device),
            _ => None,
        })
        .collect();
    assert_eq!(
        inserted.len(),
        5,
        "5 条复用无音源轨必须各补一台设备（实测 {} 台）",
        inserted.len()
    );
    assert_eq!(plan.sound_sources.len(), 5, "soundSources 必须逐声部一条");
    let mut drum_entries = 0;
    for entry in &plan.sound_sources {
        let detail = entry["detail"]
            .as_str()
            .expect("soundSources 必须有 detail");
        assert!(
            detail.contains("复用轨"),
            "detail 必须点名复用轨补装: {entry}"
        );
        match entry["kind"].as_str() {
            Some("drum-machine") => drum_entries += 1,
            Some("default-instrument") => {}
            other => panic!("复用无音源轨的 kind 必须是默认乐器或鼓机: {other:?} {entry}"),
        }
    }
    assert_eq!(drum_entries, 1, "恰一条鼓轨补鼓机");
    // 鼓设备 = 十四键位全写；乐器设备 = 九键全写（与模型层同一份表）。
    let drum = inserted
        .iter()
        .find(|device| device.name == "Yeban Drum Kit (Synth)")
        .expect("必须有一台默认鼓机");
    assert_eq!(drum.params.len(), 14, "鼓机必须写十四键位");
    for (name, pitch) in DRUM_GM_KEYS {
        let found = drum
            .params
            .iter()
            .find(|param| param.name == name)
            .unwrap_or_else(|| panic!("鼓机必须写 {name} 键位"));
        assert_eq!(found.value, pitch, "{name} 必须是 {pitch}");
    }
    assert!(
        incomplete_drum_note_map(drum).is_none(),
        "补的鼓机五键映射必须完整"
    );
    for device in inserted.iter().filter(|d| d.name == "内置合成器") {
        assert_eq!(device.params.len(), 9, "默认乐器必须写九键");
        for (name, _, _) in BUILTIN_INSTRUMENT_PARAMS {
            assert!(
                device.params.iter().any(|param| param.name == name),
                "默认乐器必须写 {name} 键"
            );
        }
    }
}

/// 键位表一致性：模型层的默认鼓机键位 = theory `kit_setup` 电子族键位
/// （两张表分属两个 crate；这里逐键比对，不许静默漂移）。
#[test]
fn default_drum_device_matches_kit_setup_keys() {
    let preset = factory_drum_style("trap")
        .expect("查出厂预置不得失败")
        .expect("trap 必须是出厂预置");
    let DrumKitSetup::SynthDevice { params, .. } = kit_setup(&preset) else {
        panic!("trap 必须是电子族（合成鼓机），不是原声 SFZ");
    };
    let kit_keys: Vec<(&str, f32)> = params
        .iter()
        .filter(|(name, _)| {
            yeban_model::drums::note_slot(name).is_some()
                || yeban_model::drums::extra_note_slot(name).is_some()
        })
        .map(|(name, value)| (name.as_str(), *value))
        .collect();
    assert_eq!(
        kit_keys.len(),
        14,
        "kit_setup 的电子族必须恰好写十四键位: {kit_keys:?}"
    );
    for (index, (name, pitch)) in DRUM_GM_KEYS.iter().enumerate() {
        assert_eq!(
            kit_keys[index],
            (*name, *pitch),
            "第 {index} 个键位必须与 kit_setup 逐字相同"
        );
    }
}
