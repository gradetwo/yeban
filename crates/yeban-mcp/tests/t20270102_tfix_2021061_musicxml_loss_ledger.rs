//! T-FIX-2021061 (ISS-MYBWMYVW-A9A530): MusicXML import receipts must name
//! every counted loss in `data.losses` (including container elements such as
//! `midi-instrument`, and `clef`/`key`) and reconcile `lossTotal` with the
//! named MIDI, lyric, ignored-element and unsupported-element detail.

use std::path::PathBuf;

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall")
}

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let plan = domain::plan(domain, &call(name, args)).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    let value = resp.to_value();
    assert_eq!(value["status"], json!("success"), "{name} failed: {value}");
    value["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2021061-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn import_musicxml(tag: &str, body: &str) -> Value {
    let dir = scratch_dir(tag);
    let mut domain = Domain::new();
    domain.set_now_ms(0);
    run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": dir.join("proj.yeban").to_string_lossy(), "create": true }),
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<score-partwise version="4.0">{body}</score-partwise>"#
    );
    let path = dir.join(format!("{tag}.musicxml"));
    std::fs::write(&path, xml).expect("write musicxml");
    let data = run_tool(
        &mut domain,
        "yeban_import_musicxml",
        json!({ "path": path.to_string_lossy() }),
    );
    let _ = std::fs::remove_dir_all(dir);
    data
}

fn map_sum(value: &Value) -> u64 {
    value
        .as_object()
        .expect("counter map")
        .values()
        .map(|count| count.as_u64().expect("count"))
        .sum()
}

fn assert_named_ledger_reconciles(data: &Value) {
    let losses = data["losses"].as_object().expect("losses object");
    let loss_total = data["lossTotal"].as_u64().expect("lossTotal");
    assert_eq!(
        losses["loss_total"].as_u64(),
        Some(loss_total),
        "losses.loss_total must equal top-level lossTotal: {data}"
    );
    let midi_loss_total = losses["midi_loss_total"].as_u64().expect("midi_loss_total");
    let lyrics_dropped = losses["lyrics_dropped"].as_u64().expect("lyrics_dropped");
    let ignored_sum = map_sum(&losses["ignored_elements"]);
    let unsupported_sum = map_sum(&losses["unsupported_elements"]);
    assert_eq!(
        midi_loss_total + lyrics_dropped + ignored_sum + unsupported_sum,
        loss_total,
        "lossTotal must reconcile with named losses detail: {data}"
    );
    assert_eq!(
        losses["ignored_elements"], data["ignoredElements"],
        "losses ledger must carry ignored element names: {data}"
    );
    assert_eq!(
        losses["unsupported_elements"], data["unsupportedElements"],
        "losses ledger must carry unsupported element names: {data}"
    );
    let warning = data["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .find(|warning| warning["code"] == json!("musicxmlImportLosses"))
        .expect("musicxmlImportLosses warning");
    assert_eq!(warning["lossTotal"], json!(loss_total));
}

#[test]
fn midi_instrument_container_is_named_in_loss_ledger() {
    let data = import_musicxml(
        "midi-instrument",
        r#"<part-list><score-part id="P1"><part-name>Piano</part-name>
        <midi-device id="P1-I1">1</midi-device>
        <midi-instrument id="P1-I1"><midi-channel>1</midi-channel><midi-program>1</midi-program></midi-instrument>
        </score-part></part-list>
        <part id="P1"><measure number="1"><attributes><divisions>1</divisions></attributes>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note></measure></part>"#,
    );
    let unsupported = data["losses"]["unsupported_elements"]
        .as_object()
        .expect("named unsupported ledger");
    for name in [
        "midi-device",
        "midi-instrument",
        "midi-channel",
        "midi-program",
    ] {
        assert_eq!(
            unsupported.get(name),
            Some(&json!(1)),
            "missing {name}: {data}"
        );
    }
    assert_named_ledger_reconciles(&data);
}

#[test]
fn clef_is_named_in_loss_ledger() {
    let data = import_musicxml(
        "clef",
        r#"<part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
        <part id="P1"><measure number="1"><attributes><divisions>1</divisions>
        <clef><sign>G</sign><line>2</line></clef></attributes>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note></measure></part>"#,
    );
    assert_eq!(
        data["losses"]["unsupported_elements"]["clef"],
        json!(1),
        "clef count must be named: {data}"
    );
    assert_eq!(data["losses"]["ignored_elements"]["sign"], json!(1));
    assert_eq!(data["losses"]["ignored_elements"]["line"], json!(1));
    assert_named_ledger_reconciles(&data);
}

#[test]
fn key_is_named_in_loss_ledger() {
    let data = import_musicxml(
        "key",
        r#"<part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>
        <part id="P1"><measure number="1"><attributes><divisions>1</divisions>
        <key><fifths>0</fifths></key></attributes>
        <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration></note></measure></part>"#,
    );
    assert_eq!(
        data["losses"]["unsupported_elements"]["key"],
        json!(1),
        "key count must be named: {data}"
    );
    assert_eq!(data["losses"]["ignored_elements"]["fifths"], json!(1));
    assert_named_ledger_reconciles(&data);
}
