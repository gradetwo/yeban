//! T-FIX-2016795 / ISS-MXJDVLQS-6FD30E：鼓机生成后编曲区与混音台不刷新。
//!
//! 根因：`reproject_with_scroll` 是「任意提交之后重投影」的唯一全量入口，却只传了
//! `TIMELINE_AUTOMATION | SESSION_CLIPS` 两个脏域；鼓机生成提交的是 `Op::AddTrack`
//! 加片段，轨道列表与混音台条（`TRACKS_MIXER`）因此从未更新——数据里有新轨，界面仍是
//! 0 轨 / 旧条数，必须保存重开才出现。
//!
//! 两条判据：①源码级机械守卫，入口必须用 `ALL`，不得回退到挑子集；②数据级佐证，
//! 鼓机生成确实产出 `AddTrack`，所以轨道域必须被标脏。

use std::path::Path;

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// 全量重投影入口必须刷新全部脏域。
#[test]
fn reproject_with_scroll_uses_all_domains() {
    let src = read_crate_file("src/host/tracks_mixer.rs");
    let start = src
        .find("pub(super) fn reproject_with_scroll(")
        .expect("reproject_with_scroll must exist in src/host/tracks_mixer.rs");
    let tail = &src[start..];
    let end = tail.find("\n}\n").expect("function body must terminate");
    let body = &tail[..end];
    assert!(
        body.contains("ProjectionDirtyDomains::ALL"),
        "reproject_with_scroll must project ALL domains; a partial set leaves the track list \
         and mixer strips stale after a commit that adds tracks (drum generate)"
    );
    assert!(
        !body.contains("ProjectionDirtyDomains::TIMELINE_AUTOMATION"),
        "reproject_with_scroll must not hand-pick domains: TIMELINE_AUTOMATION alone was the \
         ISS-MXJDVLQS-6FD30E regression"
    );
}

/// 鼓机生成的第一条 op 是建轨：轨道/混音台域必须随之刷新。
#[test]
fn drum_generate_ops_add_a_track() {
    let styles = yeban_theory::factory_drum_styles().expect("factory drum styles must load");
    let preset = &styles[0];
    let project = yeban_app::bridge::demo_project_for_playback();
    let params = yeban_theory::DrumGenParams::default();
    let role = *yeban_theory::DrumLoopRole::ALL
        .first()
        .expect("at least one drum loop role");
    let ops = yeban_app::bridge::drum_gen_ops_for_role(&project, preset, &params, None, role)
        .expect("default parameters must generate on the demo project");
    assert!(
        ops.iter()
            .any(|op| matches!(op, yeban_model::Op::AddTrack { .. })),
        "drum generate must add a track; got {} ops",
        ops.len()
    );
}
