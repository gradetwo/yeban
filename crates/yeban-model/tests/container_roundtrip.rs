//! `.yeban` 容器的正向判据：往返逐字节一致、写入确定性（`ARCH-DET-001`）、
//! §5.3 内容布局（`project.json` / `history.dag` / `assets/{sha256}`）、
//! 以及与真实 `unzip` 的互操作实测。
//!
//! 规范来源：
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.3 `[ARCH-SEC-003]`
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.2 `[ARCH-DET-001]`（写入确定性）
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `[MUST-GATE-006]` / `[MUST-GATE-007]`

use std::collections::BTreeMap;
use std::process::Command;

use proptest::prelude::*;
use yeban_model::container::{
    ASSETS_DIR, ContainerEntry, ContainerError, ContainerLimits, HISTORY_DAG_NAME,
    PROJECT_JSON_NAME, PROPOSALS_JSON_NAME, ProjectArchive, VersionTooNewKind, asset_entry_name,
    read_container, read_project_container, read_project_document_header, write_container,
    write_project_container, write_project_container_borrowed,
    write_project_container_with_presets_borrowed, write_project_container_with_proposals_borrowed,
};
use yeban_model::project::READER_SCHEMA_VERSION;
use yeban_model::{AssetHash, YebanProjectV1};

/// 确定性的伪随机字节（splitmix64）：不引入任何依赖，也不依赖系统随机源。
fn pseudo_random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
    }
    out.truncate(len);
    out
}

/// 往返判据的公共断言：写 → 读 → 逐字节相同，且两次写入的归档字节相同。
fn assert_round_trip(entries: &[ContainerEntry]) {
    let first = write_container(entries).expect("写入必须成功");
    let second = write_container(entries).expect("写入必须成功");
    assert_eq!(
        first, second,
        "同一输入两次写入必须逐字节相同 [ARCH-DET-001]"
    );

    let defaults = ContainerLimits::default();
    let archive = read_container(&first, &defaults).expect("读回必须成功");
    assert_eq!(
        archive.entries(),
        entries,
        "读回的条目必须与写入的逐字节相同"
    );

    // 用"读出的条目再写一次"也必须得到同样的字节（闭环）。
    let rewritten = write_container(archive.entries()).expect("重写必须成功");
    assert_eq!(rewritten, first, "读→写 闭环必须稳定");
}

/// 空容器往返（`unzip -l` 也能读的 22 字节 EOCD）。
#[test]
fn empty_container_round_trips() {
    assert_round_trip(&[]);
}

/// 单条目往返。
#[test]
fn single_entry_round_trips() {
    assert_round_trip(&[ContainerEntry::new(PROJECT_JSON_NAME, b"{}".to_vec())]);
}

