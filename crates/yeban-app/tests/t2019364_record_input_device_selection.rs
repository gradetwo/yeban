//! T-FIX-2019364：具名输入设备切换后下一次录音走新设备。
//!
//! 此前生产录音工厂在启动时捕获已存 `audio_input_device`，面板改选
//! A→B 后测试流走 B、录音仍打开 A（A 已拔掉则直接失败）。修复后
//! 工厂持有可更新选择源：生产工厂每次开流现读已存选择，改选即在
//! 下一次录音生效（手册 ch11 口径）。

use std::sync::{Arc, Mutex};

use yeban_app::record_device::DeviceInputFactory;

/// 改选具名输入后，同一工厂下一次开流的设备名必须是新选择。
#[test]
fn switching_named_input_updates_factory_device_name() {
    let picked = Arc::new(Mutex::new(Some("Input A".to_owned())));
    let source = Arc::clone(&picked);
    let factory = DeviceInputFactory::with_selection(Arc::new(move || {
        source.lock().expect("选择格未中毒").clone()
    }));
    assert_eq!(factory.device_name().as_deref(), Some("Input A"));

    // 面板改选 A→B：工厂不重建，下一次开流必须走 B。
    *picked.lock().expect("选择格未中毒") = Some("Input B".to_owned());
    assert_eq!(
        factory.device_name().as_deref(),
        Some("Input B"),
        "改选后起录工厂的 device_name 必须是新选择"
    );

    // 改回系统默认同样即时生效。
    *picked.lock().expect("选择格未中毒") = None;
    assert_eq!(factory.device_name(), None);
}

/// 固定选择工厂（面板测试流 / 监听探针）行为不变：捕获即当刻事实。
#[test]
fn fixed_selection_factory_keeps_its_device_name() {
    let factory = DeviceInputFactory::with_device_name(Some("Input A".to_owned()));
    assert_eq!(factory.device_name().as_deref(), Some("Input A"));
    let default_factory = DeviceInputFactory::with_device_name(None);
    assert_eq!(default_factory.device_name(), None);
}

/// 生产工厂跟随已存选择：已存值改选后，同一工厂现读到新设备。
///
/// 单个测试内顺序切换设置文件，避免同进程并行改环境变量竞态。
#[test]
fn stored_selection_factory_follows_saved_pick() {
    let dir = std::env::temp_dir().join(format!("yeban-t2019364-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时设置目录");
    let path = dir.join("settings.json");
    // SAFETY: 本测试二进制内只有本测试读写该环境变量，且顺序执行。
    unsafe { std::env::set_var("YEBAN_SETTINGS_PATH", &path) };

    let factory = DeviceInputFactory::following_stored_selection();

    std::fs::write(&path, r#"{"audio_input_device":"Input A"}"#).expect("写已存选择 A");
    assert_eq!(factory.device_name().as_deref(), Some("Input A"));

    // 改选 B（长度不同 ⇒ 设置缓存戳必变）：同一工厂必须现读到 B。
    std::fs::write(&path, r#"{"audio_input_device":"Input B (USB)"}"#).expect("写已存选择 B");
    assert_eq!(
        factory.device_name().as_deref(),
        Some("Input B (USB)"),
        "改选后下一次录音必须走新具名输入"
    );

    // 清回系统默认：无已存选择 ⇒ None。
    std::fs::write(&path, "{}").expect("写空设置");
    assert_eq!(factory.device_name(), None);

    // SAFETY: 同上，顺序执行内清理。
    unsafe { std::env::remove_var("YEBAN_SETTINGS_PATH") };
    let _ = std::fs::remove_dir_all(&dir);
}
