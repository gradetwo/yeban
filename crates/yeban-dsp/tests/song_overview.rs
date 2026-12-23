//! 端到端口径判据：只走 `yeban-dsp` 的公开面。

//! ## 三条 timing probe：怎么跑、最近一次实测（T-FIX-2002008 补记）

use yeban_dsp::song_overview::{
    AnalysisOptions, AnomalyType, AudioInput, BAND_DB_NO_READING, ClashSeverity, NO_ENVELOPE,
    NO_LOUDNESS_READING_LUFS, NoteEvent, ScoreInput, SectionMarker, StemBandCache, StemInput,
    TempoChange, TensionProfile, adaptive_weights, analyze_repetition, analyze_song_overview,
    analyze_song_overview_with_options, analyze_song_overview_with_stems,
    analyze_song_overview_with_stems_cached, bar_hashes, bilateral_smooth,
    circle_of_fifths_distance, envelope_band, envelope_deviation, roughness_of_midis,
    score_bar_hash, severity_band, stem_sample_fingerprint,
};

/// 正弦夹具（相位用 `f64` 算），返回交错立体声。
fn sine_stereo(amplitude: f32, frequency: f64, sample_rate: f32, len: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(len * 2);
    for i in 0..len {
        let phase = std::f64::consts::TAU * frequency * i as f64 / f64::from(sample_rate);
        let sample = (f64::from(amplitude) * phase.sin()) as f32;
        out.push(sample);
        out.push(sample);
    }
    out
}

/// 两正弦叠加（等幅），返回交错立体声。
fn two_sine_stereo(
    amplitude: f32,
    freq_a: f64,
    freq_b: f64,
    sample_rate: f32,
    len: usize,
) -> Vec<f32> {
    let mut out = Vec::with_capacity(len * 2);
    for i in 0..len {
        let phase_a = std::f64::consts::TAU * freq_a * i as f64 / f64::from(sample_rate);
        let phase_b = std::f64::consts::TAU * freq_b * i as f64 / f64::from(sample_rate);
        let sample = (f64::from(amplitude) * (phase_a.sin() + phase_b.sin())) as f32;
        out.push(sample);
        out.push(sample);
    }
    out
}

fn note(
    start_beat: f32,
    duration_beats: f32,
    midi: u8,
    velocity: u8,
    track: u32,
    is_percussion: bool,
) -> NoteEvent {
    NoteEvent {
        start_beat,
        duration_beats,
        midi,
        velocity,
        track,
        is_percussion,
    }
}

fn score_with(notes: Vec<NoteEvent>) -> ScoreInput {
    ScoreInput {
        notes,
        ..ScoreInput::default()
    }
}

#[test]
fn empty_inputs_give_empty_series() {
    let overview = analyze_song_overview(&ScoreInput::default(), None);
    assert_eq!(
        overview.song_meta.total_bars, 0,
        "空谱面且无音频时总小节数为 0"
    );
    assert!(overview.bar_series.is_empty(), "空输入时 bar_series 为空");
    assert_eq!(
        overview.structural_summary.climax_bar, 0,
        "无小节时高潮小节为 0"
    );
    assert_eq!(
        overview.structural_summary.climax_tension, 0.0,
        "无小节时高潮张力为 0"
    );
    assert!(overview.diagnostics().is_empty(), "空输入时无诊断异常");
}

#[test]
fn silence_gives_zero_tension_and_floor_values() {
    let samples = vec![0.0f32; 48_000 * 2 * 2];
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 1);
    assert_eq!(
        overview.bar_series.tension[0], 0.0,
        "静音 + 无音符时张力为 0"
    );
    assert_eq!(
        overview.bar_series.lufs_short[0], NO_LOUDNESS_READING_LUFS,
        "3 s 短时窗未满时 lufs_short 记哨兵值 −70"
    );
    assert_eq!(
        overview.bar_series.lufs_momentary_max[0], NO_LOUDNESS_READING_LUFS,
        "静音时瞬时最大值记哨兵值 −70"
    );
    assert!(
        overview.bar_series.bands_tilted_db[0]
            .iter()
            .all(|&v| v == BAND_DB_NO_READING),
        "静音时 8 频段全为 −120 dB 底"
    );
    assert_eq!(
        overview.bar_series.score_dyn[0], 0.0,
        "无起音时谱面力度为 0"
    );
}

#[test]
fn near_silent_bar_lufs_is_clamped_to_sentinel() {
    let mut samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 2);
    samples.extend(vec![0.0f32; 48_000 * 4 * 2]);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let notes: Vec<NoteEvent> = (0..12)
        .map(|b| note(b as f32, 1.0, 60, 100, 0, false))
        .collect();
    let overview = analyze_song_overview(&score_with(notes), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 3);
    assert!(
        overview
            .bar_series
            .lufs_short
            .iter()
            .all(|&v| (-70.0..=0.0).contains(&v)),
        "lufs_short 全部落在 [−70, 0] 内，实际 {:?}",
        overview.bar_series.lufs_short
    );
    assert_eq!(
        overview.bar_series.lufs_short[2], NO_LOUDNESS_READING_LUFS,
        "全静音小节的 lufs_short 记哨兵值 −70，不应是 −1009 之类的有限极端值"
    );
    assert!(
        overview.bar_series.lufs_momentary_max[2] == NO_LOUDNESS_READING_LUFS,
        "全静音小节的瞬时最大值记哨兵值 −70，实际 {}",
        overview.bar_series.lufs_momentary_max[2]
    );
    assert!(
        overview.structural_summary.dynamic_range_lu < 70.0,
        "动态范围应小于 70 LU，实际 {}",
        overview.structural_summary.dynamic_range_lu
    );
}

#[test]
fn single_sine_1400hz_puts_energy_in_presence_band() {
    let samples = sine_stereo(0.1, 1400.0, 48_000.0, 48_000);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 1);
    let bands = overview.bar_series.bands_tilted_db[0];
    let band5 = bands[4];
    assert!(
        (-22.5..-19.0).contains(&band5),
        "Band 5 倾斜后读数应约 −20.76 dB，实际 {band5}"
    );
    let max_band = bands
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap())
        .map(|(i, _)| i)
        .unwrap();
    assert_eq!(max_band, 4, "1400 Hz 正弦的最亮频段应为 Band 5，下标 4");
    assert!(
        band5 - bands[0] > 15.0,
        "Band 5 应比 Sub 频段亮 15 dB 以上，实际差值 {}",
        band5 - bands[0]
    );
}

#[test]
fn tilt_compensates_equal_amplitude_sines() {
    let samples = two_sine_stereo(0.2, 55.0, 15000.0, 48_000.0, 96_000);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    let bands = overview.bar_series.bands_tilted_db[0];
    let diff = bands[7] - bands[0];
    assert!(
        (30.0..45.0).contains(&diff),
        "等幅正弦的倾斜差应约 37.7 dB，实际 {diff}"
    );
    assert!(bands[7] > bands[0], "高频段倾斜后应亮于低频段");
}

#[test]
fn loudness_matches_gated_reference() {
    let mut samples = sine_stereo(0.1, 997.0, 48_000.0, 144_000);
    samples.extend(std::iter::repeat_n(0.0f32, 48_000 * 2));
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 2);
    assert_eq!(
        overview.bar_series.lufs_short[0], NO_LOUDNESS_READING_LUFS,
        "第一小节中心 1 s 时短时窗未满"
    );
    assert!(
        (-20.6..-19.4).contains(&overview.bar_series.lufs_short[1]),
        "第二小节短时 LUFS 应约 −20.0，实际 {}",
        overview.bar_series.lufs_short[1]
    );
    assert!(
        (-20.6..-19.4).contains(&overview.bar_series.lufs_momentary_max[0]),
        "第一小节瞬时最大值应约 −20.0，实际 {}",
        overview.bar_series.lufs_momentary_max[0]
    );
}

#[test]
fn roughness_known_answers() {
    let single = roughness_of_midis(&[60]);
    assert!(single < 0.01, "单音 C4 的粗糙度应 < 0.01，实际 {single}");
    let minor_second = roughness_of_midis(&[60, 61]);
    assert!(
        (0.3..0.7).contains(&minor_second),
        "小二度 C4+C#4 的粗糙度应约 0.5，实际 {minor_second}"
    );
    let octave = roughness_of_midis(&[60, 72]);
    assert!(octave < 0.1, "八度 C4+C5 的粗糙度应 < 0.1，实际 {octave}");
    assert!(octave < minor_second, "八度应比小二度协和");
    let major_triad = roughness_of_midis(&[60, 64, 67]);
    assert!(
        major_triad < 0.7,
        "大三和弦的粗糙度应有界（< 0.7），实际 {major_triad}"
    );
    assert!(
        major_triad > single,
        "和弦应比单音粗糙，实际 {major_triad} vs {single}"
    );
}