/// 多条目往返（含嵌套路径与二进制内容）。
#[test]
fn multi_entry_round_trips() {
    assert_round_trip(&[
        ContainerEntry::new(PROJECT_JSON_NAME, br#"{"schema_version":1}"#.to_vec()),
        ContainerEntry::new(HISTORY_DAG_NAME, b"dag-bytes".to_vec()),
        ContainerEntry::new("assets/deadbeef", vec![0x00, 0xFF, 0x7F, 0x80]),
    ]);
}

/// 几 MB 的大条目往返逐字节相同（真实音频资产规模的代理）。
#[test]
fn megabyte_payload_round_trips_byte_exact() {
    let payload = pseudo_random_bytes(3 * 1024 * 1024, 0x1234_5678_9ABC_DEF0);
    assert_round_trip(&[ContainerEntry::new("assets/big", payload)]);
}

/// 归档视图的辅助方法。
#[test]
fn archive_view_helpers_behave() {
    let entries = vec![
        ContainerEntry::new("a", b"1".to_vec()),
        ContainerEntry::new("b/c", b"2".to_vec()),
    ];
    let archive = read_container(
        &write_container(&entries).unwrap(),
        &ContainerLimits::default(),
    )
    .expect("读回必须成功");
    assert_eq!(archive.len(), 2);
    assert!(!archive.is_empty());
    assert_eq!(archive.names().collect::<Vec<_>>(), vec!["a", "b/c"]);
    assert_eq!(
        archive.get("b/c").map(|entry| entry.data.as_slice()),
        Some(&b"2"[..])
    );
    assert!(archive.get("missing").is_none());
    assert_eq!(archive.into_entries(), entries);
}

/// 真实 `unzip` 的互操作实测：本实现写出的是**标准 ZIP**，不是自演格式。
///
/// 若机器上没有 `unzip`（极小化 CI 容器），判据会打印一行说明并跳过 —— 跳过是**显式**的，
/// 不会伪装成通过；本机实测输出见 `docs/ledger/container-notes.md` §unzip。
#[test]
fn unzip_reads_our_container() {
    let payload = pseudo_random_bytes(4096, 42);
    let bytes = write_container(&[
        ContainerEntry::new(PROJECT_JSON_NAME, br#"{"schema_version":1}"#.to_vec()),
        ContainerEntry::new("assets/abc", payload.clone()),
    ])
    .expect("写入必须成功");

    let dir = std::env::temp_dir().join(format!("yeban-container-interop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let path = dir.join("interop.yeban");
    std::fs::write(&path, &bytes).expect("写出临时归档");

    let list = match Command::new("unzip").arg("-l").arg(&path).output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("skip: 本机没有 unzip ({error})");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    };
    assert!(list.status.success(), "unzip -l 必须成功");
    let listing = String::from_utf8_lossy(&list.stdout);
    assert!(
        listing.contains(PROJECT_JSON_NAME),
        "清单必须含 project.json: {listing}"
    );
    assert!(
        listing.contains("assets/abc"),
        "清单必须含 assets/abc: {listing}"
    );

    let test = Command::new("unzip")
        .arg("-t")
        .arg(&path)
        .output()
        .expect("unzip -t");
    assert!(test.status.success(), "unzip -t 必须报告无损坏");

    let extracted = Command::new("unzip")
        .arg("-p")
        .arg(&path)
        .arg("assets/abc")
        .output()
        .expect("unzip -p");
    assert!(extracted.status.success(), "unzip -p 必须成功");
    assert_eq!(
        extracted.stdout, payload,
        "unzip 解出的字节必须与写入的完全相同"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ======================================================================
// §5.3 内容布局：project.json / history.dag / assets/{sha256}
// ======================================================================

/// 组装一个带两份资产的工程容器夹具。
fn project_fixture() -> (YebanProjectV1, Vec<u8>, BTreeMap<AssetHash, Vec<u8>>) {
    let project = YebanProjectV1::default();
    let history = b"[{\"index\":0,\"root\":true}]".to_vec();
    let mut assets = BTreeMap::new();
    for data in [b"kick-bytes".to_vec(), b"snare-bytes".to_vec()] {
        assets.insert(AssetHash::of_bytes(&data), data);
    }
    (project, history, assets)
}

/// 工程容器往返：文档、提交树、资产池三者逐字节守恒。
#[test]
fn project_container_round_trips() {
    let (project, history, assets) = project_fixture();
    let bytes = write_project_container(&project, &history, &assets).expect("写入必须成功");
    let ProjectArchive {
        project: read_project,
        history_dag,
        proposals: read_proposals,
        assets: read_assets,
        embedded_presets: read_presets,
        load_notes: read_notes,
    } = read_project_container(&bytes, &ContainerLimits::default()).expect("读回必须成功");
    assert!(
        read_proposals.is_none(),
        "未写提案段的容器读回必须为 None（旧工程按空提案集处理）"
    );
    assert!(read_presets.is_empty(), "无内嵌预制的容器读回必须为空");
    assert!(
        read_notes.is_empty(),
        "有序工程的装载不得留痕: {read_notes:?}"
    );

    assert_eq!(read_project, project);
    assert_eq!(history_dag, history);
    let expected: Vec<(AssetHash, Vec<u8>)> = assets.into_iter().collect();
    assert_eq!(read_assets, expected);

    // 条目名必须是 §5.3 的 `assets/{sha256}` 形状（64 位小写十六进制）。
    let name = asset_entry_name(&expected[0].0);
    assert_eq!(
        name,
        format!("{ASSETS_DIR}/{}", expected[0].0),
        "资产条目名必须由 ASSETS_DIR 与摘要拼成"
    );
    assert_eq!(name.len(), ASSETS_DIR.len() + 1 + 64);
    assert!(name.starts_with("assets/"));
}

/// 非默认 mute/solo/solo_safe 保存→回读往返（T-FIX-2003055，ISS-MX3C5K8X-93305F）：
/// 既有 `project_container_round_trips` 只用全默认工程（mute/solo/solo_safe 全
/// false），若日后有人给这三个字段误加 `#[serde(skip)]` / default 或改容器裁剪，
/// 旧判据不会变红。本条用一条 mute=true 的轨与一条 solo=true 且
/// solo_safe=true 的轨，断言往返后工程逐位相等，并显式断言三个非默认字段值。
///
/// 夹具说明：`samples::default_project()` 自带合法主总线（`validate()` 要求
/// 非空工程必须有主总线且主总线在 `routing_graph.nodes` 里）；两条新增轨只改
/// 三个混音开关，不碰 `samples::filled_project()`（其 Bass 轨按注释不得预置
/// solo_safe，以免第一轨 S 试听语义被改写）。
#[test]
fn non_default_mute_solo_round_trips() {
    let mut project = yeban_model::samples::default_project();
    let muted_id = yeban_model::EntityId::new();
    let solo_id = yeban_model::EntityId::new();
    project.tracks.insert(
        muted_id,
        yeban_model::TrackV3 {
            id: muted_id,
            name: "Muted".to_owned(),
            mute: true,
            ..yeban_model::TrackV3::default()
        },
    );
    project.tracks.insert(
        solo_id,
        yeban_model::TrackV3 {
            id: solo_id,
            name: "SoloSafe".to_owned(),
            solo: true,
            solo_safe: true,
            ..yeban_model::TrackV3::default()
        },
    );

    let bytes = write_project_container(&project, b"[]", &BTreeMap::new()).expect("写入必须成功");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("读回必须成功");
    assert!(
        archive.load_notes.is_empty(),
        "合法工程装载不得留痕: {:?}",
        archive.load_notes
    );

    assert_eq!(archive.project, project, "非默认混音开关往返后必须逐位守恒");

    let muted = archive
        .project
        .tracks
        .get(&muted_id)
        .expect("静音轨必须读回");
    assert!(muted.mute, "mute=true 必须保留");
    assert!(!muted.solo, "静音轨的 solo 必须仍为 false");
    assert!(!muted.solo_safe, "静音轨的 solo_safe 必须仍为 false");

    let solo = archive
        .project
        .tracks
        .get(&solo_id)
        .expect("独奏轨必须读回");
    assert!(!solo.mute, "独奏轨的 mute 必须仍为 false");
    assert!(solo.solo, "solo=true 必须保留");
    assert!(solo.solo_safe, "solo_safe=true 必须保留");
}

/// ⭐ 判据（[MODEL-AST-003] 装载强制）：文件里 `routing_graph.nodes`
/// 未按字典序排列的工程，装载后必须有序、文档其余部分逐字守恒，且
/// 装载留痕里必须有且只有一条指名记录（⛔ 不静默改序）。
#[test]
fn unsorted_routing_nodes_are_sorted_on_load_with_a_note() {
    let mut project = yeban_model::samples::filled_project();
    let sorted = project.routing_graph.nodes.clone();
    assert!(sorted.len() >= 2, "夹具节点至少两个: {sorted:?}");
    assert!(
        sorted.windows(2).all(|pair| pair[0] < pair[1]),
        "夹具节点必须有序: {sorted:?}"
    );
    project.routing_graph.nodes.reverse();
    assert!(
        !project.routing_graph.nodes.is_sorted(),
        "反转后必须未排序（否则判据无牙）"
    );
    let bytes = write_project_container(&project, b"[]", &BTreeMap::new()).expect("写入必须成功");
    let archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("读回必须成功");
    assert_eq!(
        archive.project.routing_graph.nodes, sorted,
        "装载后 nodes 必须按字典序"
    );
    let mut expected = project.clone();
    expected.routing_graph.nodes = sorted;
    assert_eq!(archive.project, expected, "除 nodes 顺序外文档必须逐字守恒");
    assert_eq!(
        archive.load_notes.len(),
        1,
        "改序必须留痕恰一条: {:?}",
        archive.load_notes
    );
    assert!(
        archive.load_notes[0].contains("routing_graph.nodes"),
        "留痕必须指名 routing_graph.nodes: {:?}",
        archive.load_notes
    );
}

/// §5.3 的**容器组成边界**：条目名是规范字面量、顺序固定，且 0 / 1 / N 条资产都成立。
///
/// 为什么需要：读写两侧共用 `PROJECT_JSON_NAME` / `HISTORY_DAG_NAME` 常量，所以把常量
/// 改名（`project.JSON` / `history.DAG`）或把两条固定条目的写出顺序调换时，自洽的往返
/// **看不出**名字或顺序已经漂移 —— 实测全仓判据保持全绿。这里从字节层（`read_container`
/// 解析出的 central directory 名字）与规范字面量对照，并逐个资产数走一遍组成边界。
#[test]
fn project_container_composition_boundaries_are_the_section_5_3_literals() {
    // 常量本身必须等于规范字面量。
    assert_eq!(PROJECT_JSON_NAME, "project.json");
    assert_eq!(HISTORY_DAG_NAME, "history.dag");
    assert_eq!(ASSETS_DIR, "assets");

    for count in [0_usize, 1, 3] {
        let project = YebanProjectV1::default();
        let history = b"[{\"index\":0,\"root\":true}]".to_vec();
        let mut assets = BTreeMap::new();
        for index in 0..count {
            let data = format!("asset-bytes-{index}").into_bytes();
            assets.insert(AssetHash::of_bytes(&data), data);
        }

        let bytes = write_project_container(&project, &history, &assets).expect("写入必须成功");
        let archive = read_container(&bytes, &ContainerLimits::default()).expect("读回必须成功");

        // 条目名与顺序（固定两条在前，资产按哈希升序在后）。
        let mut expected: Vec<String> = vec!["project.json".to_owned(), "history.dag".to_owned()];
        for hash in assets.keys() {
            expected.push(format!("assets/{hash}"));
        }
        let names: Vec<String> = archive.names().map(str::to_owned).collect();
        assert_eq!(names, expected, "资产数 {count}: §5.3 的条目名/顺序漂移了");

        // 内容侧同样成立（组成边界的 0/1/N 三格都要能读回）。
        let archive = read_project_container(&bytes, &ContainerLimits::default()).expect("读回");
        assert_eq!(archive.project, project);
        assert_eq!(archive.history_dag, history);
        let expected_assets: Vec<(AssetHash, Vec<u8>)> = assets.into_iter().collect();
        assert_eq!(archive.assets, expected_assets);

        // 空资产容器必须恰好两条固定条目（0 资产这一格单独钉一次）。
        let empty =
            write_project_container(&project, &history, &BTreeMap::new()).expect("空资产写入");
        let empty_archive =
            read_container(&empty, &ContainerLimits::default()).expect("空资产读回");
        assert_eq!(empty_archive.len(), 2, "空资产容器必须恰好两条固定条目");
    }
}

/// `ARCH-DET-001`：`BTreeMap` 的插入顺序不影响归档字节（键序确定 ⇒ 字节确定）。
///
/// ⚠ 注意本条的**判别力有限**：`BTreeMap` 的迭代序由键序决定，与插入顺序无关，
/// 因此下面的 `.rev()` 之后迭代序与原来**逐元素相同** —— 它证明的是
/// "`write_project_container` 不读 `BTreeMap` 的内部布局"，**不是**"写入器对任意
/// 输入顺序免疫"。后者由 `borrowed_asset_writer_is_independent_of_input_slice_order`
/// （确定性反转）与 `borrowed_asset_writer_is_permutation_invariant`（proptest 旋转）承担。
#[test]
fn project_container_is_independent_of_btreemap_insertion_order() {
    let (project, history, assets) = project_fixture();
    let reversed: BTreeMap<AssetHash, Vec<u8>> = assets
        .iter()
        .rev()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let first = write_project_container(&project, &history, &assets).expect("写入必须成功");
    let second = write_project_container(&project, &history, &reversed).expect("写入必须成功");
    assert_eq!(first, second, "资产插入顺序不得影响归档字节");
}

// ======================================================================
// 借用形态的资产写出面（`docs/ledger/app-cli-notes.md` §8 needs-2）
// ======================================================================

/// 借用形态与 `BTreeMap` 形态**逐字节一致**：两条入口共用同一份写入核心,
/// 因此接入借用形态不改变任何既有 `.yeban` 文件的字节。
#[test]
fn borrowed_asset_writer_is_byte_identical_to_the_btreemap_writer() {
    let (project, history, assets) = project_fixture();
    let borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();

    let from_owned = write_project_container(&project, &history, &assets).expect("写入必须成功");
    let from_borrowed =
        write_project_container_borrowed(&project, &history, &borrowed).expect("写入必须成功");
    assert_eq!(
        from_owned, from_borrowed,
        "同一工程内容经两条入口必须写出逐字节相同的归档"
    );

    // 借用形态同样守恒：读回的工程 / 提交树 / 资产池与输入相同。
    let archive =
        read_project_container(&from_borrowed, &ContainerLimits::default()).expect("读回必须成功");
    assert_eq!(archive.project, project);
    assert_eq!(archive.history_dag, history);
    let expected: Vec<(AssetHash, Vec<u8>)> = assets.into_iter().collect();
    assert_eq!(archive.assets, expected);
}

/// `ARCH-DET-001`：借用形态的**输入切片顺序**不影响归档字节（写出前按哈希升序）。
#[test]
fn borrowed_asset_writer_is_independent_of_input_slice_order() {
    let (project, history, assets) = project_fixture();
    let mut borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();
    assert_eq!(borrowed.len(), 2, "夹具必须有两份资产才能谈顺序");

    let first =
        write_project_container_borrowed(&project, &history, &borrowed).expect("写入必须成功");
    borrowed.reverse();
    let second =
        write_project_container_borrowed(&project, &history, &borrowed).expect("写入必须成功");
    assert_eq!(first, second, "资产切片顺序不得影响归档字节");
    assert_eq!(
        first,
        write_project_container(&project, &history, &assets).expect("写入必须成功"),
        "借用形态的字节必须等于 BTreeMap 形态（键序是唯一权威顺序）"
    );
}

/// CAS 完整性：借用形态同样拒绝"字节与哈希不符"。
#[test]
fn borrowed_asset_writer_rejects_a_hash_mismatch() {
    let (project, history, _) = project_fixture();
    let claimed = AssetHash::of_bytes(b"claimed");
    let assets: Vec<(&AssetHash, &[u8])> = vec![(&claimed, b"actual".as_slice())];
    match write_project_container_borrowed(&project, &history, &assets) {
        Err(ContainerError::AssetHashMismatch { declared, actual }) => {
            assert_eq!(declared, claimed.to_string());
            assert_eq!(actual, AssetHash::of_bytes(b"actual").to_string());
        }
        other => panic!("期望 AssetHashMismatch，实际 {other:?}"),
    }
}

/// 同一条资产出现两次（哈希重复）必须拒绝：`BTreeMap` 形态**不可能**表达这种输入,
/// 因此这条判据只可能落在借用形态上。
#[test]
fn borrowed_asset_writer_rejects_duplicate_asset_hashes() {
    let (project, history, _) = project_fixture();
    let data = b"kick-bytes";
    let hash = AssetHash::of_bytes(data);
    let assets: Vec<(&AssetHash, &[u8])> = vec![(&hash, data.as_slice()), (&hash, data.as_slice())];
    match write_project_container_borrowed(&project, &history, &assets) {
        Err(ContainerError::DuplicateEntryName { name }) => {
            assert_eq!(name, asset_entry_name(&hash), "重复的条目名必须被点名");
        }
        other => panic!("期望 DuplicateEntryName，实际 {other:?}"),
    }
}

/// CAS 完整性：资产字节与条目名（哈希）不符必须拒绝。
#[test]
fn asset_hash_mismatch_is_rejected() {
    let (project, history, _) = project_fixture();
    let mut assets = BTreeMap::new();
    assets.insert(AssetHash::of_bytes(b"claimed"), b"actual".to_vec());
    match write_project_container(&project, &history, &assets) {
        Err(ContainerError::AssetHashMismatch { declared, actual }) => {
            assert_eq!(declared, AssetHash::of_bytes(b"claimed").to_string());
            assert_eq!(actual, AssetHash::of_bytes(b"actual").to_string());
        }
        other => panic!("期望 AssetHashMismatch，实际 {other:?}"),
    }
}

/// 读取侧同样校验 CAS：条目名与内容不符必须拒绝。
#[test]
fn read_project_container_verifies_asset_hashes() {
    let bytes = write_container(&[
        ContainerEntry::new(PROJECT_JSON_NAME, b"{}".to_vec()),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
        ContainerEntry::new(
            format!("{ASSETS_DIR}/{}", AssetHash::of_bytes(b"claimed")),
            b"tampered".to_vec(),
        ),
    ])
    .expect("写入必须成功");
    match read_project_container(&bytes, &ContainerLimits::default()) {
        Err(ContainerError::AssetHashMismatch { declared, actual }) => {
            assert_eq!(declared, AssetHash::of_bytes(b"claimed").to_string());
            assert_eq!(actual, AssetHash::of_bytes(b"tampered").to_string());
        }
        other => panic!("期望 AssetHashMismatch，实际 {other:?}"),
    }
}

/// 资产条目名必须是规范 SHA-256 文本。
#[test]
fn malformed_asset_entry_name_is_rejected() {
    let bytes = write_container(&[
        ContainerEntry::new(PROJECT_JSON_NAME, b"{}".to_vec()),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
        ContainerEntry::new("assets/NOT-A-HASH", b"x".to_vec()),
    ])
    .expect("写入必须成功");
    assert_eq!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::InvalidAssetName {
            name: "assets/NOT-A-HASH".into()
        })
    );
}

/// §5.3 之外的条目必须拒绝（避免"容器里塞任意文件"变成隐性后门）。
#[test]
fn foreign_entries_are_rejected_by_the_project_reader() {
    let bytes = write_container(&[
        ContainerEntry::new(PROJECT_JSON_NAME, b"{}".to_vec()),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
        ContainerEntry::new("notes.txt", b"hi".to_vec()),
    ])
    .expect("写入必须成功");
    assert_eq!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::UnexpectedContainerEntry {
            name: "notes.txt".into()
        })
    );
}

/// 缺少 `project.json`。
#[test]
fn missing_project_json_is_rejected() {
    let bytes = write_container(&[ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec())]).unwrap();
    assert_eq!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::MissingProjectJson)
    );
}

