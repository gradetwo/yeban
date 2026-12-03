//! ⭐ T-FIX-2003195：**两条消费腿对缺样本的语义不同，但回执层面不许只有一条腿说话**。
//!
//! # 这条判据在修什么（Issue `ISS-MX3G7RIU-0C8EA3`）
//!
//! 同一份 `.sfz`、同一个读不到的 `sample=`，两条腿今天做两件事：
//!
//! | 腿 | 入口 | 缺样本的行为 | 修前的回执读数 |
//! | :--- | :--- | :--- | :--- |
//! | 摊平表（模型 `TrackV3.sampler` / 导出） | `decode_sfz_plan` → `prepare_with_samples` | 区域标 `NO_SAMPLE` ⇒ **不建声部** ⇒ 静音 ＋ 计数 | `silent=N` / `missing=[…]`（**有**） |
//! | `--sfz` 旁路 | `build_region_samples` → `SfzTrackSource` | 表里塞一份 440 Hz 正弦 ⇒ **出声但音色不对** | 只有 stderr 的 `sample-missing:`；`exported-wav:` 行**一个字都没有** |
//!
//! 两条腿的**声音**不同是台账 `R711` 的裁决（引擎出静音、**合成替代内容是控制侧的
//! 决定**）⇒ ⛔ 本单不改音频行为。**该改的是"说不说"**：修前 `--sfz` 那条腿
//! 把失败清单 `drop` 掉（`sfz_load.rs` 的 `new_from_sfz_path`），逐轨自建表的入口
//! 根本没有人打这份报告。
//!
//! 修后：清单留在 [`SfzTrackSource::missing_samples`]，来源文案带
//! `, fallback=sine(missing=N)`，导出回执行带 ` fallback=sine(missing=N)`。
//!
//! # 量什么（对象 ＋ 单位，先说再跑）
//!
//! | 量 | 对象 | 单位 |
//! | :--- | :--- | :--- |
//! | `missing` | [`SfzTrackSource::missing_samples`] | 条（`sample=` 原文 ＋ 原因） |
//! | `fallback_sine_count` | 同上 | 条 |
//! | `source=` | [`SfzTrackSource::sample_source`] / `WavExportReport::source` | 文案（含 `fallback=sine(missing=N)`） |
//! | `peak` | 导出 WAV 的样本 | `max |x|`（`> 0` ＝ 真的在出声） |
//! | `silent` | [`yeban_app::sfz_load::SfzDecodeReport::silent_region_count`] | 区域数（摊平表那条腿） |
//!
//! # 它**不**证什么
//!
//! ⛔ 没人耳听过；⛔ 不证"正弦替代"这个产品决定对不对（那是 `R711` 的裁决，本单不碰）；
//! ⛔ 不证真库（Karoryfer / Salamander）的读数 —— 那依赖开发机的库。
//!
//! # 反向对照（判据有牙）
//!
//! T2 是**健康 SFZ** 的对照腿：同一夹具里样本全都读得到 ⇒ `missing` 必须空、
//! 文案里⛔ 不许出现 `fallback=`。T5 是**另一条腿**的对照：同一份缺文件在摊平表上是
//! `silent=1` 而不是"也在出声"。

mod common;

use std::path::PathBuf;
use std::process::Command;

use yeban_app::sfz_load::{
    SfzTrackSource, decode_sfz_plan, load_sfz_with_instrument, region_sample_for,
};
use yeban_model::EntityId;
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav_mono_f32, write_plain_wav};

const RATE: f32 = 48_000.0;

