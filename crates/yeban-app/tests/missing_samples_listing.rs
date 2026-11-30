//! ⭐ **缺样本救援要列出具体缺失的 wav**（任务 T-FIX-622）。
//!
//! | 判据 | 观测面 | 期望 |
//! | :--- | :--- | :--- |
//! | M1 | SFZ 在、部分 wav 不在 | `collect()` 报这一轨，`missing_samples` 逐条带 `sample=` 原文 ＋ 理由 |
//! | M2 | SFZ 本身不在 | 既有行为不变：照旧报一条，样本层为空 |
//! | M3 | SFZ 在、样本齐全 | 既有行为不变：不报 |
//! | M4 | `sample=*silence` | 内建伪样本不算缺，不报 |
//!
//! ⚠ M1 的样本解析口径必须与 `--sfz` 报告同源：本文件不自己拼路径，
//! 只读 [`yeban_app::missing_sounds::collect`] 交出来的 `missing_samples`。

use std::path::PathBuf;

use yeban_app::missing_sounds::collect;
use yeban_model::project::{TrackKind, TrackV3, YebanProjectV1};
use yeban_model::{EntityId, SamplerBinding};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-622-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }

    /// 写一份真能解码的 16-bit 样本。
    fn wav(&self, name: &str) {
        let pcm: Vec<i16> = (0..4_800).map(|i| ((i % 64) * 400) as i16).collect();
        write_plain_wav(
            self.dir.join(name),
            &PcmFormat::integer(1, 48_000, 16),
            &PcmBuffer::Int16(pcm),
        )
        .expect("写夹具 WAV");
    }

    fn sfz(&self, name: &str, body: &str) -> String {
        let path = self.dir.join(name);
        std::fs::write(&path, body).expect("写夹具 SFZ");
        path.to_str().expect("临时路径必须是 UTF-8").to_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 主总线 + 一条绑定了 `path` 的轨（`collect` 只看 `display_track_ids`）。
fn project_with(path: String) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let mut project = YebanProjectV1 {
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "Clean 吉他".to_owned(),
            kind: TrackKind::Midi,
            sampler: Some(SamplerBinding {
                note_octave_override: None,
                path,
            }),
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project
}

/// ⭐ M1：SFZ 存在但部分 wav 缺失 ⇒ 逐条列出缺失文件名。
#[test]
fn m1_existing_sfz_reports_each_missing_wav() {
    let fixture = Fixture::new("one-missing");
    fixture.wav("here.wav");
    let sfz = fixture.sfz(
        "partial.sfz",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n",
    );
    let rows = collect(&project_with(sfz), None);
    assert_eq!(rows.len(), 1, "SFZ 在但样本缺 ⇒ 必须报一条");
    assert_eq!(rows[0].missing_samples.len(), 1, "只缺一件");
    let sample = &rows[0].missing_samples[0];
    assert_eq!(
        sample.sample, "gone.wav",
        "记的必须是 SFZ 里的 sample= 原文（用户照它补/搜）"
    );
    assert_eq!(
        sample.reason,
        yeban_app::sfz_load::SampleReadFailure::NotFound,
        "文件不在 ⇒ not_found；⛔ 不得在面板层丢掉理由"
    );
}

/// M2：SFZ 本身缺失 ⇒ 既有行为不变（照旧报一条，样本层为空）。
#[test]
fn m2_missing_sfz_keeps_old_behaviour() {
    let fixture = Fixture::new("sfz-missing");
    let absent = fixture.dir.join("absent.sfz").to_str().unwrap().to_owned();
    let rows = collect(&project_with(absent), None);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].missing_samples.is_empty(), "SFZ 都不在，无从列样本");
}

/// M3：样本齐全 ⇒ 不报（⛔ 假警）。
#[test]
fn m3_healthy_sfz_stays_silent() {
    let fixture = Fixture::new("all-good");
    fixture.wav("here.wav");
    let sfz = fixture.sfz(
        "good.sfz",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n",
    );
    assert!(collect(&project_with(sfz), None).is_empty());
}

/// M4：`sample=*silence` 是内建伪样本（#217 裁决），不算缺。
#[test]
fn m4_builtin_silence_is_not_a_missing_sample() {
    let fixture = Fixture::new("silence");
    let sfz = fixture.sfz(
        "silent.sfz",
        "<region> sample=*silence key=60 pitch_keycenter=60\n",
    );
    assert!(collect(&project_with(sfz), None).is_empty());
}
