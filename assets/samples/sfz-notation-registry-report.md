# SFZ 记谱注册表报告

本文件由 `scripts/dev/sfz_notation_registry.py generate` 生成，不要手工编辑。

## 对账

- 扫描 SFZ 文件：1397
- 含音名写法（`key/lokey/hikey/pitch_keycenter`）的 SFZ：3
- 仅数字写法、按覆盖口径跳过且不进入注册表的 SFZ：1394
- 音名声明数：525
- 全库数字 key 声明（仅计数，不进入注册表）：77167
- 解析到的 region：65362
- 无 key 声明的 region：37064
- 注册表行数：525
- match：0
- mismatch：0
- unverified：525
- 未解析 sample：0
- 未解析 key/opcode：0
- 无 sample 的 region：0
- `*silence` region：0
- 未识别 header：0

`match + mismatch + unverified = registry_rows`。`unverified` 不是通过。

## Mismatch 可立线清单

当前为 0 行：本仓没有音频字节，所有行都无法取得 WAV `smpl` root。

## Unverified 原因汇总

- `no-audio-bytes`：注册表行数全部属于此类；manifest 只有 registry-only 指针，没有 WAV/FLAC/OGG/MP3/AIF 字节。
- `number-spelling-not-octave-evidence`：数字写法不作为八度证据；即使未来有音频，也不据此判 match。
- `name-without-octave`：音名缺八度时无法换算 MIDI。
- 未进入注册表的 region：无 sample、`*silence`、sample 无 manifest 条目；数量见上表。

## 未解析 sample（响亮列出）

无。

## 未解析 key/opcode（响亮列出）

无。

## 未识别 header

无。

## 未解析宏

无。
