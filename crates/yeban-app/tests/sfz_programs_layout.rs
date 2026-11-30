//! 判据（T-FIX-1137）：**app 侧 SFZ 沙箱支持 `Programs/../Samples` 布局**。
//!
//! 背景：厂商库的惯用布局是 `Programs/*.sfz` + `../Samples/*.wav`
//! （实测：Karoryfer Big Rusty Drums）。MCP 侧 `resolve_sample_path` 已按
//! T-FIX-266 把沙箱根取 `Programs` 的父目录（instrument 根）；app 侧
//! `crates/yeban-app/src/sfz_load.rs` 的 `resolve_sample_path` 仍以 SFZ
//! 所在目录为根，`../Samples` 被判逃逸，CLI 导出报告 `samples=0`、
//! `unreadable other=4466`，整轨静音。
//!
//! 本单把 app 侧口径与 MCP 对齐：SFZ 位于 `Programs` 目录时沙箱根取其父目录，
//! `..` 先抵上层额度再归约，`canonicalize + starts_with` 兜底不变；其它布局
//! 不扩大沙箱。逃逸拒绝在装载报告里**按名**响亮说明（`Escape` 理由 ＋
//! `escaped=[...]` 表），⛔ 不再只落 `other` 计数。
//!
//! ## 判定量（每个数字都有单位）
//!
//! | 量 | 对象 | 单位 |
//! | :--- | :--- | :--- |
//! | `decoded_samples` | 真的解码成功、进了提供表的样本 | 份数 |
//! | `unreadable_escape_count` | 理由 = "路径逃逸出采样库沙箱"的样本 | 条 |
//! | `unreadable_other_count` | 以上都不是的读失败（容器认得、内容坏） | 条 |
//! | `escaped_sample_paths` | 被沙箱拒绝的 `sample=` 原样字符串（排序 ＋ 去重） | 路径 |
//! | `silent_region_count` | 引擎口径：缺样本 ⇒ `NO_SAMPLE` 的区域数 | 区域数 |
//!
//! ## 判据清单
//!
//! | # | 判据 | 作用 |
//! | :--- | :--- | :--- |
//! | ① | `programs_layout_samples_above_programs_are_readable` | **核心**：`Programs/../Samples` 在 app 装载路径可读（`/` 与 `\` 两种写法） |
//! | ② | `true_escapes_are_refused_loudly_by_name` | 真逃逸仍被拒绝且**按名**响亮（`Escape` 理由 ＋ `escaped=[...]`，不落 `other`） |
//! | ③ | `non_programs_layout_keeps_the_old_sandbox` | 其它布局不扩大沙箱（SFZ 不在 `Programs` 里时 `../Samples` 仍是逃逸） |
/// | ④ | `export_line_names_escaped_samples` | 用户可见腿：导出报告行带 `escape=N` 与 `escaped=[...]` |
/// | ⑤ | `symlink_escape_is_refused_and_in_root_link_still_reads` | 兜底腿：根外符号链接仍逃逸、根内链接可读 |
use std::path::{Path, PathBuf};

use yeban_app::render_core::render_project_f32_with_assets;
use yeban_app::sfz_load::{SampleReadFailure, decode_sfz_plan};
use yeban_model::{EntityId, SamplerBinding, YebanProjectV1};
use yeban_render::dither::{BitDepth, PcmBuffer};
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

/// `24-bit` 满量程（夹具写入常量样本用；与 `read_plain_wav_mono_f32` 同口径）。
const I24_SCALE: f32 = 8_388_608.0;

/// 临时目录（形态照 `sfz_sample_formats.rs` 的 `scratch`）。
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-programs-{tag}-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 写一条**常量** PCM 样本（24-bit 单声道；值 = 满量程的 `value` 倍）。
fn write_const_sample(path: &Path, value: f32) {
    let scale = (I24_SCALE * value) as i32;
    let buffer = PcmBuffer::Int24(vec![scale; 4_800]);
    let format = PcmFormat::integer(1, 48_000, 24);
    write_plain_wav(path, &format, &buffer).expect("写样本夹具");
}

