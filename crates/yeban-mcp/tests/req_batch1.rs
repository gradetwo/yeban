//! Batch 1 回归测试（REQ-01 ~ REQ-04）：
//! - REQ-01: 旧工程 Aux->Aux 路由边结构化报错 + dryRun / autoMigrate
//! - REQ-02: 外置 IR 内嵌 CAS + 预检 + 缺失时 irFallbackSynthesized 告警
//! - REQ-03: 工程级 exportEnd 终点配置 + <= 5 ms 尾帧淡出 + effectiveDurationSeconds / durationSource
//! - REQ-04: SFZ sfzDefaultAmpVeltrack 项目级覆盖 + sfzDefaults.appliedRegions 报告

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::embed_samples;
use yeban_mcp::domain::render;
use yeban_mcp::domain::store;
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;
use yeban_model::{
    DeviceDefinition, DeviceKind, EntityId, ExportEndConfig, ExportEndMode, ParameterValue,
    RoutingEdge, RoutingKind, SamplerBinding, TrackKind, YebanProjectV1,
};

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/req-batch1-scratch")
        .join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 生成标准 16-bit PCM 单声道 48 kHz WAV 字节（零外部依赖）。
fn build_wav_mono_48k(samples: &[f32]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&48_000u32.to_le_bytes());
    out.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        out.extend_from_slice(&((clamped * 32767.0) as i16).to_le_bytes());
    }
    out
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn create_seed_project(dir: &Path, name: &str) -> (PathBuf, YebanProjectV1) {
    let path = dir.join(format!("{name}.yeban"));
    let mut domain = Domain::new();
    let data = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "create": true,
            "title": name,
        }),
    );
    assert_eq!(data["created"].as_bool(), Some(true));
    let project = domain.active_project().expect("active project").clone();
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    (path, project)
}

#[test]
fn req01_aux_to_aux_structured_error_dry_run_and_auto_migrate() {
    let dir = scratch_dir("req01");
    let (path, mut project) = create_seed_project(&dir, "legacy_aux");

    let aux_a = EntityId::new();
    let aux_b = EntityId::new();
    let master = project.master_bus_track_id;

    let mut track_a = project
        .tracks
        .values()
        .find(|t| t.id != master)
        .unwrap()
        .clone();
    track_a.id = aux_a;
    track_a.name = "Aux A".to_owned();
    track_a.kind = TrackKind::AuxReturn;
    track_a.clips.clear();
    let mut track_b = track_a.clone();
    track_b.id = aux_b;
    track_b.name = "Aux B".to_owned();

    project.tracks.insert(aux_a, track_a);
    project.tracks.insert(aux_b, track_b);
    project.routing_graph.nodes.push(aux_a);
    project.routing_graph.nodes.push(aux_b);
    project.routing_graph.nodes.sort();

    let bad_edge_id = EntityId::new();
    project.routing_graph.edges.insert(
        bad_edge_id,
        RoutingEdge {
            id: bad_edge_id,
            source_node: aux_a,
            destination_node: aux_b,
            kind: RoutingKind::SendToAux,
            gain_db: Some(0.0),
            source_lane: None,
            dest_lane: None,
        },
    );
    let b_to_master = EntityId::new();
    project.routing_graph.edges.insert(
        b_to_master,
        RoutingEdge {
            id: b_to_master,
            source_node: aux_b,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );

    // 直接用 write_project_container_with_presets_borrowed 写出合法的 ZIP（先改合法再替换 project.json，
    // 或者直接验证：container writer 会调 validate()，所以我们构造一个合法容器后，
    // 用 python/最小 ZIP 写入器？不，直接构造未校验 ZIP — 只需 30 行标准 STORE ZIP！）
    write_unvalidated_yeban_zip(&path, &project);

    // 1. Strict open fails with structured edgeId/sourceId/destinationId/suggestedFix/fix
    let err = store::load_project(&path).expect_err("legacy Aux->Aux must fail strict open");
    let err_json = err.into_result().unwrap();
    let data = &err_json["error"]["data"];
    assert_eq!(
        data["edgeId"].as_str(),
        Some(bad_edge_id.to_canonical_string().as_str())
    );
    assert_eq!(
        data["sourceId"].as_str(),
        Some(aux_a.to_canonical_string().as_str())
    );
    assert_eq!(
        data["destinationId"].as_str(),
        Some(aux_b.to_canonical_string().as_str())
    );
    assert!(
        data["suggestedFix"].as_str().is_some_and(|s| !s.is_empty()),
        "expected non-empty suggestedFix, got {data}"
    );
    assert_eq!(data["fix"], data["suggestedFix"]);

    // 2. DryRun via MCP yeban_open_project
    let mut domain = Domain::new();
    let dry_data = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "migrationDryRun": true,
        }),
    );
    assert_eq!(dry_data["opened"].as_bool(), Some(false));
    assert_eq!(dry_data["dryRun"].as_bool(), Some(true));
    assert_eq!(dry_data["hasChanges"].as_bool(), Some(true));
    assert!(!dry_data["steps"].as_array().unwrap().is_empty());

    // 3. AutoMigrate via MCP yeban_open_project
    let mig_data = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({
            "path": path.display().to_string(),
            "autoMigrate": true,
        }),
    );
    assert_eq!(mig_data["opened"].as_bool(), Some(true));
    assert_eq!(mig_data["migration"]["applied"].as_bool(), Some(true));
    assert!(domain.active_project().unwrap().validate().is_ok());
}

