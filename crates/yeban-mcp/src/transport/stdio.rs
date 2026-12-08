//! stdio 传输（形态 B）：逐行 JSON-RPC [ROAD-M4-002]。
//!
//! 契约：标准输入上一行一个 JSON-RPC 2.0 请求，标准输出上一行一个响应。
//!
//! - 空行被跳过（不产生输出，也不报错）；
//! - 非法 JSON 产生一行 `id = null` 的解析错误响应 —— **不静默丢弃**，
//!   否则批处理调用方会以为"这一行被接受了"；
//! - 非 UTF-8 行与非法 JSON 同款处理（T-FIX-509）：一行 `id = null` 的
//!   `-32700` 解析错误响应、计数、继续循环，**不杀死进程**、不回显坏字节；
//! - notification（没有 `id` 键）按规范**不产生任何输出**；
//! - 每一行响应写完立刻 flush（下游 `read_line` 才能及时拿到，不会卡在缓冲区里）。
//!
//! ## 鉴权
//!
//! stdio 通道上"没有 HTTP 头"被 [`crate::security::AuthContext::from_headers`]
//! 解释为 [`crate::security::Credential::LocalProcess`]：**能往本进程写 stdin
//! 就是能力边界**。若调用方**带了** `Authorization`（例如从 shell 里手工喂一行），
//! 它会被照常校验 —— 判定逻辑没有"stdio 就跳过"的分支。

use std::io::{Read, Write};

use crate::dispatch::Dispatcher;
use crate::jsonrpc::{ErrorObject, Id, Response};
use crate::security::Channel;

/// 单行输入的最大字节数（T-FIX-263）：stdio 上一行一个 JSON-RPC 请求，
/// 合法请求的体积远小于此；超过即判定为畸形/攻击输入，整行丢弃、不解析、
/// 不回显。`BufRead::lines()` 对无换行的超长输入会无界分配，故不能用它。
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// 有界分帧读出的一帧。
///
/// `Line` 带的是**未做 UTF-8 校验**的原始字节（不含行尾换行；行尾 `\r` 由调用方
/// 按 CRLF 兼容自行剥离）。`Oversized` 表示这一行已超过 [`MAX_LINE_BYTES`]，
/// 分帧器已丢弃到下一个换行；调用方必须把它当协议错误处理，不能把原始字节回显。
#[derive(Debug)]
pub enum Frame {
    /// 一个完整行（不含 `\n`；可能包含 `\r` 与非法 UTF-8）。
    Line(Vec<u8>),
    /// 超过 [`MAX_LINE_BYTES`] 的行；已丢弃到下一个换行（或 EOF）。
    Oversized,
}

/// 有界、分块、可复用的 stdio 行分帧器。
///
/// 这是 `yeban-mcp` 与 `yeban-ui-mcp` 共用的**唯一**分帧实现（T-FIX-1024）：
/// 一次最多读 8 KiB，单行累加缓冲超过 [`MAX_LINE_BYTES`] 就进入丢弃态，
/// 直到下一个换行才返回 [`Frame::Oversized`]。内存上界是
/// `MAX_LINE_BYTES + 8 KiB`，不会因无换行输入无界增长。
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
    ///
    /// # Errors
    ///
    /// 底层 reader 返回 I/O 错误时原样传播；非 UTF-8 **不是**读错误，分帧器
    /// 只交原始字节，由调用方决定如何回答。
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
    /// 超限行不喂给 dispatcher —— 既不解析也不回显，避免放大。
    pub oversized_lines_skipped: usize,
    /// 非 UTF-8 的行数（T-FIX-509）。这类行**不丢弃**：各得一行 `id = null`
    /// 的 `-32700` 解析错误响应（与非法 JSON 同款），同时计入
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
    dispatcher: &mut Dispatcher,
) -> Result<ServeReport, std::io::Error>
where
    R: Read,
    W: Write,
{
    let mut report = ServeReport::default();
    // 处理一个完整行（不含 \n）。返回是否有输出写入错误由调用方 ? 传播。
    fn handle_one<W>(
        buf: &[u8],
        report: &mut ServeReport,
        writer: &mut W,
        dispatcher: &mut Dispatcher,
    ) -> Result<(), std::io::Error>
    where
        W: Write,
    {
        // 去掉行尾 '\r'（兼容 CRLF）。
        let payload = buf.strip_suffix(b"\r").unwrap_or(buf);
        // T-FIX-509：非 UTF-8 行不是"读失败"——按模块契约把它当解析错误回答，
        // 绝不能让 InvalidData 经 `?` 杀死整个批处理进程。修法选解析错误响应
        // 而非 lossy 转换：lossy 会把坏字节换成 U+FFFD 再喂解析，既可能误拼出
        // 一条"合法"请求、又丢了"输入本身非法"这个事实；解析错误响应则与非法
        // JSON 完全同款（id=null / -32700），且坏字节不回显（T-FIX-263 的
        // 不放大原则同样适用）。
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
pub fn serve_stdio(dispatcher: &mut Dispatcher) -> Result<ServeReport, std::io::Error> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_lines(stdin.lock(), stdout.lock(), dispatcher)
}