/// 缺少 `history.dag`（`project.json` 本身合法，因此必须是 `MissingHistoryDag`）。
#[test]
fn missing_history_dag_is_rejected() {
    let project_json = serde_json::to_vec(&YebanProjectV1::default()).expect("序列化工程");
    let bytes = write_container(&[ContainerEntry::new(PROJECT_JSON_NAME, project_json)]).unwrap();
    assert_eq!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::MissingHistoryDag)
    );
}

/// `project.json` 不是合法工程文档。
#[test]
fn invalid_project_json_is_rejected() {
    let bytes = write_container(&[
        ContainerEntry::new(PROJECT_JSON_NAME, b"{not json".to_vec()),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
    ])
    .unwrap();
    assert!(matches!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::InvalidProjectJson { .. })
    ));
}

/// `project.json` 可以反序列化，但违反模型不变量（非法 BPM）时，
/// 容器入口必须在返回 `ProjectArchive` 之前拒绝，而不是把非法工程交给 GUI。
#[test]
fn invalid_project_bpm_is_rejected_at_container_boundary() {
    let mut project_json = serde_json::to_value(YebanProjectV1::default()).expect("序列化默认工程");
    project_json["bpm"] = serde_json::Value::from(0.0);
    let bytes = write_container(&[
        ContainerEntry::new(
            PROJECT_JSON_NAME,
            serde_json::to_vec(&project_json).expect("序列化变异工程"),
        ),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
    ])
    .unwrap();
    match read_project_container(&bytes, &ContainerLimits::default()) {
        Err(ContainerError::SchemaRejected { detail }) => {
            assert!(
                detail.contains("bpm 0 out of range"),
                "拒绝原因必须包含模型原始错误，实际：{detail}"
            );
        }
        other => panic!("非法 BPM 必须在容器入口被 SchemaRejected 拒绝，实际：{other:?}"),
    }
}

