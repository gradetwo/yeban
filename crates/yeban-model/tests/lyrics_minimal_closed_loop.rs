//! T-FIX-2003529：歌词轨最小闭环的**现状钉子**。
//!
//! 活尖端 87fa99d 核前提：歌词模型已经存在（`crates/yeban-model/src/lyrics.rs`），
//! `LyricLine` / `validate_lyrics` / `Op::SetLyrics` / 顶层 `YebanProjectV1::lyrics`、
//! LRC 双向编解码、JSON 往返判据都已落地。本单因此**不新增模型**（前提不成立，硬改会
//! 造第二份歌词存储）。本判据只钉住现状：容器往返、空行/越界响亮拒绝、拍/小节绑定。
//!
//! 红对照：本判据依赖 `ProjectV1::validate` 调用 `validate_lyrics` 与容器 serde 的
//! `lyrics` 字段；任一把它们拿掉，下面的用例红。实测见 RECEIPT / verification.log。

use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::lyrics::{LyricLine, lyrics_to_lrc, validate_lyrics};
use yeban_model::samples::default_project;
use yeban_model::{CommitGraph, ModelError, PPQ, YebanProjectV1};

fn fixture() -> YebanProjectV1 {
    let mut project = default_project();
    project.bpm = 132.0;
    project.lyrics = vec![
        LyricLine {
            start_tick: 0,
            text: "凛冬将至".to_owned(),
        },
        LyricLine {
            start_tick: 8 * PPQ,
            text: "Winter Is Coming".to_owned(),
        },
    ];
    project
}

/// 工程保存/重开（`.yeban` 容器）后歌词时间轴逐项相等，LRC 仍可导出。
#[test]
fn lyrics_survive_the_yeban_container_round_trip() {
    let project = fixture();
    project.validate().expect("夹具合法");
    let dag = serde_json::to_vec(&CommitGraph::new()).expect("dag 序列化");
    let assets = std::collections::BTreeMap::new();
    let bytes = write_project_container(&project, &dag, &assets).expect("写容器");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("读回容器必须成功");
    assert_eq!(
        archive.project.lyrics, project.lyrics,
        "容器往返后歌词时间轴必须逐项相等"
    );
    assert_eq!(archive.project, project, "容器往返后整个工程必须相等");
    let lrc = lyrics_to_lrc(&archive.project, None).expect("读回后必须能导出 LRC");
    assert!(
        lrc.contains("[00:03.64]Winter Is Coming"),
        "拍点必须仍绑在 8 拍 / 2 小节：{lrc}"
    );
}

/// 空行与重复/回退 tick 在模型层响亮拒绝（已落地的能力）。
///
/// ⚠ 本单前提核对时另发现一个**未修缺口**：`start_tick = u64::MAX` 通过 `validate_lyrics`
/// 和 `lyrics_to_lrc`，导出成 `[6405119470038:02.32]` 这种荒唐时间戳而不报错。
/// 按本单"只报告、不顺手扩大范围"的纪律，此处不写该行为的断言、不改产品代码；
/// 证据与立线规格写进 RECEIPT / verification.log。
#[test]
fn empty_and_duplicate_ticks_are_rejected_loudly() {
    assert!(matches!(
        validate_lyrics(&[LyricLine {
            start_tick: 0,
            text: String::new(),
        }]),
        Err(ModelError::LyricTextEmpty { .. })
    ));
    assert!(matches!(
        validate_lyrics(&[
            LyricLine {
                start_tick: 7680,
                text: "第一行".to_owned(),
            },
            LyricLine {
                start_tick: 7680,
                text: "同 tick 第二行".to_owned(),
            },
        ]),
        Err(ModelError::LyricStartNotAscending { .. })
    ));
}

/// 歌词行绑定 960 PPQ 整数拍/小节网格：8 拍 = 2 个 4/4 小节 = 132 BPM 下 3.64 秒。
#[test]
fn lyric_lines_are_bound_to_the_960_ppq_bar_beat_grid() {
    assert_eq!(PPQ, 960, "工程时钟必须是 960 PPQ");
    let project = fixture();
    let tick = project.lyrics[1].start_tick;
    assert_eq!(tick, 8 * PPQ);
    assert_eq!(tick / (4 * PPQ), 2, "必须是第 2 小节起点");
    assert_eq!(tick % (4 * PPQ), 0, "必须落在小节线上");
    let micros = project
        .tempo()
        .micros_at_tick(tick, PPQ)
        .expect("132 BPM 的 tick 换算必须成功");
    assert!(
        (3_600_000..3_700_000).contains(&micros),
        "8 拍 @132 BPM 应约 3.636 秒，实得 {micros} µs"
    );
}
