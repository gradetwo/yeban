<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/png/yeban-lockup-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/png/yeban-lockup-light.png">
    <img src="assets/brand/png/yeban-lockup-light.png" alt="夜半 (Yeban)" width="220">
  </picture>
</p>

<p align="center">
  <strong>简体中文</strong> · <a href="README.md">English</a>
  &nbsp;|&nbsp;
  <a href="https://yeban.wangda.today">官网</a> ·
  <a href="docs/README.md">文档索引</a>
</p>

---

# 夜半 (Yeban) — 专业桌面 DAW

夜半是用 Rust 编写的开源数字音频工作站：Slint 原生界面 + 纯 Rust 低时延实时音频引擎。带有完整的 MCP 工具面，AI agent 可以通过它作曲、编曲和混音，与人一起在桌面 GUI 前并肩创作。

**许可证**：GNU General Public License v3.0 (GPLv3)，附 GPLv3 §7 允许的 CLAP 专有插件加载例外。见[法律](#法律)。

## 下载

以下安装包来自持续滚动的 **nightly** 构建（跟踪 `main` 分支；未签名——macOS 版为 ad-hoc 签名、未经公证）：

由于安装包未签名，SmartScreen、Microsoft Defender 或其他防病毒软件可能弹出未知发布者或误报提示并拦截。先用发布页的 `SHA256SUMS` 核对下载文件的哈希，核对一致后再按系统提示放行；不要把关闭防病毒软件当作常规步骤，哈希不一致时不要放行，重新下载。

<!-- 升版同步：下方五条下载 URL 内含根 Cargo.toml 的版本号（README.md 另有五条），升版时十处一并改。 -->

| 平台 | 安装包 |
| :--- | :--- |
| Windows (x86_64) | [MSI 安装包](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-pc-windows-msvc.msi) |
| macOS (Apple Silicon) | [DMG 镜像](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-aarch64-apple-darwin.dmg) |
| macOS (Intel) | [DMG 镜像](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-apple-darwin.dmg) |
| Linux (x86_64) | [DEB 安装包](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-x86_64-unknown-linux-gnu.deb) |
| Linux (arm64) | [DEB 安装包](https://github.com/gradetwo/yeban/releases/download/nightly/yeban-0.0.1-aarch64-unknown-linux-gnu.deb) |

便携版 `.tar.gz` 压缩包与 `SHA256SUMS` 见 [nightly 发布页](https://github.com/gradetwo/yeban/releases/tag/nightly)；全部版本见 [Releases](https://github.com/gradetwo/yeban/releases)。

## 帮助与手册

五本手册（用户手册、乐器与合成器、乐理、编曲与配器、混音）在网站上有中文版和英文版：在线阅读见 [yeban.wangda.today/help](https://yeban.wangda.today/help/)，或直接下载 PDF：

| 手册 | 中文 PDF | English PDF |
| :--- | :--- | :--- |
| 用户手册 | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-user-guide-en.pdf) |
| 乐器与合成器 | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-instruments-en.pdf) |
| 乐理 | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-music-theory-en.pdf) |
| 编曲与配器 | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-arrangement-en.pdf) |
| 混音 | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-zh.pdf) | [PDF](https://yeban.wangda.today/help/pdf/yeban-manual-mixing-en.pdf) |

## 界面截图

当前界面，打开工程后的编曲视图：

[![轮播图：编曲视图（扁平主题）、同一编曲视图的拟物主题、下坞混音控制台、终端界面](assets/screenshots/slideshow.gif)](https://yeban.wangda.today/#interface)

## 强大功能

- **Songmap 整曲总览图**（`get_song_overview` MCP 工具，或 CLI `--export-song-overview`）：一幅小节级四层诊断图——能量、频率、疏密、情绪——附自动异常诊断、段落期望包络带、3 档流派预设（`default` / `orchestral` / `electronic`）、谱面力度虚线、A/B 快照对比（`compare_song_snapshots` MCP 工具）与段内自相似度检查。
- **命令行母带**：`--loudness-target` 配 `--true-peak-ceiling`，在 `--export-wav` 上应用响度目标；目标达不到就响亮失败，绝不静默降级。
- **批量操作与分轨**：`--apply-ops` 把一文件编曲操作一次提交；`--export-stems` 分轨导出，与 MCP 工具同一后端。
- **采样库编辑器**：`--edit-samples` 把每个采样的音准校到 ±0.5 音分以内（FFT 基频），合成 mf/f 力度层并做 RMS 归一化。
- **音频切片器**：`--slice-audio` 检测起音、按音节切分、变调 / 变速 / 磁带变速，写出 SFZ 采样区。
- **歌词轨**：`--export-lyrics` 只读工程里的歌词时间轴并导出 LRC（歌词进工程只有 MCP `setLyrics` 与 MIDI 音节两条入口）。
- **工程自带一切**：用到的采样与 SFZ 定义内嵌进 `.yeban` 容器；渲染先查容器内嵌、再查磁盘；旧工程渲染不变。
- **原生预制**：4 个 MCP 工具（`yeban_list_presets`、`yeban_apply_preset`、`yeban_save_preset`、`yeban_preset_bypass`）与 **205 个工厂预制**（覆盖原声、管弦、国风/民族、电子、合成器与混音链），载入即带调好的处理，不是干声。
  - 采样型工厂预制绑定采样库：安装包**不带**登记集 9.168 GiB 采样库（`assets/samples/`，20,593 个文件；口径见 `docs/SFZ_SAMPLE_ACQUISITION.md`）。采样库缺失时，预制面板不逐条报 `FileNotFound`，而是一条「采样库未安装」说明 + 「下载采样库」按钮（`yeban_list_presets` 顶层同口径给出 `sampleLibraryMissing`/`downloadSize`）；下载完成后面板就地刷新。
- **歌声合成（经外部 SVS 服务）**：`synthesize_singing` 提交谱子、`svs_job` 取回结果——夜半是 MCP 客户端，合成在伶人 SVS 服务侧进行。
- **62 个 MCP 工具**（意图 API v2）与 **VST3/CLAP 插件宿主**（进程内；跨进程隔离为二期）。

## 可选组件与模型权重

三态引导与一键下载器的交互语义借鉴 `Naiteiy/music-cover`（MIT）的缺失依赖处理思路；此处的 Rust 实现与下载框架为原创（借方法不借代码）。

夜半使用一套通用的**可选组件下载框架**（`yeban-services::optional_components`）按需获取模型权重与第三方接口（例如外部 SVS 服务与声码器权重），安装包不捆绑大体积权重。打开 **设置 → 可选组件与权重...**（或顶部的缺失依赖横幅）即可查看三态（就绪 / 缺失 / 下载中或失败可重试）、三步引导和显示下载体积的一键下载按钮；可选组件也可以按需单独下载。

首个用例是 **Stem Fission**（`facebook/stem-fission`）：

| 项目 | 组成（文件） | 体积 | 是否必需 |
| :--- | :--- | ---: | :--- |
| Stem Fission Small 权重 | encoder + separator | 1,774,401,470 字节（约 1.8 GB） | 必需：计入缺失胶囊计数，并作为 Stem Fission 功能入口门禁 |
| Stem Fission Large 权重 | encoder + bass + drums + vocals | 4,136,593,336 字节（约 4.1 GB） | 可选：永不进入缺失计数 |

- **署名与许可**：Stem Fission 的代码与权重采用 MIT 许可，版权归 Meta / `facebook/stem-fission`（上游 `LICENSE`：<https://huggingface.co/facebook/stem-fission/blob/main/LICENSE>）。PupuM2D encoder 另有 `LICENSE_PupuM2D` 许可声明（<https://huggingface.co/facebook/stem-fission/blob/main/LICENSE_PupuM2D>），再分发权重时请保留这两份声明。模型来源：<https://huggingface.co/facebook/stem-fission>。
- **镜像与完整性**：每个工件都以字节数与 SHA-256 固定。下载按 `hf-mirror.com` → `modelscope.cn` → `huggingface.co` 顺序回退，带退避重试、HTTP Range 断点续传、写前磁盘空间预检，取消/中断保留 `.part`；只有在大小与 SHA-256 校验通过后才重命名落盘。失败的工件会点名原因并给出重试动作，单件失败不会中断其余工件。
- **存储位置**：权重存放在平台数据目录（Linux：`~/.local/share/yeban/optional-components`；macOS：`Application Support`；Windows：`%APPDATA%`），可用 `YEBAN_OPTIONAL_COMPONENTS_DIR` 覆盖；也可用 `YEBAN_OPTIONAL_MANIFEST` 指定外部 JSON 清单。
- **范围**：本次实现通用框架与 Stem Fission 权重下载，不包含 Stem Fission 推理接入本身。

## 状态与平台支持

夜半在积极开发中。引擎确定性地渲染音频；未指定 `--open` 时，主窗口先打开启动工程选择器（新建、最近、演示、模板）；实时 MIDI 输入支持三轴 MPE 表现力（单声道弯音、通道触后与 CC 74 滑音）。启动与工程流程见 [工程管理](docs/manual/02-projects.md)。路线图见 [docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md](docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md)。

安装后可在启动选择器的“演示工程”分类下载官方工程。要同时列出本地演示，把 `YEBAN_DEMOS_DIR` 设为存放 `.yeban` 文件的目录。

macOS、Linux 与 Windows 均有完整测试。UI 层面还在完善。

## 从源码构建

需要 Rust 1.100.1（由 [`rust-toolchain.toml`](rust-toolchain.toml) 钉死，`rustup` 会自动安装）、C++ 编译器与 `libclang`（`yeban-dsp` 构建时用 `bindgen` 生成绑定）。

**Linux (Debian/Ubuntu)**

```bash
sudo apt-get install -y clang libclang-dev pkg-config libfontconfig1-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libgl1-mesa-dev libasound2-dev
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

**macOS**

```bash
xcode-select --install
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

**Windows**

安装 LLVM，并把 `LIBCLANG_PATH` 指向含 `libclang.dll` 的目录，然后：

```bat
git clone https://github.com/gradetwo/yeban.git
cd yeban
cargo build --release -p yeban-app
```

运行：`cargo run --release -p yeban-app`（无显示器的机器加 `-- --headless`）。内存吃紧的机器改用 `cargo build --profile release-small -p yeban-app`。完整命令行参考（`--help` 列全部开关与退出码）、MCP 服务形态与开发工作流见[文档索引](docs/README.md)。

## 用夜半创作的作品

**[《慢性崩溃环 THE CHRONIC MOBIUS》](https://trilogy.wangda.today)**——用夜半创作的三部曲作品。三章——I. 雨声太吵、II. 失语呢喃、III. 潮·失——组成一个沉浸式视觉体验，点击拓扑节点跃迁情绪相位。

▶ 试听《雨声太吵》（4 分 24 秒，[直接播放](https://trilogy.wangda.today/assets/05-yushengtaichao.mp3)）——完整体验在[三部曲站](https://trilogy.wangda.today)，视觉配合音乐。

## 法律

| 文件 | 内容 |
| :--- | :--- |
| [`LICENSE`](LICENSE) | GNU GPLv3 完整文本，附 GPLv3 §7 的 CLAP 插件加载例外 |
| [`LEGAL.md`](LEGAL.md) | 第三方商标声明、Slint 双轨授权、VST3 SDK MIT 路径、资产政策 |
| [`TRADEMARK.md`](TRADEMARK.md) | “夜半 / Yeban”商标使用指南 |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | 参与开发（DCO 1.1、代码风格、GPLv3 源码分发规则） |
| [`SECURITY.md`](SECURITY.md) | 漏洞报告通道 |
| [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) | 第三方依赖与资产许可审计，及源码级移植出处 |

基于本项目 Fork 并闭源分发，须自行向 SixtyFPS GmbH 获取 Slint 商业许可（见 [`LEGAL.md`](LEGAL.md)）。

## 出处与致谢

夜半不重复造已有的轮子。最大的一处复用是约 8,000 行无依赖、零分配、带单元测试的 MIT Rust DSP 代码，来自一个更早的本地项目（`synth-core`），已移植进 `yeban-dsp`，逐文件出处记在 [`docs/ledger/dsp-core-provenance.md`](docs/ledger/dsp-core-provenance.md)，致谢记在 [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) §3。

原生模态共振器核心（`yeban-dsp::modal`）参照 tiagolr 的 [RipplerX](https://github.com/tiagolr/ripplerx) 算法（GPL-3.0，与夜半同协议；未移植 JUCE 框架代码），其谱系经 Rippler2 上溯到 [Saike's Partials](https://github.com/JoepVanlier/JSFX)（MIT）。双共振器级采用两只弹簧耦合振子的简正频率、并联拓扑；公式与 [MechanOdd](https://github.com/odoare/MechanOdd) 的数学部分交叉核对（仅数学——其代码许可未声明，未取代码）。逐模型出处、参数、验收判据与完整选型审计见 [`docs/ledger/modal-synth.md`](docs/ledger/modal-synth.md)。

完整复用审计见 [`docs/ledger/legacy-reuse-audit.md`](docs/ledger/legacy-reuse-audit.md)。

---

<p align="center">
  <sub>夜半 (Yeban) — GPLv3 · <a href="https://yeban.wangda.today">yeban.wangda.today</a> · <a href="mailto:yeban@wangda.today">yeban@wangda.today</a></sub>
</p>
