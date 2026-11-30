//! 四类缺样本原因：`not_found / unsupported / escape / other`。
//!
//! 判据从 `collect()` 的逐条 `MissingSample` 读，不读面板字符串：
//! - `gone.wav` 不在盘上 ⇒ `not_found`；
//! - `odd.xyz` 是文本/非音频 ⇒ `unsupported`；
//! - `../escape.wav` 越过 SFZ 目录 ⇒ `escape`；
//! - `broken.wav` 是 RIFF/WAVE 头但内容读不动 ⇒ `other`。
//!
//! 这些分类与导出路径的 `unreadable_kind(not_found/unsupported/other/escape)`
//! 共用 `sfz_load` 的分类函数，⛔ 不在救援面板层另造一套字符串判断。

use std::path::PathBuf;

use yeban_app::missing_sounds::collect;
use yeban_app::sfz_load::SampleReadFailure;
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
            "yeban-reason-cat-{tag}-{}-{}",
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
            name: "四类原因".to_owned(),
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
fn missing_samples_keep_four_export_categories() {
    let fixture = Fixture::new("four");
    fixture.wav("here.wav");
    // 文件在、但内容不是读得动的 WAV：RIFF/WAVE 头 + 垃圾体 ⇒ other。
    std::fs::write(
        fixture.dir.join("broken.wav"),
        b"RIFF\x10\x00\x00\x00WAVEjunk",
    )
    .expect("写坏 WAV");
    // 文本文件 → 通用解码腿认不出容器 ⇒ unsupported。
    std::fs::write(fixture.dir.join("odd.xyz"), b"not an audio file").expect("写非音频");
    let sfz = fixture.sfz(
        "all.sfz",
        "<region> sample=here.wav key=60 pitch_keycenter=60\n\
         <region> sample=gone.wav key=61 pitch_keycenter=61\n\
         <region> sample=odd.xyz key=62 pitch_keycenter=62\n\
         <region> sample=../escape.wav key=63 pitch_keycenter=63\n\
         <region> sample=broken.wav key=64 pitch_keycenter=64\n",
    );
    let rows = collect(&project_with(sfz), None);
    assert_eq!(rows.len(), 1, "一轨一条救援行");
    let samples = &rows[0].missing_samples;
    assert_eq!(samples.len(), 4, "四条缺样本，逐条保留：{samples:?}");

    let by_name = |name: &str| {
        samples
            .iter()
            .find(|sample| sample.display_name() == name)
            .unwrap_or_else(|| panic!("缺 {name}：{samples:?}"))
    };
    assert_eq!(
        by_name("gone.wav").reason,
        SampleReadFailure::NotFound,
        "文件不在 ⇒ not_found"
    );
    assert_eq!(
        by_name("odd.xyz").reason,
        SampleReadFailure::UnsupportedFormat,
        "非音频容器 ⇒ unsupported"
    );
    assert_eq!(
        by_name("escape.wav").reason,
        SampleReadFailure::Escape,
        "越过 SFZ 目录 ⇒ escape"
    );
    assert_eq!(
        by_name("broken.wav").reason,
        SampleReadFailure::Unreadable,
        "文件在、读不动 ⇒ other"
    );

    let categories: Vec<&str> = samples.iter().map(|sample| sample.category()).collect();
    for expected in ["not_found", "unsupported", "escape", "other"] {
        assert!(
            categories.contains(&expected),
            "四类口径必须与导出侧同名，缺 {expected}：{categories:?}"
        );
    }
    for sample in samples {
        let line = sample.diagnostic_line();
        assert!(
            line.contains(sample.category()),
            "复制行必须自带分类：{line}"
        );
        assert!(
            !sample.path.is_empty() && !sample.detail.trim().is_empty(),
            "每条必须带 path + detail（缺失要响亮写未知）：{sample:?}"
        );
    }
}