/// 更新版本的工程必须拿到**专用**的版本过新裁决，而不是泛化 `SchemaRejected`。
/// 读全文入口与只读版本头预检必须给出同一个类型化原因（T-FIX-2002212）。
#[test]
fn newer_schema_version_gets_the_dedicated_version_error() {
    let project = YebanProjectV1 {
        schema_version: READER_SCHEMA_VERSION + 1,
        ..YebanProjectV1::default()
    };
    let bytes = write_project_container(&project, b"[]", &BTreeMap::new()).expect("写出容器");

    match read_project_container(&bytes, &ContainerLimits::default()) {
        Err(ContainerError::VersionTooNew {
            kind,
            required,
            supported,
            detail,
        }) => {
            assert_eq!(kind, VersionTooNewKind::SchemaTooNew);
            assert_eq!(required, READER_SCHEMA_VERSION + 1);
            assert_eq!(supported, READER_SCHEMA_VERSION);
            assert!(
                detail.contains("schema_version"),
                "诊断必须保留原始版本错误，实际：{detail}"
            );
        }
        other => panic!("更新版本工程必须报 VersionTooNew，实际：{other:?}"),
    }

    match read_project_document_header(&bytes, &ContainerLimits::default()) {
        Err(ContainerError::VersionTooNew {
            kind,
            required,
            supported,
            ..
        }) => {
            assert_eq!(kind, VersionTooNewKind::SchemaTooNew);
            assert_eq!(required, READER_SCHEMA_VERSION + 1);
            assert_eq!(supported, READER_SCHEMA_VERSION);
        }
        other => panic!("版本头预检必须报 VersionTooNew，实际：{other:?}"),
    }
}

