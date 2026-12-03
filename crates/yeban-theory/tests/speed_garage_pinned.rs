//! 判据：**speed-garage 出厂风格在 current main 上的现状**（钉住，防回归）。
//!
//! T-FIX-2004896 是「返工重做 T-FIX-2002033」：原单的补丁（新增
//! `crates/yeban-theory/drum_styles/speed-garage.json` 1805 行 + `drum_preset.rs`
//! 登记 + 16→17 的文档/判据计数）贴不上当前 main。核前提时发现**原改动已经以
//! 改形方式全部落地**（T-FIX-2004836 / `2004836` 那轮把 speed-garage 作为第 24 个
//! 出厂风格追加，`FACTORY_SOURCES` 已到 26 条；JSON、合成参数、bus 余量、
//! 生成测试都在），⇒ 前提**不成立**，本单交的是一份**钉住现状的判据**，不是重做。
//!
//! 本文件钉三件事，任何一条被后来的提交弄丢都会立刻变红：
//!
//! 1. `speed-garage` 在 [`factory_drum_style_ids`] 里，且能按 id 解析；
//! 2. 它的形状与原单验收口径一致：`bars == 2`、`fx`/`bus` 都在、电子族、
//!    建鼓轨的 `track_volume_db == -6.0`（原补丁 `factory_drum_levels` 里那一行）；
//! 3. **计数不漂移**：`drum_styles/*.json` 文件数 == `FACTORY_SOURCES` 条数 ==
//!    `FORMAT.md` 写的 “All N factory presets” == `tools.rs` 写的 “出厂 N 个/按 N 种”。
//!
//! 第 3 条是有来历的：核前提时发现 current main 的 `tools.rs` 还停在 “25 个”
//! 且列表缺 `anison`（目录里已经 26 个文件）—— 同一类“加了风格忘了改计数”
//! 的漂移。本单顺手把这两处改成 26 并加 `anison`，再用本判据钉住。

use std::path::PathBuf;

use yeban_theory::drum_preset;

fn drum_styles_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("drum_styles")
}

#[test]
fn speed_garage_is_a_factory_style_and_style_counts_never_drift() {
    // ① 登记与解析
    let ids = drum_preset::factory_drum_style_ids();
    assert!(
        ids.contains(&"speed-garage"),
        "speed-garage 必须是出厂风格：FACTORY_SOURCES 里没有它 ⇒ 原单意图又一次丢失"
    );
    let preset = drum_preset::factory_drum_style("speed-garage")
        .expect("speed-garage.json 必须能解析（未知形状/越界值必须响亮）")
        .expect("factory_drum_style(\"speed-garage\") 必须返回 Some");
    assert_eq!(preset.id, "speed-garage");
    assert_eq!(preset.name, "Speed Garage");
    assert_eq!(preset.name_zh, "速度车库");

    // ② 原单验收口径：2 小节、带 fx 与 bus、电子族、建轨 -6.0 dB
    // v2 格式后小节数住在每个 loop 里：主循环恒为 2 小节，8 角色齐全。
    assert_eq!(
        preset.drum_loop(yeban_theory::DrumLoopRole::MainA).bars,
        2,
        "出厂风格主循环恒为 2 小节"
    );
    assert_eq!(preset.loops().len(), 8, "v2 格式恒有 8 个 loop 角色");
    assert!(preset.fx.is_some(), "speed-garage 必须带 fx 段");
    assert!(preset.bus.is_some(), "speed-garage 必须带 bus 段");
    assert_eq!(
        preset.kit_family,
        yeban_theory::drum_preset::KitFamily::Electronic,
        "speed-garage 是电子合成鼓组"
    );
    let levels = drum_preset::factory_drum_levels(&preset);
    assert_eq!(
        levels.track_volume_db, -6.0,
        "原补丁 `factory_drum_levels` 钉的就是 -6.0（同 house/kpop 的 headroom 口径）"
    );
    assert_eq!(
        preset.bpm_default, 132,
        "speed-garage 缺省 132 BPM（2-step 速度车库口径）"
    );

    // ③ 三处计数必须与目录当场对账（加文件就必须同时登记与改文案）
    let json_files = std::fs::read_dir(drum_styles_dir())
        .expect("drum_styles 目录必须可读")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .count();
    assert_eq!(
        ids.len(),
        json_files,
        "FACTORY_SOURCES（{} 条）与 drum_styles/*.json（{json_files} 个）必须一一对应",
        ids.len()
    );

    let format_md = std::fs::read_to_string(drum_styles_dir().join("FORMAT.md"))
        .expect("drum_styles/FORMAT.md 必须可读");
    let expected_fx_line = format!("All {json_files} factory presets carry one");
    assert!(
        format_md.contains(&expected_fx_line),
        "FORMAT.md 的 fx/bus 说明必须写 “{expected_fx_line}”（实际没写 ⇒ 计数漂移）"
    );

    let tools_rs = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../yeban-mcp/src/tools.rs"),
    )
    .expect("yeban-mcp/src/tools.rs 必须可读");
    assert!(
        tools_rs.contains(&format!("出厂 {json_files} 个")),
        "yeban-mcp tools.rs 的 style 参数说明必须写 “出厂 {json_files} 个”"
    );
    assert!(
        tools_rs.contains(&format!("按 {json_files} 种内置风格")),
        "yeban-mcp tools.rs 的 summary 必须写 “按 {json_files} 种内置风格”"
    );
    // 每个出厂 id 都要在 style 参数说明里点名，且**不能多**：说明里的列表与
    // `FACTORY_SOURCES` 必须集合相等（少一个 = “列表缺风格”，多一个 = 幽灵风格）。
    let style_doc_line = tools_rs
        .lines()
        .find(|line| line.contains(&format!("出厂 {json_files} 个：")))
        .expect("style 参数说明行必须存在");
    let listed = style_doc_line
        .split(&format!("出厂 {json_files} 个："))
        .nth(1)
        .and_then(|tail| tail.split('）').next())
        .expect("style 参数说明必须有一段 `出厂 N 个：<列表>`");
    let mut listed_ids: Vec<&str> = listed.split('/').map(str::trim).collect();
    let mut expected: Vec<&str> = ids.clone();
    listed_ids.sort_unstable();
    expected.sort_unstable();
    assert_eq!(
        listed_ids, expected,
        "tools.rs 的 style 列表与 FACTORY_SOURCES 必须集合相等"
    );
}