#[test]
fn circle_of_fifths_known_answers() {
    let mut tonic_only = [0.0f32; 12];
    tonic_only[0] = 1.0;
    assert!(
        circle_of_fifths_distance(&tonic_only, 0) < 1e-6,
        "纯主音轮廓的五度圈偏移应为 0"
    );
    let mut tritone = [0.0f32; 12];
    tritone[6] = 1.0;
    let d = circle_of_fifths_distance(&tritone, 0);
    assert!((d - 1.0).abs() < 1e-6, "三全音偏移应为 1.0，实际 {d}");
    let mut fifth = [0.0f32; 12];
    fifth[0] = 1.0;
    fifth[7] = 1.0;
    let d = circle_of_fifths_distance(&fifth, 0);
    assert!(
        (d - 0.1294).abs() < 0.001,
        "C+G 均权偏移应约 0.1294，实际 {d}"
    );
}

#[test]
fn bilateral_smooth_known_answers() {
    let wiggle = [0.5, 0.55, 0.5, 0.55, 0.5, 0.55, 0.5, 0.55];
    let out = bilateral_smooth(&wiggle, &[0]);
    assert!(
        (out[1] - 0.5255).abs() < 0.002,
        "小抖动的平滑值应约 0.5255，实际 {}",
        out[1]
    );
    let step = [0.2, 0.2, 0.2, 0.2, 0.9, 0.9, 0.9, 0.9];
    let out = bilateral_smooth(&step, &[0]);
    assert!(out[3] < 0.21, "阶跃前最后一拍应仍约 0.2，实际 {}", out[3]);
    assert!(out[4] > 0.89, "阶跃后第一拍应仍约 0.9，实际 {}", out[4]);
    let out = bilateral_smooth(&step, &[0, 4]);
    assert_eq!(out[3], 0.2, "硬切断后阶跃前一拍应精确为 0.2");
    assert_eq!(out[4], 0.9, "硬切断后阶跃后一拍应精确为 0.9");
}

#[test]
fn density_clusters_chord_to_one_onset() {
    let mut notes = vec![
        note(0.0, 1.0, 60, 100, 0, false),
        note(0.0, 1.0, 64, 100, 0, false),
        note(0.0, 1.0, 67, 100, 0, false),
        note(0.0, 1.0, 72, 100, 0, false),
        note(0.0, 1.0, 76, 100, 0, false),
        note(0.0, 1.0, 79, 100, 0, false),
        note(1.0, 1.0, 62, 100, 0, false),
        note(2.0, 1.0, 62, 100, 0, false),
        note(3.0, 1.0, 62, 100, 0, false),
    ];
    for beat in 0..4 {
        notes.push(note(beat as f32, 0.25, 36, 100, 1, true));
    }
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.song_meta.total_bars, 1);
    assert!(
        (overview.bar_series.density_pitched_onsets_per_beat[0] - 1.0).abs() < 1e-6,
        "聚类后旋律 Onset 率应精确为 1.0，实际 {}",
        overview.bar_series.density_pitched_onsets_per_beat[0]
    );
    assert!(
        (overview.bar_series.density_pitched_duty[0] - 1.0).abs() < 1e-6,
        "满铺四分音符的占空比应精确为 1.0，实际 {}",
        overview.bar_series.density_pitched_duty[0]
    );
    assert!(
        (overview.bar_series.density_perc_onsets_per_beat[0] - 1.0).abs() < 1e-6,
        "鼓点 Onset 率应精确为 1.0，实际 {}",
        overview.bar_series.density_perc_onsets_per_beat[0]
    );
}

#[test]
fn single_note_tension_known_value() {
    let notes = vec![note(0.0, 4.0, 60, 100, 0, false)];
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.song_meta.total_bars, 1);
    let expected_weights = [0.15, 0.60, 0.10, 0.075, 0.075];
    for (i, (got, want)) in overview
        .effective_weights
        .iter()
        .zip(expected_weights.iter())
        .enumerate()
    {
        assert!(
            (got - want).abs() < 1e-6,
            "第 {i} 维有效权重应为 {want}，实际 {got}"
        );
    }
    let tension = overview.bar_series.tension[0];
    assert!(
        (0.27..0.30).contains(&tension),
        "单音 C4 全音符的张力应约 0.28（自适应权重下），实际 {tension}"
    );
}

#[test]
fn minor_second_raises_tension() {
    let notes = vec![
        note(0.0, 4.0, 60, 100, 0, false),
        note(4.0, 4.0, 60, 100, 0, false),
        note(4.0, 4.0, 61, 100, 0, false),
    ];
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.song_meta.total_bars, 2);
    let rise = overview.bar_series.tension[1] - overview.bar_series.tension[0];
    assert!(
        rise > 0.03,
        "小二度小节的张力应比单音小节高 0.03 以上，实际上升 {rise}"
    );
}

#[test]
fn marker_sections_label_bars() {
    let mut notes = Vec::new();
    for bar in 0..4 {
        notes.push(note(bar as f32 * 4.0, 4.0, 60, 100, 0, false));
    }
    let mut score = score_with(notes);
    score.markers = vec![
        SectionMarker {
            bar: 1,
            end_bar: None,
            label: "Intro".to_string(),
            expected_level: None,
        },
        SectionMarker {
            bar: 3,
            end_bar: None,
            label: "Chorus".to_string(),
            expected_level: None,
        },
    ];
    let overview = analyze_song_overview(&score, None);
    assert_eq!(
        overview.bar_series.section,
        vec!["Intro", "Intro", "Chorus", "Chorus"],
        "段落标签应按最近 Marker 划分"
    );
}

#[test]
fn diagnostics_low_mid_buildup() {
    let mut samples = Vec::with_capacity(48_000 * 16 * 2);
    for i in 0..48_000 * 16 {
        let p300 = std::f64::consts::TAU * 300.0 * i as f64 / 48_000.0;
        let p1000 = std::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0;
        let sample = (0.3 * p300.sin() + 0.02 * p1000.sin()) as f32;
        samples.push(sample);
        samples.push(sample);
    }
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 8);
    let found = overview
        .diagnostics()
        .iter()
        .find(|a| a.anomaly_type == AnomalyType::LowMidBuildup);
    let anomaly = found.expect("300 Hz 主导 8 小节应报 low_mid_buildup");
    assert_eq!(anomaly.bars, [1, 8], "淤积区间应覆盖全部 8 小节");
    assert!(
        anomaly.description.contains("250-500"),
        "描述应点名 Band 3（250-500Hz），实际 {}",
        anomaly.description
    );

    let samples = sine_stereo(0.3, 1000.0, 48_000.0, 48_000 * 16);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert!(
        overview
            .diagnostics()
            .iter()
            .all(|a| a.anomaly_type != AnomalyType::LowMidBuildup),
        "1000 Hz 独奏不应报 low_mid_buildup"
    );
}

#[test]
fn diagnostics_low_mid_buildup_ignores_missing_sub_and_air() {
    // 平衡的中频原声混音（150/350/700/1400/3200 Hz 均衡，不含 Sub 20-90Hz 与 Air 10-20kHz）：
    // 不应因缺少超低频/空气感频段被 -120 dB 本底拉低均值而误报 low_mid_buildup。
    let mut samples = Vec::with_capacity(48_000 * 16 * 2);
    for i in 0..48_000 * 16 {
        let t = i as f64 / 48_000.0;
        let s = (0.14 * (std::f64::consts::TAU * 150.0 * t).sin()
            + 0.10 * (std::f64::consts::TAU * 350.0 * t).sin()
            + 0.08 * (std::f64::consts::TAU * 700.0 * t).sin()
            + 0.06 * (std::f64::consts::TAU * 1400.0 * t).sin()
            + 0.045 * (std::f64::consts::TAU * 3200.0 * t).sin()) as f32;
        samples.push(s);
        samples.push(s);
    }
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&ScoreInput::default(), Some(&audio));
    assert!(
        overview
            .diagnostics()
            .iter()
            .all(|a| a.anomaly_type != AnomalyType::LowMidBuildup),
        "均衡的缺超低/缺空气感原声混音不应误报 low_mid_buildup: {:?}",
        overview.diagnostics()
    );
}