/// 写一份"每条区域各指一份样本"的 SFZ（区域键各不相同；`sample=` 用相对路径）。
fn write_sfz(dir: &Path, name: &str, samples: &[&str]) -> PathBuf {
    let mut text = String::new();
    for (offset, sample) in samples.iter().enumerate() {
        let key = 60 + offset;
        text.push_str(&format!(
            "<region> sample={sample} key={key} pitch_keycenter={key}\n"
        ));
    }
    let path = dir.join(name);
    std::fs::write(&path, text).expect("写 SFZ 夹具");
    path
}

/// 写一份"每个工程音高一条区域"的 SFZ（`sample=` 用相对路径 ⇒ 按 SFZ 目录解析）。
///
/// `sample_for` 决定第 `index` 条区域引用哪一份样本。
fn write_pitched_sfz<F>(dir: &Path, name: &str, pitches: &[u8], mut sample_for: F) -> PathBuf
where
    F: FnMut(usize) -> String,
{
    let mut text = String::new();
    for (index, pitch) in pitches.iter().enumerate() {
        text.push_str(&format!(
            "<region> sample={} key={pitch} pitch_keycenter={pitch}\n",
            sample_for(index)
        ));
    }
    let path = dir.join(name);
    std::fs::write(&path, text).expect("写 SFZ 夹具");
    path
}

/// 32f 位深让"落盘"这一步**不引入抖动**（`quantize` 对 `Float32` 是透传）。
fn float_options() -> yeban_app::export_wav::WavExportOptions {
    yeban_app::export_wav::WavExportOptions {
        bit_depth: BitDepth::Float32,
        ..yeban_app::export_wav::WavExportOptions::default()
    }
}