/// 临时夹具目录（`Drop` 删掉自己；⛔ 工作树里不留临时文件）。
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2003195-{name}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        // 一份**真的存在**的 16-bit 单声道样本（0.1 s，常量 0.25）。
        let samples: Vec<i16> = (0..4_800).map(|_| 8_192).collect();
        write_plain_wav(
            dir.join("here.wav"),
            &PcmFormat::integer(1, RATE as u32, 16),
            &PcmBuffer::Int16(samples),
        )
        .expect("写夹具 WAV");
        Self { dir }
    }

    fn write_sfz(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(format!("{name}.sfz"));
        std::fs::write(&path, body).expect("写夹具 SFZ");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 逐轨自建表的旁路（`--sfz` 走的就是这条入口的那一半）。
fn bypass_source(
    fixture: &Fixture,
    name: &str,
    body: &str,
) -> (SfzTrackSource, yeban_app::sfz_load::RegionSampleTable) {
    let path = fixture.write_sfz(name, body);
    let (_, instrument) =
        load_sfz_with_instrument(&path, None, RATE).expect("装载夹具 SFZ 必须成功");
    let instrument = std::sync::Arc::new(instrument);
    let table = yeban_app::sfz_load::build_region_samples(&instrument, &path)
        .expect("构建区域采样表必须成功");
    let source = SfzTrackSource::new_from_sfz_path(
        std::sync::Arc::clone(&instrument),
        &path,
        &[(0, 960, 60, 100), (0, 960, 61, 100)],
        RATE,
        2,
    )
    .expect("构建 SFZ 轨源必须成功");
    (source, table)
}

/// ⭐ T1：缺一个采样 ⇒ 清单**不再被扔掉**，文案带 `fallback=sine(missing=1)`。
#[test]
fn t1_the_bypass_keeps_the_missing_list_and_says_fallback_sine() {
    let fixture = Fixture::new("bypass");
    let (source, table) = bypass_source(
        &fixture,
        "two_regions",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n",
    );
    assert_eq!(
        table.missing.len(),
        1,
        "夹具自检：表里恰有 1 条读不到（⛔ 夹具坏了判据就成了假绿）：{:?}",
        table.missing
    );
    assert_eq!(
        source.missing_samples().len(),
        1,
        "⭐ 逐轨自建表的入口必须把失败清单**带出来**（修前这里 `drop(built.missing)`）：{:?}",
        source.missing_samples()
    );
    assert_eq!(
        source.missing_samples()[0].0,
        "gone.wav",
        "⭐ 记的必须是 `.sfz` 里的 `sample=` **原文**（用户要照它改）"
    );
    assert_eq!(
        source.fallback_sine_count(),
        1,
        "⭐ 回退正弦的条数必须等于缺样本条数"
    );

    let described = source.sample_source();
    assert!(
        described.contains("fallback=sine(missing=1)"),
        "⭐ 来源文案必须明说这是回退正弦（⛔ 只写 `file(...)` 会让人以为全读到了）：{described}"
    );
    assert!(
        described.contains("here.wav") || described.starts_with("file("),
        "第一条样本读到了 ⇒ 文案仍以真文件开头（历史口径不变）：{described}"
    );
    assert!(
        !described.starts_with("in-memory-sine"),
        "⛔ 第一条样本是好的，文案不许说整份都是正弦：{described}"
    );
}

/// ⭐ T2（反向对照）：样本全读得到 ⇒ 清单空、文案里**一个字都不多**。
#[test]
fn t2_a_healthy_sfz_gains_no_fallback_marker() {
    let fixture = Fixture::new("healthy");
    let (source, table) = bypass_source(
        &fixture,
        "healthy",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n",
    );
    assert!(
        table.missing.is_empty(),
        "夹具自检：健康 SFZ 不许报缺样本：{:?}",
        table.missing
    );
    assert!(
        source.missing_samples().is_empty(),
        "⭐ 健康工程的失败清单必须为空（⛔ 假警）"
    );
    assert_eq!(source.fallback_sine_count(), 0);
    let described = source.sample_source();
    assert!(
        !described.contains("fallback="),
        "⭐ 没有回退就⛔ 不许出现 `fallback=`（否则这个标记失去意义）：{described}"
    );
}

/// ⭐ T3：**第一条**样本就失败 ⇒ 文案已经自带 `回退:`，⛔ 不叠第二条标记。
#[test]
fn t3_a_first_failure_is_mentioned_exactly_once() {
    let fixture = Fixture::new("first-missing");
    let (source, _table) = bypass_source(
        &fixture,
        "first_bad",
        "<region> sample=gone.wav key=60 pitch_keycenter=60\n",
    );
    let described = source.sample_source();
    assert_eq!(
        source.fallback_sine_count(),
        1,
        "清单里仍必须记着这 1 条（文案的形式不影响清单）"
    );
    assert!(
        described.starts_with("in-memory-sine"),
        "⭐ 第一条就失败 ⇒ 文案逐字是回退正弦：{described}"
    );
    assert!(
        !described.contains("fallback=sine(missing="),
        "⭐ 同一件事⛔ 报两遍（`回退:` 与 `fallback=sine` 二选一）：{described}"
    );
}

/// ⭐ T4：**真二进制**的导出回执里带 `fallback=sine(missing=N)`（验收判据的直接证据）。
///
/// 走 `--sfz` 旁路 + `--export-wav`（无窗口、无 `--open` ⇒ 用内置样本工程）。
#[test]
fn t4_the_export_receipt_line_carries_the_fallback_count() {
    let fixture = Fixture::new("receipt");
    let sfz = fixture.write_sfz(
        "receipt",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n",
    );
    let wav = fixture.dir.join("out.wav");
    let output = Command::new(common::bin_path())
        .args(["--sfz"])
        .arg(&sfz)
        .args(["--export-wav"])
        .arg(&wav)
        .output()
        .expect("跑真二进制必须成功（先 `cargo build -p yeban-app`）");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "export 必须成功（回退正弦不阻断导出）：status={:?}\nstdout={stdout}\nstderr={stderr}",
        output.status.code()
    );
    let line = stdout
        .lines()
        .find(|line| line.starts_with("exported-wav:"))
        .unwrap_or_else(|| panic!("`exported-wav:` 行必须存在：\n{stdout}"));
    // ⚠ 这一段必须用**后随锚点**：`source=sfz(…, fallback=sine(missing=N))` 的**来源文案**
    //    里也有同一个子串（两条路都该有），只判"包含"就分不出回执段到底在不在
    //    —— 这正是牙测 2 抓到的：把回执段整段删掉，光靠来源文案也能让它绿。
    //    字段顺序固定为 `<sfz段> <fallback段> secondsSource=` ⇒ 用后随锚点钉住回执段。
    assert!(
        line.contains("fallback=sine(missing=1) secondsSource="),
        "⭐ 回执**段**必须明说回退了几条（修前这条路上一个字都没有）：{line}"
    );
    assert!(
        line.contains("source=sfz("),
        "音源文案仍是 `sfz(...)`（新标记是**追加**，⛔ 不是替换）：{line}"
    );
    // 反向对照：回退**真的在出声**（R711 的裁决：控制侧决定替代内容）。
    let (pcm, _rate, _describe) = read_plain_wav_mono_f32(&wav).expect("读回刚导出的 WAV");
    let peak = pcm.iter().fold(0.0_f32, |acc, value| acc.max(value.abs()));
    assert!(
        peak > 0.0,
        "⭐ 旁路腿必须还在出声（回退正弦），⛔ 不是静音 —— 否则本判据与摊平表那条腿混淆了"
    );
}