#[test]
fn diagnostics_compression_squash() {
    let mut notes = Vec::new();
    for (bar, velocity) in [30u8, 43, 56, 69, 82, 95, 108, 120].iter().enumerate() {
        notes.push(note(bar as f32 * 4.0, 4.0, 60, *velocity, 0, false));
    }
    let samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 16);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&score_with(notes.clone()), Some(&audio));
    assert_eq!(overview.song_meta.total_bars, 8);
    let found = overview
        .diagnostics()
        .iter()
        .find(|a| a.anomaly_type == AnomalyType::CompressionSquash);
    let anomaly = found.expect("力度爬升 + LUFS 平头应报 compression_squash");
    assert_eq!(anomaly.bars, [2, 8], "压扁区间应为 [2, 8]");

    let mut samples = Vec::with_capacity(48_000 * 16 * 2);
    for i in 0..48_000 * 16 {
        let bar = i / (48_000 * 2);
        let amplitude = 0.02 + 0.03 * bar as f32;
        let phase = std::f64::consts::TAU * 997.0 * i as f64 / 48_000.0;
        let sample = amplitude * phase.sin() as f32;
        samples.push(sample);
        samples.push(sample);
    }
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&score_with(notes), Some(&audio));
    assert!(
        overview.diagnostics().is_empty(),
        "响度同步爬升时不应报任何异常，实际 {:?}",
        overview.diagnostics()
    );
}

#[test]
fn output_shape_matches_design_schema() {
    let mut notes = Vec::new();
    for bar in 0..4 {
        notes.push(note(bar as f32 * 4.0, 4.0, 60, 100, 0, false));
    }
    let samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 8);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let overview = analyze_song_overview(&score_with(notes), Some(&audio));
    assert_eq!(overview.schema_version, "1.2");
    assert_eq!(
        overview.band_definitions_hz,
        [
            [20.0, 90.0],
            [90.0, 250.0],
            [250.0, 500.0],
            [500.0, 1000.0],
            [1000.0, 2000.0],
            [2000.0, 5000.0],
            [5000.0, 10000.0],
            [10000.0, 20000.0],
        ],
        "频段定义应与设计稿 §4.1 的表逐项一致"
    );
    assert_eq!(overview.song_meta.total_bars, 4);
    assert_eq!(overview.song_meta.base_bpm, 120.0);
    assert_eq!(overview.song_meta.key_signature, "C major");
    assert_eq!(overview.song_meta.profile, "default");
    let weight_sum: f32 = overview.effective_weights.iter().sum();
    assert!(
        (weight_sum - 1.0).abs() < 1e-6,
        "有效权重和须为 1.0，实际 {weight_sum}"
    );
    assert_eq!(overview.effective_weights.len(), 5);
    assert!(
        overview
            .effective_weights
            .iter()
            .all(|&w| (0.0..=1.0).contains(&w)),
        "有效权重各维须在 [0, 1] 内，实际 {:?}",
        overview.effective_weights
    );
    let series = &overview.bar_series;
    assert_eq!(series.len(), 4);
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
        assert_eq!(column_len, 4, "列式数组各列长度须等于总小节数");
    }
    assert!((1..=4).contains(&overview.structural_summary.climax_bar));
    assert!(overview.structural_summary.dynamic_range_lu >= 0.0);
    assert!(
        series.tension.iter().all(|&t| (0.0..=1.0).contains(&t)),
        "张力须在 [0, 1] 内"
    );
    assert!(
        series
            .valence_hue
            .iter()
            .all(|&h| (-1.0..=1.0).contains(&h)),
        "效价值色相须在 [−1, 1] 内"
    );
}

#[test]
fn analyze_is_deterministic() {
    let notes = vec![
        note(0.0, 4.0, 60, 100, 0, false),
        note(4.0, 4.0, 61, 90, 1, false),
        note(0.0, 0.5, 36, 110, 2, true),
    ];
    let samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 4);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let first = analyze_song_overview(&score_with(notes.clone()), Some(&audio));
    let second = analyze_song_overview(&score_with(notes), Some(&audio));
    assert_eq!(first, second, "同一输入两次分析须逐位相等");
}

/// 三个 timing probe 的耗时预算（设计目标 < 30 ms；当前实测可达口径见分档表）。
///
/// 探针耗时随可用并行度缩放（rayon 并行分轨/逐拍分析），单值预算只覆盖
/// 96 核参考机。分档依据（T-FIX-2016200，活尖端 0973ccaa，Kunpeng-920，
/// dense+stems best-of-3 同机 taskset 对照）：96 核 211 ms、16 核 297 ms、
/// 8 核 418 ms、4 核 670 ms、2 核 1258 ms、1 核 2532 ms；上报机 4 vCPU
/// 读数 1194–1428 ms（单核比参考机慢约 2x）。每档取参考读数 ×2.2 取整，
/// 仍能拦截数量级回归；`SONG_OVERVIEW_BUDGET_MS` 可显式覆盖。
/// 档位：≥16 核 800 ms；8–15 核 1000 ms；4–7 核 1800 ms；2–3 核 2800 ms；1 核 5600 ms。
const TIMING_BUDGET_MS: u128 = 800;

/// 可用并行度（核数）；取不到时响亮失败，不静默回落到 1 核最大档。
fn available_cores() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or_else(|e| panic!("available_parallelism 失败，无法确定计时预算档位: {e}"))
}

/// 按可用并行度分档的默认预算（档位见 [`TIMING_BUDGET_MS`]）。
fn tiered_timing_budget_ms() -> u128 {
    let cores = available_cores();
    if cores >= 16 {
        TIMING_BUDGET_MS
    } else if cores >= 8 {
        1000
    } else if cores >= 4 {
        1800
    } else if cores >= 2 {
        2800
    } else {
        5600
    }
}

/// 读生效预算：默认按可用并行度分档；`SONG_OVERVIEW_BUDGET_MS` 可覆盖
fn timing_budget_ms() -> u128 {
    match std::env::var("SONG_OVERVIEW_BUDGET_MS") {
        Ok(raw) => raw
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("SONG_OVERVIEW_BUDGET_MS 不是整数毫秒: {raw:?}")),
        Err(_) => tiered_timing_budget_ms(),
    }
}

/// 预算来源说明：环境变量覆盖，或分档默认值（带可用并行度）。
fn timing_budget_source() -> String {
    if std::env::var_os("SONG_OVERVIEW_BUDGET_MS").is_some() {
        "SONG_OVERVIEW_BUDGET_MS".to_string()
    } else {
        let cores = available_cores();
        format!(
            "TIERED_DEFAULT({cores} core{})",
            if cores == 1 { "" } else { "s" }
        )
    }
}

/// 超预算就响亮失败：panic 文案带实测值、预算与来源，脚本/日志可直接定位。
#[track_caller]
fn assert_within_timing_budget(probe: &str, best: std::time::Duration) {
    let budget = timing_budget_ms();
    let source = timing_budget_source();
    eprintln!(
        "TIMING-GATE {probe}: best={best:?} ({:.3} ms) budget={budget} ms from {source}",
        best.as_secs_f64() * 1000.0
    );
    assert!(
        best.as_millis() <= budget,
        "{probe} 超出耗时预算：best={best:?} > {budget} ms（预算来源 {source}）。\
         这是设计稿 §9.1 的回归门禁，不是噪声断言；预算已按可用并行度分档，若仍确认是机器慢，用 \
         SONG_OVERVIEW_BUDGET_MS 显式放宽并在回执里写明机器规格。"
    );
}

/// 4 分钟全曲纯计算耗时实测（`#[ignore]`：只在 release 档手动跑，不进常规套件）。
#[test]
#[ignore = "release-only timing probe; run scripts/gates/check_song_overview_timing.sh (tiered budget)"]
fn four_minute_timing_probe() {
    use std::time::Instant;
    let samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 240);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let mut notes = Vec::new();
    for bar in 0..120 {
        for beat in 0..4 {
            notes.push(note(bar as f32 * 4.0 + beat as f32, 1.0, 60, 100, 0, false));
        }
    }
    let score = score_with(notes);
    let start = Instant::now();
    let overview = analyze_song_overview(&score, Some(&audio));
    let elapsed = start.elapsed();
    assert_eq!(overview.song_meta.total_bars, 120);
    eprintln!("4 分钟全曲纯计算耗时：{elapsed:?}");
    assert!(
        elapsed.as_millis() < 10_000,
        "4 分钟分析耗时应 < 10 s，实际 {elapsed:?}"
    );
    assert_within_timing_budget("four_minute", elapsed);
}

