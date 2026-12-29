//! 流式打开工程容器（T-FIX-2020297）：reader 入口与字节入口同结果、同拒绝。
//!
//! 大工程打开此前整包读成一份 `Vec<u8>` 后再把资产逐份拷贝，92MB 资产
//! 峰值双份驻留。reader 入口条目直接读入 owned 缓冲；本测试钉住它与
//! 字节入口的装载结果一致，且资产字节损坏时同样响亮拒绝（CRC/SHA 校验
//! 不因流式而弱化）。

use std::collections::BTreeMap;
use std::io::Cursor;

use yeban_model::AssetHash;
use yeban_model::container::{
    ContainerLimits, read_project_container, read_project_container_from_reader,
    write_project_container,
};
use yeban_model::samples::filled_project;

fn container_with_assets() -> (Vec<u8>, BTreeMap<AssetHash, Vec<u8>>) {
    let project = filled_project();
    let mut assets = BTreeMap::new();
    for seed in 0..8u8 {
        let data: Vec<u8> = (0..300_000u32)
            .map(|i| (i.wrapping_mul(31).wrapping_add(u32::from(seed))) as u8)
            .collect();
        assets.insert(AssetHash::of_bytes(&data), data);
    }
    let bytes = write_project_container(&project, b"{}", &assets).expect("写容器");
    (bytes, assets)
}

#[test]
fn reader_open_matches_bytes_open() {
    let (bytes, assets) = container_with_assets();
    let limits = ContainerLimits::default();
    let via_bytes = read_project_container(&bytes, &limits).expect("字节入口读容器");
    let mut cursor = Cursor::new(bytes.clone());
    let via_reader =
        read_project_container_from_reader(&mut cursor, &limits).expect("reader 入口读容器");
    assert_eq!(via_reader.project, via_bytes.project);
    assert_eq!(via_reader.history_dag, via_bytes.history_dag);
    assert_eq!(via_reader.assets, via_bytes.assets);
    assert_eq!(via_reader.assets.len(), assets.len());
    for (hash, data) in &via_reader.assets {
        assert_eq!(assets.get(hash), Some(data), "资产字节必须逐字一致");
    }
    assert_eq!(via_reader.load_notes, via_bytes.load_notes);
}

#[test]
fn reader_open_rejects_corrupted_asset_bytes() {
    let (mut bytes, _assets) = container_with_assets();
    // 翻转容器中部一个资产字节：CRC 与 CAS SHA-256 至少一道必须响亮拒绝，
    // 不能因流式读取而静默接受损坏资产。
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    let limits = ContainerLimits::default();
    assert!(
        read_project_container(&bytes, &limits).is_err(),
        "字节入口必须拒绝损坏资产"
    );
    let mut cursor = Cursor::new(bytes);
    assert!(
        read_project_container_from_reader(&mut cursor, &limits).is_err(),
        "reader 入口必须同样拒绝损坏资产"
    );
}

#[test]
fn reader_open_rejects_truncated_container() {
    let (bytes, _assets) = container_with_assets();
    let limits = ContainerLimits::default();
    let mut cursor = Cursor::new(bytes[..bytes.len() / 3].to_vec());
    assert!(
        read_project_container_from_reader(&mut cursor, &limits).is_err(),
        "截断容器必须响亮拒绝"
    );
}
