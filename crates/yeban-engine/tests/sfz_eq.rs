//! ARIA 三段 EQ（`eq1_*` / `eq2_*` / `eq3_*`）的引擎判据：
//! 静态 `eq1_gain` 真的改变频响；`eq1_gain_oncc77` 在 CC77 变化时真的改变增益；
//! 无 EQ 的 SFZ 保持直通（逐位）。

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

const HZ: f32 = 48_000.0;
const PCM: usize = 4_800;
const OUT: usize = 4_800;

fn sine_at(freq: f32) -> InMemorySample {
    let pcm: Vec<f32> = (0..PCM)
        .map(|frame| {
            let phase = core::f32::consts::TAU * freq * frame as f32 / HZ;
            0.25 * libm::sinf(phase)
        })
        .collect();
    InMemorySample {
        channels: 1,
        pcm: Arc::new(pcm),
        sample_hz: HZ,
        loop_points: None,
    }
}

fn sine_440() -> InMemorySample {
    sine_at(440.0)
}

fn rms_after(first: usize, samples: &[f32]) -> f32 {
    let sum: f64 = samples[first..]
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / (samples.len() - first) as f64).sqrt() as f32
}

fn render_flat_with_cc(text: &str, cc: &dyn Fn(u8) -> u8) -> Vec<f32> {
    let sfz = SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let prepared = PreparedSfz::prepare(&sfz, &sine_440(), HZ).expect("摊平必须成功");
    let mut out = vec![0.0_f32; OUT];
    let written = prepared.render_block_into_with_cc(60, 100, Some(cc), 0.0, &mut out);
    assert!(written > 0, "单区域夹具必须写出采样");
    out
}

fn render_offline(text: &str) -> Vec<f32> {
    render_offline_sample(text, sine_440())
}

fn render_offline_sample(text: &str, sample: InMemorySample) -> Vec<f32> {
    let sfz = SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let mut table = BTreeMap::new();
    table.insert("a.wav".to_owned(), sample);
    let mut out = vec![0.0_f32; OUT];
    sfz.render_note_into_from_samples(&table, 60, 100, Some(OUT as u64), None, &mut out, HZ)
        .expect("离线渲染必须成功");
    out
}

#[test]
fn eq1_gain_changes_the_frequency_response() {
    let flat = render_offline("<region> sample=a.wav key=60\n");
    let boosted = render_offline("<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain=6\n");
    assert!(
        rms_after(600, &boosted) > rms_after(600, &flat) * 1.5,
        "eq1_gain=+6 dB 必须抬高 440 Hz：flat={}, boosted={}",
        rms_after(600, &flat),
        rms_after(600, &boosted)
    );
}

#[test]
fn eq1_gain_oncc77_changes_the_gain() {
    let cc0 = render_flat_with_cc(
        "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain_oncc77=-18\n",
        &|_| 0,
    );
    let cc127 = render_flat_with_cc(
        "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain_oncc77=-18\n",
        &|cc| if cc == 77 { 127 } else { 0 },
    );
    assert!(
        rms_after(600, &cc127) < rms_after(600, &cc0) * 0.6,
        "CC77=127 时 eq1_gain_oncc77=-18 必须压低 440 Hz：cc0={}, cc127={}",
        rms_after(600, &cc0),
        rms_after(600, &cc127)
    );
}

fn render_pool_with_cc(text: &str, cc: &dyn Fn(u8) -> u8) -> Vec<f32> {
    let sfz = SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功");
    let prepared = PreparedSfz::prepare(&sfz, &sine_440(), HZ).expect("摊平必须成功");
    let mut pool = SfzVoicePool::new(HZ);
    let created = pool.trigger_note(&prepared, 60, 100, OUT as u64, 1.0, None);
    assert_eq!(created, 1, "单区域夹具 ⇒ 恰好建 1 个声部");
    let mut out = vec![0.0_f32; OUT];
    pool.render_into_with_cc(&prepared, 0, &mut out, Some(cc));
    out
}

