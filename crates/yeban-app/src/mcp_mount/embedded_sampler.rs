//! ⭐ 任务单 `#221`：**内嵌装配**的 `mcp_mount::session_dispatcher` 真的走完

use std::path::Path;

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::Channel;
use yeban_model::samples::filled_project_assets;

use super::embedded_sfz_tools::{
    Scratch, bearer, call_tool, embedded, project_without_note_probability, write_constant_wav,
};

/// 与 `embedded_sfz_tools::stdio_shaped` 同形，但**工程由调用方给**
fn stdio_shaped_with(
    project: &yeban_model::YebanProjectV1,
    scratch: &Scratch,
    now_ms: u64,
    read_only: bool,
) -> Dispatcher {
    use yeban_mcp::security::{BearerToken, RunMode, Scope, ScopeSet};
    let mut dispatcher = Dispatcher::new(
        BearerToken::generate().token,
        ScopeSet::from_scopes([Scope::AppAdmin]),
        RunMode::Production,
    );
    dispatcher.domain_mut().set_now_ms(now_ms);
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets(
            scratch.join("stdio-session.yeban"),
            project.clone(),
            read_only,
            filled_project_assets(),
        )
        .expect("注入工程");
    dispatcher
}

/// 一条**全覆盖**区域：`lokey=0 hikey=127` ⇒ 样本工程里任何一个音符都能落到它上面。
const FULL_RANGE_SFZ: &str = "<region> sample=sampler.wav lokey=0 hikey=127 pitch_keycenter=60\n";

/// 注入的墙钟（与 `#219` 同值；只进报文字段，不进文件字节）。
const INJECTED_NOW_MS: u64 = 1_760_000_000_000;

/// ⭐ T-FIX-734 的共享接线钉：写会话在 `filled` 派生工程上必须能落盘。
fn assert_session_carries_filled_assets(dispatcher: &mut Dispatcher, path: &Path) {
    let saved = call(
        dispatcher,
        Channel::Http,
        "yeban_save_project",
        json!({ "force": true }),
    );
    assert_eq!(
        saved["status"], "success",
        "会话池必须带 filled 资产，否则写会话被存盘审计拒绝: {saved}"
    );
    assert!(
        path.is_file(),
        "写会话必须真的写出工程文件: {}",
        path.display()
    );
}

/// 一次 `tools/call` 的 `result`（⛔ 不许有 JSON-RPC 层错误）。
fn call(dispatcher: &mut Dispatcher, channel: Channel, name: &str, arguments: Value) -> Value {
    call_tool(dispatcher, channel, name, arguments)
}

/// 从 `yeban_query_project` 的结果里挑一条**有 MIDI 片段**的音轨身份。
fn midi_track_of(dispatcher: &mut Dispatcher, channel: Channel) -> String {
    let queried = call(
        dispatcher,
        channel,
        "yeban_query_project",
        json!({"fields": ["tracks"]}),
    );
    assert_eq!(queried["status"], "success", "{queried}");
    let tracks = queried["data"]["project"]["tracks"]
        .as_object()
        .expect("tracks 对象");
    for (id, track) in tracks {
        let has_notes = track["clips"]
            .as_object()
            .is_some_and(|clips| !clips.is_empty())
            && track["kind"] == "Midi";
        if has_notes {
            return id.clone();
        }
    }
    panic!("样本工程里必须有一条带摆放的 MIDI 轨: {queried}");
}