/// `min_reader_version` 高于本读取器，同样必须报版本过新（而不是泛化拒绝）。
#[test]
fn newer_min_reader_version_gets_the_dedicated_version_error() {
    let project = YebanProjectV1 {
        min_reader_version: READER_SCHEMA_VERSION + 1,
        ..YebanProjectV1::default()
    };
    let bytes = write_project_container(&project, b"[]", &BTreeMap::new()).expect("写出容器");

    assert_eq!(
        read_project_container(&bytes, &ContainerLimits::default()),
        Err(ContainerError::VersionTooNew {
            kind: VersionTooNewKind::ReaderTooOld,
            required: READER_SCHEMA_VERSION + 1,
            supported: READER_SCHEMA_VERSION,
            detail: format!(
                "document requires reader >= {}, this reader is {}",
                READER_SCHEMA_VERSION + 1,
                READER_SCHEMA_VERSION
            ),
        })
    );
}

/// 两种版本原因必须拿到**不同**的 `kind`：`schema_version` 过新是"文件太新"，
/// `min_reader_version` 过高是"读取器太旧"（T-FIX-2002210）。只看 `required` /
/// `supported` 两侧数字分不出来 —— 两档的数字形状相同，UI 只能靠 `kind` 分流建议。
#[test]
fn version_rejection_kind_distinguishes_the_two_causes() {
    let too_new = YebanProjectV1 {
        schema_version: READER_SCHEMA_VERSION + 1,
        ..YebanProjectV1::default()
    };
    let too_new_bytes =
        write_project_container(&too_new, b"[]", &BTreeMap::new()).expect("写出容器");
    let old_reader = YebanProjectV1 {
        min_reader_version: READER_SCHEMA_VERSION + 1,
        ..YebanProjectV1::default()
    };
    let old_reader_bytes =
        write_project_container(&old_reader, b"[]", &BTreeMap::new()).expect("写出容器");

    let kind_of = |bytes: &[u8]| match read_project_container(bytes, &ContainerLimits::default()) {
        Err(ContainerError::VersionTooNew { kind, .. }) => kind,
        other => panic!("版本过新工程必须报 VersionTooNew，实际：{other:?}"),
    };
    assert_eq!(kind_of(&too_new_bytes), VersionTooNewKind::SchemaTooNew);
    assert_eq!(kind_of(&old_reader_bytes), VersionTooNewKind::ReaderTooOld);
    assert_ne!(kind_of(&too_new_bytes), kind_of(&old_reader_bytes));

    // 版本头预检（T-FIX-296）必须与全文入口给出同一个 kind。
    let header_kind_of =
        |bytes: &[u8]| match read_project_document_header(bytes, &ContainerLimits::default()) {
            Err(ContainerError::VersionTooNew { kind, .. }) => kind,
            other => panic!("版本头预检必须报 VersionTooNew，实际：{other:?}"),
        };
    assert_eq!(
        header_kind_of(&too_new_bytes),
        VersionTooNewKind::SchemaTooNew
    );
    assert_eq!(
        header_kind_of(&old_reader_bytes),
        VersionTooNewKind::ReaderTooOld
    );
}