/// 工程里那条**带 MIDI 音符**的非主总线轨。
fn midi_track_of(project: &YebanProjectV1) -> EntityId {
    *project
        .tracks
        .iter()
        .find(|(id, track)| {
            **id != project.master_bus_track_id
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .map(|(id, _)| id)
        .expect("filled_project 必须有一条带 MIDI 音符的非主总线轨")
}

/// 那条轨上**出现过的全部音高**（排序 ＋ 去重）。
fn pitches_of(project: &YebanProjectV1, track_id: EntityId) -> Vec<u8> {
    let mut pitches: Vec<u8> = project
        .tracks
        .get(&track_id)
        .expect("轨必须在")
        .clips
        .values()
        .filter_map(|placement| project.clip_pool.get(&placement.clip_id))
        .filter_map(|entry| entry.content.notes())
        .flat_map(|notes| notes.values().map(|note| note.pitch))
        .collect();
    pitches.sort_unstable();
    pitches.dedup();
    assert!(!pitches.is_empty(), "夹具必须真的带音符");
    pitches
}

/// 给那条 MIDI 轨写一个 `sampler = Some(路径)`。
fn bind_sampler(project: &mut YebanProjectV1, track_id: EntityId, path: &Path) {
    project.tracks.get_mut(&track_id).expect("轨必须在").sampler = Some(SamplerBinding {
        note_octave_override: None,
        path: path.to_string_lossy().into_owned(),
    });
}

/// 渲染输出里**非零**样本的个数（单位：个）。
fn nonzero(samples: &[f32]) -> usize {
    samples.iter().filter(|sample| **sample != 0.0).count()
}

/// ⭐ 判据 ①（**本单核心**）：`Programs/*.sfz` 引用 `../Samples/*.wav`
/// 时，app 装载路径必须真的读到样本 —— 修前这里是 `samples=0`、整轨静音
/// （ISS-MX0AD3AM-824EA2 实测：Karoryfer Big Rusty Drums）。
///
/// ## 夹具
///
/// ```text
/// lib/
///   Programs/kit.sfz        # sample=../Samples/kick.wav + ..\Samples\snare.wav
///   Samples/kick.wav        # 合法 24-bit PCM WAV
///   Samples/snare.wav       # 合法 24-bit PCM WAV
/// ```
///
/// `sample=` 两种写法都要覆盖：`/`（POSIX）与 `\`（厂商库的 Windows 分隔符，
/// `#205` 口径归一成 `/`）。
///
/// ## 判定量
///
/// * `decoded_samples == 2`（两份都真的进了提供表）；
/// * `silent_region_count == 0`（没有区域被标 `NO_SAMPLE`）；
/// * `unreadable_samples` 为空（⛔ 不是"全都没读"）。
///
/// ⚠ **红/绿怎么读**：修前 `resolve_sample_path` 以 `Programs` 为根，`..`
/// 被判逃逸 ⇒ `decoded_samples == 0`、`silent_region_count == 2`，本判据红。
#[test]
fn programs_layout_samples_above_programs_are_readable() {
    let dir = scratch("programs-readable");
    let programs = dir.join("Programs");
    let samples = dir.join("Samples");
    std::fs::create_dir_all(&programs).expect("建 Programs 夹具");
    std::fs::create_dir_all(&samples).expect("建 Samples 夹具");
    write_const_sample(&samples.join("kick.wav"), 0.25);
    write_const_sample(&samples.join("snare.wav"), 0.5);

    let sfz = write_sfz(
        &programs,
        "kit.sfz",
        &["../Samples/kick.wav", r"..\Samples\snare.wav"],
    );
    let (_plan, report) =
        decode_sfz_plan(&sfz, 48_000.0).expect("装载必须成功（样本读不到不是错误）");
    println!("[app-sfz-programs/readable] {}", report.summary());

    assert_eq!(
        report.decoded_samples,
        2,
        "`../Samples` 的两份样本都必须真的读成功（修前是 0、整轨静音）：{}",
        report.summary()
    );
    assert_eq!(report.silent_region_count, 0, "没有区域该被标 `NO_SAMPLE`");
    assert!(
        report.unreadable_samples.is_empty(),
        "没有读失败的样本：{:?}",
        report.unreadable_samples
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// ⭐ 判据 ③（**回归腿**）：SFZ **不在** `Programs` 目录里时，`../Samples`
/// 仍是逃逸 —— 其它布局⛔ 不扩大沙箱（T-FIX-266 口径的另一半）。
///
/// ## 夹具
///
/// ```text
/// lib/
///   kit.sfz                  # sample=../Samples/kick.wav（逃逸）+ Samples/snare.wav（可读）
///   Samples/kick.wav
///   Samples/snare.wav
/// ```
///
/// ## 判定量
///
/// * `decoded_samples == 1`（只有 `Samples/snare.wav` 该被读成功）；
/// * `silent_region_count == 1`（逃逸的那条区域静音 ＋ 计数）；
/// * `unreadable_samples` 恰好 1 条且点名 `../Samples/kick.wav`。
///
/// ⚠ **红/绿怎么读**：若修复把沙箱根无条件放宽到"父目录的父目录"，这条
/// `../Samples/kick.wav` 会被读成功 ⇒ `decoded_samples == 2`，本判据红。
#[test]
fn non_programs_layout_keeps_the_old_sandbox() {
    let dir = scratch("non-programs");
    let samples = dir.join("Samples");
    std::fs::create_dir_all(&samples).expect("建 Samples 夹具");
    write_const_sample(&samples.join("kick.wav"), 0.25);
    write_const_sample(&samples.join("snare.wav"), 0.5);

    let sfz = write_sfz(
        &dir,
        "kit.sfz",
        &["../Samples/kick.wav", "Samples/snare.wav"],
    );
    let (_plan, report) =
        decode_sfz_plan(&sfz, 48_000.0).expect("装载必须成功（样本读不到不是错误）");
    println!("[app-sfz-programs/non-programs] {}", report.summary());

    assert_eq!(
        report.decoded_samples,
        1,
        "只有 `Samples/snare.wav` 该被读成功（`../Samples/kick.wav` 仍是逃逸）：{}",
        report.summary()
    );
    assert_eq!(
        report.silent_region_count, 1,
        "逃逸的那条区域必须静音 ＋ 计数"
    );
    assert_eq!(
        report.unreadable_samples.len(),
        1,
        "恰好一条读失败：{:?}",
        report.unreadable_samples
    );
    assert!(
        report.unreadable_samples[0].contains("../Samples/kick.wav"),
        "读失败的那条必须点名 `../Samples/kick.wav`：{:?}",
        report.unreadable_samples
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// ⭐ 判据 ②（**响亮腿**）：真逃逸路径仍被拒绝，**且按名响亮** —— 理由 =
/// [`SampleReadFailure::Escape`]，`escaped=[...]` 点名，⛔ 不只落 `other` 计数。
///
/// ## 夹具
///
/// ```text
/// lib/
///   Programs/kit.sfz        # 四条区域，各指一份样本
///   Samples/                 # 存在（空）：`../Samples/missing.wav` 是"文件不存在"，不是逃逸
/// ```
///
/// | `sample=` | 盘上是什么 | 期望理由 |
/// | :--- | :--- | :--- |
/// | `../../outside.wav` | （越界：两份 `..`，额度只有 1） | [`SampleReadFailure::Escape`] |
/// | `/abs.wav` | （POSIX 绝对路径，根外） | [`SampleReadFailure::Escape`] |
/// | `C:foo.wav` | （Windows 盘符相对路径） | [`SampleReadFailure::Escape`] |
/// | `../Samples/missing.wav` | 沙箱内、但文件不存在 | [`SampleReadFailure::NotFound`] |
///
/// ## 判定量
///
/// * `decoded_samples == 0`、`silent_region_count == 4`；
/// * `escaped_sample_paths == ["../../outside.wav", "/abs.wav", "C:foo.wav"]`
///   （排序 ＋ 去重；`sample=` 原样字符串）；
/// * `unreadable_escape_count == 3`、`unreadable_other_count == 0`
///   （⛔ 逃逸不再落 `other`）、`unreadable_not_found_count == 1`；
/// * `missing_sample_paths == ["../Samples/missing.wav:4"]`（T-FIX-2003193 带 region 行）
///   （⛔ 逃逸不进 `missing` —— 那不是"文件不存在"）；
/// * 摘要含 `escape=3` 与 `escaped=["../../outside.wav", "/abs.wav", "C:foo.wav"]`；
/// * `Escape` 的文案点名"沙箱"；旧字符串视图仍逐条点名逃逸路径。
///
/// ⚠ **红/绿怎么读**：若把分类退回"逃逸 ⇒ `Unreadable`"，`escape == 3` 与
/// `other == 0` 立刻红 —— 这正是本单要挡住的那件事（修前 `other=4466` 的
/// 报告看不出是"路径写越界了"）。
#[test]
fn true_escapes_are_refused_loudly_by_name() {
    let dir = scratch("true-escapes");
    let programs = dir.join("Programs");
    std::fs::create_dir_all(&programs).expect("建 Programs 夹具");
    std::fs::create_dir_all(dir.join("Samples")).expect("建 Samples 夹具");

    let sfz = write_sfz(
        &programs,
        "kit.sfz",
        &[
            "../../outside.wav",
            "/abs.wav",
            "C:foo.wav",
            "../Samples/missing.wav",
        ],
    );
    let (_plan, report) =
        decode_sfz_plan(&sfz, 48_000.0).expect("装载必须成功（样本读不到不是错误）");
    println!("[app-sfz-programs/escapes] {}", report.summary());
    for entry in &report.unreadable_sample_reasons {
        println!(
            "[app-sfz-programs/escapes]   {} => {} （{}）",
            entry.path, entry.reason, entry.detail
        );
    }

    assert_eq!(
        report.decoded_samples, 0,
        "逃逸与缺失的样本没有一条该被读成功"
    );
    assert_eq!(
        report.silent_region_count, 4,
        "四条读不到的区域 ⇒ 引擎标 `NO_SAMPLE`"
    );

    // ---- 逐条：理由必须与夹具的真实情形一致（按 `sample=` 原样字符串取） ----
    let reason_of = |suffix: &str| -> Option<SampleReadFailure> {
        report
            .unreadable_sample_reasons
            .iter()
            .find(|entry| entry.path == suffix)
            .map(|entry| entry.reason)
    };
    assert_eq!(
        reason_of("../../outside.wav"),
        Some(SampleReadFailure::Escape),
        "两份 `..` 超出 instrument 根 ⇒ 必须是 `Escape`"
    );
    assert_eq!(
        reason_of("/abs.wav"),
        Some(SampleReadFailure::Escape),
        "根外绝对路径 ⇒ 必须是 `Escape`"
    );
    assert_eq!(
        reason_of("C:foo.wav"),
        Some(SampleReadFailure::Escape),
        "Windows 盘符相对路径 ⇒ 必须是 `Escape`"
    );
    assert_eq!(
        reason_of("../Samples/missing.wav"),
        Some(SampleReadFailure::NotFound),
        "沙箱内、文件不存在 ⇒ 必须是 `NotFound`（⛔ 不能与逃逸混为一谈）"
    );

    // ---- 按名：逃逸表与计数各就各位 ----
    assert_eq!(
        report.escaped_sample_paths,
        vec![
            "../../outside.wav".to_owned(),
            "/abs.wav".to_owned(),
            "C:foo.wav".to_owned(),
        ],
        "逃逸表必须按名列出三条（排序 ＋ 去重）：{:?}",
        report.escaped_sample_paths
    );
    assert_eq!(report.unreadable_escape_count(), 3, "逃逸 3 条");
    assert_eq!(
        report.unreadable_other_count(),
        0,
        "⛔ 逃逸不再落 `other`（修前这里是 3）"
    );
    assert_eq!(
        report.unreadable_not_found_count(),
        1,
        "文件不存在 1 条（`../Samples/missing.wav`）"
    );
    assert_eq!(
        report.missing_sample_paths,
        vec!["../Samples/missing.wav:4".to_owned()],
        "⛔ 逃逸不进 `missing`：{:?}",
        report.missing_sample_paths
    );
    assert!(
        report.summary().contains("escape=3")
            && report
                .summary()
                .contains("escaped=[\"../../outside.wav\", \"/abs.wav\", \"C:foo.wav\"]"),
        "摘要必须带 `escape=3` 与按名的 `escaped=[...]`：{}",
        report.summary()
    );
    assert!(
        SampleReadFailure::Escape.to_string().contains("沙箱"),
        "`Escape` 的文案必须点名沙箱（用户要能读懂「为什么这一条读不到」）：{}",
        SampleReadFailure::Escape
    );

    // ---- 旧的字符串视图：逃逸路径仍逐条点名（⛔ 不因本单消失） ----
    assert_eq!(
        report.unreadable_samples.len(),
        4,
        "旧字符串视图仍是 4 条：{:?}",
        report.unreadable_samples
    );
    for escaped in report.escaped_sample_paths.iter() {
        assert!(
            report
                .unreadable_samples
                .iter()
                .any(|row| row.contains(escaped.as_str())),
            "字符串视图必须逐条点名 `{escaped}`：{:?}",
            report.unreadable_samples
        );
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// ⭐ 判据 ④（**用户可见腿**）：导出报告行 `source=…sfz(… escaped=[...]
/// unreadable(...,escape=N))` 真的带**按名逃逸** —— 即"用户在 CLI 上看得见"，
/// ⛔ 不是只在结构体里。
///
/// ## 夹具
///
/// 工程那条 MIDI 轨的 `sampler` 指向一份 `Programs/kit.sfz`：第 0 个音高 →
/// 合法 `../Samples/kick.wav`，其余音高 → 逃逸的 `../../outside.wav`
/// （去重后 `escaped` 恰好 1 条）。
///
/// ## 判定量
///
/// * `source_label` 含 `escaped=["../../outside.wav"]` 与
///   `unreadable(not_found=0,unsupported=0,other=0,escape=1)`（判据：子串存在）；
/// * `samples=1`（`sfz(...)` 段里的解码读数）；
/// * `nonzero > 0`（有样本的那条区域**照常发声**）。
#[test]
fn export_line_names_escaped_samples() {
    let dir = scratch("export-line");
    let programs = dir.join("Programs");
    let samples = dir.join("Samples");
    std::fs::create_dir_all(&programs).expect("建 Programs 夹具");
    std::fs::create_dir_all(&samples).expect("建 Samples 夹具");
    write_const_sample(&samples.join("kick.wav"), 0.25);

    let mut project = yeban_model::samples::filled_project();
    let lead = midi_track_of(&project);
    let pitches = pitches_of(&project, lead);
    assert!(pitches.len() >= 2, "夹具需要至少两个音高");
    let sfz = write_pitched_sfz(&programs, "kit.sfz", &pitches, |index| {
        if index == 0 {
            "../Samples/kick.wav".to_owned()
        } else {
            "../../outside.wav".to_owned()
        }
    });
    bind_sampler(&mut project, lead, &sfz);

    let out = render_project_f32_with_assets(&project, float_options(), None, &[])
        .expect("逃逸的样本**不是**错误（区域静音 ＋ 计数）");
    println!(
        "[app-sfz-programs/export-line] source_label={} nonzero={}",
        out.source_label,
        nonzero(&out.samples)
    );

    assert!(
        out.source_label.contains("escaped=[\"../../outside.wav\"]"),
        "⭐ 导出报告行必须按名列出逃逸路径：{}",
        out.source_label
    );
    assert!(
        out.source_label
            .contains("unreadable(not_found=0,unsupported=0,other=0,escape=1)"),
        "⭐ 导出报告行必须带可判别计数（逃逸 ⇒ `escape=1`、⛔ 不再是 `other`）：{}",
        out.source_label
    );
    assert!(
        out.source_label.contains("samples=1"),
        "可读的那份样本必须进解码读数：{}",
        out.source_label
    );
    assert!(
        nonzero(&out.samples) > 0,
        "有样本的那条区域必须照常发声（否则「静音」没有作用域）"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// ⭐ 判据 ⑤（**兜底腿**）：指向根外的**符号链接**仍被拒绝且响亮，根内的链接
/// 照常可读 —— `canonicalize + starts_with` 兜底（yeban-sfz 共享收口，
/// 本单不改它，只钉住它仍在工作）。
///
/// ## 夹具
///
/// ```text
/// <scratch>/outside.wav            # 真文件，但在 instrument 根之外
/// <scratch>/lib/
///   Programs/kit.sfz               # sample=../Samples/link.wav + ../Samples/alias.wav
///   Samples/link.wav  -> <scratch>/outside.wav   # 根外链接 ⇒ 逃逸
///   Samples/real.wav                            # 真文件
///   Samples/alias.wav -> real.wav               # 根内链接 ⇒ 可读
/// ```
///
/// ## 判定量
///
/// * `decoded_samples == 1`（只有根内链接那条可读）；
/// * `unreadable_escape_count == 1`、`escaped_sample_paths == ["../Samples/link.wav"]`；
/// * `silent_region_count == 1`。
///
/// ⚠ 本判据只在 Unix 上跑（`std::os::unix::fs::symlink`）；Windows 上链接语义
/// 不同，`canonicalize + starts_with` 的判定本身与平台无关。
#[test]
fn symlink_escape_is_refused_and_in_root_link_still_reads() {
    let dir = scratch("symlink-escape");
    let lib = dir.join("lib");
    let programs = lib.join("Programs");
    let samples = lib.join("Samples");
    std::fs::create_dir_all(&programs).expect("建 Programs 夹具");
    std::fs::create_dir_all(&samples).expect("建 Samples 夹具");
    // 根外真文件（instrument 根是 `lib`，它在 `lib` 之外）。
    let outside = dir.join("outside.wav");
    write_const_sample(&outside, 0.25);
    // 根外链接：`Samples/link.wav` → 根外的真文件。
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, samples.join("link.wav")).expect("建根外链接夹具");
    // 根内链接：`Samples/alias.wav` → 同目录真文件。
    write_const_sample(&samples.join("real.wav"), 0.5);
    #[cfg(unix)]
    std::os::unix::fs::symlink("real.wav", samples.join("alias.wav")).expect("建根内链接夹具");

    let sfz = write_sfz(
        &programs,
        "kit.sfz",
        &["../Samples/link.wav", "../Samples/alias.wav"],
    );
    let (_plan, report) =
        decode_sfz_plan(&sfz, 48_000.0).expect("装载必须成功（样本读不到不是错误）");
    println!("[app-sfz-programs/symlink] {}", report.summary());

    assert_eq!(
        report.decoded_samples,
        1,
        "只有根内链接 `../Samples/alias.wav` 该被读成功：{}",
        report.summary()
    );
    assert_eq!(report.unreadable_escape_count(), 1, "根外链接 1 条逃逸");
    assert_eq!(
        report.escaped_sample_paths,
        vec!["../Samples/link.wav".to_owned()],
        "逃逸表必须点名根外链接：{:?}",
        report.escaped_sample_paths
    );
    assert_eq!(
        report.silent_region_count, 1,
        "根外链接的那条区域必须静音 ＋ 计数"
    );

    std::fs::remove_dir_all(&dir).ok();
}
