//! T-FIX-2012323：含 MidiCc 自动化与插件绑定的工程必须被 `schemas/project.schema.json` 接受。
//!
//! 覆盖 schema 的两处漂移修复：
//!   ① `AutomationTarget::MidiCc`（自动化泳道 + 宏映射两处 `oneOf` 各补一分支）；
//!   ② `DeviceDefinition.plugin`（音轨设备链 + 逐件链设备链两处对象各补一属性）。
//!
//! 另覆"旧文档"形态：`channel: None` 的 MidiCc 目标与 `class: None` / 空 `state`
//! 的插件绑定 —— 三个可选字段都不落盘，schema 必须同样接受；并断言序列化文本里
//! 不出现 `"class": null`（`PluginBinding::class` 的 `skip_serializing_if` 补钉）。
//!
//! 校验用仓库自己的门禁脚本（`scripts/gates/validate_schemas.py`）+ Python jsonschema ——
//! 独立实现，不是"serde 能读回自己写的"。与 yeban-mcp `container_store.rs` 判据 8 同款：
//! 本环境没有 python3 + jsonschema 时显式跳过（`[skip]`），⛔ 不伪装成通过。
//! 样本目录落在 crate 的 `target/` 下（`/tmp` 是 512 MiB tmpfs，不可依赖）。
//!
//! 防掏空：断言序列化后的 JSON 文本里真的出现 `"MidiCc"` 与 `"plugin"` —— 若两处
//! 增量因 `skip_serializing_if` 静默丢了，本判据必须红而不是对旧形状空转。

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, DeviceDefinition,
    DeviceKind, MacroMapping, PluginBinding,
};
use yeban_model::samples::filled_project;
use yeban_model::{CurveType, EntityId};

/// 仓库根（`scripts/gates/**` 的相对基准）。
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("仓库根")
}