/// 拍号分子为 0 同样属于模型不变量违例，必须走同一个容器入口拒绝面。
#[test]
fn invalid_project_time_signature_is_rejected_at_container_boundary() {
    let mut project_json = serde_json::to_value(YebanProjectV1::default()).expect("序列化默认工程");
    project_json["time_signature"]["numerator"] = serde_json::Value::from(0);
    let bytes = write_container(&[
        ContainerEntry::new(
            PROJECT_JSON_NAME,
            serde_json::to_vec(&project_json).expect("序列化变异工程"),
        ),
        ContainerEntry::new(HISTORY_DAG_NAME, b"[]".to_vec()),
    ])
    .unwrap();
    match read_project_container(&bytes, &ContainerLimits::default()) {
        Err(ContainerError::SchemaRejected { detail }) => {
            assert!(
                detail.contains("time signature numerator 0 out of range"),
                "拒绝原因必须包含模型原始错误，实际：{detail}"
            );
        }
        other => panic!("零拍号必须在容器入口被 SchemaRejected 拒绝，实际：{other:?}"),
    }
}

// ======================================================================
// 属性测试：随机条目的往返
// ======================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        max_shrink_iters: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// 随机条目集合的往返必须逐字节守恒，且两次写入必须相同。
    #[test]
    fn random_entries_round_trip_byte_exact(
        raw in prop::collection::vec((0usize..16, prop::collection::vec(any::<u8>(), 0..96)), 0..6)
    ) {
        let mut seen = std::collections::BTreeSet::new();
        let mut entries = Vec::new();
        for (index, data) in raw {
            let name = format!("e{index}");
            if seen.insert(name.clone()) {
                entries.push(ContainerEntry::new(name, data));
            }
        }

        let first = write_container(&entries).expect("写入必须成功");
        let second = write_container(&entries).expect("写入必须成功");
        prop_assert_eq!(&first, &second);

        let archive = read_container(&first, &ContainerLimits::default()).expect("读回必须成功");
        prop_assert_eq!(archive.entries(), entries.as_slice());
    }

    /// 借用形态对**任意输入顺序**都写出同一份字节（写出前按哈希升序）,
    /// 且读回的资产池与输入集合逐字节相同（同样按哈希升序）。
    #[test]
    fn borrowed_asset_writer_is_permutation_invariant(
        seeds in prop::collection::vec(any::<u64>(), 1..5)
    ) {
        let project = YebanProjectV1::default();
        let history = b"history".to_vec();
        let mut owned: Vec<(AssetHash, Vec<u8>)> = Vec::new();
        for seed in &seeds {
            let len = 1 + (seed % 64) as usize;
            let data = pseudo_random_bytes(len, *seed);
            let hash = AssetHash::of_bytes(&data);
            if owned.iter().any(|(existing, _)| existing == &hash) {
                continue;
            }
            owned.push((hash, data));
        }
        prop_assume!(!owned.is_empty());
        owned.sort_by(|left, right| left.0.cmp(&right.0));

        let reference: Vec<(&AssetHash, &[u8])> = owned
            .iter()
            .map(|(hash, data)| (hash, data.as_slice()))
            .collect();
        let baseline =
            write_project_container_borrowed(&project, &history, &reference).expect("写入必须成功");

        let mut rotated = reference.clone();
        if rotated.len() >= 2 {
            // 旋转 1 位在 `len >= 2` 时**一定**改变顺序（`% len` 会退化成恒等变换）。
            rotated.rotate_left(1);
        }
        let again =
            write_project_container_borrowed(&project, &history, &rotated).expect("写入必须成功");
        prop_assert_eq!(&baseline, &again);

        let archive =
            read_project_container(&baseline, &ContainerLimits::default()).expect("读回必须成功");
        prop_assert_eq!(archive.assets, owned);
    }
}

