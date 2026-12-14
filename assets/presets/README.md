# 工厂预制（系统预制，只读）

覆盖夜半支持的全部 48 套乐器与音源（含 18 套零下载内置预制与 30 套 SFZ 采样乐器预制），全部经过真实音频离线渲染与耳听调优（`draft: false`），开箱即用。格式见 `crates/yeban-model/src/preset.rs`（格式 v1，单份上限 64 KiB）。

## 覆盖范围（共 48 套）

- **零下载内置合成器预制（9 套，`yeban-synth`）**：Warm Analog Pad、Hollow Lead、Warm Organ、FM Bell、Glass Pluck、Sub Bass、Supersaw Lead、Acid Bass、Warm Electric Piano。无需下载外部采样库，新用户打开即可出声。
- **零下载内置物理建模预制（5 套，`yeban-modal`）**：Plucked String、Marimba Bar、Concert Timpani、Glass Plate、Concert Harp。采用低阻尼噪声激励与腔体调优，自然共鸣。
- **零下载内置合成鼓机预制（4 套，`yeban-drums`）**：Drums 808 Trap、Drums 909 Techno、Drums Lo-Fi Dusty、Drums Pop Punchy。基于 14 声部合成鼓机与 Anatomy 三层底鼓，搭配专属通道条、磁带暖度与房间混响，零下载开箱即用。
- **外部 SFZ 采样乐器预制（30 套）**：覆盖 `assets/samples/manifest.json` 登记的全部 30 款 SFZ 乐器（钢琴、弦乐、管乐、吉他、贝斯、风琴、民族弹拨、人声合唱、架子鼓与打击乐等）。

## 设计约定

- 标识：`sys:<乐器 slug>:<预制名>`；每款乐器均绑定默认预制，加载乐器时 `track.preset.autoLoad` 缺省 `true` 即自动应用完整通道条、混响/延迟发送与声相（`mix.pan`）。
- 通道条与空间效果：每套预制均包含针对音色特征调校的 HPF、四段参数 EQ、动态 EQ（按需）、压缩、声场宽度与低频单声道收束（`mono_below_hz`）、饱和、混响（Room/Plate/Hall）与延迟/Aux 发送，以及新手友好的宏观控制（`macros`）。
- 全部预制均经真实离线渲染与耳听验证，零削波（0 clip）、零静音、响度与立体声相位健康。

## 采样库依赖（30 套 SFZ 预制）

内置的 18 套 `yeban-synth` / `yeban-modal` / `yeban-drums` 预制不依赖外部采样库，始终可用；其余 30 套 SFZ 预制的 `instrument_sfz` 指向 `assets/samples/…`（约 9.4 GiB，不随安装包分发）。采样库缺失时：

- `yeban_list_presets` 仍正常返回全部 18 套内置预制，并在顶层返回 `sampleLibraryMissing` 提示与下载动作；
- 桌面 App 的「文件 → 原生预制库...」面板支持一键下载采样库，下载完成后就地刷新出全部 48 套预制。
