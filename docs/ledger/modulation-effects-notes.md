# 调制效果（合唱 / 镶边 / 颤音）落地记录（T-FIX-2012500）

本单把三件调制效果从 DSP 接到投影、离线渲染、实时引擎三条通路，三者共用
`crates/yeban-dsp/src/modulation.rs` 的同一份实现。

## 唯一实现

- `ModulationKind::{Chorus, Flanger, Vibrato}` 给出族前缀 `chorus_` / `flanger_` / `vibrato_`。
- 参数：`rate_hz`、`depth_ms`、`delay_ms`、`feedback`、`mix`、`stereo_phase`；每族有
  自己的默认值（见 `ModulationParams::for_kind`）。
- 延迟线上限 `MAX_DELAY_SAMPLES = 8192`（40 ms @ 192 kHz = 7680 帧），构造期分配；
  `set_params` / `process_*` 零分配、零锁、零 I/O。
- LFO 用 `libm::sinf`；右声道相位由 `stereo_phase` 偏移，单声道只推左线。

## 三条通路

| 通路 | 投影 | 执行 | 参数自动化 |
| :--- | :--- | :--- | :--- |
| 离线渲染 | `yeban_render::InsertChain::from_devices` → `modulation: Vec<ModulationParams>` | `InsertRuntime::process` / `process_with_key`，通道条后、瞬态/磁带前 | `automation::static_insert_field_value` 与 `apply_device_params` |
| 实时引擎（轨链） | `yeban_engine::InsertParams::from_devices` → `modulation()` | `EngineRuntime` 的 `modulation_pool`，逐样本、通道条后 | `DeviceParamField::Modulation` 已进设备参数枚举 |
| lane 组链 | `LaneGroupParams::insert().modulation()` | `process_lane_insert_chain` 的 `lane_modulation_pool` | 静态参数随快照武装；与轨链同序 |

## 参数名

每族后缀：`rate_hz`/`rate`、`depth_ms`/`depth`、`delay_ms`/`delay`、`feedback`/`fb`、
`mix`/`wet`、`stereo_phase`/`phase`。拼写表只在
`yeban_dsp::device_param::ModulationField` 一处；投影与自动化都调它，避免两套名单漂移。

同一台设备混用两个族前缀时，按设备参数出现顺序第一个族胜；一台轨/组只取第一台
非旁通、且含可识别调制参数的 `InternalEffect` 设备作为来源（与既有插入链投影同口径）。

## 判据

- `yeban-dsp`：9 条（三族默认/覆盖、DC 块被合唱改变、颤音全湿、`mix=0` 直通、
  立体声相位去相关、非有限参数钳制）。
- `yeban-mix`：2 条（三族默认与覆盖、旁通/非内置不投影）。
- `yeban-engine`：1 条（flanger 只投影调制、不误武装其他五件）。
- `yeban-render`：1 条（chorus 投影进 `InsertChain` 后离线 `process` 真的改变音频）；
  另有设备参数恒等判据覆盖 `DeviceParamField::Modulation`。

## 边界

- `mix = 0` 的静态链仍投影（与延迟/采样延迟同口径），运行态不推进；自动化泳道
  可从 0 拉起。
- 调制不引入额外 PDC 延迟（短延迟线在级内，不改变节点声明延迟）。
