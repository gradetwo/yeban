//! ⭐ **ARIA `varNN_*` 变量调制与 `ampeg_dynamic` 的引擎消费判据**（T-FIX-2012515）。
//!
//! 解析与求值在 `yeban-sfz`（`tests/variable_modulation.rs` 判 V1～V6）；
//! 本文件只判**引擎三条路真的消费**：
//!
//! | # | 判据 | 判定量 |
//! | :--- | :--- | :--- |
//! | X1 | `varNN_volume` 经 `gain_at_with_cc_and_vars` 生效（6 dB ⇒ ×≈1.995） | 比值 |
//! | X2 | `varNN_pitch` 经 `tune_ratio_with_cc_and_vars` 生效（1200 音分 ⇒ ×2） | 比值 |
//! | X3 | `varNN_cutoff` 经 `cutoff_cc_delta_hz_with_vars` 生效（4800 音分 ⇒ 相对 base ×16） | Hz |
//! | X4 | 离线渲染真的变响（同一段、CC 0 vs 127；恒值样本 ⇒ RMS 比 ≈ 1.995） | RMS |
//! | X5 | 摊平一次性渲染与离线同向（同夹具同探针，RMS 比一致） | RMS |
//! | X6 | `ampeg_dynamic=0`：段中 CC 跃变**不改**包络形状；`=1`：同一跃变立刻改 | 电平比 |
//! | X7 | 无 `varNN_*` 的库在 CC 探针下与接线前逐位相同（红对照） | 逐位 |
//! | X8 | 三路（离线／摊平／池）在变量音量下逐位一致 | 逐位 |

use std::collections::BTreeMap;
use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

const HZ: f32 = 48_000.0;
const PCM: usize = 4_800;
const OUT: usize = 4_800;

