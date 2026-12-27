//! 回归判据：yeban_load_sfz 同 idempotencyKey 同实参重放必须回 `replayed:true`
//! 信封（不得再次全量回传 regionDetails 而漏掉重放标记）。

use std::path::PathBuf;

use yeban_mcp::Dispatcher;
use yeban_mcp::security::Channel;
use yeban_mcp::security::{BearerToken, RunMode, ScopeSet};

fn write_wav(path: &std::path::Path) {
    let samples: [i16; 64] = [0; 64];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write wav");
}

#[test]
fn load_sfz_same_idempotency_key_replays_envelope() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-sfz-replay-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let wav = dir.join("tone.wav");
    write_wav(&wav);
    let sfz = dir.join("test.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=tone.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write sfz");

    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(0);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-sfz-replay/demo.yeban"),
            yeban_model::samples::filled_project(),
            false,
        )
        .expect("open in-memory");

    let call = |id: &str| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "yeban_load_sfz",
                "arguments": {
                    "path": sfz.display().to_string(),
                    "idempotencyKey": "sfz-replay-key"
                }
            }
        })
        .to_string()
    };

    let first = dispatcher
        .handle_line(Channel::Http, Some(&authorization), &call("first"))
        .response
        .expect("first response")
        .result
        .expect("first result");
    assert_eq!(
        first.get("status").and_then(|v| v.as_str()),
        Some("success"),
        "首次 load_sfz 必须成功: {first}"
    );
    let first_data = first.get("data").cloned().unwrap_or_default();

    let second = dispatcher
        .handle_line(Channel::Http, Some(&authorization), &call("second"))
        .response
        .expect("second response")
        .result
        .expect("second result");
    assert_eq!(dispatcher.replayed(), 1, "第二次必须命中幂等缓存");
    assert_eq!(
        second.get("replayed"),
        Some(&serde_json::Value::Bool(true)),
        "第二次必须返回重放信封而不是裸 ToolResponse: {second}"
    );
    assert_eq!(
        second.get("replayed"),
        Some(&serde_json::Value::Bool(true)),
        "第二次必须标记 replayed: true: {second}"
    );
    assert_eq!(
        second.get("status"),
        first.get("status"),
        "重放信封必须与首次 status 同形"
    );
    assert_eq!(
        second.get("content"),
        first.get("content"),
        "重放信封必须与首次 content 同形"
    );
    let second_data = second
        .get("data")
        .and_then(|v| v.as_object())
        .expect("重放的顶层 data 必须保留对象形状");
    for (k, v) in first_data.as_object().expect("first data obj") {
        assert_eq!(second_data.get(k), Some(v), "重放 data.{k} 必须与首次一致");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