#[test]
fn req02_external_ir_embeds_into_cas_and_missing_ir_warns() {
    let dir = scratch_dir("req02");
    let (proj_path, mut project) = create_seed_project(&dir, "ir_test");
    let ir_path = dir.join("hall.wav");

    let mut ir = vec![0.0_f32; 512];
    ir[0] = 0.8;
    ir[64] = 0.3;
    std::fs::write(&ir_path, build_wav_mono_48k(&ir)).unwrap();

    let track_id = *project
        .tracks
        .keys()
        .find(|&&id| id != project.master_bus_track_id)
        .unwrap();
    let dev = DeviceDefinition {
        id: EntityId::new(),
        name: "Hall Reverb".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: "reverb_mix".to_owned(),
            value: 0.5,
            unit: None,
            param_id: None,
        }],
        latency_samples: 0,
        plugin: None,
        ir_asset: Some("hall.wav".to_owned()),
    };
    project.tracks.get_mut(&track_id).unwrap().devices.push(dev);

    // 1. embed_samples::collect 应将 hall.wav 收进 embedded_samples 与 CAS 池
    let collection = embed_samples::collect(&project, &proj_path, &BTreeMap::new())
        .expect("collect should succeed");
    assert!(
        collection.map.contains_key("hall.wav"),
        "external IR hall.wav must be embedded"
    );
    assert!(collection.missing.is_empty());

    project.embedded_samples = collection.map;
    let assets_map = collection.added;
    // 删除磁盘上的 hall.wav，验证内嵌副本仍能被渲染与预检命中
    std::fs::remove_file(&ir_path).unwrap();

    let preflight = embed_samples::preflight_assets(&project, &proj_path, &assets_map);
    assert_eq!(preflight["ok"].as_bool(), Some(true));

    let bytes = write_project_container(
        &project,
        &serde_json::to_vec(&yeban_model::CommitGraph::default()).unwrap(),
        &assets_map,
    )
    .unwrap();
    std::fs::write(&proj_path, bytes).unwrap();

    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(proj_path.clone(), project.clone(), false, assets_map)
        .unwrap();
    let out_wav = dir.join("out_embedded.wav");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_wav.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.1,
        }),
    );
    assert_eq!(data["irSources"][0]["source"].as_str(), Some("embedded"));
    assert!(
        !data["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"].as_str() == Some("irFallbackSynthesized"))
    );

    // 2. 换成不存在的外置 IR 路径：预检与渲染均须报 irFallbackSynthesized
    let mut missing_proj = project;
    missing_proj.embedded_samples.clear();
    missing_proj.tracks.get_mut(&track_id).unwrap().devices[0].ir_asset =
        Some("nonexistent_room.wav".to_owned());
    let pf_missing = embed_samples::preflight_assets(&missing_proj, &proj_path, &BTreeMap::new());
    assert_eq!(pf_missing["ok"].as_bool(), Some(false));
    assert!(
        pf_missing["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"].as_str() == Some("irFallbackSynthesized"))
    );

    let mut domain2 = Domain::new();
    domain2
        .open_in_memory_with_assets(proj_path.clone(), missing_proj, false, BTreeMap::new())
        .unwrap();
    let out_wav2 = dir.join("out_missing.wav");
    let data2 = run_tool(
        &mut domain2,
        "yeban_render_master",
        json!({
            "path": out_wav2.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.1,
        }),
    );
    assert_eq!(
        data2["irSources"][0]["source"].as_str(),
        Some("synthesized")
    );
    assert!(
        data2["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"].as_str() == Some("irFallbackSynthesized"))
    );
}