/// 真实歌曲规模夹具（(c) 30 ms 量测口径）：120 小节、4/4、120 BPM、8 轨、
fn dense_song_fixture() -> (ScoreInput, Vec<f32>) {
    let mut notes = Vec::new();
    for bar in 0..120u32 {
        let base = bar as f32 * 4.0;
        for track in 0..4u32 {
            for step in 0..16u32 {
                notes.push(note(
                    base + step as f32 * 0.25,
                    0.25,
                    48 + ((bar + step + track * 3) % 24) as u8,
                    70 + ((step * 7 + track * 11) % 50) as u8,
                    track,
                    false,
                ));
            }
        }
        for track in 4..6u32 {
            for step in 0..8u32 {
                notes.push(note(
                    base + step as f32 * 0.5,
                    0.5,
                    40 + ((bar + step + track) % 16) as u8,
                    80,
                    track,
                    false,
                ));
            }
        }
        for beat in 0..4u32 {
            notes.push(note(base + beat as f32, 1.0, 60, 90, 6, false));
            notes.push(note(base + beat as f32 * 0.25, 0.25, 36, 100, 7, true));
            for extra in 1..4u32 {
                notes.push(note(
                    base + beat as f32 + extra as f32 * 0.25,
                    0.25,
                    42,
                    60,
                    7,
                    true,
                ));
            }
        }
    }
    let len = 48_000 * 240;
    let mut samples = Vec::with_capacity(len * 2);
    for i in 0..len {
        let t = i as f64 / 48_000.0;
        let sample = (0.05 * (std::f64::consts::TAU * 110.0 * t).sin()
            + 0.04 * (std::f64::consts::TAU * 220.0 * t).sin()
            + 0.04 * (std::f64::consts::TAU * 440.0 * t).sin()
            + 0.03 * (std::f64::consts::TAU * 880.0 * t).sin()
            + 0.02 * (std::f64::consts::TAU * 1760.0 * t).sin()) as f32;
        samples.push(sample);
        samples.push(sample);
    }
    (score_with(notes), samples)
}

/// (c) 量测探针：真实规模稠密谱面 + 4 分钟多分量音频，无分轨。
#[test]
#[ignore = "release-only timing probe; run scripts/gates/check_song_overview_timing.sh (tiered budget)"]
fn dense_song_timing_probe() {
    use std::time::Instant;
    let (score, samples) = dense_song_fixture();
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    eprintln!(
        "dense fixture: notes={}, bars=120, audio_frames={}",
        score.notes.len(),
        samples.len() / 2
    );
    let mut best = std::time::Duration::MAX;
    for run in 0..3 {
        let start = Instant::now();
        let overview = analyze_song_overview(&score, Some(&audio));
        let elapsed = start.elapsed();
        assert_eq!(overview.song_meta.total_bars, 120);
        eprintln!("dense run {run}: {elapsed:?}");
        best = best.min(elapsed);
    }
    assert_within_timing_budget("dense", best);
}

/// (c) 量测探针：真实规模 + 6 条分轨（分轨频率打架路径全开）。
#[test]
#[ignore = "release-only timing probe; run scripts/gates/check_song_overview_timing.sh (tiered budget)"]
fn dense_song_with_stems_timing_probe() {
    use std::time::Instant;
    let (score, samples) = dense_song_fixture();
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let stem_samples: Vec<Vec<f32>> = [110.0f64, 220.0, 330.0, 440.0, 550.0, 660.0]
        .iter()
        .map(|&freq| sine_stereo(0.08, freq, 48_000.0, 48_000 * 240))
        .collect();
    let ids: Vec<String> = (0..6).map(|i| format!("track-{i}")).collect();
    let names: Vec<String> = (0..6).map(|i| format!("Stem {i}")).collect();
    let stems: Vec<StemInput<'_>> = stem_samples
        .iter()
        .enumerate()
        .map(|(i, buf)| StemInput {
            track_id: &ids[i],
            track_name: &names[i],
            audio: AudioInput {
                samples: buf,
                sample_rate: 48_000.0,
            },
        })
        .collect();
    let mut best = std::time::Duration::MAX;
    for run in 0..3 {
        let start = Instant::now();
        let overview = analyze_song_overview_with_stems(
            &score,
            Some(&audio),
            &stems,
            &AnalysisOptions::default(),
        );
        let elapsed = start.elapsed();
        assert_eq!(overview.song_meta.total_bars, 120);
        eprintln!("dense+stems run {run}: {elapsed:?}");
        best = best.min(elapsed);
    }
    assert_within_timing_budget("dense+stems", best);
}

#[test]
fn profile_weights_are_exact_and_sum_to_one() {
    assert_eq!(
        TensionProfile::Default.weights(),
        [0.30, 0.20, 0.20, 0.15, 0.15],
        "Default 档必须是设计稿 §3.2 的固定默认权重"
    );
    assert_eq!(
        TensionProfile::Orchestral.weights(),
        [0.25, 0.15, 0.30, 0.20, 0.10],
        "Orchestral 档：音区 0.30、和声 0.20（叙事靠音区与和声推高潮）"
    );
    assert_eq!(
        TensionProfile::Electronic.weights(),
        [0.35, 0.30, 0.10, 0.10, 0.15],
        "Electronic 档：响度 0.35、密度 0.30（亮度落到响度 + 密度，见实现注释）"
    );
    for profile in [
        TensionProfile::Default,
        TensionProfile::Orchestral,
        TensionProfile::Electronic,
    ] {
        let sum: f32 = profile.weights().iter().sum();
        assert!(
            (sum - 1.0).abs() < 1e-6,
            "{profile:?} 的权重和须为 1.0，实际 {sum}"
        );
        assert_eq!(
            TensionProfile::from_name(profile.as_str()),
            Some(profile),
            "档名往返解析须一致"
        );
    }
    assert_eq!(TensionProfile::from_name("orchestral_cinematic"), None);
    assert_eq!(TensionProfile::from_name(""), None);
    assert_eq!(TensionProfile::default(), TensionProfile::Default);
}

#[test]
fn adaptive_weights_known_answers() {
    let out = adaptive_weights(
        [0.30, 0.20, 0.20, 0.15, 0.15],
        [0.10, 0.02, 0.10, 0.03, 0.10],
    );
    let expected = [
        0.30 + 0.175 * 0.30 / 0.65,
        0.10,
        0.20 + 0.175 * 0.20 / 0.65,
        0.075,
        0.15 + 0.175 * 0.15 / 0.65,
    ];
    for (i, (got, want)) in out.iter().zip(expected.iter()).enumerate() {
        assert!(
            (got - want).abs() < 1e-5,
            "第 {i} 维自适应权重应为 {want}，实际 {got}"
        );
    }
    let sum: f32 = out.iter().sum();
    assert!(
        (sum - 1.0).abs() < 1e-6,
        "自适应后权重和须为 1.0，实际 {sum}"
    );

    assert_eq!(
        adaptive_weights([0.30, 0.20, 0.20, 0.15, 0.15], [0.10; 5]),
        [0.30, 0.20, 0.20, 0.15, 0.15]
    );
    assert_eq!(
        adaptive_weights([0.30, 0.20, 0.20, 0.15, 0.15], [0.0; 5]),
        [0.30, 0.20, 0.20, 0.15, 0.15]
    );
    let out = adaptive_weights(
        [0.30, 0.20, 0.20, 0.15, 0.15],
        [0.05, 0.10, 0.10, 0.10, 0.10],
    );
    assert!(
        (out[0] - 0.15).abs() < 1e-6,
        "σ = 0.05 的响度权重须衰减到 0.15，实际 {}",
        out[0]
    );
}

/// 包络带上下沿的近似比较（f32 舍入：L2 上沿算出 0.45000002，字面 0.45
fn assert_band(level: u8, want_lo: f32, want_hi: f32) {
    let (lo, hi) = envelope_band(level).expect("1–5 级必须有带");
    assert!(
        (lo - want_lo).abs() < 1e-6,
        "L{level} 下沿应为 {want_lo}，实际 {lo}"
    );
    assert!(
        (hi - want_hi).abs() < 1e-6,
        "L{level} 上沿应为 {want_hi}，实际 {hi}"
    );
}

#[test]
fn envelope_band_known_answers() {
    assert_band(1, 0.0, 0.25);
    assert_band(3, 0.35, 0.65);
    assert_band(5, 0.75, 1.0);
    assert_band(2, 0.15, 0.45);
    assert_band(4, 0.55, 0.85);
    assert_eq!(envelope_band(0), None, "0 级越界 ⇒ 无带");
    assert_eq!(envelope_band(6), None, "6 级越界 ⇒ 无带");
    assert_eq!(envelope_deviation(0.5, 0.35, 0.65), 0.0, "带内偏离为 0");
    assert_eq!(
        envelope_deviation(0.9, 0.35, 0.65),
        0.25,
        "带上 0.25 ⇒ 偏离 0.25"
    );
    assert_eq!(
        envelope_deviation(0.1, 0.35, 0.65),
        0.25,
        "带下 0.25 ⇒ 偏离 0.25"
    );
    assert_eq!(
        envelope_deviation(0.5, NO_ENVELOPE, NO_ENVELOPE),
        0.0,
        "无带时偏离恒为 0"
    );
}

/// 4 小节高低音区交替全音符（高区：84/72 交替；低区：36/48 交替；同力度、
fn alternating_register_gap(profile: TensionProfile) -> (f32, [f32; 5]) {
    let score = |high: bool| {
        let (a, b) = if high { (84, 72) } else { (36, 48) };
        let notes: Vec<NoteEvent> = (0..4)
            .map(|bar| {
                note(
                    bar as f32 * 4.0,
                    4.0,
                    if bar % 2 == 0 { a } else { b },
                    100,
                    0,
                    false,
                )
            })
            .collect();
        analyze_song_overview_with_options(
            &score_with(notes),
            None,
            &AnalysisOptions::with_profile(profile),
        )
    };
    let high = score(true);
    let low = score(false);
    assert_eq!(high.song_meta.profile, profile.as_str());
    let mean = |overview: &yeban_dsp::song_overview::SongOverview| {
        overview.bar_series.tension.iter().sum::<f32>() / 4.0
    };
    (mean(&high) - mean(&low), high.effective_weights)
}

