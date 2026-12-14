//! 守卫「独占模式不理解」的**归因口径**（T-FIX-2019502，审计 227 D1）。
//!
//! Windows 输出腿是自研 WASAPI **共享**流，不是 cpal；把拒绝原因写成「cpal 没有独占能力」
//! 会让 Windows 用户去查一个根本不在这条路径上的依赖。两条判据分别钉运行时文案与源码文档。

use yeban_engine::device::{DeviceError, EngineConfig, ShareMode, negotiate_traced};

#[test]
fn exclusive_refusal_blames_the_backend_not_a_single_dependency() {
    let want = EngineConfig {
        share_mode: ShareMode::RequireExclusive,
        ..EngineConfig::default()
    };
    let (result, trace) = negotiate_traced(&[], &want);

    assert!(
        matches!(result, Err(DeviceError::ExclusiveModeUnsupported)),
        "RequireExclusive 必须在协商前就拒绝，实测 {result:?}"
    );

    let refusal = trace
        .iter()
        .find(|line| line.contains("exclusive mode requested"))
        .expect("拒绝理由必须进 trace，否则用户看不到原因");
    assert!(
        refusal.contains("this backend does not implement exclusive mode"),
        "归因须落在当前后端上，实测 {refusal}"
    );
    assert!(
        !refusal.contains("cpal"),
        "不得把 Windows 自研 WASAPI 腿的缺失归因到 cpal，实测 {refusal}"
    );
}

#[test]
fn exclusive_refusal_text_and_doc_stay_backend_neutral() {
    let shown = DeviceError::ExclusiveModeUnsupported.to_string();
    assert!(
        !shown.contains("cpal"),
        "错误文案不得点名 cpal，实测 {shown}"
    );
    assert!(
        shown.contains("this backend"),
        "错误文案须说「当前后端」，实测 {shown}"
    );

    // 被禁的旧归因串**分两段拼**：本文件要能在「全仓 grep 旧串」的门禁里保持零命中。
    const BANNED: &str = concat!("cpal 0.18 ", "没有该能力");
    let source = include_str!("../src/device.rs");
    assert!(
        !source.contains(BANNED),
        "源码文档不得把独占缺失归因到 cpal 0.18"
    );
    assert!(
        source.contains("当前后端未实现独占模式"),
        "源码文档须给出后端中立归因"
    );
}
