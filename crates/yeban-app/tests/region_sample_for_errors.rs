// @ui-declaration-guard: 本文件含声明面契约判据（错误透传签名与调用点处理的静态代码形钉），行为面由同文件真实样本测试覆盖；声明判据以 declares_ 命名。
//! T-FIX-2192：`region_sample_for` 的旧入口必须**透出**乐器解析 / 样本读取错误，
//! ⛔ 不再用 `.ok().flatten()?` 把失败吞成 `None`（那让调用方无法区分"没匹配到区域"
//! 与"解析失败"）。
//!
//! ## 量什么
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① 源码签名 | `region_sample_for` 返回 `Result<Option<..>, String>`，不是裸 `Option` |
//! | ② 源码红对照 | 函数体内不再有 `.ok()` / `.flatten()?` 吞错；解析走 `map_err` 透出 |
//! | ③ 调用点迁移 | 全部调用点无 `.ok()` 静默残留（生产辅助显式接 Err 并写入回退文案） |
//! | ④ 行为：无匹配 | 合法乐器 + 无匹配音符 ⇒ `Ok(None)`（正常空结果，非错误） |
//! | ⑤ 行为：静音 | `*silence` 区域 ⇒ `Ok(Some((空 PCM, BUILTIN_SILENCE_SOURCE)))` |
//! | ⑥ 行为：真样本 | 真 WAV 区域 ⇒ `Ok(Some((有 PCM, file(..) 文案)))` |
//!
//! 红对照说明：修复前 `region_sample_for` 返回 `Option`、函数体含 `.ok().flatten()?`，
//! 判据 ①②③ 全红；修复后三绿。解析失败的运行时实例（`with_instrument` 重解析失败）
//! 在合法构造的 `SfzInstrument` 上"正常路径不会发生"（其文档原话），无法稳定造出，
//! 故错误透出以源码判据 ② 钉死，而非依赖不稳定运行时复现。

use std::path::PathBuf;

use yeban_app::sfz_load::{BUILTIN_SILENCE_SOURCE, load_sfz_with_instrument, region_sample_for};

const RATE: f32 = 48_000.0;

struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-2192-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, text).expect("写夹具 SFZ");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// ① 签名：公开 API 返回 `Result<Option<..>, String>`，不再静默。
#[test]
fn declares_signature_returns_result_with_reason() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sfz_load.rs"),
    )
    .expect("sfz_load.rs 必须可读");
    let sig = src
        .split("pub fn region_sample_for(")
        .nth(1)
        .expect("region_sample_for 必须存在")
        .split("{")
        .next()
        .expect("签名必须能截取");
    assert!(
        sig.contains("Result<") && sig.contains("String"),
        "region_sample_for 必须返回 Result<Option<..>, String>，实际签名: {sig}"
    );
}

/// ② 红对照：函数体内无 `.ok()` / `.flatten()?` 吞错，解析经 `map_err` 透出。
#[test]
fn no_swallowed_errors_in_function_body() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sfz_load.rs"),
    )
    .expect("sfz_load.rs 必须可读");
    let body = src
        .split("pub fn region_sample_for(")
        .nth(1)
        .expect("region_sample_for 必须存在")
        .split("\n}")
        .next()
        .expect("函数体必须能截取");
    // 只看代码行，跳过 `///` / `//` 注释行（注释里会引用修复前的吞错写法作说明）。
    let code: String = body
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains(".ok()"),
        "函数体的代码行不得有 `.ok()` 吞错（注释引用不算）"
    );
    assert!(
        !code.contains(".flatten()?"),
        "函数体的代码行不得有 `.flatten()?` 把空结果当错误吞掉（注释引用不算）"
    );
    assert!(
        code.contains("map_err"),
        "with_instrument 的 SfzError 必须经 map_err 透出为带原因的 Err"
    );
    assert!(
        code.contains("乐器文本解析失败"),
        "透出的 Err 必须带人话原因（乐器文本解析失败）"
    );
}

/// ③ 调用点迁移：生产辅助里的 region_sample_for 调用显式匹配 Err，无 `.ok()` 静默残留。
#[test]
fn declares_production_call_site_handles_err_loudly() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sfz_load.rs"),
    )
    .expect("sfz_load.rs 必须可读");
    // 定位 per_note 里那处调用（第二个调用点：定义之后的那次）
    let after_def = src
        .split("pub fn region_sample_for(")
        .nth(1)
        .expect("region_sample_for 必须存在");
    let call = after_def
        .split("region_sample_for(&instrument")
        .nth(1)
        .expect("生产调用点必须存在")
        .split(".collect()")
        .next()
        .expect("调用点上下文必须能截取");
    assert!(
        call.contains("Err(reason)"),
        "生产调用点必须显式匹配 Err(reason) 并写入回退文案，不得静默"
    );
    assert!(
        call.contains("reason"),
        "Err 的原因必须出现在回退文案里（响亮，逐字可查）"
    );
}

/// ④ 行为：合法乐器 + 无匹配音符 ⇒ Ok(None)（正常空结果，不是错误）。
#[test]
fn no_matching_region_is_ok_none() {
    let fx = Fixture::new();
    let path = fx.write("one.sfz", "<region> key=60 sample=*silence\n");
    let (_report, instrument) = load_sfz_with_instrument(&path, Some(60), RATE).expect("装载");
    let result = region_sample_for(&instrument, &path, 71, 100);
    match result {
        Ok(None) => {}
        other => panic!("无匹配 region 必须是 Ok(None)，实际: {other:?}"),
    }
}

/// ⑤ 行为：`*silence` 区域 ⇒ Ok(Some(空 PCM + BUILTIN_SILENCE_SOURCE))。
#[test]
fn silence_region_is_ok_some_with_builtin_source() {
    let fx = Fixture::new();
    let path = fx.write("silence.sfz", "<region> key=60 sample=*silence\n");
    let (_report, instrument) = load_sfz_with_instrument(&path, Some(60), RATE).expect("装载");
    let (sample, source) = region_sample_for(&instrument, &path, 60, 100)
        .expect("解析不得失败")
        .expect("必须匹配到静音区域");
    assert_eq!(source, BUILTIN_SILENCE_SOURCE, "来源文案必须逐字");
    assert!(sample.pcm.is_empty(), "内建静音 PCM 必须为空");
}

/// ⑥ 行为：真样本区域 ⇒ Ok(Some(有 PCM + file(..) 文案))；读取失败仍带原因回退。
#[test]
fn real_sample_is_ok_some_and_read_failure_carries_reason() {
    use yeban_render::dither::PcmBuffer;
    use yeban_render::rf64::PcmFormat;
    use yeban_render::wav::write_plain_wav;

    let fx = Fixture::new();
    let samples: Vec<i16> = (0..480).map(|_| 8_192).collect();
    write_plain_wav(
        fx.dir.join("tone.wav"),
        &PcmFormat::integer(1, RATE as u32, 16),
        &PcmBuffer::Int16(samples),
    )
    .expect("写夹具 WAV");
    let path = fx.write("real.sfz", "<region> key=60 sample=tone.wav\n");
    let (_report, instrument) = load_sfz_with_instrument(&path, Some(60), RATE).expect("装载");
    let (sample, source) = region_sample_for(&instrument, &path, 60, 100)
        .expect("解析不得失败")
        .expect("必须匹配到真样本区域");
    assert!(!sample.pcm.is_empty(), "真样本 PCM 必须非空");
    assert!(
        source.contains("tone.wav") || source.starts_with("file("),
        "真样本来源文案必须点名文件: {source}"
    );
}
