// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! T-FIX-555：窄窗（1024x900）走带栏必须有可达的节拍器开关入口。
//! Red-first: before the fix the narrow node does not exist.

#![allow(unused)]

use std::path::PathBuf;

const NARROW_ID: &str = "transport-metronome-narrow-button";
const WIDE_ID: &str = "transport-metronome-button";

#[test]
fn contract_t555_narrow_entry_shares_host_path_and_state_channels() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/transport.slint");
    let src = std::fs::read_to_string(&path).expect("读 transport.slint");
    let narrow = src
        .find("accessible-id: \"transport-metronome-narrow-button\"")
        .expect("必须有窄档入口");
    let start = src[..narrow]
        .rfind("    // ⭐ T-FIX-555")
        .unwrap_or(narrow.saturating_sub(1600));
    let end = src[narrow..]
        .find("        narrow_metronome_area := TouchArea")
        .map(|e| narrow + e + 400)
        .unwrap_or(src.len());
    let block = &src[start..end.min(src.len())];
    assert!(block.contains("visible: root.width < 1120px"), "窄档门控");
    assert!(
        block.contains("root.toggle-metronome()"),
        "与宽档同一宿主落点"
    );
    assert!(
        block.contains("accessible-checked: root.metronome-on"),
        "同一状态读数"
    );
    assert!(
        block.contains("accessible-checkable: true"),
        "屏读两态不回退"
    );
    assert!(
        block.contains("border-width: root.metronome-on ? 1px : 0px"),
        "第二通道外框"
    );
    assert!(
        block.contains("visible: root.metronome-on;"),
        "第二通道指示灯"
    );
    assert!(
        !block.contains("metronome-on =") && !block.contains("set_metronome"),
        "窄档入口不得自造写者"
    );
}
