//! stdio 传输：逐行 JSON-RPC（形态 B，[ROAD-M4-002] 的同款形状）。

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
    pub non_utf8_lines: usize,
}

/// 逐行处理。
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
pub fn serve_stdio(service: &mut UiService) -> Result<ServeReport, std::io::Error> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_lines(stdin.lock(), stdout.lock(), service)
}
