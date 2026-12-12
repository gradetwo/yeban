# 工厂预制（系统预制，只读）

设计稿 `~/workspace/yeban-preset-design.md` §3 的首批 6 件。格式见
`crates/yeban-model/src/preset.rs`（格式 v1，单份上限 64 KiB）。

- 标识：`sys:<乐器 slug>:<预制名>`；每乐器一个默认预制，绑定乐器时
  `track.preset.autoLoad` 缺省 `true` 即自动应用。
- 全部是乐器调优（`scope: instrument`）：只动 instrument、strip、sends
  三类；不动混音、不动路由结构。
- **数值全是草案值，待耳验。** 耳验门是 Wang 的耳朵，数字只诊断。
  散文未给具体值的地方（如吉他高通频率、长笛气息频段量、混响/卷积对象
  的内部参数）暂取缺省或同类值，各文件 `draftNote` 里写明，耳验时定。
- 宏的 `mappings` 目前为空：宏名与位置随预制走，绑定到通道条/发送参数
  的映射待引擎侧宏目标落定后补（不编造目标）。

## 采样库依赖（9.4 GiB，不随包分发）

六件工厂预制的 `instrumentSfz` 都指向 `assets/samples/…`，样本本体**不**随安装包
分发（`manifest.json` 的 `counts.bytes_upstream` ≈ 10,061,836,870 字节，展示口径
「9.4 GiB」）。采样库缺失时：

- `yeban_list_presets` 顶层返回 `sampleLibraryMissing`（含 `message`、`size`、
  `downloadSizeBytes`、`download.action = sample-library-download`、
  `affectedPresetIds`），六个 `parseError: FileNotFound` 的条目**不再**逐条列出；
- 桌面 App 的「文件 → 原生预制库...」面板显示同一条说明 + 「下载采样库」按钮；
- 下载完成后面板就地刷新出六条工厂预制，无需关掉重开。
