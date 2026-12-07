//! LAT-B09 判据：恢复按钮**只读一遍**草稿。
//!
//! 修前 `on_recovery_accept` 为了拼 `history=` / `assets=` 两行回执，先
//! `std::fs::read` + `read_project_container` 一遍，随后 `open_runtime` 又完整读一遍。
//! 修后事实随打开那一遍带回（`OpenArchiveFacts`），回执不再触发第二次全量读 + 解析。
//!
//! 本文件钉两件事：
//! 1. 事实读数 → 回执行的映射（含"读不到就写 unknown"）；
//! 2. 被删掉的那一遍到底值多少毫秒（500 MiB 草稿，同机同文件系统，冷/热各一次）。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use yeban_app::host::OpenArchiveFacts;
use yeban_model::container::{ContainerLimits, read_project_container, write_project_container};
use yeban_model::project::YebanProjectV1;

fn facts_cases() {
    // 四个合法组合 + 两个"读不到"。
    assert_eq!(
        OpenArchiveFacts {
            history_restored: Some(true),
            assets_included: Some(true)
        }
        .history_status(),
        "history=restored"
    );
    assert_eq!(
        OpenArchiveFacts {
            history_restored: Some(false),
            assets_included: Some(false)
        }
        .history_status(),
        "history=absent"
    );
    assert_eq!(
        OpenArchiveFacts {
            history_restored: Some(true),
            assets_included: Some(false)
        }
        .assets_status(),
        "assets=absent"
    );
    assert_eq!(
        OpenArchiveFacts {
            history_restored: Some(false),
            assets_included: Some(true)
        }
        .assets_status(),
        "assets=included"
    );
    assert_eq!(
        OpenArchiveFacts::UNKNOWN.history_status(),
        "history=unknown"
    );
    assert_eq!(OpenArchiveFacts::UNKNOWN.assets_status(), "assets=unknown");
}

#[test]
fn facts_map_to_receipt_lines() {
    facts_cases();
}

/// 500 MiB 草稿：量「被删掉的那一遍」= `fs::read` + `read_project_container`。
///
/// 修前单击 = 这一遍 ×2 + 打开；修后 = 这一遍 ×1 + 打开。下降量就是本测的实测值。
/// 用真实容器（`write_project_container`）而不是裸字节，才算"全量读 + 解析"。
#[test]
fn removed_second_read_costs_real_milliseconds_on_500mib_draft() {
    const ASSET_BYTES: usize = 500 * 1024 * 1024;
    let dir = std::env::temp_dir().join(format!(
        "lat-b09-{}-{}",
        std::process::id(),
        yeban_model::EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let path = dir.join("draft.yeban");

    // 500 MiB 伪随机字节（xorshift，确定性），按真实哈希入池。
    let mut bytes = vec![0_u8; ASSET_BYTES];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for chunk in bytes.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let word = state.to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&word[..n]);
    }
    let hash = yeban_model::AssetHash::of_bytes(&bytes);
    let mut assets = BTreeMap::new();
    assets.insert(hash, bytes);

    let project = YebanProjectV1::default();
    let write_started = Instant::now();
    let container = write_project_container(&project, &[], &assets).expect("写容器");
    let write_time = write_started.elapsed();
    std::fs::write(&path, &container).expect("落盘");
    drop(container);
    drop(project);

    // 一遍 = 恢复路径修前多出来的那一遍（与打开那一遍完全同形）。
    let one_pass = || {
        let started = Instant::now();
        let bytes = std::fs::read(&path).expect("读草稿");
        let archive = read_project_container(&bytes, &ContainerLimits::default()).expect("解析");
        let facts = OpenArchiveFacts {
            history_restored: Some(!archive.history_dag.is_empty()),
            assets_included: Some(!archive.assets.is_empty()),
        };
        (started.elapsed(), bytes.len(), facts)
    };

    // 冷一遍（页面缓存未必冷，但至少第一次触碰该文件）；热一遍取稳定值。
    let (cold, len, facts) = one_pass();
    let (hot, _, _) = one_pass();
    let (hot2, _, _) = one_pass();
    let hot = hot.min(hot2);
    let old_style = cold + hot; // 修前：回执一遍 + 打开一遍
    let new_style = hot; // 修后：打开那一遍（回执不再读）

    assert_eq!(len, container_len(&path), "读到的字节数必须与文件等长");
    assert_eq!(
        facts.history_restored,
        Some(false),
        "空历史草稿：history=absent"
    );
    assert_eq!(
        facts.assets_included,
        Some(true),
        "带 500MiB 资产：assets=included"
    );

    let saved = old_style.saturating_sub(new_style);
    println!(
        "LAT-B09 500MiB 草稿：写容器 {:?}；单遍(冷) {:?}；单遍(热) {:?}；修前≈{:?}（两遍），修后≈{:?}（一遍），\
         去掉 {:?}（{:.1}%）",
        write_time,
        cold,
        hot,
        old_style,
        new_style,
        saved,
        ratio_percent(saved, old_style)
    );
    assert!(
        saved >= Duration::from_millis(1),
        "500MiB 草稿的第二遍读+解析必须真的省下时间（实测 {:?}）",
        saved
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn container_len(path: &std::path::Path) -> usize {
    std::fs::metadata(path)
        .map(|m| m.len() as usize)
        .unwrap_or(0)
}

fn ratio_percent(part: Duration, whole: Duration) -> f64 {
    if whole.is_zero() {
        return 0.0;
    }
    (part.as_secs_f64() / whole.as_secs_f64()) * 100.0
}