/// 提案段往返（T-FIX-43）：写出 → 读回逐字节守恒，且条目名与位置确定
/// （`project.json` / `history.dag` / `proposals.json` / `assets/…`）。
#[test]
fn project_container_with_proposals_round_trips() {
    let (project, history, assets) = project_fixture();
    let borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();
    // 提案段在本层是不解读的原始字节：内容口径归 `yeban-mcp`。
    let segment = br#"{"version":1,"proposals":[]}"#.to_vec();

    let first = write_project_container_with_proposals_borrowed(
        &project,
        &history,
        &borrowed,
        &[],
        Some(&segment),
    )
    .expect("写入必须成功");
    let second = write_project_container_with_proposals_borrowed(
        &project,
        &history,
        &borrowed,
        &[],
        Some(&segment),
    )
    .expect("写入必须成功");
    assert_eq!(
        first, second,
        "同一输入两次写入必须逐字节相同 [ARCH-DET-001]"
    );

    let raw = read_container(&first, &ContainerLimits::default()).expect("读回必须成功");
    let names: Vec<&str> = raw.names().collect();
    assert_eq!(
        names[0..3],
        [PROJECT_JSON_NAME, HISTORY_DAG_NAME, PROPOSALS_JSON_NAME],
        "提案段必须紧随 history.dag: {names:?}"
    );

    let archive =
        read_project_container(&first, &ContainerLimits::default()).expect("读回必须成功");
    assert_eq!(
        archive.proposals.as_deref(),
        Some(segment.as_slice()),
        "提案段读回必须逐字节守恒"
    );
    assert_eq!(archive.project, project);
    assert_eq!(archive.history_dag, history);
}

