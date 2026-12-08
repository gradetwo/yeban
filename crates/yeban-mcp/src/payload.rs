//! MCP 往返**载荷统计** `[BASELINE-006]`：量什么、单位是什么、token 半边为什么是近似。

use std::fmt;

use crate::dispatch::{Dispatcher, Outcome};
use crate::jsonrpc::Response;
use crate::security::Channel;

/// `[BASELINE-006]` 对"生成 16 小节段落的完整 MCP 工具往返载荷"给出的 JSON 上限。
pub const BASELINE_006_JSON_LIMIT_BYTES: usize = 4096;

/// `[BASELINE-006]` 场景的小节数：规范原文写"**16 小节**段落"。
pub const BASELINE_006_SECTION_BARS: u32 = 16;

/// `[BASELINE-006]` 场景的风格标识。
pub const BASELINE_006_STYLE_PRESET: &str = "lo_fi_hip_hop";

/// `HD-48` 选项 B 的估算口径：**每个 token 按 4 个 UTF-8 字节**折算。
pub const TOKEN_ESTIMATOR_BYTES_PER_TOKEN: usize = 4;

/// token 读数**旁边**逐字出现的口径说明（`HD-48` 选项 B）。
pub const TOKEN_ESTIMATOR: &str = "按字节/4 估算、非真实分词";

/// 一个**估算**的 token 读数：数字与口径说明**成对**出现，不允许只带数字。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenEstimate {
    /// 估算值：`bytes / 4`（整数除法、向下取整）。
    pub tokens: usize,
    /// 口径说明（逐字），永远是 [`TOKEN_ESTIMATOR`]。
    pub estimator: &'static str,
}

impl TokenEstimate {
    /// 由**已知的字节数**折算：`bytes / 4`（整数除法、向下取整）。
    #[must_use]
    pub const fn from_bytes(bytes: usize) -> Self {
        Self {
            tokens: bytes / TOKEN_ESTIMATOR_BYTES_PER_TOKEN,
            estimator: TOKEN_ESTIMATOR,
        }
    }
}

impl fmt::Display for TokenEstimate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "token ≈ {}（{}）", self.tokens, self.estimator)
    }
}

/// 一次 MCP 工具往返的**序列化 JSON 载荷**读数（单位：UTF-8 字节）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundTripPayload {
    /// 请求行（客户端发出的 JSON-RPC 文本）的字节数。
    pub request: usize,
    /// 响应行（服务端发出的 JSON-RPC 文本）的字节数；notification 为 `0`。
    pub response: usize,
}

impl RoundTripPayload {
    /// 往返载荷合计（字节）。
    #[must_use]
    pub const fn total(self) -> usize {
        self.request.saturating_add(self.response)
    }

    /// 合计的 token 量级**估算**：`total() / 4`（整数除法、向下取整）。
    #[must_use]
    pub const fn estimated_tokens(self) -> TokenEstimate {
        TokenEstimate::from_bytes(self.total())
    }

    /// 合计是否满足 `[BASELINE-006]` 的"≤ 4 KB"判据。
    #[must_use]
    pub const fn within_baseline_006(self) -> bool {
        self.total() <= BASELINE_006_JSON_LIMIT_BYTES
    }
}

impl fmt::Display for RoundTripPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "request {} B + response {} B = {} B · {}",
            self.request,
            self.response,
            self.total(),
            self.estimated_tokens()
        )
    }
}

/// 响应对象的**线上字节数**（与传输层 `serde_json::to_string` 同口径）。
#[must_use]
pub fn response_wire_bytes(response: &Response) -> usize {
    serde_json::to_string(response).map_or(usize::MAX, |text| text.len())
}

/// 量一次**真实**的工具往返：把 `line` 交给 `dispatcher`，返回读数与 [`Outcome`]。
pub fn measure(
    dispatcher: &mut Dispatcher,
    channel: Channel,
    authorization: Option<&str>,
    line: &str,
) -> (RoundTripPayload, Outcome) {
    let outcome = dispatcher.handle_line(channel, authorization, line);
    let response = outcome.response.as_ref().map_or(0, response_wire_bytes);
    (
        RoundTripPayload {
            request: line.len(),
            response,
        },
        outcome,
    )
}

/// `[BASELINE-006]` 的**场景请求行**：在已打开的工程上生成 `bars` 小节段落。
#[must_use]
pub fn baseline_006_section_line(bars: u32) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": "baseline-006",
        "method": "tools/call",
        "params": {
            "name": "yeban_propose_section",
            "arguments": {
                "sectionName": "Chorus",
                "stylePreset": BASELINE_006_STYLE_PRESET,
                "bars": bars,
                "scale": "C minor",
            }
        }
    })
    .to_string()
}
