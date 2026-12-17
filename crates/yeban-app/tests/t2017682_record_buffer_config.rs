//! T-FIX-2017682：缓冲档位循环与录音块长一致性（审计 258 A4/B2）。
//!
//! - A4：走带栏缓冲标签六档（64/128/256/512/1024/2048），热切换循环
//!   必须六档全可达（256/1024 不许被跳过）。活尖端已由 T-FIX-2016697
//!   修复，本判据钉住不回退。
//! - B2：录音输入腿此前硬编码 `DEFAULT_BLOCK_FRAMES`（128），不走已存
//!   缓冲档位——用户在设置/走带栏选的档位只作用于输出腿，录音开流
//!   永远 128。修复后与输出腿同口径：已存档位优先，无已存/非法值
//!   落回默认 128。

use yeban_app::record_device::DeviceInputFactory;
use yeban_app::record_wav::RecordOptions;
use yeban_app::settings::{
    AUDIO_BUFFER_SIZE_OPTIONS, next_audio_buffer_size, resolve_audio_buffer_frames,
};

/// A4：六档循环全可达，256/1024 在链上。
#[test]
fn buffer_cycle_reaches_every_tier() {
    assert_eq!(AUDIO_BUFFER_SIZE_OPTIONS, &[64, 128, 256, 512, 1024, 2048]);
    let mut seen = Vec::new();
    let mut current = AUDIO_BUFFER_SIZE_OPTIONS[0];
    for _ in 0..AUDIO_BUFFER_SIZE_OPTIONS.len() {
        seen.push(current);
        current = next_audio_buffer_size(current);
    }
    assert_eq!(seen, AUDIO_BUFFER_SIZE_OPTIONS, "一圈必须走满六档");
    assert_eq!(current, 64, "2048 之后回到 64");
}

/// B2：录音开流块长走已存缓冲档位；无已存/非法值落回默认 128。
///
/// 单个测试内顺序切换设置文件，避免同进程并行改环境变量竞态。
#[test]
fn record_engine_config_uses_stored_buffer_size() {
    let dir = std::env::temp_dir().join(format!("yeban-t2017682-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时设置目录");
    let path = dir.join("settings.json");
    // SAFETY: 本测试二进制内只有本测试读写该环境变量，且顺序执行。
    unsafe { std::env::set_var("YEBAN_SETTINGS_PATH", &path) };

    let options = RecordOptions::default();

    // 已存 512 ⇒ 录音腿必须请求 512，不许硬编码 128。
    std::fs::write(&path, r#"{"audio_buffer_size":512}"#).expect("写已存档位");
    assert_eq!(
        DeviceInputFactory::engine_config(&options).block_frames,
        512,
        "录音块长必须走已存缓冲档位"
    );

    // 已存 64（最小档）同样生效。
    std::fs::write(&path, r#"{"audio_buffer_size":64}"#).expect("写已存档位");
    assert_eq!(DeviceInputFactory::engine_config(&options).block_frames, 64);

    // 无已存档位 ⇒ 落回默认 128。
    std::fs::write(&path, "{}").expect("写空设置");
    assert_eq!(
        DeviceInputFactory::engine_config(&options).block_frames,
        128,
        "无已存档位落回默认块长"
    );

    // 非法档位（不在六档内）⇒ 落回默认 128，不许把野值喂给设备。
    std::fs::write(&path, r#"{"audio_buffer_size":999}"#).expect("写非法档位");
    assert_eq!(
        DeviceInputFactory::engine_config(&options).block_frames,
        128,
        "非法已存档位落回默认块长"
    );

    // SAFETY: 同上，顺序执行内清理。
    unsafe { std::env::remove_var("YEBAN_SETTINGS_PATH") };
    let _ = std::fs::remove_dir_all(&dir);
}

/// T-FIX-2020138：启动/开工程后走带栏读数按同一解析口径初始化；默认工程显示 256，
/// 已存 512 显示 512，首次点按从当前档位循环而不是从 128 起跳。
#[test]
fn initial_buffer_readout_resolves_project_default_and_stored_tier() {
    assert_eq!(
        resolve_audio_buffer_frames(None, 256),
        256,
        "默认工程显示 256"
    );
    assert_eq!(
        resolve_audio_buffer_frames(Some(512), 256),
        512,
        "已存 512 显示 512"
    );
    assert_eq!(next_audio_buffer_size(256), 512, "默认 256 首次点按到 512");
    assert_eq!(
        next_audio_buffer_size(512),
        1024,
        "已存 512 首次点按到 1024"
    );
}
