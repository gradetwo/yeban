//! ⭐ T-FIX-1928：官方 nightly/release 默认档不含 `midi-input` 时，必须**处处明示**，
//! 而不是等外部 Agent 调 `yeban_midi_input_probe` 才吃一个没有解释的 CONFLICT。
//!
//! 本判据钉两处口径，任何一处回退都会变红：
//! - 打包内的 `BUILD-INFO.txt`：nightly.yml / release.yml 都真的写这一行；
//! - MCP 工具描述：摘要里点名“官方 nightly/release 默认档不含”与自行构建开关；
//! - 默认档探针：`midiInputFeatureDisabled` 的 message/hint 点名官方档（活 UI 今天没有物理 MIDI 入口，
//!   不能拿 `module_actions.slint` 这份死文件冒充 UI 口径）。

#[cfg(not(feature = "midi-input"))]
use serde_json::json;
#[cfg(not(feature = "midi-input"))]
use yeban_mcp::domain::error::Fault;
#[cfg(not(feature = "midi-input"))]
use yeban_mcp::domain::midi_input::{PROBE_DEFAULT_SECONDS, ProbeRequest, plan};
#[cfg(not(feature = "midi-input"))]
use yeban_mcp::tools::ErrorCode;
use yeban_mcp::tools::tool_by_spec_id;

fn workspace_file(rel: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("读 {rel} 失败: {error}"))
}

#[test]
fn official_builds_declare_midi_input_is_not_compiled() {
    for workflow in [
        ".github/workflows/nightly.yml",
        ".github/workflows/release.yml",
    ] {
        let text = workspace_file(workflow);
        assert!(
            text.contains("midi-input: 未编译"),
            "{workflow} 的 BUILD-INFO 必须逐字写明 midi-input 未编译"
        );
        assert!(
            text.contains("midiInputFeatureDisabled"),
            "{workflow} 的 BUILD-INFO 必须给探针的机器可读原因"
        );
        assert!(
            text.contains("官方 nightly/release 默认档"),
            "{workflow} 必须点名官方发行档，而不是只说“本构建”"
        );
    }

    let spec = tool_by_spec_id("MCP-TOOL-EXT-MIDI-INPUT").expect("工具必须注册");
    assert!(
        spec.summary.contains("官方 nightly/release 默认档不含"),
        "工具摘要必须让外部 Agent 在调用前就知道能力缺失: {}",
        spec.summary
    );
    assert!(
        spec.summary.contains("--features midi-input"),
        "工具摘要必须给出自行构建的可行出口: {}",
        spec.summary
    );
}

#[cfg(not(feature = "midi-input"))]
#[test]
fn disabled_probe_names_the_official_default_builds() {
    let error = plan(&ProbeRequest {
        port: None,
        seconds: PROBE_DEFAULT_SECONDS,
    })
    .expect_err("默认档必须结构化不可用，而不是假装 0 事件");
    match error {
        Fault::Domain {
            code,
            message,
            data,
        } => {
            assert_eq!(code, ErrorCode::Conflict);
            assert!(
                message.contains("官方 nightly/release 默认档同样不含"),
                "默认档 message 必须点名官方档: {message}"
            );
            let data = data.expect("必须有结构化 reason");
            assert_eq!(data["reason"], json!("midiInputFeatureDisabled"));
            assert_eq!(data["feature"], json!("midi-input"));
            assert!(
                data["hint"]
                    .as_str()
                    .is_some_and(|hint| hint.contains("ADR-0006 D5")),
                "hint 必须给出裁决依据: {data}"
            );
        }
        other => panic!("必须是领域错误，不是实现错误: {other:?}"),
    }
}
