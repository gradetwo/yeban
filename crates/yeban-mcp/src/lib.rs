//! # yeban-mcp — 领域 MCP / Intent API v2

#![deny(unsafe_code)]
// op_schema 的 json! 枚举随 op 种类增长（deleteRange 后）超过默认递归限。
#![recursion_limit = "256"]

/// `Option` 为 `None` 时从当前函数返回（可带返回值）；`Some(v)` 时解包为 `v`。
#[macro_export]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! fault_json {
    (domain_with_data, $code:expr, $msg:expr, $($tt:tt)*) => {
        Fault::domain_with_data($code, $msg, serde_json::json!({ $($tt)* }))
    };
    ($ctor:ident, $msg:expr, $($tt:tt)*) => {
        Fault::$ctor($msg, serde_json::json!({ $($tt)* }))
    };
}
/// `Result` 为 `Err` 时 `continue`；`Ok(v)` 时解包为 `v`。
#[macro_export]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod dispatch;
pub mod dispatch_timing;
pub mod domain;
pub mod effect_params;
pub mod jsonrpc;
pub mod locale;
pub mod op_schema;
pub mod output_schema;
pub mod payload;
pub mod phase_align_auto_provider;
pub mod recovery;
pub mod samples;
pub mod security;
pub mod song_overview_provider;
pub mod tools;
pub mod transport;
pub mod undo_session;

pub use dispatch::{Dispatcher, Outcome};
pub use dispatch_timing::{DispatchTiming, ToolCategory};
pub use domain::Domain;
pub use jsonrpc::{Request, Response};
pub use locale::Locale;
pub use security::{AuthContext, BearerToken, RunMode, Scope, ScopeSet, TokenFile};
pub use tools::{TOOLS, ToolSpec};
