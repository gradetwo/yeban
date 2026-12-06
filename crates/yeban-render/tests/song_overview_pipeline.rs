//! 整曲总览图 Phase 1 管线（`yeban_render::song_overview`）的集成判据。
//!
//! 用仓库内演示工程（`yeban_model::samples::demo_project`，真实引擎合成、
//! 无采样器）跑通全链路：渲染 → 映射 → 分析 → 缓存。民谣 B（`nengfou_b.yeban`）
//! 的全曲渲染因 6 条 Discord GM 采样器文件不在本机磁盘上而无法在本机跑通，
//! 见 folk 探针报告（不属于本测试文件的断言范围）。

use yeban_dsp::song_overview::{AnalysisOptions, TensionProfile};
use yeban_model::samples::demo_project;
use yeban_model::{
    AssetHash, ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, RoutingEdge,
    RoutingKind, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::engine_source::ArmedSfzInput;
use yeban_render::song_overview::{
    IncrementalOverviewCache, RenderSettings, SkippedReason, SongOverviewCache, SongOverviewError,
    cached_overview, cached_overview_incremental, project_bar_hashes, render_project_to_buffer,
    render_stems_to_buffers, song_overview_hash,
};

/// 演示工程没有采样器绑定 ⇒ provider 绝不能被调用（被调用即 panic）。
fn never_called_provider() -> impl FnMut(yeban_model::EntityId, &str) -> ArmedSfzInput {
    |_, _| panic!("演示工程没有采样器绑定，provider 不应被调用")
}

#[test]
fn rendering_the_demo_project_produces_a_real_master() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let rendered =
        render_project_to_buffer(&project, &settings, never_called_provider()).expect("渲染");

    // 帧数：保留节点上最晚的摆放末端是 9600 tick（音频摆放）⇒ 5 s @ 120 BPM。
    assert_eq!(rendered.frames, 240_000, "9600 tick @ 120 BPM = 5 s");
    assert_eq!(rendered.samples.len(), 480_000);
    assert_eq!(rendered.sample_rate, 48_000);
    println!("### [demo-render] peak={:.6}", rendered.peak());
    assert!(
        rendered.peak() > 0.01,
        "MIDI 轨必须出声，实测峰值 {}",
        rendered.peak()
    );

    // 两条纯音频轨（贝斯、铺底）被跳过并如实登记；其余 4 条 MIDI 轨正常渲染。
    assert_eq!(rendered.skipped_tracks.len(), 2);
    for skipped in &rendered.skipped_tracks {
        assert_eq!(skipped.reason, SkippedReason::AudioClipsOnly);
    }
    let skipped_names: Vec<&str> = rendered
        .skipped_tracks
        .iter()
        .map(|skipped| project.tracks[&skipped.track].name.as_str())
        .collect();
    assert_eq!(skipped_names, vec!["贝斯", "铺底"]);
}

