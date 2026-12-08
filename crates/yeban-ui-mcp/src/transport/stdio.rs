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