fn constant() -> InMemorySample {
    InMemorySample {
        channels: 1,
        pcm: Arc::new(vec![0.5_f32; PCM]),
        sample_hz: HZ,
        loop_points: None,
    }
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

fn load(text: &str) -> SfzInstrument {
    SfzInstrument::load(text.to_owned(), &Default::default()).expect("SFZ 必须解析成功")
}

fn probe(value: u8) -> impl Fn(u8) -> u8 {
    move |_| value
}

#[test]
fn x1_volume_variable_changes_gain() {
    let sfz = load("<region> sample=a.wav pitch_keytrack=0 var03_volume=6 var03_oncc7=1");
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let region = &prepared.regions()[0];
    let vars = prepared.region_var_mods(region);
    let quiet = region.gain_at_with_cc_and_vars(60, 100, Some(&probe(0)), vars);
    let loud = region.gain_at_with_cc_and_vars(60, 100, Some(&probe(127)), vars);
    let expected = 2.0f32.powf(6.0 * std::f32::consts::LOG2_10 / 20.0);
    assert!(
        (loud / quiet - expected).abs() < 1e-5,
        "6 dB 变量音量必须 ×{expected}，实得 {}",
        loud / quiet
    );
    // 无探针 ⇒ 不应用变量（与接线前逐位相同）。
    assert_eq!(
        region
            .gain_at_with_cc_and_vars(60, 100, None, vars)
            .to_bits(),
        quiet.to_bits()
    );
}

#[test]
fn x2_pitch_variable_changes_rate() {
    let sfz = load("<region> sample=a.wav pitch_keytrack=0 var02_pitch=1200 var02_oncc90=1");
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let region = &prepared.regions()[0];
    let vars = prepared.region_var_mods(region);
    let base = region.tune_ratio_with_cc_and_vars(Some(&probe(0)), vars);
    let high = region.tune_ratio_with_cc_and_vars(Some(&probe(127)), vars);
    assert!((base - 1.0).abs() < 1e-6, "CC 0 ⇒ 无偏移，实得 {base}");
    assert!((high - 2.0).abs() < 1e-5, "1200 音分 ⇒ ×2，实得 {high}");
}

#[test]
fn x3_cutoff_variable_opens_by_cents() {
    let sfz =
        load("<region> sample=a.wav pitch_keytrack=0 cutoff=100 var01_cutoff=4800 var01_oncc1=1");
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let region = &prepared.regions()[0];
    let vars = prepared.region_var_mods(region);
    let base = region.base_cutoff_hz(60, 100).expect("有 cutoff");
    let delta = region.cutoff_cc_delta_hz_with_vars(60, 100, Some(&probe(127)), vars);
    let expected = base * 16.0 - base;
    assert!(
        (delta - expected).abs() <= expected.abs() * 1e-4,
        "4800 音分必须开 4 个八度（base {base} Hz，delta {delta}，期望 {expected}）"
    );
}

#[test]
fn x4_offline_variable_volume_is_audible() {
    let text = "<region> sample=a.wav pitch_keytrack=0 var03_volume=6 var03_oncc7=1";
    let sfz = load(text);
    let sample = constant();
    let mut table = BTreeMap::new();
    table.insert("a.wav".to_owned(), sample);
    let mut quiet = vec![0.0f32; OUT];
    sfz.render_note_into_from_samples_with_cc(
        &table,
        60,
        100,
        Some(OUT as u64),
        None,
        &mut quiet,
        HZ,
        Some(&probe(0)),
    )
    .unwrap();
    let mut loud = vec![0.0f32; OUT];
    sfz.render_note_into_from_samples_with_cc(
        &table,
        60,
        100,
        Some(OUT as u64),
        None,
        &mut loud,
        HZ,
        Some(&probe(127)),
    )
    .unwrap();
    let ratio = rms(&loud) / rms(&quiet);
    assert!(
        (ratio - 1.995_262).abs() < 0.01,
        "离线变量音量必须真的变响（RMS 比 {ratio}）"
    );
}

#[test]
fn x5_flat_variable_volume_matches_offline_direction() {
    let sfz = load("<region> sample=a.wav pitch_keytrack=0 var03_volume=6 var03_oncc7=1");
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let mut quiet = vec![0.0f32; OUT];
    let mut loud = vec![0.0f32; OUT];
    prepared.render_block_into_with_cc(60, 100, Some(&probe(0)), 0.0, &mut quiet);
    prepared.render_block_into_with_cc(60, 100, Some(&probe(127)), 0.0, &mut loud);
    let ratio = rms(&loud) / rms(&quiet);
    assert!(
        (ratio - 1.995_262).abs() < 0.01,
        "摊平变量音量必须真的变响（RMS 比 {ratio}）"
    );
}

fn render_pool_halves(text: &str, dynamic: bool) -> f32 {
    let sfz = load(text);
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let mut pool = SfzVoicePool::new(HZ);
    let created = pool.trigger_note(&prepared, 60, 100, OUT as u64, 1.0, None);
    assert_eq!(created, 1);
    let mut out = vec![0.0_f32; OUT];
    // 前 0.05 s 用 CC 0（段起点算形状），后 0.05 s 跃到 CC 127。
    pool.render_into_with_cc(&prepared, 0, &mut out[..2400], Some(&probe(0)));
    pool.render_into_with_cc(&prepared, 2400, &mut out[2400..], Some(&probe(127)));
    let _ = dynamic;
    // 取**第二块**中段（0.0625 s）：静态形状在 0.05 s 前仍按 .1 s 起音，
    // 之后继续走完；动态形状从 0.05 s 起被拉长到 .3 s。
    out[3000]
}

#[test]
fn x6_ampeg_dynamic_controls_mid_segment_recalculation() {
    let base = "<region> sample=a.wav pitch_keytrack=0 ampeg_attack=0.1 ampeg_attack_oncc100=0.2";
    let static_text = base;
    let dynamic_text = "<region> sample=a.wav pitch_keytrack=0 ampeg_attack=0.1 ampeg_attack_oncc100=0.2 ampeg_dynamic=1";
    let at_0_05_static = render_pool_halves(static_text, false);
    let at_0_05_dynamic = render_pool_halves(dynamic_text, true);
    assert!(
        at_0_05_static > at_0_05_dynamic * 2.5,
        "ampeg_dynamic=0 必须在段中保持旧形状（电平 {at_0_05_static}），\
         dynamic=1 必须按 CC 127 拉长起音（电平 {at_0_05_dynamic}）"
    );
}

#[test]
fn x7_no_variables_is_bit_exact_under_probe() {
    let sfz = load("<region> sample=a.wav pitch_keytrack=0");
    let prepared = PreparedSfz::prepare(&sfz, &constant(), HZ).unwrap();
    let mut plain = vec![0.0f32; OUT];
    let mut probed = vec![0.0f32; OUT];
    prepared.render_block_into_with_cc(60, 100, None, 0.0, &mut plain);
    prepared.render_block_into_with_cc(60, 100, Some(&probe(127)), 0.0, &mut probed);
    assert_eq!(bits(&plain), bits(&probed), "无变量 ⇒ 有探针也必须逐位相同");
}

#[test]
fn x8_three_paths_are_bit_exact_with_variable_volume() {
    let text = "<region> sample=a.wav pitch_keytrack=0 var03_volume=6 var03_oncc7=1";
    let sfz = load(text);
    let sample = constant();
    let mut table = BTreeMap::new();
    table.insert("a.wav".to_owned(), sample.clone());
    let mut offline = vec![0.0f32; OUT];
    sfz.render_note_into_from_samples_with_cc(
        &table,
        60,
        100,
        Some(OUT as u64),
        None,
        &mut offline,
        HZ,
        Some(&probe(127)),
    )
    .unwrap();
    let prepared = PreparedSfz::prepare(&sfz, &sample, HZ).unwrap();
    let mut flat = vec![0.0f32; OUT];
    prepared.render_block_into_with_cc(60, 100, Some(&probe(127)), 0.0, &mut flat);
    let mut pool = SfzVoicePool::new(HZ);
    pool.trigger_note(&prepared, 60, 100, OUT as u64, 1.0, None);
    let mut pooled = vec![0.0f32; OUT];
    pool.render_into_with_cc(&prepared, 0, &mut pooled, Some(&probe(127)));
    assert_eq!(bits(&offline), bits(&pooled), "离线 vs 池必须逐位一致");
    assert_eq!(bits(&flat), bits(&pooled), "摊平 vs 池必须逐位一致");
}
