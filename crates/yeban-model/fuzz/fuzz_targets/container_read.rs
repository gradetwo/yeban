//! cargo-fuzz 目标 `container_read` —— `.yeban` 容器解包与限额防御零崩溃。

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use yeban_model::container::{ContainerLimits, read_container, read_container_from_reader};

fuzz_target!(|data: &[u8]| {
    let limits = ContainerLimits {
        max_entry_bytes: 256 * 1024,
        max_total_bytes: 512 * 1024,
        max_ratio: 100,
        max_entries: 64,
    };
    let _ = read_container(data, &limits);
    let mut cursor = Cursor::new(data);
    let _ = read_container_from_reader(&mut cursor, &limits);
});
