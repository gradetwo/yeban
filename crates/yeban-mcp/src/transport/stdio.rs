//! stdio 传输（形态 B）：逐行 JSON-RPC [ROAD-M4-002]。

use std::io::{Read, Write};

use crate::dispatch::Dispatcher;
use crate::jsonrpc::{ErrorObject, Id, Response};
use crate::security::Channel;

/// 单行输入的最大字节数（T-FIX-263）：stdio 上一行一个 JSON-RPC 请求，
/// 整行序列化后不得超过 1 MiB（1048576 字节）。批量工具（如
/// `yeban_edit_notes` 的 `ops`）须分块调用，见其参数描述与超限错误指引
/// （T-FIX-2020312）。
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// 超限时为找回请求 `id` 而保留的行首字节数（T-FIX-2020312）：JSON-RPC
/// 信封的 `id` 位于行首附近，保留一小段前缀即可容错提取，无需留整行。
const OVERSIZED_PREFIX_BYTES: usize = 8192;

/// 超限错误建议的单块安全上限（T-FIX-2020312）：每请求行留一半余量。
pub const SUGGESTED_MAX_REQUEST_BYTES: usize = MAX_LINE_BYTES / 2;

/// 超限错误建议的批量 `ops` 单块条数（T-FIX-2020312）：普通 move/add 类
/// op 远在字节上限内；载荷大的 op 应再减小。
pub const SUGGESTED_MAX_OPS_PER_CHUNK: usize = 4096;

/// 有界分帧读出的一帧。
#[derive(Debug)]
pub enum Frame {
    /// 一个完整行（不含 `\n`；可能包含 `\r` 与非法 UTF-8）。
    Line(Vec<u8>),
    /// 超过 [`MAX_LINE_BYTES`] 的行；已丢弃到下一个换行（或 EOF）。
    /// 携带行首至多 [`OVERSIZED_PREFIX_BYTES`] 字节，供提取请求 `id`
    /// 使错误响应可与原请求对应（T-FIX-2020312）。
    Oversized(Vec<u8>),
}