fn python_jsonschema_available() -> bool {
    Command::new("python3")
        .args(["-c", "import jsonschema"])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[test]
fn project_with_midicc_lane_and_plugin_device_is_accepted_by_the_project_schema() {
    let mut project = filled_project();
    let track_id = project
        .tracks
        .keys()
        .copied()
        .find(|id| *id != project.master_bus_track_id)
        .expect("filled_project 必须有非主总线轨");

    // ① MidiCc 自动化泳道（controller 74 = 滤波截止类连续控制器；channel 显式写 Some(0)，
    //    让 `channel` 也落进 JSON，而不是被 skip_serializing_if 省掉）。
    let lane_target = AutomationTarget::MidiCc {
        track_id,
        controller: 74,
        channel: Some(0),
    };
    let point_id = EntityId::new();
    project
        .tracks
        .get_mut(&track_id)
        .expect("轨")
        .automation_lanes
        .insert(
            lane_target,
            AutomationLane {
                target: lane_target,
                points: BTreeMap::from([(
                    point_id,
                    AutomationPoint {
                        id: point_id,
                        tick: 0,
                        value: 64.0,
                        curve: CurveType::Linear,
                    },
                )]),
                read_enabled: true,
                write_mode: AutomationWriteMode::Touch,
                domain: None,
            },
        );

    // ①（同）宏映射里也挂一个 MidiCc 目标 —— 覆盖第二处 target oneOf（macros 侧）。
    let track = project.tracks.get_mut(&track_id).expect("轨");
    track.macros.push(yeban_model::project::MacroParameter {
        name: "Filter".to_owned(),
        value: 0.5,
        mappings: vec![MacroMapping {
            target: lane_target,
            depth: 32.0,
        }],
    });

    // ② 带插件绑定的设备（path + class + state 三个字段全写进 JSON）。
    let device_id = EntityId::new();
    track.devices.push(DeviceDefinition {
        id: device_id,
        name: "stub-gain".to_owned(),
        kind: DeviceKind::ExternalEffect,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: Some(PluginBinding {
            path: "stub:gain".to_owned(),
            class: Some("Gain".to_owned()),
            state: vec![0x11_u8, 0x22, 0x33, 0x44],
        }),
    });

    // ③ "旧文档"形态：`channel: None` 的 MidiCc 目标与 `class: None` / 空 `state`
    //    的插件绑定 —— 三个可选字段都不落盘，schema 必须同样接受（缺省 = 旧行为）。
    //    若 `PluginBinding::class` 漏了 `skip_serializing_if`，写入器会写出
    //    `"class": null`，而 schema 的 class 是 `{"type": "string"}` ⇒ 写入器自己的
    //    输出被门禁误杀（T-FIX-2012323 补钉，见 `PluginBinding::class` 上的注）。
    let lane_target_no_channel = AutomationTarget::MidiCc {
        track_id,
        controller: 1,
        channel: None,
    };
    let point_id_2 = EntityId::new();
    track.automation_lanes.insert(
        lane_target_no_channel,
        AutomationLane {
            target: lane_target_no_channel,
            points: BTreeMap::from([(
                point_id_2,
                AutomationPoint {
                    id: point_id_2,
                    tick: 0,
                    value: 0.0,
                    curve: CurveType::Linear,
                },
            )]),
            read_enabled: true,
            write_mode: AutomationWriteMode::Touch,
            domain: None,
        },
    );
    track.macros.push(yeban_model::project::MacroParameter {
        name: "ModWheel".to_owned(),
        value: 0.0,
        mappings: vec![MacroMapping {
            target: lane_target_no_channel,
            depth: 1.0,
        }],
    });
    let device_id_2 = EntityId::new();
    track.devices.push(DeviceDefinition {
        id: device_id_2,
        name: "stub-sine".to_owned(),
        kind: DeviceKind::ExternalInstrument,
        bypassed: false,
        params: Vec::new(),
        latency_samples: 0,
        plugin: Some(PluginBinding {
            path: "stub:sine".to_owned(),
            class: None,
            state: Vec::new(),
        }),
    });

    // 模型自身必须先接受这份工程（否则 schema 绿了也是"模型写不出它"的假绿）。
    project
        .validate()
        .expect("含 MidiCc 泳道与插件绑定的工程必须通过模型校验");

    let text = serde_json::to_string_pretty(&project).expect("工程序列化");
    assert!(text.contains("\"MidiCc\""), "JSON 里必须真的有 MidiCc 目标");
    assert!(text.contains("\"plugin\""), "JSON 里必须真的有 plugin 绑定");
    assert!(
        text.contains("\"controller\": 74"),
        "JSON 里必须真的有 controller 74"
    );
    assert!(
        !text.contains("\"class\": null"),
        "class: None 必须不落盘（否则 schema 的 {{\"type\": \"string\"}} 会拒收写入器自己的输出）"
    );

    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("schema-acceptance-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(&scratch).expect("建样本目录");
    fs::write(scratch.join("project.midicc-plugin.json"), &text).expect("写样本");
    let script = repo_root()
        .join("scripts")
        .join("gates")
        .join("validate_schemas.py");
    let output = match Command::new("python3")
        .arg(&script)
        .arg("--samples-dir")
        .arg(&scratch)
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            let _ = fs::remove_dir_all(&scratch);
            println!("[skip] 无法启动 python3 ({error}): 本判据在本机显式跳过, 不伪装成通过");
            return;
        }
    };
    let _ = fs::remove_dir_all(&scratch);
    if !python_jsonschema_available() {
        eprintln!(
            "[skip] 本环境没有 python3 + jsonschema, 无法用 Python 独立实现复核契约 \
             (Windows runner 不带该依赖); 这不是通过, 只是本环境做不了这条判据"
        );
        return;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "含 MidiCc 自动化与插件绑定的工程必须被 schemas/project.schema.json 接受:\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("project.midicc-plugin.json"),
        "脚本必须**真的**校验了这一份样本（否则'通过'可能是空转）:\n{stdout}"
    );
}
