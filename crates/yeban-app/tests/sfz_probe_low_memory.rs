//! T-FIX-2002093 判据：乐器探测 / 预览走低内存解码入口，消除大库冷启动峰值。
//!
//! 根因：旧 `probe_instrument_samples` 为判断"能否安装"用 `decode_sfz_plan` 把库里
//! **全部样本解码成 PCM 并常驻**（库内最大 4,466 份 ⇒ 2.5 GiB 峰值）；而判定只需要
//! "每份是否可读 + 有几份 + 缺几份"。修复后探测走 `decode_sfz_plan_probing`：
//! 每份仍**真解码一次**（判定口径逐字不变），但 PCM 立即丢弃。
//!
//! 三条判据：
//! 1. **判定口径逐字一致**：对同一份 SFZ，probing 与 full 的
//!    `decoded_samples` / `missing_sample_paths` / `silent_region_count` /
//!    `builtin_silent_region_count` 全等 —— 可装判定不漂移。
//! 2. **PCM 不常驻**：probing 的 `plan_bytes` 显著小于 full（空壳 PCM），
//!    且 full 的摊平表 PCM 非空（对照臂，证明差值来自 PCM 而非别的）。
//! 3. **走生产入口**：`probe_instrument_samples` 对"真实样本"→ Installable、
//!    对"缺样本"→ MissingSamples、对"SFZ 读不到"→ UnreadableSfz，语义不变。

use std::path::PathBuf;

use yeban_app::bridge::InstrumentSampleProbe;
use yeban_app::sfz_load::{decode_sfz_plan, decode_sfz_plan_probing};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

const RATE: u32 = 48_000;

struct Fixture {
    dir: PathBuf,
    sfz: PathBuf,
}

impl Fixture {
    /// 造 `count` 份真实 WAV（每份 2 秒正弦）+ 一份引用它们的 SFZ。
    fn with_samples(tag: &str, count: usize) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-sfz-probe-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let frames = (2 * RATE) as usize;
        let mut pcm: Vec<i32> = Vec::with_capacity(frames);
        for frame in 0..frames {
            let phase = std::f64::consts::TAU * 220.0 * frame as f64 / f64::from(RATE);
            #[allow(clippy::cast_possible_truncation)]
            let value = (phase.sin() * 0.5 * 8_388_607.0).round() as i32;
            pcm.push(value);
        }
        for i in 0..count {
            let wav = dir.join(format!("s{i:04}.wav"));
            write_plain_wav(
                &wav,
                &PcmFormat::integer(1, RATE, 24),
                &PcmBuffer::Int24(pcm.clone()),
            )
            .expect("写夹具 WAV");
        }
        let sfz = dir.join("voice.sfz");
        let mut body = String::new();
        for i in 0..count {
            body.push_str(&format!(
                "<region> sample=s{i:04}.wav key={} pitch_keycenter=60\n",
                36 + (i % 52)
            ));
        }
        std::fs::write(&sfz, body).expect("写夹具 SFZ");
        Self { dir, sfz }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn probing_report_matches_full_decode_verdicts_bit_for_bit() {
    let fixture = Fixture::with_samples("verdict", 4);

    let full = decode_sfz_plan(&fixture.sfz, 48_000.0).expect("full decode");
    let probed = decode_sfz_plan_probing(&fixture.sfz, 48_000.0).expect("probing decode");

    assert_eq!(
        probed.decoded_samples, full.1.decoded_samples,
        "解码份数口径必须一致"
    );
    assert_eq!(
        probed.missing_sample_paths, full.1.missing_sample_paths,
        "缺文件路径口径必须一致"
    );
    assert_eq!(
        probed.silent_region_count, full.1.silent_region_count,
        "静音区域数口径必须一致"
    );
    assert_eq!(
        probed.builtin_silent_region_count, full.1.builtin_silent_region_count,
        "内建静音区域数口径必须一致"
    );
    assert_eq!(probed.regions, full.1.regions, "区域数必须一致");
    assert_eq!(probed.decoded_samples, 4, "4 份真实样本必须全部解码成功");
}

#[test]
fn probing_does_not_retain_pcm_where_full_decode_does() {
    let fixture = Fixture::with_samples("pcm", 6);
    let full = decode_sfz_plan(&fixture.sfz, 48_000.0).expect("full decode");

    // 对照臂：全量路径的摊平表确实持有非空 PCM（证明差值来自 PCM 常驻）。
    let full_pcm_len: usize = full
        .0
        .prepared()
        .samples()
        .iter()
        .map(|s| s.pcm().len())
        .sum();
    assert!(
        full_pcm_len > 0 && full.0.prepared().samples().len() >= 6,
        "全量路径必须真的把 {n} 份样本 PCM 常驻",
        n = full.0.prepared().samples().len()
    );

    let probed = decode_sfz_plan_probing(&fixture.sfz, 48_000.0).expect("probing decode");
    // 探测路径的 plan_bytes 只含空壳（无 PCM），应显著小于全量。
    assert!(
        probed.plan_bytes < full.1.plan_bytes,
        "探测 plan_bytes({}) 必须小于全量({})：PCM 不应常驻",
        probed.plan_bytes,
        full.1.plan_bytes
    );
    // 差值至少覆盖一份 2 秒 24-bit 单声道 PCM 的量级（96 KB），且随样本数放大。
    let saved = full.1.plan_bytes.saturating_sub(probed.plan_bytes);
    println!(
        "[measure] 6 份 × 2s/48k/24bit 单声道：full plan_bytes={} B，probing plan_bytes={} B，省下 {} B（{:.1}%）",
        full.1.plan_bytes,
        probed.plan_bytes,
        saved,
        100.0 * saved as f64 / full.1.plan_bytes.max(1) as f64
    );
    assert!(
        saved >= 90_000,
        "6 份样本应省下 >= 90KB PCM，实测 {saved} B"
    );
}

#[test]
fn probe_entry_keeps_installability_semantics() {
    // 真实样本 ⇒ Installable。
    let fixture = Fixture::with_samples("install", 2);
    let p = fixture.sfz.to_str().expect("utf8 path");
    match yeban_app::bridge::probe_instrument_samples(p) {
        InstrumentSampleProbe::Installable { decoded_samples } => {
            assert_eq!(decoded_samples, 2, "应报告 2 份真解码样本");
        }
        other => panic!("有真实样本必须可装，实际 {other:?}"),
    }

    // 缺样本 ⇒ MissingSamples（文件在、sample= 指向不存在文件）。
    let missing_sfz = fixture.dir.join("missing.sfz");
    std::fs::write(
        &missing_sfz,
        "<region> sample=does-not-exist.wav key=60 pitch_keycenter=60\n",
    )
    .expect("写缺样本 SFZ");
    match yeban_app::bridge::probe_instrument_samples(missing_sfz.to_str().expect("utf8")) {
        InstrumentSampleProbe::MissingSamples { missing_files, .. } => {
            assert_eq!(missing_files, 1, "应报告 1 个缺文件");
        }
        other => panic!("缺样本必须不可装，实际 {other:?}"),
    }

    // SFZ 读不到 ⇒ UnreadableSfz。
    let absent = fixture
        .dir
        .join("absent.sfz")
        .to_str()
        .expect("utf8")
        .to_owned();
    // 关键：传一个绝对路径但文件不存在 ⇒ resolve 失败 ⇒ UnreadableSfz。
    match yeban_app::bridge::probe_instrument_samples(&absent) {
        InstrumentSampleProbe::UnreadableSfz => {}
        other => panic!("SFZ 读不到必须 UnreadableSfz，实际 {other:?}"),
    }
}