/// 有界、分块、可复用的 stdio 行分帧器。
pub struct LineFramer<R> {
    reader: R,
    line: Vec<u8>,
    chunk: [u8; 8192],
    chunk_len: usize,
    chunk_pos: usize,
    dropping: bool,
    oversized_prefix: Vec<u8>,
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
            oversized_prefix: Vec::new(),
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
                    return Ok(Some(Frame::Oversized(std::mem::take(
                        &mut self.oversized_prefix,
                    ))));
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
                    return Ok(Some(Frame::Oversized(std::mem::take(
                        &mut self.oversized_prefix,
                    ))));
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
                self.oversized_prefix = self
                    .line
                    .iter()
                    .take(OVERSIZED_PREFIX_BYTES)
                    .copied()
                    .collect();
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

/// 从超限行的保留前缀容错提取顶层 JSON-RPC `id`（T-FIX-2020312）。
///
/// 只认深度 1（最外层对象）的 `"id"` 键，避免误认 `params` 里嵌套的
/// 同名字段；值只接受整数 / 字符串 / `null`。找不到或形状不对 ⇒
/// [`Id::Null`]，调用方仍须在错误里给出分块指引。
#[must_use]
pub fn extract_request_id(prefix: &[u8]) -> Id {
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < prefix.len() {
        match prefix[i] {
            b'"' => {
                let Some(end) = scan_json_string(prefix, i) else {
                    return Id::Null;
                };
                if depth == 1
                    && &prefix[i..end] == b"\"id\""
                    && let Some(id) = parse_id_value(prefix, end)
                {
                    return id;
                }
                i = end;
            }
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    Id::Null
}

/// 返回从 `start`（开引号）起 JSON 字符串的结束下标（闭引号后一位）。
fn scan_json_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// 解析 `"id"` 键之后（`after_key` 起）的 `: value`；形状不对 ⇒ `None`。
fn parse_id_value(bytes: &[u8], after_key: usize) -> Option<Id> {
    let mut i = after_key;
    let skip_ws = |bytes: &[u8], mut i: usize| {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        i
    };
    i = skip_ws(bytes, i);
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i = skip_ws(bytes, i + 1);
    match *bytes.get(i)? {
        b'"' => {
            let end = scan_json_string(bytes, i)?;
            let text: String = serde_json::from_slice(&bytes[i..end]).ok()?;
            Some(Id::Text(text))
        }
        b'n' if bytes[i..].starts_with(b"null") => Some(Id::Null),
        b'-' | b'0'..=b'9' => {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            // 小数 / 指数不是合法 JSON-RPC id 整数形态，不猜。
            if matches!(bytes.get(i), Some(b'.' | b'e' | b'E')) {
                return None;
            }
            std::str::from_utf8(&bytes[start..i])
                .ok()?
                .parse::<i64>()
                .ok()
                .map(Id::Number)
        }
        _ => None,
    }
}

/// 超限行的错误响应（T-FIX-2020312）：尽量带原请求 `id`（按 id 匹配的
/// 客户端不致永久等待），且无论 id 是否找回都给出分块指引；整行在
/// 分派前丢弃，故无部分施加、连接可继续用。
#[must_use]
pub fn oversized_line_response(prefix: &[u8]) -> Response {
    let guidance = format!(
        "split the batch into chunks and retry: keep each serialized request          under {MAX_LINE_BYTES} bytes (1 MiB), e.g. at most          {SUGGESTED_MAX_OPS_PER_CHUNK} ops per yeban_edit_notes call and each          request line under ~{SUGGESTED_MAX_REQUEST_BYTES} bytes (fewer ops          for large payloads); nothing was applied (no partial apply) and          the connection remains usable"
    );
    let error = ErrorObject::new(
        crate::jsonrpc::INVALID_REQUEST,
        format!("request line exceeds maximum length of {MAX_LINE_BYTES} bytes; {guidance}"),
    )
    .with_data(serde_json::json!({
        "reason": "requestLineTooLarge",
        "maxBytes": MAX_LINE_BYTES,
        "suggestedMaxRequestBytes": SUGGESTED_MAX_REQUEST_BYTES,
        "suggestedMaxOpsPerChunk": SUGGESTED_MAX_OPS_PER_CHUNK,
        "guidance": guidance,
        "partialApply": false,
        "connectionUsable": true,
    }));
    Response::failure(extract_request_id(prefix), error)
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
            Frame::Oversized(prefix) => {
                report.oversized_lines_skipped += 1;
                let response = oversized_line_response(&prefix);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{BearerToken, RunMode, ScopeSet};

    /// T-FIX-2020312：超限错误须带原请求 id（数字/字符串）与分块指引，
    /// 嵌套同名 `id` 不得误认，无 id 时 id=null 但指引仍在。
    #[test]
    fn oversized_error_carries_id_and_chunking_guidance_2020312() {
        let numeric = oversized_line_response(
            br#"{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"id":7}}"#,
        );
        let value: serde_json::Value = serde_json::from_str(&numeric.to_json()).unwrap();
        assert_eq!(value["id"], 42);
        assert_eq!(value["error"]["code"], crate::jsonrpc::INVALID_REQUEST);
        let data = &value["error"]["data"];
        assert_eq!(data["reason"], "requestLineTooLarge");
        assert_eq!(data["maxBytes"], MAX_LINE_BYTES);
        assert_eq!(data["suggestedMaxOpsPerChunk"], SUGGESTED_MAX_OPS_PER_CHUNK);
        assert_eq!(data["partialApply"], false);
        assert_eq!(data["connectionUsable"], true);
        assert!(
            data["guidance"]
                .as_str()
                .unwrap()
                .contains("split the batch into chunks"),
            "guidance must tell the client how to chunk: {data}"
        );

        let text = oversized_line_response(br#"{"id":"req-9","method":"tools/call"}"#);
        let value: serde_json::Value = serde_json::from_str(&text.to_json()).unwrap();
        assert_eq!(value["id"], "req-9");

        // 顶层无 id（只有嵌套 id）：不得误认嵌套值，指引仍须在场。
        let anonymous = oversized_line_response(br#"{"method":"tools/call","params":{"id":7}}"#);
        let value: serde_json::Value = serde_json::from_str(&anonymous.to_json()).unwrap();
        assert!(
            value["id"].is_null(),
            "nested id must not be adopted: {value}"
        );
        assert!(value["error"]["data"]["guidance"].is_string());
    }

    /// T-FIX-2020312：整行超限经 serve_lines 后错误可对应原请求，
    /// 且连接继续可用（下一行 ping 正常应答），无部分施加。
    #[test]
    fn serve_lines_oversized_then_connection_usable_2020312() {
        let token = BearerToken::generate().token;
        let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
        let mut input = String::from(
            r#"{"jsonrpc":"2.0","id":11400,"method":"tools/call","params":{"name":"yeban_edit_notes","arguments":{"ops":["#,
        );
        input.push_str(&" ".repeat(MAX_LINE_BYTES));
        input.push_str("]}}}\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n");
        let mut output: Vec<u8> = Vec::new();
        let report = serve_lines(input.as_bytes(), &mut output, &mut dispatcher).unwrap();
        assert_eq!(report.oversized_lines_skipped, 1);
        assert_eq!(report.responses_written, 2);
        let lines: Vec<serde_json::Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            lines[0]["id"], 11400,
            "oversized error must echo request id"
        );
        assert_eq!(lines[0]["error"]["data"]["maxBytes"], MAX_LINE_BYTES);
        assert_eq!(
            lines[1]["id"], 7,
            "connection must stay usable after oversized line"
        );
        assert!(
            lines[1].get("result").is_some(),
            "ping must succeed: {}",
            lines[1]
        );
    }
}
