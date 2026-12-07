//! T-FIX-2014335：ARIA 内建波形伪样本（`*sine` / `*saw` / `*square` /
//! `*triangle` / `*tri` / `*noise`）走**正常区域回放路径**的判据。
//!
//! 生成在 `yeban-sfz`（[`yeban_sfz::instrument::builtin_waveform_pcm`]）、
//! 提供在控制侧（`yeban-app` 的 `sfz_load`）；本文件只判**引擎这一段**：
//! 调用方把生成的 PCM 放进提供表之后，引擎必须把它当成普通文件样本一样
//! 播 —— 音高、循环、包络与文件样本同口径。
//!
//! | 判据 | 内容 | 测量口径 |
//! | ---- | ---- | -------- |
//! | W1 | 六种波形经正常路径出声且基频正确 | 渲染 48_000 帧 @ 48 kHz（1 秒），上升沿过零估计基频在目标 ±1% 内；噪声判峰值/RMS/均值/确定性 |
//! | W2 | `*silence` 仍静音 | 空提供表 ⇒ 写入 0 帧、输出全 0 |
//! | W3 | 文件样本路径无回归 | 同口径渲染 `a.wav`（440 Hz 正弦）⇒ 基频 440 Hz ±1% |
//! | W4 | 同路径去重保留、逐音 trans 正确 | 两区域共用 `*sine` ⇒ `sample_count == 1`；音符 60 ⇒ 261.63 Hz、音符 64 ⇒ 329.63 Hz |
//! | W5 | 同路径多 `pitch_keycenter` 时首个为准 | 两区域 `pitch_keycenter` 60/72 共用 `*sine` ⇒ 两音符都响 261.63 Hz（文档化的首个为准口径） |
//! | W6 | 循环跨越缓冲边界仍连续出声 | `loop_mode=loop_continuous` 下渲染 96_000 帧（2 倍缓冲长）⇒ 写满、基频仍正确 |
//!
//! 渲染用 `render_note_into_from_samples`（离线导出同口径入口）；力度 127
//! （`amp_veltrack` 缺省 100 ⇒ 增益 1.0）；`loop_mode=loop_continuous` 让
//! 1 秒缓冲整段循环（生成侧 `loop_points` 覆盖整段缓冲）。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SampleLoop, SfzInstrument};
use yeban_sfz::instrument::{BuiltinWaveform, builtin_waveform_pcm};

/// 渲染采样率（Hz）。
const HZ: f32 = 48_000.0;
/// 渲染帧数（1 秒 @ 48 kHz；生成缓冲同长）。
const FRAMES: usize = 48_000;
/// 力度（127 ⇒ `amp_veltrack` 缺省下增益 1.0）。
const VELOCITY: u8 = 127;

/// 按控制侧的口径为一条内建波形造提供表里的那份样本：固有基频 =
/// 引用区域的 `pitch_keycenter` 音高，`loop_points` 覆盖整段缓冲。
fn waveform_sample(waveform: BuiltinWaveform, freq_hz: f32) -> InMemorySample {
    InMemorySample {
        pcm: Arc::new(builtin_waveform_pcm(waveform, HZ, freq_hz, FRAMES)),
        channels: 1,
        sample_hz: HZ,
        loop_points: Some(SampleLoop {
            start: 0,
            end: FRAMES as u32,
        }),
    }
}

/// 上升沿过零点计数 ⇒ 估计基频（Hz）：周期波每周期恰一次上升沿过零。
fn rising_zero_crossing_freq(pcm: &[f32]) -> f32 {
    let mut crossings = 0usize;
    for pair in pcm.windows(2) {
        if pair[0] <= 0.0 && pair[1] > 0.0 {
            crossings += 1;
        }
    }
    crossings as f32 * HZ / pcm.len().max(1) as f32
}