#[test]
fn profile_changes_the_register_gap_by_its_pitch_weight() {
    let (default_gap, default_weights) = alternating_register_gap(TensionProfile::Default);
    assert!(
        (default_weights[2] - 0.60).abs() < 1e-4,
        "Default 档音区有效权重应为 0.60，实际 {:?}",
        default_weights
    );
    let (orchestral_gap, orchestral_weights) = alternating_register_gap(TensionProfile::Orchestral);
    assert!(
        (orchestral_weights[2] - 0.65).abs() < 1e-4,
        "Orchestral 档音区有效权重应为 0.65，实际 {:?}",
        orchestral_weights
    );
    let (electronic_gap, electronic_weights) = alternating_register_gap(TensionProfile::Electronic);
    assert!(
        (electronic_weights[2] - 0.55).abs() < 1e-4,
        "Electronic 档音区有效权重应为 0.55，实际 {:?}",
        electronic_weights
    );
    assert!(
        default_gap > 0.60 * 0.75 * 0.9,
        "Default 档高低音区张力差应约 0.45，实际 {default_gap}"
    );
    assert!(
        orchestral_gap > default_gap + 0.01,
        "Orchestral 档张力差须大于 Default 档，实际 {orchestral_gap} vs {default_gap}"
    );
    assert!(
        electronic_gap < default_gap - 0.01,
        "Electronic 档张力差须小于 Default 档，实际 {electronic_gap} vs {default_gap}"
    );
}

#[test]
fn variance_adaptation_halves_dead_features_end_to_end() {
    let mut notes = Vec::new();
    for bar in 0..8 {
        let velocity = if bar % 2 == 0 { 30 } else { 120 };
        notes.push(note(bar as f32 * 4.0, 4.0, 60, velocity, 0, false));
    }
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.song_meta.total_bars, 8);
    let weights = overview.effective_weights;
    let expected = [0.65, 0.10, 0.10, 0.075, 0.075];
    for (i, (got, want)) in weights.iter().zip(expected.iter()).enumerate() {
        assert!(
            (got - want).abs() < 1e-4,
            "第 {i} 维有效权重应为 {want}，实际 {got}（全权重 {weights:?}）"
        );
    }
    let sum: f32 = weights.iter().sum();
    assert!((sum - 1.0).abs() < 1e-6, "有效权重和须为 1.0，实际 {sum}");
    assert_eq!(overview.bar_series.tension.len(), 8);
    assert!(
        overview
            .bar_series
            .tension
            .iter()
            .all(|&t| (0.0..=1.0).contains(&t)),
        "自适应后张力仍须在 [0, 1] 内"
    );
}

fn four_bar_score_with_markers() -> ScoreInput {
    let mut notes = Vec::new();
    for bar in 0..4 {
        notes.push(note(bar as f32 * 4.0, 4.0, 60, 100, 0, false));
    }
    let mut score = score_with(notes);
    score.markers = vec![
        SectionMarker {
            bar: 1,
            end_bar: None,
            label: "Intro".to_string(),
            expected_level: None,
        },
        SectionMarker {
            bar: 3,
            end_bar: None,
            label: "Chorus".to_string(),
            expected_level: None,
        },
    ];
    score
}

#[test]
fn envelope_band_and_deviation_from_expected_levels() {
    let mut options = AnalysisOptions::default();
    options.expected_levels.insert("Intro".to_string(), 3);
    options.expected_levels.insert("Chorus".to_string(), 5);
    let overview =
        analyze_song_overview_with_options(&four_bar_score_with_markers(), None, &options);
    let series = &overview.bar_series;
    assert_eq!(series.envelope_lo, vec![0.35, 0.35, 0.75, 0.75]);
    assert_eq!(series.envelope_hi, vec![0.65, 0.65, 1.0, 1.0]);
    assert_eq!(series.target_deviation[0], 0.0, "Intro 张力在带内 ⇒ 偏离 0");
    assert_eq!(series.target_deviation[1], 0.0);
    assert!(
        series.target_deviation[2] > 0.15,
        "Chorus 张力应在 L5 带下 0.15 以上，实际偏离 {}（张力 {}）",
        series.target_deviation[2],
        series.tension[2]
    );
    assert!(
        (series.target_deviation[2] - (0.75 - series.tension[2])).abs() < 1e-6,
        "偏离量须等于带下沿减张力"
    );
    let found = overview
        .diagnostics()
        .iter()
        .find(|a| a.anomaly_type == AnomalyType::EnvelopeDeviation);
    let anomaly = found.expect("Chorus 偏离超 0.15 应报 envelope_deviation");
    assert_eq!(anomaly.bars, [3, 4], "偏离区间应为 Chorus 两小节");
    assert!(
        anomaly.description.contains("Chorus"),
        "描述应点名段落 Chorus，实际 {}",
        anomaly.description
    );

    let plain = analyze_song_overview(&four_bar_score_with_markers(), None);
    assert_eq!(plain.bar_series.envelope_lo.len(), 4);
    assert_eq!(plain.bar_series.envelope_hi.len(), 4);
    assert_eq!(plain.bar_series.target_deviation.len(), 4);
    assert!(
        plain
            .bar_series
            .envelope_lo
            .iter()
            .all(|&v| v == NO_ENVELOPE),
        "无标注时包络下沿全为哨兵"
    );
    assert!(
        plain
            .bar_series
            .envelope_hi
            .iter()
            .all(|&v| v == NO_ENVELOPE),
        "无标注时包络上沿全为哨兵"
    );
    assert!(
        plain.bar_series.target_deviation.iter().all(|&v| v == 0.0),
        "无标注时偏离全为 0"
    );
    assert_eq!(
        plain
            .diagnostics()
            .iter()
            .filter(|a| a.anomaly_type == AnomalyType::EnvelopeDeviation)
            .count(),
        0,
        "无标注时不应报 envelope_deviation"
    );

    let mut bad = AnalysisOptions::default();
    bad.expected_levels.insert("Chorus".to_string(), 9);
    bad.expected_levels.insert("Bridge".to_string(), 5);
    let overview = analyze_song_overview_with_options(&four_bar_score_with_markers(), None, &bad);
    assert_eq!(overview.bar_series.envelope_lo.len(), 4);
    assert!(
        overview
            .bar_series
            .envelope_lo
            .iter()
            .all(|&v| v == NO_ENVELOPE),
        "越界等级与未知段落必须被忽略"
    );
}

#[test]
fn envelope_level_on_the_marker_itself_works() {
    let mut score = four_bar_score_with_markers();
    score.markers[0].expected_level = Some(1);
    let overview = analyze_song_overview(&score, None);
    assert_eq!(overview.bar_series.envelope_lo[0], 0.0);
    assert_eq!(overview.bar_series.envelope_hi[0], 0.25);
    assert_eq!(overview.bar_series.envelope_lo[2], NO_ENVELOPE);
    let mut options = AnalysisOptions::default();
    options.expected_levels.insert("Intro".to_string(), 5);
    let overview = analyze_song_overview_with_options(&score, None, &options);
    assert_eq!(overview.bar_series.envelope_lo[0], 0.75);
    assert_eq!(overview.bar_series.envelope_hi[0], 1.0);
}

/// 由 14 维行（张力、LUFS、谱面力度、旋律 Onset 率、占空比、打击 Onset 率、
fn series_from_rows(rows: &[[f32; 14]]) -> yeban_dsp::song_overview::BarSeries {
    let n = rows.len();
    yeban_dsp::song_overview::BarSeries {
        bar: (1..=n as u32).collect(),
        time_sec: (0..n).map(|i| i as f32 * 2.0).collect(),
        section: vec!["Untitled".to_string(); n],
        tension: rows.iter().map(|r| r[0]).collect(),
        valence_hue: vec![0.0; n],
        lufs_short: rows.iter().map(|r| r[1]).collect(),
        lufs_momentary_max: vec![NO_LOUDNESS_READING_LUFS; n],
        score_dyn: rows.iter().map(|r| r[2]).collect(),
        envelope_lo: vec![NO_ENVELOPE; n],
        envelope_hi: vec![NO_ENVELOPE; n],
        target_deviation: vec![0.0; n],
        density_pitched_onsets_per_beat: rows.iter().map(|r| r[3]).collect(),
        density_pitched_duty: rows.iter().map(|r| r[4]).collect(),
        density_perc_onsets_per_beat: rows.iter().map(|r| r[5]).collect(),
        bands_tilted_db: rows
            .iter()
            .map(|r| [r[6], r[7], r[8], r[9], r[10], r[11], r[12], r[13]])
            .collect(),
    }
}