#[test]
fn the_cached_pipeline_analyses_the_demo_end_to_end() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let mut cache = SongOverviewCache::new();

    let (first, first_hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("首次分析");
    assert!(!first_hit, "首次必须是未命中");
    assert_eq!((cache.hits(), cache.misses()), (0, 1));

    let (second, second_hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("二次分析");
    assert!(second_hit, "第二次同一哈希必须命中，不重算");
    assert_eq!((cache.hits(), cache.misses()), (1, 1));
    assert_eq!(first, second, "缓存返回的结果必须与现算逐位相同");

    // 总览形状：谱面 4 拍、音频 10 拍 ⇒ 3 小节；各列长度一致。
    assert_eq!(first.song_meta.total_bars, 3);
    assert!((first.song_meta.duration_sec - 5.0).abs() < 1e-6);
    assert_eq!(first.song_meta.base_bpm, 120.0);
    let series = &first.bar_series;
    assert_eq!(series.len(), 3);
    for column_len in [
        series.time_sec.len(),
        series.section.len(),
        series.tension.len(),
        series.valence_hue.len(),
        series.lufs_short.len(),
        series.lufs_momentary_max.len(),
        series.score_dyn.len(),
        series.envelope_lo.len(),
        series.envelope_hi.len(),
        series.target_deviation.len(),
        series.density_pitched_onsets_per_beat.len(),
        series.density_pitched_duty.len(),
        series.density_perc_onsets_per_beat.len(),
        series.bands_tilted_db.len(),
    ] {
        assert_eq!(column_len, 3, "各列长度必须恒等于总小节数");
    }
    // 段落标签来自演示工程的 sections（Intro 起于 0 拍）。
    assert_eq!(series.section[0], "Intro");
    // 数值合理性：张力在 [0,1] 内、频段能量有限、第一小节有谱面力度。
    for &tension in &series.tension {
        assert!((0.0..=1.0).contains(&tension), "张力 {tension} 越界");
    }
    for bands in &series.bands_tilted_db {
        for &db in bands {
            assert!(db.is_finite(), "频段能量必须有限");
        }
    }
    assert!(series.score_dyn[0] > 0.0, "第一小节必须有起音");
    println!(
        "### [demo-overview] bars={} climax_bar={} climax_tension={:.3} dynamic_range_lu={:.2} lufs_short={:?} tension={:?}",
        first.song_meta.total_bars,
        first.structural_summary.climax_bar,
        first.structural_summary.climax_tension,
        first.structural_summary.dynamic_range_lu,
        series.lufs_short,
        series.tension,
    );
}

#[test]
fn the_hash_changes_when_the_project_or_the_settings_change() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let base = song_overview_hash(&project, &settings, &AnalysisOptions::default());
    assert_eq!(
        base,
        song_overview_hash(&project, &settings, &AnalysisOptions::default()),
        "同一输入同一哈希"
    );

    let mut faster = project.clone();
    faster.bpm = 121.0;
    assert_ne!(
        base,
        song_overview_hash(&faster, &settings, &AnalysisOptions::default()),
        "工程内容变化 ⇒ 哈希变 ⇒ 缓存失效"
    );

    let mut other_seed = settings;
    other_seed.seed = 1;
    assert_ne!(
        base,
        song_overview_hash(&project, &other_seed, &AnalysisOptions::default()),
        "渲染设置变化 ⇒ 哈希变 ⇒ 缓存失效"
    );

    // Phase 2：分析选项（曲风档 / 期望等级表）同样进哈希 —— 同一工程换档
    // 必须是不命中的另一条缓存项，⛔ 不许返回 Default 档的旧结果。
    let orchestral = AnalysisOptions::with_profile(TensionProfile::Orchestral);
    assert_ne!(
        base,
        song_overview_hash(&project, &settings, &orchestral),
        "曲风档变化 ⇒ 哈希变 ⇒ 缓存失效"
    );
    let mut levels = AnalysisOptions::default();
    levels.expected_levels.insert("Intro".to_string(), 5);
    assert_ne!(
        base,
        song_overview_hash(&project, &settings, &levels),
        "期望等级表变化 ⇒ 哈希变 ⇒ 缓存失效"
    );
}

#[test]
fn profile_and_expected_levels_flow_through_the_cache() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let mut cache = SongOverviewCache::new();

    let (defaulted, _) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("Default 档分析");
    assert_eq!(defaulted.song_meta.profile, "default");

    // 换 Orchestral 档：未命中（新哈希）、档名进 meta、至少一小节张力变了。
    let (orchestral, hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::with_profile(TensionProfile::Orchestral),
        never_called_provider(),
    )
    .expect("Orchestral 档分析");
    assert!(!hit, "换档必须是未命中");
    assert_eq!(orchestral.song_meta.profile, "orchestral");
    assert_ne!(
        defaulted.bar_series.tension, orchestral.bar_series.tension,
        "换档后张力列必须变（否则档位没生效）"
    );

    // 同档再调：命中，逐位相同。
    let (again, hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::with_profile(TensionProfile::Orchestral),
        never_called_provider(),
    )
    .expect("同档二次分析");
    assert!(hit, "同档二次必须是命中");
    assert_eq!(orchestral, again);

    // 期望等级表：Intro L5（带 [0.75, 1.0]）⇒ 第一小节有带，且张力低于带下沿
    // 时偏离 > 0（演示工程第一小节张力 < 0.75，见打印值）。
    let mut levels = AnalysisOptions::default();
    levels.expected_levels.insert("Intro".to_string(), 5);
    let (targeted, hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &levels,
        never_called_provider(),
    )
    .expect("带期望等级的分析");
    assert!(!hit, "新期望等级表必须是未命中");
    assert_eq!(targeted.bar_series.envelope_lo[0], 0.75);
    assert_eq!(targeted.bar_series.envelope_hi[0], 1.0);
    assert!(
        targeted.bar_series.target_deviation[0] > 0.0,
        "第一小节张力 {} 应在 L5 带之下、偏离 > 0",
        targeted.bar_series.tension[0]
    );
}