/// 渲染一个音符：返回（输出缓冲，写入帧数）。
fn render_note(
    sfz_text: &str,
    provided: &BTreeMap<String, InMemorySample>,
    note: u8,
    frames: usize,
) -> (Vec<f32>, usize) {
    let instrument =
        SfzInstrument::load(sfz_text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let mut out = vec![0.0f32; frames];
    let written = instrument
        .render_note_into_from_samples(provided, note, VELOCITY, None, None, &mut out, HZ)
        .expect("渲染不得报错");
    (out, written)
}

/// ⭐ W1：六种波形经**正常区域回放路径**出声且基频正确。
#[test]
fn waveforms_sound_at_the_right_fundamental_through_the_normal_path() {
    // `pitch_keycenter=60` ⇒ C4 = 261.63 Hz；音符 60 ⇒ `playback_rate` 恰 1.0。
    const KEYCENTER_HZ: f32 = 261.6256;
    for (name, waveform) in [
        ("*sine", BuiltinWaveform::Sine),
        ("*saw", BuiltinWaveform::Saw),
        ("*square", BuiltinWaveform::Square),
        ("*triangle", BuiltinWaveform::Triangle),
        ("*tri", BuiltinWaveform::Triangle),
        ("*noise", BuiltinWaveform::Noise),
    ] {
        let text =
            format!("<region> sample={name} key=60 pitch_keycenter=60 loop_mode=loop_continuous\n");
        let provided = BTreeMap::from([(name.to_owned(), waveform_sample(waveform, KEYCENTER_HZ))]);
        let (out, written) = render_note(&text, &provided, 60, FRAMES);
        let nonzero = out.iter().filter(|v| **v != 0.0).count();
        let peak = out.iter().fold(0.0f32, |acc, v| acc.max(v.abs()));
        println!(
            "[sfz/waveform-e2e] {name} written={written} nonzero={nonzero}/{FRAMES} peak={peak:.4}"
        );
        assert_eq!(written, FRAMES, "{name} 必须写满 {FRAMES} 帧");
        assert!(
            nonzero > FRAMES * 9 / 10,
            "{name} 必须持续出声（非零帧 > 90%）：{nonzero}"
        );
        assert!(
            peak > 0.1 && peak <= 0.5 + 1e-6,
            "{name} 峰值必须在 (0.1, 0.5] 内：{peak}"
        );
        if waveform == BuiltinWaveform::Noise {
            let rms = (out.iter().map(|v| v * v).sum::<f32>() / FRAMES as f32).sqrt();
            let mean = out.iter().sum::<f32>() / FRAMES as f32;
            println!("[sfz/waveform-e2e] *noise rms={rms:.4} mean={mean:.5}");
            assert!(
                (rms - 0.5 / 3.0f32.sqrt()).abs() < 0.05,
                "噪声 RMS 应 ≈ 0.5/√3：{rms}"
            );
            assert!(mean.abs() < 0.02, "噪声均值应近 0：{mean}");
            // 确定性：同一份提供表两次渲染逐位相同。
            let (again, _) = render_note(&text, &provided, 60, FRAMES);
            assert_eq!(
                out.iter().copied().map(f32::to_bits).collect::<Vec<_>>(),
                again.iter().copied().map(f32::to_bits).collect::<Vec<_>>(),
                "噪声两次渲染必须逐位相同"
            );
        } else {
            let freq = rising_zero_crossing_freq(&out);
            println!("[sfz/waveform-e2e] {name} freq={freq:.2}Hz (want {KEYCENTER_HZ})");
            assert!(
                (freq - KEYCENTER_HZ).abs() / KEYCENTER_HZ < 0.01,
                "{name} 基频必须是 {KEYCENTER_HZ}Hz（±1%）：{freq}"
            );
        }
    }
}

/// ⭐ W2：`*silence` 仍静音（回归判据；空提供表 ⇒ 写入 0 帧、输出全 0）。
#[test]
fn silence_stays_silent() {
    let text = "<region> sample=*silence key=60 pitch_keycenter=60\n";
    let provided = BTreeMap::new();
    let (out, written) = render_note(text, &provided, 60, FRAMES);
    println!("[sfz/waveform-e2e] *silence written={written}");
    assert_eq!(written, 0, "`*silence` 必须一帧都不写");
    assert!(out.iter().all(|v| *v == 0.0), "`*silence` 输出必须全 0");
}

/// ⭐ W3：文件样本路径无回归 —— 同口径渲染 `a.wav`（440 Hz 正弦）⇒ 基频正确。
#[test]
fn file_sample_path_is_unchanged() {
    let text = "<region> sample=a.wav key=60 pitch_keycenter=60 loop_mode=loop_continuous\n";
    let pcm: Vec<f32> = (0..FRAMES)
        .map(|index| (core::f32::consts::TAU * 440.0 * index as f32 / HZ).sin() * 0.5)
        .collect();
    let provided = BTreeMap::from([(
        "a.wav".to_owned(),
        InMemorySample {
            pcm: Arc::new(pcm),
            channels: 1,
            sample_hz: HZ,
            loop_points: Some(SampleLoop {
                start: 0,
                end: FRAMES as u32,
            }),
        },
    )]);
    let (out, written) = render_note(text, &provided, 60, FRAMES);
    let freq = rising_zero_crossing_freq(&out);
    println!("[sfz/waveform-e2e] a.wav written={written} freq={freq:.2}Hz (want 440)");
    assert_eq!(written, FRAMES, "文件样本必须写满 {FRAMES} 帧");
    assert!(
        (freq - 440.0).abs() / 440.0 < 0.01,
        "文件样本基频必须是 440Hz（±1%）：{freq}"
    );
}

/// ⭐ W4：两区域共用 `*sine` ⇒ 提供表只留一份样本（去重保留），且逐音 trans 正确。
#[test]
fn shared_waveform_path_is_deduplicated_and_transposes_per_note() {
    let text = "<region> sample=*sine key=60 pitch_keycenter=60 loop_mode=loop_continuous\n\
                <region> sample=*sine key=64 pitch_keycenter=60 loop_mode=loop_continuous\n";
    let instrument =
        SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let provided = vec![(
        "*sine".to_owned(),
        waveform_sample(BuiltinWaveform::Sine, 261.6256),
    )];
    let prepared =
        PreparedSfz::prepare_with_samples(&instrument, &provided, HZ).expect("摊平必须成功");
    println!(
        "[sfz/waveform-e2e] dedup sample_count={} (want 1)",
        prepared.sample_count()
    );
    assert_eq!(
        prepared.sample_count(),
        1,
        "同一路径出现两次 ⇒ 提供表只留一份样本"
    );
    let table: BTreeMap<String, InMemorySample> = provided.into_iter().collect();
    for (note, want_hz) in [(60u8, 261.6256f32), (64u8, 329.6276f32)] {
        let (out, written) = render_note(text, &table, note, FRAMES);
        let freq = rising_zero_crossing_freq(&out);
        println!("[sfz/waveform-e2e] note={note} freq={freq:.2}Hz (want {want_hz})");
        assert_eq!(written, FRAMES, "音符 {note} 必须写满 {FRAMES} 帧");
        assert!(
            (freq - want_hz).abs() / want_hz < 0.01,
            "音符 {note} 基频必须是 {want_hz}Hz（±1%）：{freq}"
        );
    }
}

/// ⭐ W5：同路径多 `pitch_keycenter` 时**首个为准**（文档化口径，非缺陷）——
/// 两区域 `pitch_keycenter` 60/72 共用 `*sine`（缓冲按首个 60 生成，261.63 Hz），
/// 音符 72 的 `playback_rate` 相对自身 keycenter 为 1.0 ⇒ 也响 261.63 Hz，
/// ⛔ 不是 523.25 Hz。
#[test]
fn first_keycenter_wins_for_a_shared_waveform_path() {
    let text = "<region> sample=*sine key=60 pitch_keycenter=60 loop_mode=loop_continuous\n\
                <region> sample=*sine key=72 pitch_keycenter=72 loop_mode=loop_continuous\n";
    let table = BTreeMap::from([(
        "*sine".to_owned(),
        waveform_sample(BuiltinWaveform::Sine, 261.6256),
    )]);
    for note in [60u8, 72u8] {
        let (out, written) = render_note(text, &table, note, FRAMES);
        let freq = rising_zero_crossing_freq(&out);
        println!("[sfz/waveform-e2e] note={note} freq={freq:.2}Hz (want 261.63, first-wins)");
        assert_eq!(written, FRAMES, "音符 {note} 必须写满 {FRAMES} 帧");
        assert!(
            (freq - 261.6256).abs() / 261.6256 < 0.01,
            "音符 {note} 应响首个 keycenter 的 261.63Hz：{freq}"
        );
    }
}

/// ⭐ W6：循环跨越缓冲边界仍连续出声 —— 渲染 2 倍缓冲长，写满且基频仍正确。
#[test]
fn looping_past_the_buffer_end_stays_continuous() {
    let text = "<region> sample=*sine key=60 pitch_keycenter=60 loop_mode=loop_continuous\n";
    let table = BTreeMap::from([(
        "*sine".to_owned(),
        waveform_sample(BuiltinWaveform::Sine, 261.6256),
    )]);
    let (out, written) = render_note(text, &table, 60, FRAMES * 2);
    let nonzero = out.iter().filter(|v| **v != 0.0).count();
    let freq = rising_zero_crossing_freq(&out);
    println!(
        "[sfz/waveform-e2e] 2x-buffer written={written} nonzero={nonzero}/{} freq={freq:.2}Hz",
        FRAMES * 2
    );
    assert_eq!(written, FRAMES * 2, "循环必须写满 2 倍缓冲长");
    assert!(
        nonzero > FRAMES * 2 * 9 / 10,
        "跨越缓冲边界后必须持续出声：{nonzero}"
    );
    assert!(
        (freq - 261.6256).abs() / 261.6256 < 0.01,
        "跨越缓冲边界后基频仍须是 261.63Hz（±1%）：{freq}"
    );
}
