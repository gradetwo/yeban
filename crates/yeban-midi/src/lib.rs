//! # yeban-midi
//!
//! 夜半 (Yeban) 的 SMF（标准 MIDI 文件）编解码：`midly` 之上的导出与回读，
//! 含独立 VLQ/chunk 字节级核验。
#![forbid(unsafe_code)]

#[allow(unused_macros)]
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
#[allow(unused_macros)]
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
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod export;
pub mod import;
pub mod midi;
/// MusicXML (`.musicxml`) 的**只读**导入 MVP —— 手写 pull parser，零新依赖。
pub mod musicxml;
pub mod musicxml_export;
/// `.mxl`（**压缩** MusicXML，ZIP 容器）的**只读**导入 —— 手写 raw-DEFLATE inflate，
pub mod mxl;
/// MIDI 可变长度量（VLQ）的零依赖参考编解码 —— `midi` 的字节级核验依赖它。
pub mod vlq;