#[test]
fn eq1_gain_oncc77_changes_the_gain_in_the_realtime_pool() {
    let text = "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain_oncc77=-18\n";
    let cc0 = render_pool_with_cc(text, &|_| 0);
    let cc127 = render_pool_with_cc(text, &|cc| if cc == 77 { 127 } else { 0 });
    assert!(
        rms_after(600, &cc127) < rms_after(600, &cc0) * 0.6,
        "实时池 CC77=127 时 eq1_gain_oncc77=-18 必须压低 440 Hz：cc0={}, cc127={}",
        rms_after(600, &cc0),
        rms_after(600, &cc127)
    );
}

#[test]
fn a_region_without_eq_is_bit_identical() {
    let plain = render_flat_with_cc("<region> sample=a.wav key=60\n", &|_| 0);
    let explicit_zero = render_flat_with_cc(
        "<region> sample=a.wav key=60 eq1_freq=440 eq1_gain=0\n",
        &|_| 0,
    );
    assert_eq!(
        plain.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
        explicit_zero
            .iter()
            .map(|s| s.to_bits())
            .collect::<Vec<_>>(),
        "eq1_gain=0 必须与无 EQ 逐位相同"
    );
}

#[test]
fn eq1_shelf_types_change_the_expected_spectrum() {
    let low_flat = render_offline_sample("<region> sample=a.wav key=60\n", sine_at(110.0));
    let low_shelf = render_offline_sample(
        "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain=12 eq1_type=lshelf\n",
        sine_at(110.0),
    );
    let low_flat_rms = rms_after(600, &low_flat);
    let low_shelf_rms = rms_after(600, &low_shelf);
    eprintln!("sfz_eq fixture lshelf 110Hz flat_rms={low_flat_rms} shelf_rms={low_shelf_rms}");
    assert!(
        low_shelf_rms > low_flat_rms * 1.5,
        "eq1_type=lshelf +12 dB 必须抬高 110 Hz: flat={low_flat_rms}, shelf={low_shelf_rms}"
    );

    let high_flat = render_offline_sample("<region> sample=a.wav key=60\n", sine_at(1000.0));
    let high_shelf = render_offline_sample(
        "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=1 eq1_gain=12 eq1_type=hshelf\n",
        sine_at(1000.0),
    );
    let high_flat_rms = rms_after(600, &high_flat);
    let high_shelf_rms = rms_after(600, &high_shelf);
    eprintln!("sfz_eq fixture hshelf 1000Hz flat_rms={high_flat_rms} shelf_rms={high_shelf_rms}");
    assert!(
        high_shelf_rms > high_flat_rms * 1.5,
        "eq1_type=hshelf +12 dB 必须抬高 1000 Hz: flat={high_flat_rms}, shelf={high_shelf_rms}"
    );
}

#[test]
fn eq1_mode_cents_moves_the_frequency_modulation() {
    // 440 Hz 输入 + 440 Hz 深陷波：CC0 时被压低；CC127 时 +1200 音分把中心
    // 移到 880 Hz，440 Hz 回到接近直通 ⇒ 能量回升。
    let text = "<region> sample=a.wav key=60 eq1_freq=440 eq1_bw=0.5 eq1_gain=-18 \
                eq1_freq_oncc77=1200 eq1_mode=cents\n";
    let cc0 = render_flat_with_cc(text, &|_| 0);
    let cc127 = render_flat_with_cc(text, &|cc| if cc == 77 { 127 } else { 0 });
    let cc0_rms = rms_after(600, &cc0);
    let cc127_rms = rms_after(600, &cc127);
    eprintln!("sfz_eq fixture cents 440Hz cc0_rms={cc0_rms} cc127_rms={cc127_rms}");
    assert!(
        cc127_rms > cc0_rms * 1.5,
        "cents 模式 +1200 音分必须把陷波移离 440 Hz：cc0={cc0_rms}, cc127={cc127_rms}"
    );
}
