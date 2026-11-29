//! stdio 传输：逐行 JSON-RPC（形态 B，[ROAD-M4-002] 的同款形状）。
//!
//! 契约与 `yeban-mcp::transport::stdio` **完全一致**（本文件是同一套语义的第二份实现，
//! 因为分发器类型不同）：
//!
//! - 标准输入上一行一个 JSON-RPC 2.0 请求，标准输出上一行一个响应；
//! - 空行被跳过（不产生输出，也不报错）；
//! - 非法 JSON 产生一行 `id = null` 的解析错误 —— **不静默丢弃**，
//!   否则批处理调用方会以为"这一行被接受了"；
//! - notification（没有 `id` 键）按规范**不产生任何输出**；
//! - 单行输入有 1 MiB 字节上限（与 `yeban-mcp` 的 [`yeban_mcp::transport::stdio::MAX_LINE_BYTES`]
//!   同一口径）；超限行丢弃到下一个换行并返回一行 `id = null` 的 `-32700`
//!   协议错误，**不**无界分配、**不**回显原始字节；
//! - 非 UTF-8 行只影响当前行：返回 `-32700` 后继续处理后续合法行；
//! - 每一行响应写完立刻 flush（下游 `read_line` 才能及时拿到）。
//!
//! ## 鉴权
//!
//! stdio 上"没有 HTTP 头"被 `AuthContext::from_headers` 解释为
//! `Credential::LocalProcess`：**能往本进程写 stdin 就是能力边界**。
//! 若调用方**带了** `Authorization`（例如从 shell 里手工喂一行），它会被照常校验。
//! 注意：`LocalProcess` 只解决"凭据"，**不**解决 scope —— `ui:inject` 在生产模式下
//! 依然在这一层之上被硬拒（见 [`crate::service`]）。

use std::io::{Read, Write};

use yeban_mcp::jsonrpc::{ErrorObject, Id, Response};
use yeban_mcp::security::Channel;
pub use yeban_mcp::transport::stdio::MAX_LINE_BYTES;
use yeban_mcp::transport::stdio::{Frame, LineFramer};

use crate::service::UiService;

/// 一次批处理的统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServeReport {
    /// 读到的非空行数。
    pub lines_read: usize,
    /// 写出的响应行数。
    pub responses_written: usize,
    /// 跳过的空行数。
    pub blank_lines_skipped: usize,
    /// 因超过 1 MiB 上限被丢弃的行数。每行仍产生一条 `-32700` 协议错误响应。
    pub oversized_lines_skipped: usize,
    /// 非 UTF-8 的行数。每行仍产生一条 `-32700` 协议错误响应，并计入
    /// [`ServeReport::lines_read`] 与 [`ServeReport::responses_written`]。
    pub non_utf8_lines: usize,
}

/// 逐行处理。
///
/// # Errors
///
/// 读 / 写失败（调用方通常直接以非零码退出）。
pub fn serve_lines<R, W>(
    reader: R,
    mut writer: W,
    service: &mut UiService,
) -> Result<ServeReport, std::io::Error>
where
    R: Read,
    W: Write,
{
    let mut report = ServeReport::default();
    let mut framer = LineFramer::new(reader);
    while let Some(frame) = framer.next_frame()? {
        match frame {
            Frame::Oversized => {
                report.oversized_lines_skipped += 1;
                let error = ErrorObject::parse_error("stdio 输入行超过 1 MiB 上限");
                let response = Response::failure(Id::Null, error);
                writeln!(writer, "{}", response.to_json())?;
                writer.flush()?;
                report.responses_written += 1;
            }
            Frame::Line(buf) => {
                let payload = buf.strip_suffix(b"\r").unwrap_or(&buf);
                let line = match std::str::from_utf8(payload) {
                    Ok(line) => line,
                    Err(_) => {
                        // 非 UTF-8 不是读失败：只坏当前行，后续行照常处理。
                        report.non_utf8_lines += 1;
                        report.lines_read += 1;
                        let error = ErrorObject::parse_error("stdio 输入行不是 UTF-8");
                        let response = Response::failure(Id::Null, error);
                        writeln!(writer, "{}", response.to_json())?;
                        writer.flush()?;
                        report.responses_written += 1;
                        continue;
                    }
                };
                if line.trim().is_empty() {
                    report.blank_lines_skipped += 1;
                    continue;
                }
                report.lines_read += 1;
                let outcome = service.handle_line(Channel::Stdio, None, line.trim());
                if let Some(response) = outcome.response {
                    writeln!(writer, "{}", response.to_json())?;
                    writer.flush()?;
                    report.responses_written += 1;
                }
            }
        }
    }
    Ok(report)
}