/// ⭐ T5：同一份缺文件走**摊平表**那条腿 ⇒ 静音 ＋ 计数（两条腿的语义差是裁决，⛔ 不是 bug）。
///
/// 这条不是"新行为"，是把另一条腿的读数**钉在同一份夹具上** —— 两条腿的差别是
/// `R711` 的裁决，本单只保证**两边都说得清**。
#[test]
fn t5_the_flattened_leg_stays_silent_and_counted() {
    let fixture = Fixture::new("flatten");
    let path = fixture.write_sfz(
        "flatten",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n",
    );
    let (_plan, report) = decode_sfz_plan(&path, RATE).expect("装载夹具 SFZ 必须成功");
    assert_eq!(
        report.missing_sample_paths.len(),
        1,
        "⭐ 摊平表那条腿必须只点名缺的那一条：{report:?}"
    );
    assert!(
        report.missing_sample_paths[0].starts_with("gone.wav"),
        "⭐ 摊平表那条腿必须点名缺的 `sample=` 原文（允许带行号后缀）：{report:?}"
    );
    assert_eq!(
        report.silent_region_count, 1,
        "⭐ 缺样本的区域在引擎侧是 `NO_SAMPLE` ⇒ 静音 ＋ 计数（⛔ 借用别的采样）：{report:?}"
    );
    assert_eq!(
        report.decoded_samples, 1,
        "另一条健康区域照常解码（⛔ 一处坏文件搞垮整份音色）"
    );
    // 夹具自检：控制侧选样本的入口（旁路腿用它填 `per_note`）对这条缺路径**也回退正弦**
    // ⇒ 两条腿"缺的是哪条"判断一致，"缺了之后怎么办"不同（引擎静音 vs 控制侧正弦）。
    let (_, instrument) = load_sfz_with_instrument(&path, None, RATE).expect("装载");
    let (picked, why) = region_sample_for(&instrument, &path, 61, 100)
        .expect("region_sample_for 不应返回 Err")
        .expect("缺样本的区域仍然会被选中 —— 选中的是回退正弦，不是「没有区域」");
    assert!(
        why.contains("回退"),
        "⭐ 控制侧的回退必须自带原因（⛔ 假装读到了文件）：{why}"
    );
    assert!(
        !picked.pcm.is_empty(),
        "回退的是一份真的 PCM（440 Hz 正弦），⛔ 不是空表 —— 这正是两条腿出声/静音的分岔点"
    );
}
