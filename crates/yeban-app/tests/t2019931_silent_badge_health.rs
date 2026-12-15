// @ui-declaration-guard: T-FIX-2019931 — 静音派生并入端点健康的静态源码守卫。
//! 守卫「流失效后静音徽标/状态栏翻转」（T-FIX-2019931，ISS-MXOYUKZV-A8CBEA）。
//!
//! 真机缺陷：输出流失效后 toast 响亮报错，`audio-output-silent-badge` 全程
//! 不存在、状态栏设备格仍显原格式——两处派生只看设备名/协商结果，流失效时
//! 两者仍为 `Some`。修法是单一纯判决 `audio_output_silent` 并入端点健康
//! （`Invalidated`/`DeviceGone` 翻静音），两处派生共用；健康跃迁回 ok 时
//! 看护拍 apply 撤回徽标并给恢复回执。这几条判据钉住接线防回退。

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("读取 {path:?}"))
}

#[test]
fn both_derivations_share_the_health_aware_judgment() {
    let mixer = read("src/host/tracks_mixer.rs");
    assert!(
        mixer.contains("pub(super) fn audio_output_silent("),
        "静音派生须有单一定义"
    );
    assert_eq!(
        mixer.matches("let silent = audio_output_silent(").count(),
        1,
        "apply_device_watch_notice 必须走共享判决"
    );
    assert_eq!(
        mixer
            .matches("ui.set_audio_output_silent(audio_output_silent(")
            .count(),
        1,
        "refresh_audio_status_line 必须走共享判决"
    );
    assert!(
        !mixer.contains("device_name().is_none() || negotiated.is_none()"),
        "旧的只看设备名/协商的派生不得残留"
    );
    assert_eq!(
        mixer.matches("device_health().as_ref()").count(),
        2,
        "两处派生都必须把端点健康喂进判决"
    );
}

#[test]
fn a_health_recovery_transition_reapplies_the_derivation() {
    let transport = read("src/host/devices_transport.rs");
    assert!(
        transport.contains("let recovered = line.contains(\"state=ok\")"),
        "健康跃迁回 ok 必须被识别，否则自愈恢复后徽标 stale 在静音态"
    );
    assert!(
        transport.contains("} else if recovered {"),
        "恢复拍必须 apply 新派生撤回徽标并给恢复回执"
    );
}