/// 余弦 1.0 的容差：同一向量两次求模的 f32 舍入可使商偏离 1.0 不到 1e-6。
fn assert_similarity_one(value: f32) {
    assert!(
        (value - 1.0).abs() < 1e-6,
        "同一行与自身的相似度须为 1.0，实际 {value}"
    );
}

#[test]
fn repetition_identical_rows_are_similarity_one() {
    let row = [
        0.5, -20.0, 0.5, 2.0, 0.7, 1.0, -18.0, -14.0, -12.0, -11.0, -15.0, -19.0, -24.0, -31.0,
    ];
    let summary = analyze_repetition(&series_from_rows(&[row; 8]));
    assert_eq!(summary.best_matches.len(), 5, "只保留前 5 对");
    assert_eq!(summary.best_matches[0].bar_a, 1);
    assert_eq!(summary.best_matches[0].bar_b, 5);
    assert_similarity_one(summary.best_matches[0].similarity);
    assert_eq!(summary.mechanical_index, 1.0);
    assert_eq!(summary.repeated_passages.len(), 1);
    assert_eq!(summary.repeated_passages[0].bars, [5, 8]);
    assert_eq!(summary.repeated_passages[0].source_bars, [1, 4]);
    assert_similarity_one(summary.repeated_passages[0].mean_similarity);
}

#[test]
fn repetition_four_bar_verbatim_repeat_is_reported() {
    let a = [
        [
            0.1, -30.0, 0.2, 1.0, 0.5, 0.5, -20.0, -16.0, -14.0, -12.0, -16.0, -20.0, -25.0, -32.0,
        ],
        [
            0.4, -20.0, 0.5, 2.0, 0.6, 1.0, -18.0, -14.0, -12.0, -11.0, -15.0, -19.0, -24.0, -31.0,
        ],
        [
            0.7, -15.0, 0.8, 3.0, 0.7, 2.0, -16.0, -13.0, -11.0, -10.0, -14.0, -18.0, -23.0, -30.0,
        ],
        [
            1.0, -10.0, 1.0, 4.0, 0.8, 3.0, -14.0, -12.0, -10.0, -9.0, -13.0, -17.0, -22.0, -29.0,
        ],
    ];
    let rows = [a[0], a[1], a[2], a[3], a[0], a[1], a[2], a[3]];
    let summary = analyze_repetition(&series_from_rows(&rows));
    assert_eq!(summary.repeated_passages.len(), 1);
    assert_eq!(summary.repeated_passages[0].bars, [5, 8]);
    assert_eq!(summary.repeated_passages[0].source_bars, [1, 4]);
    assert_similarity_one(summary.repeated_passages[0].mean_similarity);
    assert_eq!(summary.mechanical_index, 1.0);
    assert_eq!(summary.best_matches.len(), 5);
    for (index, (a, b)) in [(1, 5), (2, 6), (3, 7), (4, 8)].iter().enumerate() {
        assert_eq!(summary.best_matches[index].bar_a, *a);
        assert_eq!(summary.best_matches[index].bar_b, *b);
        assert_similarity_one(summary.best_matches[index].similarity);
    }
}

#[test]
fn repetition_single_bar_repeat_is_not_reported() {
    let mut rows = [[0.0f32; 14]; 8];
    for row in rows.iter_mut() {
        row[1] = -70.0;
        row[6..14].fill(-120.0);
    }
    rows[0][0] = 1.0;
    rows[1][2] = 1.0;
    rows[2][1] = 0.0; // LUFS 0 dB ⇒ 锚点归一化 1.0
    rows[3][4] = 1.0;
    rows[4][0] = 1.0;
    rows[5][6] = 0.0; // 频段 0 dB ⇒ 锚点归一化 1.0
    rows[6][13] = 0.0; // 频段 0 dB ⇒ 锚点归一化 1.0
    rows[7][3] = 8.0; // 旋律 Onset 率 8 次/拍 ⇒ 锚点归一化 1.0
    let summary = analyze_repetition(&series_from_rows(&rows));
    assert_eq!(summary.best_matches[0].bar_a, 1);
    assert_eq!(summary.best_matches[0].bar_b, 5);
    assert_similarity_one(summary.best_matches[0].similarity);
    assert_eq!(summary.best_matches[1].similarity, 0.0);
    assert_eq!(summary.mechanical_index, 0.25);
    assert!(summary.repeated_passages.is_empty());
}

#[test]
fn repetition_empty_series_is_empty() {
    let summary = analyze_repetition(&series_from_rows(&[]));
    assert!(summary.best_matches.is_empty());
    assert_eq!(summary.mechanical_index, 0.0);
    assert!(summary.repeated_passages.is_empty());
}

#[test]
fn repetition_verbatim_chorus_is_flagged_end_to_end() {
    let mut notes = Vec::new();
    for bar in 0..16 {
        let midi = 60 + (bar % 4) as u8 * 2;
        for beat in 0..4 {
            notes.push(note(
                bar as f32 * 4.0 + beat as f32,
                1.0,
                midi,
                80,
                0,
                false,
            ));
        }
    }
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.schema_version, "1.2");
    assert!(
        overview.repetition.mechanical_index >= 0.875,
        "机械指数至少 14/16，实际 {}",
        overview.repetition.mechanical_index
    );
    assert!(
        !overview.repetition.repeated_passages.is_empty(),
        "4 遍逐字重复必须报出成段"
    );
    assert!(
        overview
            .diagnostics()
            .iter()
            .any(|a| a.anomaly_type == AnomalyType::ArrangementRepetition),
        "成段重复必须进 detected_anomalies"
    );
}

#[test]
fn repetition_no_passage_for_short_song() {
    let mut notes = Vec::new();
    for bar in 0..7 {
        let midi = 60 + (bar % 4) as u8 * 2;
        for beat in 0..4 {
            notes.push(note(
                bar as f32 * 4.0 + beat as f32,
                1.0,
                midi,
                80,
                0,
                false,
            ));
        }
    }
    let overview = analyze_song_overview(&score_with(notes), None);
    assert_eq!(overview.song_meta.total_bars, 7);
    assert!(overview.repetition.repeated_passages.is_empty());
    assert!(
        !overview
            .diagnostics()
            .iter()
            .any(|a| a.anomaly_type == AnomalyType::ArrangementRepetition),
        "7 小节成不了 4 小节段，不得报 arrangement_repetition"
    );
}

/// 分轨夹具：一条分轨 = id + 名 + 正弦音频（与混音同采样率）。
fn stem<'a>(id: &'a str, name: &'a str, samples: &'a [f32]) -> StemInput<'a> {
    StemInput {
        track_id: id,
        track_name: name,
        audio: AudioInput {
            samples,
            sample_rate: 48_000.0,
        },
    }
}

/// 两轨同频段正弦（300 Hz 与 400 Hz，同在 Band 3：250–500 Hz）→ 重叠度 ≈ 1
#[test]
fn clash_same_band_two_sines_flagged() {
    let mix = two_sine_stereo(0.2, 300.0, 400.0, 48_000.0, 48_000 * 2);
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 2);
    let stem_b = sine_stereo(0.3, 400.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &mix,
            sample_rate: 48_000.0,
        }),
        &[
            stem("track-a", "Bass", &stem_a),
            stem("track-b", "Keys", &stem_b),
        ],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.schema_version, "1.2");
    assert_eq!(overview.frequency_clash.total_groups, 1);
    assert_eq!(overview.frequency_clash.entries.len(), 1);
    assert!(
        overview.frequency_clash.overall_overlap > 0.9,
        "全曲总体重叠度应 > 0.9，实际 {}",
        overview.frequency_clash.overall_overlap
    );
    assert_eq!(overview.frequency_clash.bar_overlaps.len(), 1);
    assert_eq!(overview.frequency_clash.bar_overlaps[0].bar, 1);
    assert!(overview.frequency_clash.bar_overlaps[0].overlap > 0.9);
    let entry = &overview.frequency_clash.entries[0];
    assert_eq!(entry.bar, 1);
    assert_eq!(entry.band, 2);
    assert_eq!(entry.beats, 4);
    assert!(
        entry.gap_db < 1.0,
        "等幅同频段正弦差距应 < 1 dB，实际 {}",
        entry.gap_db
    );
    assert!(
        entry.overlap > 0.9,
        "等能重叠度应 > 0.9，实际 {}",
        entry.overlap
    );
    assert!(
        entry.mean_overlap > 0.9,
        "等能均值重叠度应 > 0.9，实际 {}",
        entry.mean_overlap
    );
    assert_eq!(entry.severity, ClashSeverity::Severe);
    let mut ids = [
        entry.track_a.track_id.as_str(),
        entry.track_b.track_id.as_str(),
    ];
    ids.sort_unstable();
    assert_eq!(ids, ["track-a", "track-b"]);
}

