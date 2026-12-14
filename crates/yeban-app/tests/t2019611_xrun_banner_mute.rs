//! T-FIX-2019611 (2019548 P7): the xrun recording-risk banner can be
//! ignored for the session. Pins the dismiss wiring end to end
//! (transport bar button -> MainWindow callback -> RecordControl mute
//! anchor), the re-remind policy living in `record_quality`, and the
//! two new msgids registered in all eight PO files. The count itself
//! keeps accumulating and stays on the audio status line; only the
//! banner is muted.

use std::fs;
use std::path::PathBuf;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    // Windows checkouts may carry CRLF; normalise so multi-line anchors match.
    fs::read_to_string(manifest().join(rel))
        .unwrap_or_else(|_| panic!("{rel} must be readable"))
        .replace("\r\n", "\n")
}

#[test]
fn dismiss_button_is_wired_through_to_record_control() {
    let transport = read("ui/transport_bar.slint");
    assert!(
        transport.contains("accessible-id: \"transport-record-risk-warning-dismiss\""),
        "banner must carry a stable dismiss element id"
    );
    assert!(
        transport.contains("callback dismiss-record-risk-warning();"),
        "transport bar must declare the dismiss callback"
    );
    let app = read("ui/app.slint");
    assert!(
        app.contains("callback dismiss-record-risk-warning();"),
        "MainWindow must declare the dismiss callback"
    );
    assert!(
        app.contains("dismiss-record-risk-warning => { root.dismiss-record-risk-warning(); }"),
        "MainWindow must forward the transport dismiss callback"
    );
    let host = read("src/host/devices_transport.rs");
    assert!(
        host.contains("ui.on_dismiss_record_risk_warning"),
        "RecordControl wiring must register the dismiss handler"
    );
    assert!(
        host.contains("record_risk_xrun_muted_at"),
        "mute anchor must live in RecordControl session state"
    );
    assert!(
        read("src/elements.rs").contains("\"transport-record-risk-warning-dismiss\""),
        "dismiss button must be registered in the element census"
    );
}

#[test]
fn mute_policy_and_count_visibility_are_pinned() {
    let quality = read("src/record_quality.rs");
    assert!(
        quality.contains("pub fn xrun_banner_muted"),
        "re-remind policy must stay a pure function in record_quality"
    );
    assert!(
        quality.contains("saturating_mul(2)") && quality.contains("saturating_add(100)"),
        "re-remind at double the muted count and at least +100"
    );
    let host = read("src/host/devices_transport.rs");
    assert!(
        host.contains("cumulative_xrun: if xrun_muted { 0 } else { cumulative_xrun }"),
        "muting must suppress only the xrun banner, other risks still surface"
    );
}

#[test]
fn dismiss_copy_is_registered_in_all_po_files() {
    for lang in [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        assert!(
            po.contains("msgid \"忽略\"\nmsgstr \""),
            "{lang} PO must register the dismiss label"
        );
        assert!(
            po.contains("msgid \"忽略录音风险提示（本会话）\"\nmsgstr \""),
            "{lang} PO must register the dismiss accessible label"
        );
    }
}