/// 经 MCP 把 `sampler` 绑到一条轨上（`edit_notes` 建提案 ＋ `merge_proposal` 施加）。
fn bind_sampler(
    dispatcher: &mut Dispatcher,
    channel: Channel,
    track: &str,
    sampler: &str,
) -> Value {
    let edited = call(
        dispatcher,
        channel,
        "yeban_edit_notes",
        json!({
            "trackId": track,
            "ops": [{"kind": "setTrackSampler", "trackId": track, "sampler": sampler}],
        }),
    );
    assert_eq!(edited["status"], "success", "绑定必须成功: {edited}");
    let proposal = edited["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("proposalId")
        .to_owned();
    let merged = call(
        dispatcher,
        channel,
        "yeban_merge_proposal",
        json!({"proposalId": proposal, "commitMessage": "绑定采样器"}),
    );
    assert_eq!(merged["data"]["merged"], true, "提案必须被施加: {merged}");
    merged
}

/// 渲染一次母带，返回 `(sha256, peakBefore, 响应)`。
fn render(
    dispatcher: &mut Dispatcher,
    channel: Channel,
    scratch: &Scratch,
    tag: &str,
) -> (String, f64, Value) {
    let out = scratch.join(&format!("{tag}.wav"));
    let result = call(
        dispatcher,
        channel,
        "yeban_render_master",
        json!({"format": "wav", "sampleRate": 48000, "path": out.display().to_string()}),
    );
    assert_eq!(result["status"], "success", "{tag}: 渲染必须成功: {result}");
    let sha = result["data"]["sha256"]
        .as_str()
        .expect("sha256")
        .to_owned();
    let peak = result["data"]["peak"]["before"]
        .as_f64()
        .expect("peak.before");
    (sha, peak, result)
}

/// 一份把采样器绑在 MIDI 轨上的工程（给 CLI 腿用；**与 MCP 会话里那份逐字段相同**）。
fn bound_project_of(
    base: &yeban_model::YebanProjectV1,
    sampler: &str,
) -> yeban_model::YebanProjectV1 {
    let mut project = base.clone();
    let track_id = project
        .tracks
        .values()
        .find(|track| {
            track.kind == yeban_model::TrackKind::Midi
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .expect("样本工程必须有一条带音符的 MIDI 轨")
        .id;
    project.tracks.get_mut(&track_id).expect("轨").sampler = Some(yeban_model::SamplerBinding {
        note_octave_override: None,
        path: sampler.to_owned(),
    });
    project.validate().expect("夹具工程必须合法");
    project
}

/// ⭐ 判据 5（内嵌腿）：`session_dispatcher` 造出来的会话真的能**绑采样器并把它渲染出来**。
#[test]
fn the_embedded_dispatcher_binds_a_sampler_and_the_export_really_changes() {
    let scratch = Scratch::new("sampler-bind");
    write_constant_wav(&scratch.join("sampler.wav"), 0.5, 48_000, 48_000);
    let sfz = scratch.write_sfz("sampler.sfz", FULL_RANGE_SFZ);
    let sfz_path = sfz.display().to_string();

    let mut plain = embedded(&scratch, false);
    let (sha_plain, peak_plain, _) = render(&mut plain, Channel::Http, &scratch, "plain");

    let mut bound = embedded(&scratch, false);
    let track = midi_track_of(&mut bound, Channel::Http);
    bind_sampler(&mut bound, Channel::Http, &track, &sfz_path);
    let (sha_bound, peak_bound, response) = render(&mut bound, Channel::Http, &scratch, "bound");

    let sampler = &response["data"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| !source["sampler"].is_null())
        .unwrap_or_else(|| panic!("必须有一条源的 per-track 采样器读数: {response}"))["sampler"]
        .clone();
    let label = sampler["label"].as_str().expect("label");
    println!("### 内嵌腿 sha256（逐字）: 未绑={sha_plain} 已绑={sha_bound}");
    println!("### 内嵌腿峰值: 未绑={peak_plain:.9} 已绑={peak_bound:.9}");
    println!("### 内嵌腿 per-track 读数（逐字）: {label}");

    assert_ne!(
        sha_plain, sha_bound,
        "绑了采样器的导出必须与未绑不同（`#220` 缺陷 ② 的正面证据）"
    );
    assert_ne!(
        peak_plain.to_bits(),
        peak_bound.to_bits(),
        "峰值必须随绑定改变: {peak_plain} vs {peak_bound}"
    );
    assert!(
        label.starts_with("sfz(tracks=1 regions=1 samples=1 silent=0"),
        "per-track 读数必须以 sfz(tracks=1 regions=1 samples=1 silent=0 开头: {label}"
    );
    assert!(label.contains("missing=[]"), "不得有缺失样本: {label}");
    assert_eq!(
        sampler["notesUsingFileSample"].as_u64().unwrap_or(0),
        sampler["notes"].as_u64().unwrap_or(u64::MAX),
        "**每一个**排程音符都必须落在文件样本上（⛔ 不许回退正弦）: {sampler}"
    );
    assert_eq!(
        response["data"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .filter(|source| source["kind"] == "sfz-sampler")
            .count(),
        1,
        "必须恰好一条源被换成采样器音源"
    );
}

/// ⭐ 判据 4 ＋ 5（两条装配）：同一份工程、同一份 SFZ ⇒
#[test]
fn the_mcp_export_and_the_cli_leg_agree_about_the_sampler() {
    let scratch = Scratch::new("sampler-parity");
    write_constant_wav(&scratch.join("sampler.wav"), 0.5, 48_000, 48_000);
    let sfz = scratch.write_sfz("sampler.sfz", FULL_RANGE_SFZ);
    let sfz_path = sfz.display().to_string();

    let parity_project = {
        let mut project = project_without_note_probability();
        project.bpm = 120.0;
        project.validate().expect("夹具合法");
        project
    };

    let mut embedded_dispatcher = super::session_dispatcher(
        &parity_project,
        &scratch.join("parity-embedded.yeban"),
        false,
        filled_project_assets(),
    )
    .expect("内嵌会话装配");
    assert_session_carries_filled_assets(
        &mut embedded_dispatcher,
        &scratch.join("parity-embedded.yeban"),
    );
    let track = midi_track_of(&mut embedded_dispatcher, Channel::Http);
    bind_sampler(&mut embedded_dispatcher, Channel::Http, &track, &sfz_path);
    let (sha_embedded, peak_embedded, _) = render(
        &mut embedded_dispatcher,
        Channel::Http,
        &scratch,
        "embedded",
    );

    let mut stdio_dispatcher = stdio_shaped_with(&parity_project, &scratch, INJECTED_NOW_MS, false);
    let stdio_track = midi_track_of(&mut stdio_dispatcher, Channel::Stdio);
    assert_eq!(stdio_track, track, "两条装配必须看到同一条轨");
    bind_sampler(
        &mut stdio_dispatcher,
        Channel::Stdio,
        &stdio_track,
        &sfz_path,
    );
    let (sha_stdio, peak_stdio, _) =
        render(&mut stdio_dispatcher, Channel::Stdio, &scratch, "stdio");

    let mut ratios: Vec<f64> = Vec::new();
    let mut labels: Vec<(String, String)> = Vec::new();
    for (value, tag) in [(0.5_f64, "half"), (0.25_f64, "quarter")] {
        write_constant_wav(&scratch.join("sampler.wav"), value, 48_000, 48_000);
        let cli_project = bound_project_of(&parity_project, &sfz_path);
        let options = crate::export_wav::WavExportOptions {
            frames: 48_000 * 8,
            sample_rate: 48_000,
            channels: 2,
            use_engine_source: true,
            ..crate::export_wav::WavExportOptions::default()
        };
        let rendered = crate::render_core::render_project_f32_with_assets_under(
            &cli_project,
            options,
            None,
            &filled_project_assets(),
            Some(scratch.dir()),
        )
        .expect("CLI 出口必须能渲染这份工程");
        let cli_peak = rendered
            .samples
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        let mut dispatcher = super::session_dispatcher(
            &parity_project,
            &scratch.join(&format!("parity-{tag}.yeban")),
            false,
            filled_project_assets(),
        )
        .expect("内嵌会话装配");
        assert_session_carries_filled_assets(
            &mut dispatcher,
            &scratch.join(&format!("parity-{tag}.yeban")),
        );
        let track = midi_track_of(&mut dispatcher, Channel::Http);
        bind_sampler(&mut dispatcher, Channel::Http, &track, &sfz_path);
        let (_, mcp_peak, mcp_response) = render(&mut dispatcher, Channel::Http, &scratch, tag);
        let mcp_label = mcp_response["data"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .find(|source| !source["sampler"].is_null())
            .expect("采样器读数")["sampler"]["label"]
            .as_str()
            .expect("label")
            .to_owned();
        println!(
            "### 样本 {value}: MCP={mcp_peak:.9} CLI={cli_peak:.9} 比值={:.6}",
            f64::from(cli_peak) / mcp_peak
        );
        println!("### 样本 {value}: CLI label={}", rendered.source_label);
        ratios.push(f64::from(cli_peak) / mcp_peak);
        labels.push((rendered.source_label.clone(), mcp_label));
    }

    for (cli_label, mcp_label) in &labels {
        assert!(
            cli_label.contains(mcp_label),
            "CLI 的 source_label 必须包含与 MCP 逐字相同的 sfz(...) 行: {cli_label} vs {mcp_label}"
        );
    }
    assert!(
        (ratios[0] - ratios[1]).abs() < 1.0e-5,
        "两档样本的 CLI/MCP 峰值比必须相同: {:?}",
        ratios
    );
    for (index, ratio) in ratios.iter().enumerate() {
        assert!(
            (ratio - 1.0).abs() < 1.0e-5,
            "⭐ CLI/MCP 峰值比必须是 1.000000（第 {index} 档实测 {ratio:.9}）: {:?}",
            ratios
        );
    }
    assert_eq!(
        sha_embedded, sha_stdio,
        "两条装配的母带字节必须相同（时钟/read_only 不进音频路径）"
    );
    assert_eq!(
        peak_embedded.to_bits(),
        peak_stdio.to_bits(),
        "两条装配的峰值必须相同"
    );
    let _ = bearer(&embedded_dispatcher);
}

/// ⭐ 任务单 `#255`：**同一份工程、同一个 `pan` ⇒ CLI 腿与 MCP 腿的左右比相同**。
#[test]
fn the_two_sides_agree_about_a_panned_sampler_track() {
    let scratch = Scratch::new("sampler-pan-agree");
    write_constant_wav(&scratch.join("sampler.wav"), 0.5, 48_000, 48_000);
    let sfz = scratch.write_sfz("sampler.sfz", FULL_RANGE_SFZ);
    let sfz_path = sfz.display().to_string();
    // 连续中心恒等规则：pan=-0.5 ⇒ (1.0, sin(pi/8)/cos(pi/4))，
    // 左右比 = cos(pi/4)/sin(pi/8)（不再是裸等功率 cos/sin）。
    let expected = core::f64::consts::FRAC_PI_4.cos() / core::f64::consts::FRAC_PI_8.sin();
    let one_lsb = 1.0_f64 / 8_388_607.0;

    for (pan, tag) in [(-0.5_f32, "pan-minus-0.5"), (-1.0, "pan-full-left")] {
        let project = single_track_sampler_project(pan, &sfz_path);

        let mut dispatcher = super::session_dispatcher(
            &project,
            &scratch.join(&format!("{tag}-mcp.yeban")),
            false,
            Vec::new(),
        )
        .expect("内嵌会话装配");
        let (sha, peak, response) = render(&mut dispatcher, Channel::Http, &scratch, tag);
        let (mcp_l, mcp_r) = channel_peaks(&scratch.join(&format!("{tag}.wav")));
        assert_eq!(
            response["data"]["sources"][0]["kind"], "sfz-sampler",
            "MCP 腿必须走采样器音源: {response}"
        );

        let options = crate::export_wav::WavExportOptions {
            frames: 48_000,
            sample_rate: 48_000,
            channels: 2,
            use_engine_source: true,
            ..crate::export_wav::WavExportOptions::default()
        };
        let rendered = crate::render_core::render_project_f32_with_assets_under(
            &project,
            options,
            None,
            &[],
            Some(scratch.dir()),
        )
        .expect("CLI 腿必须能渲染");
        let (cli_l, cli_r) = peaks(&rendered.samples);

        println!(
            "[#255/agree] pan={pan}: MCP L={mcp_l:.9} R={mcp_r:.9} ratio={:.9} sha={sha} peak={peak:.9}；\
             CLI L={cli_l:.9} R={cli_r:.9} ratio={:.9}；理论={expected:.9}",
            mcp_l / mcp_r,
            cli_l / cli_r
        );

        assert!(cli_l > 0.0 && mcp_l > 0.0, "pan={pan}: 左声道必须有信号");
        if pan == -1.0 {
            assert_eq!(
                cli_r.to_bits(),
                0.0_f64.to_bits(),
                "pan=-1: CLI 右声道必须逐位 0：R={cli_r}"
            );
            assert!(
                mcp_r <= one_lsb,
                "pan=-1: MCP 右声道必须只剩抖动（≤ 1 LSB）：R={mcp_r:.12e}"
            );
            println!(
                "[#255/agree] pan=-1: CLI R(bits)={:#x}；MCP R={mcp_r:.12e}（抖动地板 {one_lsb:.12e}）",
                cli_r.to_bits()
            );
        } else {
            let difference = (cli_l / cli_r - mcp_l / mcp_r).abs();
            assert!(
                difference < 1.0e-6,
                "⭐ 同一工程同一 pan ⇒ CLI 与 MCP 的左右比必须相同：CLI={:.9} MCP={:.9} 差={difference:.3e}",
                cli_l / cli_r,
                mcp_l / mcp_r
            );
            assert!(
                (cli_l / cli_r - expected).abs() < 1.0e-6,
                "CLI 的左右比必须落在等功率曲线上：{:.9} vs {expected:.9}",
                cli_l / cli_r
            );
            assert!(
                (mcp_l / mcp_r - expected).abs() < 1.0e-6,
                "MCP 的左右比必须落在等功率曲线上：{:.9} vs {expected:.9}",
                mcp_l / mcp_r
            );
            println!("[#255/agree] CLI/MCP 左右比之差 = {difference:.3e}");
        }
        assert!(
            !response["data"]["unsupported"]
                .as_array()
                .expect("unsupported")
                .iter()
                .any(|key| key == "sfzTrackPan"),
            "采样器轨的 pan 已生效 ⇒ 不许再报 sfzTrackPan: {response}"
        );
    }
}

/// 一条**只有一个音符**的采样器轨工程（Master ＋ Lead）。
fn single_track_sampler_project(pan: f32, sampler: &str) -> yeban_model::YebanProjectV1 {
    use std::collections::BTreeMap;

    use yeban_model::{
        ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
        RoutingKind, SamplerBinding, TrackKind, TrackV3, YebanProjectV1,
    };

    let master = EntityId::new();
    let track_id = EntityId::new();
    let clip = EntityId::new();
    let placement = EntityId::new();
    let note = EntityId::new();
    let edge = EntityId::new();
    let mut project = YebanProjectV1 {
        id: EntityId::new(),
        title: "panned sampler".to_owned(),
        bpm: 120.0,
        rng_seed: 0x5945_4241_4E00_0255,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(master);
    let mut track = TrackV3 {
        id: track_id,
        name: "Lead".to_owned(),
        kind: TrackKind::Midi,
        pan,
        sampler: Some(SamplerBinding {
            note_octave_override: None,
            path: sampler.to_owned(),
        }),
        ..TrackV3::default()
    };
    track.clips.insert(
        placement,
        ClipPlacement {
            id: placement,
            clip_id: clip,
            start_tick: 0,
            duration_ticks: 960,
            loop_config: LoopConfig::default(),
            muted: false,
            solo: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    let mut notes = BTreeMap::new();
    notes.insert(note, MidiNote::new(note, 0, 60, 960));
    project.clip_pool.insert(
        clip,
        ClipPoolEntry {
            id: clip,
            name: "clip".to_owned(),
            content: ClipContent::Midi { notes },
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);
    project.routing_graph.edges.insert(
        edge,
        RoutingEdge {
            id: edge,
            source_node: track_id,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.routing_graph.nodes.sort_unstable();
    project.validate().expect("夹具工程必须合法");
    project
}

/// 交错 `f32` 的左右峰值（满刻度线性幅度）。
fn peaks(samples: &[f32]) -> (f64, f64) {
    let mut left = 0.0_f64;
    let mut right = 0.0_f64;
    for frame in samples.as_chunks::<2>().0 {
        left = left.max(f64::from(frame[0]).abs());
        right = right.max(f64::from(frame[1]).abs());
    }
    (left, right)
}

/// 从 MCP 渲染出的 24-bit 立体声 WAV 里读左右峰值（满刻度线性幅度）。
fn channel_peaks(path: &Path) -> (f64, f64) {
    let (_format, pcm) = yeban_render::wav::read_plain_wav(path).expect("读回 MCP 产物");
    let yeban_render::dither::PcmBuffer::Int24(samples) = pcm else {
        panic!("MCP 母带必须是 24-bit 整数 PCM");
    };
    let scale = 8_388_607.0_f64;
    let mut peaks = [0.0_f64; 2];
    for (index, sample) in samples.iter().enumerate() {
        let slot = &mut peaks[index % 2];
        *slot = slot.max((f64::from(*sample) / scale).abs());
    }
    (peaks[0], peaks[1])
}

/// ⭐ 判据 4（任务单 `#222`）：**CLI 的 tick→帧换算必须看 `bpm`**，且与 MCP 的
#[test]
fn the_cli_note_frames_follow_tempo_like_the_mcp_converter() {
    let mut project = project_without_note_probability();
    let track_id = project
        .tracks
        .values()
        .find(|track| {
            track.kind == yeban_model::TrackKind::Midi
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .expect("夹具必须有一条带 MIDI 片段的轨")
        .id;
    let clip_id = project.tracks[&track_id]
        .clips
        .values()
        .next()
        .expect("轨必须有摆放")
        .clip_id;
    let notes = project
        .clip_pool
        .get_mut(&clip_id)
        .expect("夹具片段必须存在")
        .content
        .notes_mut()
        .expect("夹具片段必须是 MIDI");
    notes.clear();
    let note_id = yeban_model::EntityId::new();
    notes.insert(note_id, yeban_model::MidiNote::new(note_id, 960, 60, 480));

    let mut readings: Vec<(f64, u64, u64, u64, u64)> = Vec::new();
    for bpm in [60.0_f64, 90.0, 120.0, 174.0] {
        project.bpm = bpm;
        project.validate().expect("夹具必须合法");
        let cli = crate::export_wav::track_notes_in_frames(&project, track_id, 48_000);
        assert_eq!(cli.len(), 1, "夹具必须只有一个音符: {cli:?}");
        let (start, duration, _, _) = cli[0];
        let (mcp_start, mcp_end) = yeban_mcp::domain::render_math::note_frame_span(
            960,
            480,
            0,
            yeban_model::PPQ,
            bpm,
            48_000,
        );
        let mcp_start = u64::try_from(mcp_start).expect("非负起始帧");
        let mcp_duration =
            u64::try_from(mcp_end - i64::try_from(mcp_start).expect("非负")).expect("非负时值");
        println!("### bpm={bpm}: CLI=({start},{duration}) MCP=({mcp_start},{mcp_duration})");
        assert_eq!(
            (start, duration),
            (mcp_start, mcp_duration),
            "⭐ bpm={bpm} 时 CLI 的 (起始帧, 时值帧) 必须与 MCP 的 note_frame_span 相等"
        );
        readings.push((bpm, start, duration, mcp_start, mcp_duration));
    }
    let (_, start, duration, _, _) = readings[0];
    assert_eq!(
        (start, duration),
        (48_000, 24_000),
        "⛔ bpm=60 时旧口径 `tick × 48000 / 960` 与 MCP 同解 ⇒ 必须逐值不变"
    );
    assert_ne!(
        readings[1].1, start,
        "bpm=90 的起始帧必须与 bpm=60 不同（旧口径会相同）"
    );
}

/// ⭐ 判据 5（任务单 `#222`）：`bpm == 60` 时新换算必须与**旧算式逐值相同**。
#[test]
fn the_tempo_fix_is_a_no_op_at_sixty_bpm() {
    let mut project = project_without_note_probability();
    project.bpm = 60.0;
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.muted = false;
            placement.loop_config.enabled = false;
        }
    }
    for entry in project.clip_pool.values_mut() {
        if let Some(notes) = entry.content.notes_mut() {
            for note in notes.values_mut() {
                note.ratchet = None;
                note.micro_timing_ticks = None;
            }
        }
    }
    let track_id = project
        .tracks
        .values()
        .find(|track| {
            track.kind == yeban_model::TrackKind::Midi
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .expect("夹具必须有一条带 MIDI 片段的轨")
        .id;
    let new = crate::export_wav::track_notes_in_frames(&project, track_id, 48_000);
    let mut old: Vec<(u64, u64, u8, u8)> = Vec::new();
    for placement in project.tracks[&track_id].clips.values() {
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            continue;
        };
        let Some(notes) = entry.content.notes() else {
            continue;
        };
        for note in notes.values() {
            let start_tick = placement.start_tick + note.start_tick;
            let start = start_tick.saturating_mul(48_000) / 960;
            let duration = (note.duration_ticks.max(1)).saturating_mul(48_000) / 960;
            old.push((start, duration.max(1), note.pitch, note.velocity));
        }
    }
    old.sort_unstable();
    println!(
        "### bpm=60 旧算式 vs 新算式：音符数 = {}（new={} old={}）",
        new.len(),
        new.len(),
        old.len()
    );
    assert_eq!(new, old, "⛔ bpm=60 时新换算必须与旧算式逐值相同");
    assert!(!new.is_empty(), "夹具必须真的带音符（否则相等是空转）");
}

/// ⭐ `#225` 判据 5（内嵌腿）：`session_dispatcher` 造出来的会话在**会削波**的工程上
#[test]
fn the_embedded_dispatcher_surfaces_the_clipping_warning() {
    let scratch = Scratch::new("clip-warning");
    let mut project = project_without_note_probability();
    for track in project.tracks.values_mut() {
        track.volume_db = 24.0;
    }
    project.validate().expect("过载夹具工程必须合法");

    let mut dispatcher = super::session_dispatcher(
        &project,
        &scratch.join("clip-warning.yeban"),
        false,
        filled_project_assets(),
    )
    .expect("内嵌会话装配");
    assert_session_carries_filled_assets(&mut dispatcher, &scratch.join("clip-warning.yeban"));

    let (sha, peak, response) = render(&mut dispatcher, Channel::Http, &scratch, "clip-warning");
    let data = &response["data"];
    let warnings = data["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("warnings 必须是数组: {response}"));
    println!(
        "### 内嵌腿削波读数（逐字）: sha256={sha} peak.before={peak:.9} clippedSamples={} truePeakDbtp={} suggestedTrimDb={} warnings={}",
        data["clippedSamples"],
        data["truePeakDbtp"],
        warnings
            .iter()
            .find(|warning| warning["code"] == "exportClipping")
            .map_or(Value::Null, |warning| warning["suggestedTrimDb"].clone()),
        serde_json::to_string(warnings).expect("warnings")
    );
    assert!(
        data["clippedSamples"].as_u64().unwrap_or(0) > 0,
        "夹具必须真的削波（否则本条没有前提）: {response}"
    );
    let clipping: Vec<&Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "exportClipping")
        .collect();
    assert_eq!(
        clipping.len(),
        1,
        "削波工程必须恰好一条 exportClipping 预警: {response}"
    );
    let warning = clipping[0];
    assert_eq!(warning["code"], "exportClipping", "{warning}");
    assert_eq!(
        warning["suggestedTrimDbFormula"], "suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)",
        "{warning}"
    );
    assert!(
        warning["suggestedTrimDb"]
            .as_f64()
            .is_some_and(|value| value < 0.0),
        "必须给出负的 trim 建议: {warning}"
    );
    assert!(
        warning["loudestSource"]["track"].is_string(),
        "必须点名最响的源: {warning}"
    );
    assert_eq!(sha.len(), 64, "sha256 必须是 64 位十六进制: {sha}");
    let sources = data["sources"].as_array().expect("sources");
    assert!(!sources.is_empty(), "{response}");
    for source in sources {
        let peak = source["peak"].as_f64().expect("sources[].peak 必须是数");
        if peak > 0.0 {
            assert!(
                source["peakDbfs"].is_number(),
                "有信号的源必须有 peakDbfs: {source}"
            );
        } else {
            assert_eq!(
                source["peakDbfs"],
                Value::Null,
                "静音源的 peakDbfs 必须是 null（⛔ 不写 -inf / 0）: {source}"
            );
        }
    }
}