/// 两轨不同频段正弦（300 Hz 在 Band 3，3000 Hz 在 Band 6）→ 不计重叠
#[test]
fn clash_different_bands_not_flagged() {
    let mix = two_sine_stereo(0.2, 300.0, 3000.0, 48_000.0, 48_000 * 2);
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 2);
    let stem_b = sine_stereo(0.3, 3000.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &mix,
            sample_rate: 48_000.0,
        }),
        &[
            stem("track-a", "Bass", &stem_a),
            stem("track-b", "Lead", &stem_b),
        ],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.frequency_clash.total_groups, 0);
    assert!(overview.frequency_clash.entries.is_empty());
    assert_eq!(overview.frequency_clash.overall_overlap, 0.0);
    assert!(overview.frequency_clash.bar_overlaps.is_empty());
}

/// 两轨全静音 → 不计重叠（频段能量在 −120 dB 下限，低于可听门限）。
#[test]
fn clash_silence_not_flagged() {
    let silent = vec![0.0f32; 48_000 * 2 * 2];
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &silent,
            sample_rate: 48_000.0,
        }),
        &[stem("track-a", "A", &silent), stem("track-b", "B", &silent)],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.frequency_clash.total_groups, 0);
    assert!(overview.frequency_clash.entries.is_empty());
    assert_eq!(overview.frequency_clash.overall_overlap, 0.0);
}

/// 只有一条分轨 → 不计重叠（重叠度至少要两轨）。
#[test]
fn clash_single_stem_not_flagged() {
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &stem_a,
            sample_rate: 48_000.0,
        }),
        &[stem("track-a", "A", &stem_a)],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.frequency_clash.total_groups, 0);
    assert!(overview.frequency_clash.entries.is_empty());
    assert_eq!(overview.frequency_clash.overall_overlap, 0.0);
}

/// 同频段但差距 > 6 dB（0.3 vs 0.1，约 9.5 dB）→ 仍计入，轻档
#[test]
fn clash_gap_beyond_6db_counted_as_mild() {
    let mix = two_sine_stereo(0.2, 300.0, 400.0, 48_000.0, 48_000 * 2);
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 2);
    let stem_b = sine_stereo(0.1, 400.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &mix,
            sample_rate: 48_000.0,
        }),
        &[
            stem("track-a", "Bass", &stem_a),
            stem("track-b", "Keys", &stem_b),
        ],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.frequency_clash.total_groups, 1);
    assert_eq!(overview.frequency_clash.entries.len(), 1);
    let entry = &overview.frequency_clash.entries[0];
    assert!(
        (entry.overlap - 0.11).abs() < 0.04,
        "重叠度应 ≈ 0.11，实际 {}",
        entry.overlap
    );
    assert!(
        (entry.gap_db - 9.5).abs() < 0.6,
        "差距应 ≈ 9.5 dB，实际 {}",
        entry.gap_db
    );
    assert_eq!(entry.severity, ClashSeverity::Mild);
}

/// 同频段、能量比 2:1（振幅 0.3 vs 0.3/√2，差距 3 dB）→ 重叠度 ≈ 0.5。
#[test]
fn clash_energy_ratio_2_to_1_overlap_half() {
    let mix = two_sine_stereo(0.2, 300.0, 400.0, 48_000.0, 48_000 * 2);
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 2);
    let stem_b = sine_stereo(0.3 / std::f32::consts::SQRT_2, 400.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview_with_stems(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &mix,
            sample_rate: 48_000.0,
        }),
        &[
            stem("track-a", "Bass", &stem_a),
            stem("track-b", "Keys", &stem_b),
        ],
        &AnalysisOptions::default(),
    );
    assert_eq!(overview.frequency_clash.total_groups, 1);
    assert_eq!(overview.frequency_clash.entries.len(), 1);
    let entry = &overview.frequency_clash.entries[0];
    assert!(
        (entry.overlap - 0.5).abs() < 0.07,
        "重叠度应 ≈ 0.5，实际 {}",
        entry.overlap
    );
    assert!(
        (entry.gap_db - 3.0).abs() < 0.6,
        "差距应 ≈ 3.0 dB，实际 {}",
        entry.gap_db
    );
}

/// 严重度分档边界（Wang 13:17）：> 0.5 重、0.25–0.5 中（含两端）、< 0.25 轻。
#[test]
fn severity_band_thresholds() {
    assert_eq!(severity_band(0.9), ClashSeverity::Severe);
    assert_eq!(severity_band(0.51), ClashSeverity::Severe);
    assert_eq!(severity_band(0.5), ClashSeverity::Moderate);
    assert_eq!(severity_band(0.4), ClashSeverity::Moderate);
    assert_eq!(severity_band(0.25), ClashSeverity::Moderate);
    assert_eq!(severity_band(0.24), ClashSeverity::Mild);
    assert_eq!(severity_band(0.0), ClashSeverity::Mild);
}

/// 不给分轨（旧入口）→ 重叠摘要为空，schema 仍为 1.2。
#[test]
fn no_stems_gives_empty_clash_summary() {
    let samples = sine_stereo(0.1, 997.0, 48_000.0, 48_000 * 2);
    let overview = analyze_song_overview(
        &score_with(vec![]),
        Some(&AudioInput {
            samples: &samples,
            sample_rate: 48_000.0,
        }),
    );
    assert_eq!(overview.schema_version, "1.2");
    assert_eq!(overview.frequency_clash.total_groups, 0);
    assert!(overview.frequency_clash.entries.is_empty());
    assert_eq!(overview.frequency_clash.overall_overlap, 0.0);
    assert!(overview.frequency_clash.bar_overlaps.is_empty());
}

/// 8 小节谱面：轨 0 每小节一音；轨 1 只在第 5 小节（下标 4）一音。
fn hash_fixture_score() -> ScoreInput {
    let mut notes = Vec::new();
    for bar in 0..8u32 {
        notes.push(note(bar as f32 * 4.0, 1.0, 60, 100, 0, false));
    }
    notes.push(note(16.0, 1.0, 48, 90, 1, false));
    score_with(notes)
}

/// 双键失效矩阵（设计稿 §9.3）：改一音 ⇒ 谱面键只变该小节、音频键只变
#[test]
fn bar_hashes_follow_design_invalidation_matrix() {
    let base = hash_fixture_score();
    let no_fingerprints = std::collections::BTreeMap::new();
    let base_hashes = bar_hashes(&base, &no_fingerprints);
    assert_eq!(base_hashes.len(), 8, "8 小节应有 8 对双键");

    let mut changed = base.clone();
    changed.notes[2].midi = 61;
    let changed_hashes = bar_hashes(&changed, &no_fingerprints);
    for bar in 0..8 {
        assert_eq!(
            changed_hashes[bar].score != base_hashes[bar].score,
            bar == 2,
            "谱面键只应在第 3 小节变化（小节下标 {bar}）"
        );
        assert_eq!(
            changed_hashes[bar].audio != base_hashes[bar].audio,
            bar == 2 || bar == 3,
            "音频键只应在第 3、4 小节变化（小节下标 {bar}）"
        );
    }
    assert!(
        score_bar_hash(&changed, 2) != score_bar_hash(&base, 2),
        "score_bar_hash 与 bar_hashes 的谱面键同口径"
    );

    let mut retempered = base.clone();
    retempered.tempo_map = vec![TempoChange {
        beat: 0.0,
        bpm: 90.0,
    }];
    let retempered_hashes = bar_hashes(&retempered, &no_fingerprints);
    for bar in 0..8 {
        assert_eq!(
            retempered_hashes[bar].score, base_hashes[bar].score,
            "改 BPM 不得改谱面键（小节下标 {bar}）"
        );
        assert_ne!(
            retempered_hashes[bar].audio, base_hashes[bar].audio,
            "改 BPM 必须改音频键（小节下标 {bar}）"
        );
    }

    let mut relabelled = base.clone();
    relabelled.markers = vec![SectionMarker {
        bar: 1,
        end_bar: None,
        label: "Verse".to_string(),
        expected_level: None,
    }];
    let relabelled_hashes = bar_hashes(&relabelled, &no_fingerprints);
    assert_eq!(relabelled_hashes, base_hashes, "改 Marker 标签双键须全不变");

    let mut fingerprints = std::collections::BTreeMap::new();
    fingerprints.insert(1u32, 42u64);
    let fingerprinted = bar_hashes(&base, &fingerprints);
    for bar in 0..8 {
        assert_eq!(fingerprinted[bar].score, base_hashes[bar].score);
        assert_eq!(
            fingerprinted[bar].audio != base_hashes[bar].audio,
            bar == 4 || bar == 5,
            "轨 1 指纹只应影响第 5、6 小节音频键（小节下标 {bar}）"
        );
    }
}

