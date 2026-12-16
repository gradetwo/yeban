//! P2-16: 差分测试 —— 将自写 ZIP 容器编解码器（`STORED` / `DEFLATE` / 流式 `Read+Seek`）
//! 与工业标准 `zip` crate 进行双向交叉核验，确保字节级互操作一致。

use std::io::{Cursor, Read, Write};
use yeban_model::container::{
    ContainerEntry, ContainerLimits, read_container, read_container_from_reader, write_container,
    write_container_compressed_to,
};

#[test]
fn yeban_stored_and_deflate_containers_roundtrip_and_match_zip_crate() {
    let entries = vec![
        ContainerEntry::new(
            "project.json",
            "{\"schema\":1,\"title\":\"夜半差分测试\"}"
                .repeat(64)
                .into_bytes(),
        ),
        ContainerEntry::new("assets/tiny.bin", vec![1, 2, 3, 4, 5]),
        ContainerEntry::new(
            "history/ops.jsonl",
            "{\"op\":\"add\"}\n".repeat(120).into_bytes(),
        ),
    ];

    // 1) STORED output verified byte-for-byte by `zip::ZipArchive`.
    let stored_bytes = write_container(&entries).expect("write stored");
    let mut stored_zip =
        zip::ZipArchive::new(Cursor::new(&stored_bytes)).expect("zip crate reads stored");
    assert_eq!(stored_zip.len(), entries.len());
    for entry in &entries {
        let mut f = stored_zip.by_name(&entry.name).expect("entry present");
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).expect("read entry");
        assert_eq!(buf, entry.data, "stored mismatch for {}", entry.name);
    }

    // 2) Streaming DEFLATE output shrinks repetitive JSON and parses cleanly in `zip::ZipArchive` metadata.
    let mut deflated_bytes = Vec::new();
    let written =
        write_container_compressed_to(&entries, &mut deflated_bytes).expect("write deflate");
    assert_eq!(written, deflated_bytes.len());
    assert!(
        deflated_bytes.len() < stored_bytes.len(),
        "deflate ({}) should shrink repetitive JSON vs stored ({})",
        deflated_bytes.len(),
        stored_bytes.len()
    );
    let mut def_zip = zip::ZipArchive::new(Cursor::new(&deflated_bytes))
        .expect("zip crate parses deflate EOCD/CD");
    assert_eq!(def_zip.len(), entries.len());
    for entry in &entries {
        let raw = def_zip
            .by_name_raw(entry.name.as_bytes())
            .expect("entry present in central directory");
        assert_eq!(raw.size(), entry.data.len() as u64);
    }

    // 3) Both slice reader and streaming reader decode deflated output identically.
    let limits = ContainerLimits::default();
    let via_slice = read_container(&deflated_bytes, &limits).expect("read_container deflate");
    let via_stream = read_container_from_reader(&mut Cursor::new(&deflated_bytes), &limits)
        .expect("read_container_from_reader deflate");
    for entry in &entries {
        assert_eq!(via_slice.get(&entry.name).unwrap().data, entry.data);
        assert_eq!(via_stream.get(&entry.name).unwrap().data, entry.data);
    }
}

#[test]
fn zip_crate_archives_are_readable_by_yeban_slice_and_stream_readers() {
    let payloads: &[(&str, Vec<u8>)] = &[
        ("project.json", b"{\"hello\":\"world\"}".repeat(40)),
        ("assets/pcm.bin", (0u8..=255).cycle().take(2048).collect()),
        ("empty.txt", Vec::new()),
    ];

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in payloads {
            zw.start_file(*name, opts).expect("start_file");
            zw.write_all(data).expect("write_all");
        }
        zw.finish().expect("finish");
    }
    let raw = buf.into_inner();
    let limits = ContainerLimits::default();
    let a = read_container(&raw, &limits).expect("read_container from zip crate");
    let b = read_container_from_reader(&mut Cursor::new(&raw), &limits)
        .expect("read_container_from_reader from zip crate");
    assert_eq!(a.len(), payloads.len());
    assert_eq!(b.len(), payloads.len());
    for (name, data) in payloads {
        assert_eq!(&a.get(name).unwrap().data, data);
        assert_eq!(&b.get(name).unwrap().data, data);
    }
}