/// 无提案段时的兼容口径（T-FIX-43）：新写入口给 `None` ⇒ 与旧写入口逐字节
/// 相同；读回 `proposals` 为 `None`（旧工程 / 无未合并提案 ⇒ 空提案集）。
#[test]
fn project_container_without_proposals_matches_the_legacy_bytes() {
    let (project, history, assets) = project_fixture();
    let borrowed: Vec<(&AssetHash, &[u8])> = assets
        .iter()
        .map(|(hash, data)| (hash, data.as_slice()))
        .collect();

    let legacy = write_project_container_with_presets_borrowed(&project, &history, &borrowed, &[])
        .expect("写入必须成功");
    let extended =
        write_project_container_with_proposals_borrowed(&project, &history, &borrowed, &[], None)
            .expect("写入必须成功");
    assert_eq!(legacy, extended, "proposals=None 时不得改变落盘字节");

    let raw = read_container(&extended, &ContainerLimits::default()).expect("读回必须成功");
    let names: Vec<&str> = raw.names().collect();
    // R111 形态②：先钉住集合非空，后面的 `.any` 才不是空集真空。
    assert!(!names.is_empty(), "容器至少应有一个条目");
    assert!(
        !names.contains(&PROPOSALS_JSON_NAME),
        "无提案段时容器里不得出现 proposals.json"
    );
    let archive =
        read_project_container(&extended, &ContainerLimits::default()).expect("读回必须成功");
    assert!(archive.proposals.is_none());
}