/// 用真实的标准输入 / 标准输出跑一轮批处理。
///
/// # Errors
///
/// 同 [`serve_lines`]。
pub fn serve_stdio(service: &mut UiService) -> Result<ServeReport, std::io::Error> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_lines(stdin.lock(), stdout.lock(), service)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods;
    use crate::testing::{FakeSurface, fixture_tree, shared};
    use yeban_mcp::security::{BearerToken, RunMode, ScopeSet};
    use yeban_ui_test_port::port::Permission;

    fn build_service() -> UiService {
        let state = shared(Permission::Administrative);
        UiService::new(
            BearerToken::generate().token,
            ScopeSet::all(),
            RunMode::Production,
            Box::new(FakeSurface {
                state,
                tree: fixture_tree(),
            }),
        )
    }

    fn run_bytes(input: &[u8]) -> (ServeReport, Vec<serde_json::Value>, String) {
        let mut service = build_service();
        let mut output: Vec<u8> = Vec::new();
        let report = serve_lines(input, &mut output, &mut service).expect("批处理");
        let text = String::from_utf8(output).expect("UTF-8");
        let lines = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("每行必须是 JSON"))
            .collect::<Vec<_>>();
        (report, lines, text)
    }

    fn run(input: &str) -> (ServeReport, Vec<serde_json::Value>) {
        let (report, lines, _) = run_bytes(input.as_bytes());
        (report, lines)
    }

    /// 判据: 逐行处理、回显 id、空行跳过、非法 JSON 独立成行、notification 无输出。
    #[test]
    fn processes_lines_and_reports_errors_on_their_own_line() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"ui/methods"}"#,
            "\n",
            "\n",
            r#"{"jsonrpc":"2.0","id":"two","method":"ui/tree","params":{"prefix":"track-"}}"#,
            "\n",
            "{oops\n",
            r#"{"jsonrpc":"2.0","method":"ui/tree"}"#,
            "\n",
        );
        let (report, lines) = run(input);
        assert_eq!(report.lines_read, 4);
        assert_eq!(report.responses_written, 3, "notification 不产生输出");
        assert_eq!(report.blank_lines_skipped, 1);
        assert_eq!(lines.len(), 3);

        assert_eq!(lines[0]["id"], 1);
        assert_eq!(
            lines[0]["result"]["methods"]
                .as_array()
                .expect("数组")
                .len(),
            methods::METHOD_COUNT
        );
        assert_eq!(lines[1]["id"], "two");
        assert_eq!(lines[1]["result"]["tree"]["count"], 1);
        assert_eq!(lines[2]["id"], serde_json::Value::Null);
        assert_eq!(
            lines[2]["error"]["code"],
            yeban_mcp::jsonrpc::PARSE_ERROR,
            "非法 JSON 必须独立成行, 不静默丢弃"
        );
    }

    /// 判据: 生产模式下 stdio 通道也**不能**注入 —— 便于本机复现的"同口径"证据。
    #[test]
    fn stdio_channel_cannot_inject_in_production() {
        let (report, lines) = run(concat!(
            r#"{"jsonrpc":"2.0","id":9,"method":"ui/dispatch_key_press","params":{"keyCode":"Tab"}}"#,
            "\n",
        ));
        assert_eq!(report.lines_read, 1);
        assert_eq!(lines[0]["error"]["code"], yeban_mcp::jsonrpc::FORBIDDEN);
        assert_eq!(lines[0]["error"]["data"]["kind"], "forbidden-in-production");
    }

    /// 判据: 超限行丢弃到下一个换行，返回可观测协议错误，后续合法行照常处理。
    #[test]
    fn oversized_line_gets_parse_error_and_next_line_still_runs() {
        let mut input = vec![b'x'; MAX_LINE_BYTES + 16];
        input.push(b'\n');
        input.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"ui/methods"}"#);
        input.push(b'\n');
        let (report, lines, text) = run_bytes(&input);

        assert_eq!(report.oversized_lines_skipped, 1, "超限行必须计数");
        assert_eq!(report.lines_read, 1, "超限行不当作正常行解析");
        assert_eq!(report.responses_written, 2, "错误行 + 合法行各一行响应");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], serde_json::Value::Null);
        assert_eq!(lines[0]["error"]["code"], yeban_mcp::jsonrpc::PARSE_ERROR);
        assert_eq!(lines[1]["id"], 7, "超长行后的合法行必须继续处理");
        assert!(
            !text.as_bytes().windows(64).any(|w| w == [b'x'; 64]),
            "超限输入不得被回显放大"
        );
    }

    /// 判据: 超限行在 EOF 无换行时也必须有界丢弃，不无界分配。
    #[test]
    fn oversized_line_without_newline_is_dropped_at_eof() {
        let input = vec![b'z'; MAX_LINE_BYTES + 1];
        let (report, lines, text) = run_bytes(&input);
        assert_eq!(report.oversized_lines_skipped, 1);
        assert_eq!(report.lines_read, 0);
        assert_eq!(report.responses_written, 1);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["error"]["code"], yeban_mcp::jsonrpc::PARSE_ERROR);
        assert!(
            !text.as_bytes().windows(64).any(|w| w == [b'z'; 64]),
            "超限输入不得被回显放大"
        );
    }

    /// 判据: 非 UTF-8 只坏当前行，后续合法行继续处理。
    #[test]
    fn non_utf8_line_gets_parse_error_and_processing_continues() {
        let mut input = b"\xff\xfe{\"jsonrpc\":\"2.0\",\"id\":1}\n".to_vec();
        input.extend_from_slice(br#"{"jsonrpc":"2.0","id":9,"method":"ui/methods"}"#);
        input.push(b'\n');
        let (report, lines, text) = run_bytes(&input);

        assert_eq!(report.non_utf8_lines, 1, "坏行必须单独计数");
        assert_eq!(report.lines_read, 2, "坏行与合法行都计入已读");
        assert_eq!(report.responses_written, 2, "坏行与合法行各一行响应");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], serde_json::Value::Null);
        assert_eq!(lines[0]["error"]["code"], yeban_mcp::jsonrpc::PARSE_ERROR);
        assert_eq!(lines[1]["id"], 9, "非 UTF-8 后的合法行必须继续处理");
        assert!(
            !text.as_bytes().contains(&0xff) && !text.as_bytes().contains(&0xfe),
            "坏字节不得回显"
        );
    }

    /// 判据: EOF 残留的非 UTF-8 半行也只坏当前行，不终止批处理。
    #[test]
    fn non_utf8_half_line_at_eof_is_answered() {
        let mut input = br#"{"jsonrpc":"2.0","id":5,"method":"ui/methods"}"#.to_vec();
        input.push(b'\n');
        input.extend_from_slice(b"\xc3\x28");
        let (report, lines, _) = run_bytes(&input);
        assert_eq!(report.non_utf8_lines, 1);
        assert_eq!(report.lines_read, 2);
        assert_eq!(report.responses_written, 2);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], 5);
        assert_eq!(lines[1]["id"], serde_json::Value::Null);
        assert_eq!(lines[1]["error"]["code"], yeban_mcp::jsonrpc::PARSE_ERROR);
    }

    /// 判据: 半行（无结尾换行）到 EOF 仍是合法 JSON-RPC 请求。
    #[test]
    fn half_line_at_eof_is_processed() {
        let input = br#"{"jsonrpc":"2.0","id":5,"method":"ui/methods"}"#;
        let (report, lines, _) = run_bytes(input);
        assert_eq!(report.lines_read, 1);
        assert_eq!(report.responses_written, 1);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["id"], 5);
    }
}