#[test]
fn sample_rate_mismatch_is_a_loud_error() {
    let project = demo_project();
    let settings = RenderSettings::new(44_100, 0);
    let error = render_project_to_buffer(&project, &settings, never_called_provider())
        .expect_err("采样率不一致必须响亮失败");
    assert_eq!(
        error,
        SongOverviewError::SampleRateMismatch {
            expected_hz: 48_000,
            got_hz: 44_100,
        }
    );
}

#[test]
fn an_empty_project_is_a_loud_error_not_silence() {
    let master = yeban_model::EntityId::default();
    let mut project = YebanProjectV1::default();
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
    let error = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect_err("无内容工程必须响亮失败");
    assert_eq!(error, SongOverviewError::EmptyProject);
}

/// 音频-only 工程：一条 Audio 轨 ＋ 一条非静音音频摆放（1 秒 @ 120 BPM）。
///
/// `routed = true` 时该轨连到 Master；`false` 时只把节点放进 routing_graph，
/// 故意不建边 —— 时间线上仍有可见摆放，但保留子图到不了它。
fn audio_only_project(routed: bool) -> YebanProjectV1 {
    let master: EntityId = "01J8ZQ00000000000000000001"
        .parse()
        .expect("夹具 ULID 必须合法");
    let track_id = EntityId::new();
    let clip_id = EntityId::new();
    let placement_id = EntityId::new();
    let edge_id = EntityId::new();
    let mut project = YebanProjectV1 {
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
    project.clip_pool.insert(
        clip_id,
        ClipPoolEntry {
            id: clip_id,
            name: "recorded-silence".to_owned(),
            content: ClipContent::Audio {
                asset: AssetHash::of_bytes(b"silence-take"),
                gain_db: 0.0,
                stretch_ratio: 1.0,
                pitch_shift_cents: 0.0,
            },
        },
    );
    let mut track = TrackV3 {
        id: track_id,
        name: "Audio".to_owned(),
        kind: TrackKind::Audio,
        ..TrackV3::default()
    };
    track.clips.insert(
        placement_id,
        ClipPlacement {
            id: placement_id,
            clip_id,
            start_tick: 0,
            duration_ticks: 1_920,
            loop_config: LoopConfig::default(),
            muted: false,
            offset_samples: None,
            fade_in_ticks: None,
            fade_out_ticks: None,
            source_start_samples: None,
        },
    );
    project.tracks.insert(track_id, track);
    project.routing_graph.nodes.push(track_id);
    if routed {
        project.routing_graph.edges.insert(
            edge_id,
            RoutingEdge {
                id: edge_id,
                source_node: track_id,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project
}

/// 有路由、但摆放时长为 0：仍是有内容，不能报空工程。
#[test]
fn zero_length_audio_placement_is_not_empty_project() {
    let mut project = audio_only_project(true);
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.duration_ticks = 0;
        }
    }
    let error = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect_err("0 时长摆放推导不出帧数，必须响亮失败");
    assert_eq!(
        error,
        SongOverviewError::VisibleContentWithoutFrames { placements: 1 }
    );
    assert!(
        !error.to_string().contains("工程为空"),
        "有摆放时不得称工程为空: {error}"
    );
}

/// 有路由、但片段池缺条目（悬挂摆放）：仍是有内容，必须响亮失败。
#[test]
fn dangling_audio_placement_is_not_empty_project() {
    let mut project = audio_only_project(true);
    project.clip_pool.clear();
    let error = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect_err("片段池缺条目时推导不出帧数，必须响亮失败");
    assert_eq!(
        error,
        SongOverviewError::VisibleContentWithoutFrames { placements: 1 }
    );
    assert!(
        !error.to_string().contains("工程为空"),
        "有摆放时不得称工程为空: {error}"
    );
}

/// 有路由的音频-only 工程必须真的推导出帧并渲染，⛔ 不能报 EmptyProject。
#[test]
fn routed_audio_only_project_renders_with_nonzero_frames() {
    let project = audio_only_project(true);
    let rendered = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect("有路由的音频摆放必须能渲染");
    assert_eq!(rendered.frames, 48_000, "1920 tick @ 120 BPM = 1 秒");
}

/// 可见音频摆放在悬挂轨上：不是空工程，必须点名“未路由/不可达”。
#[test]
fn unrouted_audio_only_project_is_not_empty_project() {
    let project = audio_only_project(false);
    let error = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect_err("没有一条摆放能到达 Master，必须响亮失败");
    assert_eq!(
        error,
        SongOverviewError::VisibleContentNotRouted {
            placements: 1,
            tracks: 1,
        },
        "有可见内容但无路由，不得报 EmptyProject"
    );
    let text = error.to_string();
    assert!(text.contains("未路由"), "必须点名未路由: {text}");
    assert!(!text.contains("工程为空"), "不得称工程为空: {text}");
}

/// 可见摆放存在但全部静音：不是空工程，必须说清“全部静音、没有可听内容”。
#[test]
fn all_muted_audio_project_is_not_empty_project() {
    let mut project = audio_only_project(true);
    for track in project.tracks.values_mut() {
        for placement in track.clips.values_mut() {
            placement.muted = true;
        }
    }
    let error = render_project_to_buffer(
        &project,
        &RenderSettings::default(),
        never_called_provider(),
    )
    .expect_err("全部静音时没有可听内容，必须响亮失败");
    assert_eq!(
        error,
        SongOverviewError::VisibleContentAllMuted { placements: 1 },
        "有可见摆放但全静音，不得报 EmptyProject"
    );
    let text = error.to_string();
    assert!(text.contains("全部被静音"), "必须说清全部静音: {text}");
    assert!(!text.contains("工程为空"), "不得称工程为空: {text}");
}

#[test]
fn stems_render_each_source_track_solo() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let stems =
        render_stems_to_buffers(&project, &settings, never_called_provider()).expect("分轨渲染");

    // ⭐ **空轨不进逐轨渲染**：演示工程 6 条轨里「主音」「弦乐」「打击」**没有任何剪辑**
    // （既无 MIDI 也无音频）⇒ 确定输出静音。渲染它们只是把静音抄一遍（每条 95.8 MB：266 s / 44.1 kHz / 32-bit Float 立体声），
    // 而 `StemBuffer.audio` 全程驻留内存 ⇒ 大工程会把进程撑爆（见 `render_stems_to_buffers`
    // 里那条判据的实测读数）。剩下 3 条有内容的源轨，每条分轨与混音同帧数。
    assert_eq!(stems.len(), 3, "只有有剪辑/采样器的源轨才进逐轨渲染");
    for stem in &stems {
        assert_eq!(stem.audio.frames, 240_000);
        assert_eq!(stem.audio.sample_rate, 48_000);
    }
    // 只有鼓轨有 MIDI 剪辑摆放（贝斯/铺底只有音频剪辑，Phase 1 不渲染音频）⇒
    // 2 条静音、仅鼓轨出声。「主音/弦乐/打击」没有剪辑，已在上面被排除。
    let mut silent: Vec<&str> = stems
        .iter()
        .filter(|stem| stem.audio.peak() == 0.0)
        .map(|stem| stem.name.as_str())
        .collect();
    silent.sort_unstable();
    assert_eq!(silent, vec!["贝斯", "铺底"]);
    let sounding: Vec<&str> = stems
        .iter()
        .filter(|stem| stem.audio.peak() > 0.01)
        .map(|stem| stem.name.as_str())
        .collect();
    assert_eq!(sounding, vec!["鼓"]);
}

#[test]
fn cached_overview_reports_frequency_clash_for_the_demo() {
    let project = demo_project();
    let settings = RenderSettings::default();
    let mut cache = SongOverviewCache::new();
    let (overview, hit) = cached_overview(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("分析");
    assert!(!hit, "首次必须是未命中");
    assert_eq!(overview.schema_version, "1.2");
    let clash = &overview.frequency_clash;
    // 未超上限时条目数 = 总组数；条目按重叠度降序；数值都在定义域内
    //（差距只作参考，不再封顶 6 dB）。
    assert_eq!(clash.entries.len(), clash.total_groups.min(20));
    let mut prev_overlap = f32::INFINITY;
    for entry in &clash.entries {
        assert!((1..=3).contains(&entry.bar), "演示工程 3 小节");
        assert!(entry.band < 8);
        assert!(entry.gap_db >= 0.0 && entry.gap_db.is_finite());
        assert!((0.0..=1.0).contains(&entry.overlap));
        assert!((0.0..=1.0).contains(&entry.mean_overlap));
        assert!(entry.beats >= 1);
        assert!(entry.overlap <= prev_overlap, "条目须按重叠度降序");
        prev_overlap = entry.overlap;
    }
    println!(
        "### [demo-clash] total={} entries={:?}",
        clash.total_groups, clash.entries
    );
}

/// 双键哈希（follow-ons (b)）：同工程同键；改轨名（不入任何键）全不变；
/// 改一条发声轨的音量（音频指纹）⇒ 谱面键全不变、至少一小节音频键变。
#[test]
fn project_bar_hashes_are_deterministic_and_separate_score_from_audio() {
    let project = demo_project();
    let hashes = project_bar_hashes(&project).expect("双键投影");
    assert!(!hashes.is_empty(), "演示工程有谱面内容，应有小节双键");
    assert_eq!(
        hashes,
        project_bar_hashes(&project).expect("双键投影"),
        "同工程两次投影双键须逐位相同"
    );

    // 改轨名：谱面键与音频键都不许变（名字不入任何键）。
    let mut renamed = project.clone();
    let any_track = renamed
        .display_track_ids()
        .into_iter()
        .next()
        .expect("演示工程有轨");
    renamed.tracks.get_mut(&any_track).expect("轨在").name = "改名".to_string();
    assert_eq!(
        project_bar_hashes(&renamed).expect("双键投影"),
        hashes,
        "改轨名不得改任何双键"
    );

    // 改一条带片段的轨的音量：谱面键全不变，音频键至少一处变。
    let mut louder = project.clone();
    let sounding_track = louder
        .tracks
        .values()
        .find(|track| !track.clips.is_empty())
        .map(|track| track.id)
        .expect("演示工程有带片段的轨");
    louder
        .tracks
        .get_mut(&sounding_track)
        .expect("轨在")
        .volume_db += 3.0;
    let louder_hashes = project_bar_hashes(&louder).expect("双键投影");
    assert_eq!(louder_hashes.len(), hashes.len());
    for (before, after) in hashes.iter().zip(&louder_hashes) {
        assert_eq!(before.score, after.score, "改音量不得改谱面键");
    }
    assert!(
        hashes
            .iter()
            .zip(&louder_hashes)
            .any(|(before, after)| before.audio != after.audio),
        "改音量必须使至少一小节的音频键失效"
    );
}

/// 增量管线（follow-ons (b)）：结果与普通管线逐位一致；首次全实算、
/// 整曲命中不重算；收据与内层计数自洽。
#[test]
fn incremental_pipeline_matches_cached_overview_and_reports_stats() {
    let project = demo_project();
    let settings = RenderSettings::default();

    let mut plain_cache = SongOverviewCache::new();
    let (plain, plain_hit) = cached_overview(
        &mut plain_cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("普通管线分析");
    assert!(!plain_hit);

    let mut cache = IncrementalOverviewCache::new();
    let (first, first_hit) = cached_overview_incremental(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("增量管线首次分析");
    assert!(!first_hit, "首次必须是未命中");
    assert_eq!(first, plain, "增量管线结果须与普通管线逐位一致");
    let stats = cache
        .last_clash_stats()
        .expect("首次未命中后必须有增量收据");
    assert!(stats.computed_beats > 0, "冷缓存首次必须有实算拍数");
    assert_eq!(stats.reused_beats, 0, "冷缓存首次不得有复用");
    assert_eq!(
        cache.stem_cache().computed_beats(),
        stats.computed_beats as u64,
        "内层累计实算拍数须与收据一致"
    );

    let (second, second_hit) = cached_overview_incremental(
        &mut cache,
        &project,
        &settings,
        &AnalysisOptions::default(),
        never_called_provider(),
    )
    .expect("增量管线二次分析");
    assert!(second_hit, "同工程第二次必须整曲命中");
    assert_eq!(second, plain);
    assert_eq!(
        (cache.overviews().hits(), cache.overviews().misses()),
        (1, 1),
        "整曲缓存命中/未命中计数须为 (1, 1)"
    );
}
