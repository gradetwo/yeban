// @ui-declaration-guard: 本文件含声明面契约判据（导出错误枚举到错误码的静态穷尽映射），行为面由同文件运行时对照测试覆盖；声明判据以 declares_ 命名。
//! T-FIX-1147：GUI 导出失败码与 MCP 冻结错误码同词汇，且映射穷尽。
//!
//! ① 源码完整性：五个导出错误 enum 的每个变体都在 `code()` 的穷尽 match 里
//!    显式出现（新增变体未映射 ⇒ 红）；
//! ② 运行时：构造的失败返回与 `yeban_mcp::tools::ErrorCode` 相同的字符串。
//! 红对照：删掉某条 `code()` match 臂后 ① 变红。

use std::path::PathBuf;

use yeban_app::export_failure_code::{UNMAPPED_EXPORT_CODE, save_error_code};
use yeban_app::export_logic::LogicExportError;
use yeban_app::export_midi::MidiExportError;
use yeban_app::export_wav::WavExportError;
use yeban_app::save::SaveError;
use yeban_mcp::tools::ErrorCode;

const ENUMS: &[(&str, &str)] = &[
    ("crates/yeban-app/src/export_midi.rs", "MidiExportError"),
    ("crates/yeban-app/src/export_wav.rs", "WavExportError"),
    ("crates/yeban-app/src/export_logic.rs", "LogicExportError"),
    ("crates/yeban-app/src/export_als.rs", "AlsExportError"),
    ("crates/yeban-app/src/export_stems.rs", "ExportStemsError"),
];

fn variant_names(src: &str, enum_name: &str) -> Vec<String> {
    let start = src
        .find(&format!("pub enum {enum_name} {{"))
        .unwrap_or_else(|| panic!("找不到 enum {enum_name}"));
    let tail = &src[start..];
    let end = tail.find("\n}").expect("enum 结束");
    let body = &tail[..end];
    body.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let name: String = trimmed
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                Some(name)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn declares_every_export_error_variant_has_an_explicit_code_mapping() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, enum_name) in ENUMS {
        let src = std::fs::read_to_string(root.join(file)).expect("源码可读");
        let variants = variant_names(&src, enum_name);
        assert!(!variants.is_empty(), "{enum_name} 没有变体");
        let impl_block = format!("impl {enum_name} {{");
        let start = src
            .find(&impl_block)
            .unwrap_or_else(|| panic!("{enum_name} 缺 code() impl"));
        let end = src[start..]
            .find("\n}")
            .map(|offset| start + offset)
            .expect("code() 块结束");
        let mapping = &src[start..end];
        assert!(!mapping.contains("=> _"), "{enum_name} 不得用通配兜底");
        for variant in variants {
            assert!(
                mapping.contains(&format!("Self::{variant}")),
                "{enum_name}::{variant} 未在 code() 里显式映射"
            );
        }
    }
}

#[test]
fn gui_codes_match_the_mcp_frozen_catalog() {
    let io_error = SaveError::Io {
        path: PathBuf::from("/tmp/x"),
        action: "刷盘",
        source: std::io::Error::other("注入"),
    };
    assert_eq!(save_error_code(&io_error), ErrorCode::IoError.as_str());
    assert_eq!(
        save_error_code(&SaveError::TargetExists {
            path: PathBuf::from("/tmp/x")
        }),
        ErrorCode::Conflict.as_str()
    );
    assert_eq!(
        MidiExportError::Save(io_error).code(),
        ErrorCode::IoError.as_str()
    );
    assert_eq!(
        MidiExportError::TargetExists {
            path: PathBuf::from("/tmp/x")
        }
        .code(),
        ErrorCode::Conflict.as_str()
    );
    assert_eq!(
        WavExportError::Render("图不自洽".to_owned()).code(),
        ErrorCode::RenderFailed.as_str()
    );
    assert_eq!(
        LogicExportError::Directory {
            path: PathBuf::from("/tmp/x"),
            source: std::io::Error::other("注入"),
        }
        .code(),
        ErrorCode::IoError.as_str()
    );
    assert_eq!(UNMAPPED_EXPORT_CODE, "INTERNAL_ERROR");
    // 取消不是失败：GUI 走 `outcome=cancelled` 专用回执，code() 这一臂只为穷尽性；
    // 它返回兜底码而不是伪装成某个具体失败（见 `export_wav.rs` 的注释）。
    assert_eq!(WavExportError::Cancelled.code(), UNMAPPED_EXPORT_CODE);
}