#[test]
fn req03_export_end_config_duration_and_tail_fade() {
    let dir = scratch_dir("req03");
    let (proj_path, mut project) = create_seed_project(&dir, "export_end");
    project.set_export_end_config(Some(ExportEndConfig {
        end_mode: ExportEndMode::FixedDuration,
        end_padding_seconds: None,
        end_duration_seconds: Some(0.25),
        end_marker_name: None,
    }));

    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(proj_path.clone(), project, false, BTreeMap::new())
        .unwrap();
    let out_wav = dir.join("out_end.wav");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_wav.display().to_string(),
            "format": "wav",
        }),
    );
    let eff = data["effectiveDurationSeconds"].as_f64().unwrap();
    assert!((eff - 0.25).abs() < 1e-3, "expected 0.25s, got {eff}");
    assert_eq!(
        data["durationSource"].as_str(),
        Some("project.exportEnd.fixedDuration")
    );
    // 校验输出 WAV 文件最后一个 24-bit 立体声采样帧已淡出至近零
    let wav_bytes = std::fs::read(&out_wav).unwrap();
    let tail = &wav_bytes[wav_bytes.len() - 6..];
    let decode_i24 = |b: &[u8]| -> i32 {
        let v = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
        if v & 0x80_0000 != 0 {
            v | !0xFF_FFFF
        } else {
            v
        }
    };
    let last_l = decode_i24(&tail[0..3]).abs();
    let last_r = decode_i24(&tail[3..6]).abs();
    assert!(
        last_l < 32 && last_r < 32,
        "expected tail fade-out near 0, got L={last_l}, R={last_r}"
    );
}

#[test]
fn req04_sfz_default_amp_veltrack_reports_applied_regions() {
    let dir = scratch_dir("req04");
    let (proj_path, mut project) = create_seed_project(&dir, "sfz_vel");
    let wav_path = dir.join("tone.wav");
    let sfz_path = dir.join("test.sfz");

    let tone: Vec<f32> = (0..4800)
        .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
        .collect();
    std::fs::write(&wav_path, build_wav_mono_48k(&tone)).unwrap();
    std::fs::write(&sfz_path, "<region> sample=tone.wav lokey=0 hikey=127\n").unwrap();

    project.set_sfz_default_amp_veltrack(Some(50.0));
    let track_id = *project
        .tracks
        .keys()
        .find(|&&id| id != project.master_bus_track_id)
        .unwrap();
    project.tracks.get_mut(&track_id).unwrap().sampler = Some(SamplerBinding {
        path: sfz_path.display().to_string(),
        note_octave_override: None,
    });

    let mut domain = Domain::new();
    domain
        .open_in_memory_with_assets(proj_path.clone(), project, false, BTreeMap::new())
        .unwrap();
    let out_wav = dir.join("out_sfz.wav");
    let data = run_tool(
        &mut domain,
        "yeban_render_master",
        json!({
            "path": out_wav.display().to_string(),
            "format": "wav",
            "durationSeconds": 0.1,
        }),
    );
    let sfz_defaults: &Value = &data["sfzDefaults"];
    assert_eq!(sfz_defaults["defaultAmpVeltrack"].as_f64(), Some(50.0));
    assert_eq!(sfz_defaults["configured"].as_bool(), Some(true));
    assert_eq!(sfz_defaults["appliedRegions"].as_u64(), Some(1));
    let _ = render::FORMATS; // keep import used
}

/// 最小无依赖 STORE ZIP 写入器（仅用于构造跳过 `validate()` 的历史不合法工程夹具）。
fn write_unvalidated_yeban_zip(path: &Path, project: &YebanProjectV1) {
    let project_json = serde_json::to_vec(project).unwrap();
    let history_vec = serde_json::to_vec(&yeban_model::CommitGraph::default()).unwrap();
    let history = history_vec.as_slice();
    let entries: &[(&str, &[u8])] = &[("project.json", &project_json), ("history.dag", history)];
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // store
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    std::fs::write(path, out).unwrap();
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
