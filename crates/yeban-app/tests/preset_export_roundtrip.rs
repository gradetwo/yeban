//! T-FIX-2003535：用户预制保存 → 用户库 → 工程内嵌 → 默认导出 → 接收侧缺件
//! 这一整条链路的往返判据。
//!
//! 与已有的分层判据互补：`preset_tools` 钉 MCP 保存/收据，`preset_open_gate` 钉
//! 打开侧；本文件从用户库落盘开始，一次走完默认带出、包内副本可打开、删掉用户库
//! 后仍靠内嵌副本打开，以及不导出内嵌副本时**响亮点名缺件并拒绝打开**。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use yeban_app::open::{OpenError, ProjectOpenOptions, open_project_document_file};
use yeban_model::preset::TrackPresetState;
use yeban_model::{Preset, YebanProjectV1};

const USER_ID: &str = "user:01J8ZQ2003535ROUNDTRIP0001";
const USER_NAME: &str = "T-2003535 round-trip user preset";

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-preset-export-roundtrip-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct HomeGuard(Option<OsString>);

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            // SAFETY: 本测试二进制只跑这一条判据；guard 在 Drop 时恢复 HOME。
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            // SAFETY: 同上；这是测试进程的局部环境变量改动。
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}

fn isolated_home(scratch: &Scratch) -> HomeGuard {
    let old = std::env::var_os("HOME");
    // SAFETY: 本测试是独立 test binary 的唯一判据，没有其他线程读写 HOME。
    unsafe { std::env::set_var("HOME", &scratch.dir) };
    HomeGuard(old)
}

fn strict_options() -> ProjectOpenOptions {
    ProjectOpenOptions {
        strict_missing_assets: true,
        strict_preset_references: true,
        ..ProjectOpenOptions::default()
    }
}

fn project_with_user_preset(id: &str) -> YebanProjectV1 {
    let mut project = yeban_model::samples::demo_project();
    // 只测预制校验：清掉音频摆放与资产引用，避免 strict_missing_assets 抢跑。
    project.clip_pool.clear();
    project.assets.clear();
    project.embedded_samples.clear();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let track_id = project
        .tracks
        .values()
        .find(|track| track.id != project.master_bus_track_id)
        .expect("默认工程至少有一条非主总线轨")
        .id;
    project.tracks.get_mut(&track_id).expect("轨存在").preset = Some(Box::new(TrackPresetState {
        preset_id: Some(id.to_owned()),
        ..Default::default()
    }));
    project
}

fn user_preset(id: &str, name: &str) -> Preset {
    let mut preset =
        Preset::parse(include_str!("../../../assets/presets/piano-warm-room.json").as_bytes())
            .expect("工厂预制必须能解析");
    preset.id = id.to_owned();
    preset.name = name.to_owned();
    preset
}

fn write_container(path: &Path, project: &YebanProjectV1, embedded: &[(&str, &[u8])]) {
    let bytes = yeban_model::container::write_project_container_with_presets_borrowed(
        project,
        b"",
        &[],
        embedded,
    )
    .expect("写出容器");
    std::fs::write(path, bytes).expect("落盘");
}

#[test]
fn saved_user_preset_embeds_by_default_and_missing_copy_refuses_open() {
    let scratch = Scratch::new("main");
    let _home = isolated_home(&scratch);

    let preset = user_preset(USER_ID, USER_NAME);
    let library_path = yeban_mcp::domain::preset::user_preset_path(USER_ID).expect("用户预制路径");
    yeban_mcp::domain::preset::write_user_preset_file(&library_path, &preset)
        .expect("用户预制必须写进用户库");
    assert!(library_path.exists(), "用户库落盘后文件必须存在");

    let project = project_with_user_preset(USER_ID);
    // 会话内嵌 map 为空：只能从用户库取到刚保存的副本。
    let entries =
        yeban_mcp::domain::preset::collect_embedded_presets(&BTreeMap::new(), &project, true)
            .expect("用户库里有预制时，默认导出必须带出");
    assert_eq!(entries.len(), 1, "默认导出必须恰好带出一份被引用副本");
    assert_eq!(
        entries[0].0,
        yeban_model::preset::embedded_entry_name(USER_ID).expect("条目名"),
        "包内条目名必须由用户标识派生"
    );
    assert_eq!(
        Preset::parse(&entries[0].1).expect("内嵌副本必须可解析").id,
        USER_ID
    );

    let borrowed: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(entry, bytes)| (entry.as_str(), bytes.as_slice()))
        .collect();
    let embedded_path = scratch.join("with-embedded.yeban");
    write_container(&embedded_path, &project, &borrowed);

    // 接收侧删掉用户库后，包内副本必须独立可打开并保留。
    std::fs::remove_file(&library_path).expect("模拟接收侧用户库缺件");
    let opened =
        open_project_document_file(&embedded_path, &strict_options()).expect("内嵌副本必须可打开");
    assert_eq!(
        opened.archive.embedded_presets.len(),
        1,
        "打开时内嵌副本必须随归档保留"
    );

    // 同一工程在接收侧既没有包内副本、也没有用户库 ⇒ 必须响亮失败并点名缺什么。
    let skipped =
        yeban_mcp::domain::preset::collect_embedded_presets(&BTreeMap::new(), &project, false)
            .expect("显式不导出时必须返回空集");
    assert!(skipped.is_empty(), "include=false 不得带出任何用户预制");
    let missing_path = scratch.join("without-embedded.yeban");
    write_container(&missing_path, &project, &[]);

    let err = open_project_document_file(&missing_path, &strict_options())
        .expect_err("缺用户预制且无内嵌副本时必须拒绝打开");
    match err {
        OpenError::PresetReference { detail } => {
            assert!(
                detail.contains(USER_ID),
                "错误必须点名缺失的用户预制，实际：{detail}"
            );
            assert!(
                detail.contains("缺用户预制"),
                "错误必须明确说明缺的是用户预制，实际：{detail}"
            );
        }
        other => panic!("必须是 PresetReference，实际：{other}"),
    }
}
