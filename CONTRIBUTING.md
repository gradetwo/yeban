# 夜半 (Yeban) 开源贡献指南 (Contributing Guide)

感谢您对 **夜半 (Yeban) / Yeban DAW** 开源项目的关注与支持！本项目致力于基于 Slint + 纯 Rust 构建下一代专业级开源数字音频工作站。

参与本项目前，请先阅读[行为准则](CODE_OF_CONDUCT.md)；所有贡献者与维护者都应遵守。

---

## 1. 许可证与贡献者协议 (Developer Certificate of Origin - DCO)

本项目基于 **GNU General Public License v3.0 (GPLv3)**（带 CLAP 插件加载附加许可）开源。
为了维护开源社区的合规性与所有贡献者的合法权益，本项目采用 Linux 基金会的 **开发者原创证书 (Developer Certificate of Origin - DCO 1.1)** 机制：

- 您的每一次代码提交（Git Commit）必须包含 Signed-off-by 签名行（通过 `git commit -s` 自动生成）；
- 签名即代表您声明：该代码由您原创创作，或您有权依据 GPLv3 许可证将其贡献给本项目；
- 提交合并至本项目主分支后，即表示您同意该贡献永久以 GPLv3 许可证向全世界公开发布。

---

## 2. GPLv3 源代码分发规范与依赖管理 (Source Code Distribution)

依据 GPLv3 第 6 条的严格法律要求：
1. **源码完整性**：发布任何二进制发行版（Binary Releases）时，必须同步提供对应版本的完整源代码 Tarball，包含所有构建脚本、`Cargo.lock` 以及 `slint-build` 所需的原始 `.slint` 声明式源文件（Slint 编译生成的 Rust 中间结构体不构成合法源码替代）；
2. **`Cargo.lock` 必须纳入版本控制**：夜半 (Yeban) Workspace 包含最终的二进制执行程序（`crates/yeban-app` 与 `crates/yeban-mcp`），`Cargo.lock` 必须强制纳入 Git 跟踪管理，确保 100% 可重现构建；
3. **第三方依赖打包 (`cargo vendor`)**：发布流程分轻、重两档核验第三方依赖源码的完备性（GPLv3 §6(d)）。CI 发布档只跑轻档 `scripts/gates/check_vendor.sh`（不联网：核每个 `.slint` 都被 git 跟踪、`Cargo.lock` 确定、若 `vendor/` 是真 `cargo vendor` 产出则配置指向它且自洽）；真跑 `cargo vendor --locked` 的重档（`--full`，联网、约 795 MB）只在手动 `inventory` 档（`.github/workflows/gates-manual.yml`）执行，发布档把重档结论当作已由手动档判过的前提。

---

## 3. 开发环境与构建指令 (Development Setup)

### 3.1 基础依赖要求
- Rust 1.92+ (Stable toolchain；须与 `Cargo.toml` 的 `rust-version` 一致 —— ⛔ 这里不再手抄别的数)
- pkg-config（部分底层库构建所需）
- 操作系统底层音频库头文件（Linux: `libasound2-dev`）

完整系统依赖清单以 `docs/CI_CD.md` §3.2 为准（Linux runner 的系统前置依赖，含 Slint 编译所需的 fontconfig / freetype / xkbcommon / Wayland / X11 / GL 与 `fonts-noto-cjk`）。

### 3.2 常用开发指令
```bash
# 1. 检出代码
git clone https://github.com/gradetwo/yeban.git
cd yeban

# 2. 按受影响的 crate 运行单元测试与属性测试
cargo test -p <crate>

# 注意：本机勿用 `--workspace` 全量形态（AGENTS.md §5 禁止本机全量构建，
# 守卫脚本 scripts/dev/cargo-local.sh 会直接拒绝）；完整工作区测试交给 CI。

# 3. 运行代码格式化与 Clippy 静态检查
cargo fmt --all -- --check
cargo clippy -p <crate> --all-targets -- -D warnings

# 注意：本机勿用 `--workspace` 全量形态（AGENTS.md §5 禁止本机全量构建，
# 守卫脚本 scripts/dev/cargo-local.sh 会直接拒绝）；完整工作区 Clippy 交给 CI。

# 4. 运行无头模式 (Headless) 与 UI 自动化测试
SLINT_BACKEND=headless \
cargo test -p yeban-app

# 注意：无需 --features。slint 后端已在 crates/yeban-app/Cargo.toml 钉死
# （renderer-software / renderer-femtovg）；MCP 是 default 里的 in-process-mcp，
# 不是 slint 的 feature。MCP HTTP 监听绑动态端口 127.0.0.1:0，没有固定端口可配。

# 注意：Slint / MCP 等重依赖形态属 CI 范围、本机勿跑全量。

# 5. 启动开发版 GUI
cargo run -p yeban-app
```

---

## 4. 代码质量与实时音频约束 (Real-Time Safety Rules)

在向 `crates/yeban-engine`、`crates/yeban-dsp`、`crates/yeban-sfz` 提交 PR 时，必须严格遵循实时声学铁律：
1. **音频回调零分配 (Zero Allocation)**：音频渲染热路径（Render Callback）内严禁调用 `malloc`、`free`、`Box::new`、`Vec::push` 或任何隐式分配；
2. **零互斥锁与零阻塞调用 (Zero Locks / I/O)**：音频线程严禁持有 `std::sync::Mutex` 或执行文件读写、网络操作，所有主线程通信必须走无锁 SPSC（`rtrb` bulk API）；
3. **确定性浮点计算**：DSP 核心严禁引入平台不确定性数学函数，统一使用固定的采样块大小（128 点）与可重现浮点运算逻辑。

---

## 5. 提交信息、评审与门禁口径 (Commit Message, Review & Gates)

- **提交信息必须用英文**：负责人裁决，见 `docs/DEV_WORKFLOW.md`「Commit message language」节（"All commit messages must be written in English from now on"）；历史中文提交不重写。提交信息里写明"什么没做"，显式标注未验证项。
- **评审口径（DoD）**：见 `AGENTS.md` §3——编译零警告、自动化测试 100% 通过、规范 ID 闭环、基准无衰退、`cargo deny check` 通过、UI 变更双重验证，六条全部满足才算"完成"。
- **单次变更固定动作**：见 `docs/DEV_WORKFLOW.md` §2——先测量、选最小改动、先写判据、过门禁、提交并读判决、红修绿记账、未证实进 needs，顺序不能换。
- **只有 CI 的判决算数**：见 `AGENTS.md` §5.5——本地绿是参考；未读回的 CI 判决一律记为 `pending`，不得写成"通过"。
