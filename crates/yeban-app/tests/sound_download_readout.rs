//! 音源下载读数回归（T-FIX-2016041，源 issue ISS-MXFP3GQK-235C7F）：
//!
//! 缺口（活尖端实测）：`format_pack_download_readout` 从不给 ETA——总量与速率
//! 都已知时也只有百分比 / 已下 / 速率；且目录里 git 形内置音源的解压后总量
//! （如 freepats-electric-bass-yr 的 6.0 MiB）会被初始读数当成下载总量，
//! 下载中途一旦拿到真实总量就翻回「总量未知」，百分比也随之消失。
//! 本文件钉住：ETA 只在总量与速率都已知时出现；解压后总量不是下载总量。

use yeban_app::sound_library::{
    CatalogPack, download_percent, format_eta_remaining, format_pack_download_readout,
};

/// 目录里的 git 形内置包：无上游 SHA-256、走 GitHub commit 归档直链，
/// `size_bytes` 是登记表的解压后总量（freepats-electric-bass-yr：6,277,261）。
fn git_form_pack() -> CatalogPack {
    CatalogPack {
        id: "freepats-electric-bass-yr".to_owned(),
        name: "FreePats Electric Bass Guitar YR".to_owned(),
        description: String::new(),
        version: String::new(),
        size_bytes: 6_277_261,
        file_count: Some(1),
        sha256: String::new(),
        url: "https://github.com/freepats/electric-bass-YR/archive/8dcb7ea9116f417273ef8c030d15e7b3aa654301.zip"
            .to_owned(),
    }
}

/// 目录里的普通包：`sizeBytes` 是归档字节数，带上游 SHA-256。
fn catalog_pack() -> CatalogPack {
    CatalogPack {
        id: "some-pack".to_owned(),
        name: "Some Pack".to_owned(),
        description: String::new(),
        version: "1.0".to_owned(),
        size_bytes: 67_108_864,
        file_count: Some(1),
        sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
        url: "https://example.invalid/some-pack.zip".to_owned(),
    }
}

/// 总量与速率都已知 → 读数含百分比、总量与 ETA；速率 1 MiB/s 时剩余 5 秒。
#[test]
fn eta_shown_when_total_and_rate_known() {
    let done = 1_048_576u64;
    let total = 6_291_456u64;
    let rate = 1_048_576u64;
    let readout = format_pack_download_readout(
        Some((1, 1)),
        "FreePats Electric Bass Guitar YR",
        Some(0),
        download_percent(done, Some(total)),
        done,
        Some(total),
        Some(rate),
    );
    assert!(readout.contains("16%"), "读数应含百分比：{readout}");
    assert!(
        readout.contains("已下 1.0 MiB / 6.0 MiB"),
        "读数应含总量：{readout}"
    );
    assert!(readout.contains("1.0 MiB/s"), "读数应含速率：{readout}");
    assert!(readout.contains("剩余约 5 秒"), "读数应含 ETA：{readout}");
}

/// 剩余 120 秒 → 分钟口径；剩余 3600 秒 → 小时口径。
#[test]
fn eta_minutes_and_hours() {
    assert_eq!(
        format_eta_remaining(0, 120 * 1024, 1024).as_deref(),
        Some("剩余约 2 分 0 秒")
    );
    assert_eq!(
        format_eta_remaining(0, 3600 * 1024, 1024).as_deref(),
        Some("剩余约 1 小时 0 分")
    );
}

/// 总量未知 → 无 ETA、无百分比，保留「总量未知」，速率照常显示。
#[test]
fn eta_absent_when_total_unknown() {
    let readout = format_pack_download_readout(
        Some((1, 1)),
        "FreePats Electric Bass Guitar YR",
        Some(0),
        download_percent(1_048_576, None),
        1_048_576,
        None,
        Some(1_048_576),
    );
    assert!(
        readout.contains("总量未知"),
        "总量未知时应如实写：{readout}"
    );
    assert!(!readout.contains('%'), "总量未知时不应有百分比：{readout}");
    assert!(
        !readout.contains("剩余"),
        "总量未知时不应编造 ETA：{readout}"
    );
}

/// 无速率 → 无 ETA；已下完 → 无 ETA（但百分比为 100%）。
#[test]
fn eta_absent_without_rate_or_when_done() {
    assert_eq!(format_eta_remaining(1_048_576, 6_291_456, 0), None);
    assert_eq!(format_eta_remaining(6_291_456, 6_291_456, 1_048_576), None);
    let readout = format_pack_download_readout(
        None,
        "Some Pack",
        None,
        download_percent(6_291_456, Some(6_291_456)),
        6_291_456,
        Some(6_291_456),
        Some(1_048_576),
    );
    assert!(readout.contains("100%"), "下完应为 100%：{readout}");
    assert!(!readout.contains("剩余"), "下完不应再有 ETA：{readout}");
}

/// git 形内置包的 `size_bytes` 是解压后总量 → 不是下载总量。
#[test]
fn unpacked_total_is_not_download_total() {
    let pack = git_form_pack();
    assert!(pack.is_unpacked_total());
    assert_eq!(pack.archive_size_bytes(), None);
}

/// 目录普通包的 `sizeBytes` 是归档字节数 → 就是下载总量；0 则未知。
#[test]
fn catalog_archive_size_is_download_total() {
    let pack = catalog_pack();
    assert!(!pack.is_unpacked_total());
    assert_eq!(pack.archive_size_bytes(), Some(67_108_864));
    let mut zero = catalog_pack();
    zero.size_bytes = 0;
    assert_eq!(zero.archive_size_bytes(), None);
}
