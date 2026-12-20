//! stdio 传输（形态 B）：逐行 JSON-RPC [ROAD-M4-002]。

use std::io::{Read, Write};

use crate::dispatch::Dispatcher;
use crate::jsonrpc::{ErrorObject, Id, Response};
use crate::security::Channel;

/// 单行输入的最大字节数（T-FIX-263）：stdio 上一行一个 JSON-RPC 请求，
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// 有界分帧读出的一帧。
#[derive(Debug)]
pub enum Frame {
    /// 一个完整行（不含 `\n`；可能包含 `\r` 与非法 UTF-8）。
    Line(Vec<u8>),
    /// 超过 [`MAX_LINE_BYTES`] 的行；已丢弃到下一个换行（或 EOF）。
    Oversized,
}

/// 有界、分块、可复用的 stdio 行分帧器。
pub struct LineFramer<R> {
    reader: R,
    line: Vec<u8>,
    chunk: [u8; 8192],
    chunk_len: usize,
    chunk_pos: usize,
    dropping: bool,
}

impl<R: Read> LineFramer<R> {
    /// 用底层 reader 建一个分帧器。
    #[must_use]
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: Vec::with_capacity(8192),
            chunk: [0u8; 8192],
            chunk_len: 0,
            chunk_pos: 0,
            dropping: false,
        }
    }

    fn fill(&mut self) -> std::io::Result<bool> {
        if self.chunk_pos < self.chunk_len {
            return Ok(true);
        }
        let n = self.reader.read(&mut self.chunk)?;
        if n == 0 {
            return Ok(false);
        }
        self.chunk_len = n;
        self.chunk_pos = 0;
        Ok(true)
    }

    /// 取下一条帧。
    pub fn next_frame(&mut self) -> std::io::Result<Option<Frame>> {
        loop {
            if !self.fill()? {
                if self.dropping {
                    self.dropping = false;
                    return Ok(Some(Frame::Oversized));
                }
                if self.line.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.line);
                self.line = Vec::with_capacity(8192);
                return Ok(Some(Frame::Line(line)));
            }
            let byte = self.chunk[self.chunk_pos];
            self.chunk_pos += 1;
            if byte == b'\n' {
                if self.dropping {
                    self.dropping = false;
                    self.line.clear();
                    return Ok(Some(Frame::Oversized));
                }
                let line = std::mem::take(&mut self.line);
                self.line = Vec::with_capacity(8192);
                return Ok(Some(Frame::Line(line)));
            }
            if self.dropping {
                continue;
            }
            self.line.push(byte);
            if self.line.len() > MAX_LINE_BYTES {
                self.dropping = true;
                self.line.clear();
            }
        }
    }
}

/// 一次批处理的统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServeReport {
    /// 读到的非空行数。
    pub lines_read: usize,
    /// 写出的响应行数。
    pub responses_written: usize,
    /// 跳过的空行数。
    pub blank_lines_skipped: usize,
    /// 因超过 [`MAX_LINE_BYTES`] 被丢弃的行数（T-FIX-263）。
    pub oversized_lines_skipped: usize,
    /// 非 UTF-8 的行数（T-FIX-509）。这类行**不丢弃**：各得一行 `id = null`
    pub non_utf8_lines: usize,
}

/// 逐行处理。
pub fn serve_lines<R, W>(
    reader: R,
    mut writer: W,
    dispatcher: &mut Dispatcher,
) -> Result<ServeReport, std::io::Error>
where
    R: Read,
    W: Write,
{
    let mut report = ServeReport::default();
    fn handle_one<W>(
        buf: &[u8],
        report: &mut ServeReport,
        writer: &mut W,
        dispatcher: &mut Dispatcher,
    ) -> Result<(), std::io::Error>
    where
        W: Write,
    {
        let payload = buf.strip_suffix(b"\r").unwrap_or(buf);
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
                return Ok(());
            }
        };
        if line.trim().is_empty() {
            report.blank_lines_skipped += 1;
            return Ok(());
        }
        report.lines_read += 1;
        let outcome = dispatcher.handle_line(Channel::Stdio, None, line.trim());
        if let Some(response) = outcome.response {
            writeln!(writer, "{}", response.to_json())?;
            writer.flush()?;
            report.responses_written += 1;
        }
        Ok(())
    }

    let mut framer = LineFramer::new(reader);
    while let Some(frame) = framer.next_frame()? {
        match frame {
            Frame::Line(line) => {
                handle_one(&line, &mut report, &mut writer, dispatcher)?;
            }
            Frame::Oversized => {
                report.oversized_lines_skipped += 1;
                let error = ErrorObject::new(
                    crate::jsonrpc::INVALID_REQUEST,
                    format!("request line exceeds maximum length of {MAX_LINE_BYTES} bytes"),
                )
                .with_data(serde_json::json!({
                    "reason": "requestLineTooLarge",
                    "maxBytes": MAX_LINE_BYTES,
                }));
                let response = Response::failure(Id::Null, error);
                writeln!(writer, "{}", response.to_json())?;
                writer.flush()?;
                report.responses_written += 1;
            }
        }
    }
    Ok(report)
}

/// 用真实的标准输入 / 标准输出跑一轮批处理。
pub fn serve_stdio(dispatcher: &mut Dispatcher) -> Result<ServeReport, std::io::Error> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_lines(stdin.lock(), stdout.lock(), dispatcher)
}
