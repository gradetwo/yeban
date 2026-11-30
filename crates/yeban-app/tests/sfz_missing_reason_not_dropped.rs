//! 红对照：救援面板的数据模型**必须留住**每条缺样本的失败原因。
//!
//! 判据只读 `collect()` 交出来的 `missing_samples` 的 `Debug` 形态：修前是
//! `Vec<String>`（只有 `sample=` 原文），修后是逐条诊断（含 `reason: NotFound`）。
//! 这样在**修前**的基线上也能编译，并因"没有理由"当场红掉。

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
            "yeban-reason-red-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }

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
            name: "Reason 检查".to_owned(),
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

#[test]
fn missing_sample_reason_is_not_dropped_before_panel() {
    let fixture = Fixture::new("one");
    fixture.wav("here.wav");
    let sfz = fixture.sfz(
        "partial.sfz",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n",
    );
    let rows = collect(&project_with(sfz), None);
    assert_eq!(rows.len(), 1, "SFZ 在但样本缺 ⇒ 必须报一条");
    let debug = format!("{:?}", rows[0].missing_samples);
    assert!(
        debug.contains("NotFound"),
        "修前 `Vec<String>` 只留 sample= 原文，理由被丢；修后必须带 reason:NotFound。实际：{debug}"
    );
    assert!(debug.contains("gone.wav"), "理由不能替代样本原文：{debug}");
}