/// 增量打架检测：冷缓存与全量逐位一致；暖缓存全复用；改一音只重算
#[test]
fn clash_cached_matches_full_and_recomputes_only_dirty_bars() {
    let mut notes = Vec::new();
    for bar in 0..8u32 {
        notes.push(note(bar as f32 * 4.0, 1.0, 60, 100, 0, false));
        notes.push(note(bar as f32 * 4.0, 1.0, 48, 90, 1, false));
    }
    let score = score_with(notes);
    let mix = two_sine_stereo(0.2, 300.0, 400.0, 48_000.0, 48_000 * 16);
    let stem_a = sine_stereo(0.3, 300.0, 48_000.0, 48_000 * 16);
    let stem_b = sine_stereo(0.3, 400.0, 48_000.0, 48_000 * 16);
    let stems = [
        stem("track-a", "Bass", &stem_a),
        stem("track-b", "Keys", &stem_b),
    ];
    let fingerprints = [11u64, 22u64];
    let audio = AudioInput {
        samples: &mix,
        sample_rate: 48_000.0,
    };
    let full =
        analyze_song_overview_with_stems(&score, Some(&audio), &stems, &AnalysisOptions::default());

    let mut cache = StemBandCache::new();
    let (cold, cold_stats) = analyze_song_overview_with_stems_cached(
        &score,
        Some(&audio),
        &stems,
        &AnalysisOptions::default(),
        &fingerprints,
        &mut cache,
    );
    assert_eq!(cold, full, "冷缓存增量版须与全量版逐位一致");
    assert_eq!(cold_stats.computed_beats, 64, "冷缓存：2 轨 × 32 拍全实算");
    assert_eq!(cold_stats.reused_beats, 0);

    let (warm, warm_stats) = analyze_song_overview_with_stems_cached(
        &score,
        Some(&audio),
        &stems,
        &AnalysisOptions::default(),
        &fingerprints,
        &mut cache,
    );
    assert_eq!(warm, full);
    assert_eq!(warm_stats.computed_beats, 0, "暖缓存：零重算");
    assert_eq!(warm_stats.reused_beats, 64);

    let mut changed = score.clone();
    changed.notes[4].midi = 61; // notes[4] 是第 3 小节轨 0 的音符
    let (after_edit, edit_stats) = analyze_song_overview_with_stems_cached(
        &changed,
        Some(&audio),
        &stems,
        &AnalysisOptions::default(),
        &fingerprints,
        &mut cache,
    );
    let full_after_edit = analyze_song_overview_with_stems(
        &changed,
        Some(&audio),
        &stems,
        &AnalysisOptions::default(),
    );
    assert_eq!(after_edit, full_after_edit, "改谱后增量版仍须逐位一致");
    assert_eq!(
        edit_stats.computed_beats, 16,
        "改一音只应重算 2 轨 × 2 小节 × 4 拍 = 16 拍"
    );
    assert_eq!(edit_stats.reused_beats, 48);

    let (after_fp, fp_stats) = analyze_song_overview_with_stems_cached(
        &changed,
        Some(&audio),
        &stems,
        &AnalysisOptions::default(),
        &[99u64, 22u64],
        &mut cache,
    );
    assert_eq!(after_fp, full_after_edit, "换指纹不改音频，结果须不变");
    assert_eq!(fp_stats.computed_beats, 32, "换指纹只应重算该轨全部小节");
    assert_eq!(fp_stats.reused_beats, 32);
}

/// 采样指纹：同内容同键、改一个采样即变键。
#[test]
fn stem_sample_fingerprint_tracks_content() {
    let samples = sine_stereo(0.2, 440.0, 48_000.0, 4_800);
    let audio = AudioInput {
        samples: &samples,
        sample_rate: 48_000.0,
    };
    let key = stem_sample_fingerprint(&audio);
    assert_eq!(key, stem_sample_fingerprint(&audio), "同内容须同键");
    let mut altered = samples.clone();
    altered[100] += 0.01;
    let altered_audio = AudioInput {
        samples: &altered,
        sample_rate: 48_000.0,
    };
    assert_ne!(
        key,
        stem_sample_fingerprint(&altered_audio),
        "改一个采样必须变键"
    );
}

#[test]
fn stereo_stft_preserves_antiphase_energy() {
    let sr = 48_000.0_f32;
    let frames = 48_000 * 4;
    let in_phase = sine_stereo(0.25, 1400.0, sr, frames);
    let mut anti_phase = in_phase.clone();
    for pair in anti_phase.as_chunks_mut::<2>().0 {
        pair[1] = -pair[1];
    }
    let score = score_with(vec![note(0.0, 8.0, 60, 80, 0, false)]);
    let ov_in = analyze_song_overview(
        &score,
        Some(&AudioInput {
            samples: &in_phase,
            sample_rate: sr,
        }),
    );
    let ov_anti = analyze_song_overview(
        &score,
        Some(&AudioInput {
            samples: &anti_phase,
            sample_rate: sr,
        }),
    );
    let band_in = ov_in.bar_series.bands_tilted_db[0][4];
    let band_anti = ov_anti.bar_series.bands_tilted_db[0][4];
    assert!(
        (band_in - band_anti).abs() < 0.5,
        "anti-phase stereo energy should match in-phase energy within 0.5 dB: in={band_in}, anti={band_anti}"
    );
}

#[test]
fn diagnostics_phase_cancellation_and_dc_offset() {
    let sr = 48_000.0_f32;
    let bars = 6usize;
    let frames = 48_000 * 2 * bars; // 120 BPM => 2 s per bar
    let mut notes = Vec::new();
    for bar in 0..bars {
        notes.push(note(bar as f32 * 4.0, 4.0, 60, 80, 0, false));
    }
    let score = score_with(notes);

    // 1. In-phase AC stereo: neither PhaseCancellation nor DcOffset
    let clean = sine_stereo(0.25, 440.0, sr, frames);
    let ov_clean = analyze_song_overview(
        &score,
        Some(&AudioInput {
            samples: &clean,
            sample_rate: sr,
        }),
    );
    assert!(
        ov_clean.diagnostics().iter().all(|a| {
            a.anomaly_type != AnomalyType::PhaseCancellation
                && a.anomaly_type != AnomalyType::DcOffset
        }),
        "clean in-phase AC audio must not trigger phase/DC anomalies: {:?}",
        ov_clean.diagnostics()
    );

    // 2. Anti-phase stereo: triggers PhaseCancellation
    let mut anti = clean.clone();
    for pair in anti.as_chunks_mut::<2>().0 {
        pair[1] = -pair[1];
    }
    let ov_anti = analyze_song_overview(
        &score,
        Some(&AudioInput {
            samples: &anti,
            sample_rate: sr,
        }),
    );
    assert!(
        ov_anti
            .diagnostics()
            .iter()
            .any(|a| a.anomaly_type == AnomalyType::PhaseCancellation),
        "sustained anti-phase stereo must flag PhaseCancellation: {:?}",
        ov_anti.diagnostics()
    );

    // 3. DC-biased stereo (+0.05): triggers DcOffset
    let dc_biased: Vec<f32> = clean.iter().map(|&x| x + 0.05).collect();
    let ov_dc = analyze_song_overview(
        &score,
        Some(&AudioInput {
            samples: &dc_biased,
            sample_rate: sr,
        }),
    );
    assert!(
        ov_dc
            .diagnostics()
            .iter()
            .any(|a| a.anomaly_type == AnomalyType::DcOffset),
        "sustained +0.05 DC bias must flag DcOffset: {:?}",
        ov_dc.diagnostics()
    );
}

#[test]
fn meter_changes_at_barline_produce_segmented_bars_and_times() {
    let score = ScoreInput {
        notes: vec![
            note(0.0, 1.0, 60, 96, 1, false),
            note(4.0, 1.0, 62, 96, 1, false),
            note(7.0, 1.0, 64, 96, 1, false),
            note(9.0, 1.0, 65, 96, 1, false),
        ],
        meter_changes: vec![(0.0, 4.0), (4.0, 3.0)],
        ..ScoreInput::default()
    };
    let overview = analyze_song_overview(&score, None);
    assert_eq!(
        overview.song_meta.total_bars, 3,
        "4/4 两拍段落 + 3/4 一段应为 3 小节"
    );
    assert_eq!(overview.bar_series.bar, vec![1, 2, 3]);
    assert!((overview.bar_series.time_sec[0] - 0.0).abs() < 1e-4);
    assert!(
        (overview.bar_series.time_sec[1] - 2.0).abs() < 1e-3,
        "beat 4 @120bpm = 2s"
    );
    assert!(
        (overview.bar_series.time_sec[2] - 3.5).abs() < 1e-3,
        "3/4 小节后 beat 7 = 3.5s"
    );
}
