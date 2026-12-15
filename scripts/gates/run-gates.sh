#!/usr/bin/env bash
# 夜半门禁执行器 (Gate runner)。
#
# 规范来源: AGENTS.md §3 (DoD), docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md §5
#          docs/DEV_WORKFLOW.md (本机轻量 / CI 全量的分工)
#
# 三种档位:
#   light          格式 + 机械红线守卫。零编译, 任何机器都能跑。
#   crate <name>   在 light 基础上, 对**指定 crate** 跑 clippy + test。
#                  若该 crate 引入了重依赖 (slint/cpal/symphonia/...), 本机档位会拒绝,
#                  必须交给 CI —— 这正是「开发与测试解耦、异步」的落点。
#   full           workspace 全量门禁 (fmt/clippy/test/deny/schema/guards)。
#                  只在 CI 上跑; 本机执行需显式 YEBAN_ALLOW_HEAVY=1 才放行。
#
# 绝不接受管道化的门禁 (SKILL 规则 4): 所有命令的退出码都被显式检查,
# 任何一步红就立刻以非零码退出, 不允许 `| tail` 吞掉失败。
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO"

# 环境自适应 (受限沙箱里自动切换 CARGO_HOME/RUSTUP_TOOLCHAIN; 普通终端不改任何东西)。
# 之前这里直接调 `cargo`, 于是工作线在本机跑门禁时会卡在 fmt 那一步报权限错误 ——
# 那属于"工具摩擦变成阻塞", 必须消灭。
# shellcheck source=../dev/local-env.sh
source "$REPO/scripts/dev/local-env.sh"

MODE="${1:-light}"
shift || true

# 同时匹配两种写法 (AGENTS.md 推荐的是点号继承写法, 只匹配 `=` 会漏):
#   cpal = { workspace = true, optional = true }
#   cpal.workspace = true
HEAVY_RE='^[[:space:]]*(slint|slint-build|i-slint-[a-z-]*|cpal|symphonia|rubato|rayon|clack|nih-plug|vst3-sys|zip|flate2|hound|midly|midir|notify|rstar|signalsmith-stretch)([[:space:]]*\.workspace[[:space:]]*|[[:space:]]*)='

step() { printf '\n\033[1m== %s ==\033[0m\n' "$*"; }
fail() { printf '\033[31mFAIL\033[0m %s\n' "$*" >&2; exit 1; }
ok()   { printf '\033[32mok\033[0m   %s\n' "$*"; }

run() {
  local label="$1"; shift
  "$@" || fail "$label (exit=$?)"
  ok "$label"
}

gate_fmt() {
  step "cargo fmt --all --check"
  run "fmt" cargo fmt --all --check
}

gate_guards() {
  step "机械红线守卫 (scripts/guards/policy_check.py)"
  run "guards" python3 scripts/guards/policy_check.py
}

gate_latex_table_terminators() {
  step "LaTeX 表格行终止（longtable）"
  # docs/manual-latex 是文档卷的落点；main 尚未合入时，这里必须**显式**报告
  # 扫描范围为 0，⛔ 不能静默通过。合入后本函数自动执行真实扫描。
  if [[ ! -d "$REPO/docs/manual-latex" ]]; then
    printf '\033[33mSKIP\033[0m docs/manual-latex 不存在；LaTeX 表格行终止检查扫描范围为 0（合入后自动启用）\n'
    return 0
  fi
  run "latex-table-terminators" python3 scripts/gates/check_latex_table_terminators.py
}

gate_docs() {
  step "文档契约（链接 / 规范 ID / ID 字典 / 决策清单 / 门禁状态表 / 阶段状态表 / 三方对齐矩阵）"
  # ⚠ 每一条都必须走 `run` —— 裸调用会被**后面成功的命令**屏蔽。
  # 实测（由 `line/phase-status` 发现并复现）: 在 `check_gate_status.py` 之后插一条 `sys.exit(3)`,
  # `light` 仍 **EXIT=0** 且打印"门禁通过" —— 因为本函数只有 `set -uo pipefail`（无 `-e`）,
  # 返回值等于**最后一条命令**的退出码 ⇒ **三条守卫根本没能阻断门禁**（与该文件头部的自我承诺矛盾, L12 同族）。
  # ⇒ 凡是"守卫", 都必须把自己的失败**记进计数器**, 而不是靠 shell 的返回码传递。
  run "spec-ids" python3 scripts/gates/spec_id_audit.py --check
  run "id-dictionary" python3 scripts/gates/id_dictionary_audit.py
  run "decisions" python3 scripts/gates/check_decisions.py
  run "gate-status" python3 scripts/gates/check_gate_status.py
  run "phase-status" python3 scripts/gates/check_phase_status.py
  # 三方对齐矩阵（系统 / UI / MCP）：漏点名一个工具或方法、发明一个名字、汇总与逐行不符都变红。
  run "feature-alignment" python3 scripts/gates/check_feature_alignment.py
  run "docs" python3 scripts/gates/check_docs_links.py
  # 索引覆盖（T-FIX-2019701 / 审计 R1722-2）：链接不断裂不等于登记齐全 ——
  # docs/ 子目录与根级 md 未被 docs/README.md 链接登记即红。
  run "docs-index" python3 scripts/gates/check_docs_index.py
  # 活文档 crate::Name 引用（T-FIX-2019709 / 审计 R1727-4）：根 re-export
  # 改名/删除时文档引用静默漂移即红；ledger dated 层豁免。
  run "docs-crate-refs" python3 scripts/gates/check_docs_crate_refs.py
  # zh 术语译法统一（T-FIX-2019722 / 审计 R1711-2 G1/G2）：歌词时间轴 /
  # 打点录音 / 拍号映射 / 资产池 asset pool 规范名钉死，变体回潮即红点名。
  run "zh-glossary-terms" python3 scripts/gates/check_zh_glossary_terms.py
  # demo 登记三面对账（T-FIX-2019730 / 返工 T-FIX-2019711）：dependencies.json /
  # demo_download.rs DEMOS / repack REBINDS 任一漂移即红点名；examples 免登记。
  run "demo-registry" python3 scripts/gates/check_demo_registry.py
  # docs/mcp 生成漂移（T-FIX-2019710 / 审计 R1729-1）：注册表改了、生成页没重跑即红，
  # 逐文件点名；生成器 --check 与写盘共用同一渲染，无第二套逻辑。
  run "mcp-tool-docs-check" python3 scripts/docs/mcp_tool_docs.py --check
  # 26 效果器参数契约的组数/参数数与 schema 覆盖口径（T-FIX-2019735 / 审计 5255 F3/F4）：
  # 契约增删参数、或 schema 从「只描述 effectParams[]」滑成部分枚举即红点名。
  run "effect-param-coverage" python3 scripts/gates/check_effect_param_coverage.py
  # 冻结轨入口与放行清单三方一致（T-FIX-2019742 / 审计 R1743-5 F1+F2）：
  # md 回潮「GUI 尚无冻结入口」、GUI id 丢失、detail 文案或九语放行句漏项即红点名。
  run "frozen-track-entries" python3 scripts/gates/check_frozen_track_entries.py
  run "help-entries-reachable" python3 scripts/gates/check_help_entries_reachable.py
  # 手册 + 台账代码引用存在性（T-FIX-2019772 扩到 docs/ledger：存量失效引用
  # 在 ledger_code_ref_exemptions.txt 响亮登记，清单外新红点与失效清单条目都红）。
  run "manual-code-refs" python3 scripts/gates/check_manual_code_refs.py --include-ledger
  # 九语 ch07 装载根与 host.rs 装载门同一口径（T-FIX-2019725 / 审计 R1738-8 F1）：
  # `.vst3` 门只认 VST3 根，CLAP 根只参与扫描；锚行写回 CLAP 根或门改走扫描全集即红。
  run "manual-plugin-roots" python3 scripts/gates/check_manual_plugin_roots.py
  run "build-version-identity" python3 scripts/gates/check_build_version_identity.py
  run "font-weights" python3 scripts/gates/check_font_weights.py
  run "import-format-copy" python3 scripts/gates/check_import_format_copy.py
  # ch09 快捷键叙述与界面标签同一口径（T-FIX-2019497 / 审计 204）：A/B 盲听必须是方向性
  # 两句、IME 白名单一整段、三个开关标签双向；九语正文与 cli.rs/slint 任一掉队即红。
  run "ch09-shortcut-wording" python3 scripts/gates/check_ch09_shortcut_wording.py
  # 手册引用的界面串必须与 .po 的 msgstr 一致（T-FIX-2016386）：中文残留与大小写/斜杠空格漂移变红。
  run "manual-ui-quotes" python3 scripts/gates/check_manual_ui_quotes.py
  # 九语混响登记（六档/FDN 拓扑/预延迟容量/duck-gate_s-shimmer）与契约一致（T-FIX-2019969）。
  run "manual-reverb-registration" python3 scripts/gates/check_manual_reverb_registration.py
  # ch04 变调条目两路键位（T-FIX-2016466 / 裁决3535，源审计 T-AUDIT-20261211-023 F-01）:
  # `cli.rs` 把变调注册成裸 ↑/↓（半音）与 Shift+↑/↓（八度）两路，越界由
  # `clamp_pitch_delta` 整组夹紧保形；de/es/ja 的「常用操作」只写了 Shift 八度一路，
  # 用户按裸 ↑ 得到与文档不符的结果。零编译，只读 `.tex`，逐语断言半音 + 八度 + 组夹紧都在。
  run "ch04-transpose-keys" python3 scripts/gates/check_ch04_transpose_keys.py
  # CI 文档覆盖：`docs/CI_CD.md` 的 workflow 表必须覆盖 `.github/workflows/` 的**每个**文件，
  # 且标题里的「N 个 workflow」必须等于实际数（M7 复核：修前标题写四个、表里三行、实际五个，
  # 连 `release.yml` 都被文档正文引用却不在自己表里）。零编译、0.01 s 级。
  run "ci-doc-coverage" python3 scripts/gates/check_ci_doc_coverage.py
  gate_latex_table_terminators
  run "clippy-changed" bash scripts/gates/clippy-changed.sh
  run "handoff-snapshot" python3 scripts/gates/check_handoff_snapshot.py
  run "diagnostics-single-impl" python3 scripts/gates/check_diagnostics_single_implementation.py
  run "viewport-bounds-wiring" python3 scripts/gates/check_viewport_bounds_wiring.py
  # 模态外壳几何（T-FIX-2003214 / `ISS-MX3GLABJ-64E710`）: 15 个固定尺寸面板的
  # `x = (root.width - 设计宽) / 2` 在小工作区下会算成负数, 标题与右上 ✕ 被 root 的
  # `clip: true` 裁掉 —— 而**没有任何既有判据能看见它**: 无头平台 `scale_factor` 恒 1.0,
  # 断点判据只测 800–1920 的**逻辑**宽, 1920@200% 的等效逻辑宽 960 不在射程内。
  # 本判据零编译: 只读 `.slint` 文本 + 对收缩公式做 avail∈[32,4000] 的穷举越界证明。
  run "modal-shell-geometry" python3 scripts/gates/check_modal_shell_geometry.py
  # 底部 Dock 乐器菜单滚动（T-FIX-2016154 / `ISS-MXG6J0RI-13EE39`）: 菜单列 11 行 +
  # 标题共 362px，容器高却取 `min(Dock 高 - 44px, 内容高)`，默认 Dock 320px 时只有
  # 276px —— 末两行（混响半露、压缩器在窗口外）无从点到，而无头判据不跑窗口几何。
  # 本判据零编译：只读 `.slint` 文本，断言菜单列在 Flickable 内、容器上限公式未变，
  # 并对 Dock 高 200–480px 穷举证明末行在最大滚动后仍在 Dock 内。
  run "dock-menu-scroll" python3 scripts/gates/check_dock_menu_scroll.py
  # 导出路径输入框尾段可见（T-FIX-2019773 / 审计 R1662-3 F2）: 面板 560px、输入框
  # `560-48-84=428px`、JetBrains Mono 10px（6px/字符）⇒ 70 字符以上的路径在左对齐 +
  # 尾部硬裁剪下只剩开头的目录前缀，文件名与扩展名恰好被切掉 —— 而 `.slint` 里
  # "只有一个 TextInput、text 绑 root.path"看起来毫无问题，无头判据也不看对齐方式。
  # 本判据零编译：只读 `.slint` 文本，断言该输入框右对齐（溢出落在左端）、text 仍是
  # `<=> root.path` 直绑（值不得被 substr/elide 加工）、编辑语义三件仍在。
  run "export-path-tail-visible" python3 scripts/gates/check_export_path_tail_visible.py
  # Linux Tier-1 golden 清单（`crates/yeban-app/tests/golden/linux/MANIFEST.txt`）: 表里那 5 行
  # `filename / sha256 / bytes` 是**手工抄写**的, 仓库里没有任何生成器写它 ⇒ 抄错不会让任何
  # Rust 测试变红（`assert_matches_golden` 只读 PNG, 从不读 MANIFEST）。这条判据拿表逐行核对
  # **磁盘上的真实字节**（存在性 + sha256 + 字节数 + 无未登记文件 + 无重复行 + 表头/出处形状）。
  # 实测代价（本机 M2, 5 张各 6,222,418 字节）: 0.05 s ⇒ 属"零编译、任何机器都能跑"的 light 一族。
  # ⚠ 它是**门禁脚本**, 不是 policy guard: 不占 `G01..G21` 的编号, 现行 20 条守卫（G16 已废除）不受影响。
  run "golden-manifest(linux)" python3 scripts/gates/check_golden_manifest.py
  # `yeban-mcp` 的依赖方向规则（它自己的 Cargo.toml 写着"不拖音频栈进 MCP"）。
  run "mcp-dependency-direction" python3 scripts/gates/check_mcp_dependency_direction.py
  # `tests/*.rs` 零判据守卫：没有 `#[test]` 的文件照样编译并报绿（0 passed）⇒
  # "新增测试文件"与"新增判据"在读数上不可区分。7 个合法例外（4 个 harness=false 运行期腿
  # + 3 个 #[path] 判据包装）逐条登记，且每条都做机检（包装链里必须有 #[test] / [[test]]
  # 段仍写 harness=false）；新增未登记文件或例外变了性质 ⇒ 红。
  run "test-criteria-presence" python3 scripts/gates/check_test_criteria_presence.py
  # a11y/注册表判据名引用存在性（T-FIX-2019737）：23 个曾被台账引用而
  # 活代码不存在的判据名，12 个已按名重建（删判据即红），11 个已删除
  # 台账引用（复活引用即红）。范围只限这 23 个名字。
  run "a11y-criterion-refs" python3 scripts/gates/check_a11y_criterion_refs.py
  # UI 空心判据门禁（T-FIX-2006116）：行为判据名义下的源码 contains 空壳
  # （只读仓库源码再 `.contains`、无运行时信号）—— 新增/加厚即红；债务台账
  # `scripts/guards/ui_shell_criteria_baseline.json` 逐文件登记数量，只许降不许升。
  # 纯 Python 标准库、零编译，属 light 档。
  run "ui-shell-criteria" python3 scripts/guards/check_ui_shell_criteria.py
  # 滑块无障碍范围门禁（T-FIX-2019449）：每个 accessible-role: slider 必须在自身
  # 元素块内暴露 minimum/maximum/step，与九语 ch09 登记对齐；具名豁免清单为空。
  run "slider-accessible-range" python3 scripts/gates/check_slider_accessible_range.py
  # 手册截图尺寸门禁（T-FIX-2019473，审计 219 OBS-1）：\screenshot 宏只查文件
  # 存在，错误尺寸曾可静默入库；每张 figures PNG 必须 560×315（16:9），
  # pHYs 计数一并输出（无 pHYs 标未登记，不默认 DPI）。
  run "figures-png" python3 scripts/gates/check_figures_png.py
  # 纪律检查表门（账本 R261「五组」里**可无歧义机械化**的 3 条）:
  #   C1  `scripts/**` 里真代码含 `git commit` 的脚本必须由显式开关（--commit / DRY_RUN）把关
  #   C3  ci.yml 的上传步必须保留 `if-no-files-found: error`（⛔ 退回 `warn` 会让"没产出"变成绿）
  #   E1  ci.yml 按 crate 拆的 test 步必须带 `--no-fail-fast`（判据内部首败仍即停 ⇒ 拆分才是 N/N 的唯一机制）
  # 其余 24 条**如实登记为 non-mechanical**（需人读 + 各线自证），⛔ 不假装能机械化。
  # ⚠ 为什么只收 3 条: **门一旦误红就会被忽略** ⇒ 只收零假阳性的判据。这条纪律当场兑现过:
  # 该门首版直接在原文上 grep, 把 `worktree.sh` heredoc 里的**提示文字**当成真调用 ⇒
  # 已知绿喂变红（= A5/R264① 的"语料太宽"）⇒ 修法是扫前剥 heredoc 正文与整行注释。
  run "discipline-checklist" python3 scripts/gates/check_discipline_checklist.py
  # CI 覆盖元判据：`light` 可达的每个 python3 门禁都必须在 `.github/workflows/ci.yml`
  # 的 checks 里直调；新增门禁只进 run-gates、漏接 CI 即红（T-FIX-2006117）。
  run "light-gate-ci-parity" python3 scripts/gates/check_light_gate_ci_parity.py
}

gate_schemas() {
  step "JSON Schema 契约校验"
  # `--repo-assets` 是 MUST-GATE-014 的**本体**, 不是可选装饰:
  # 它逐份校验 `assets/**/manifest.json` 的结构、逐条执行 `licence_whitelist`(含与根清单
  # `allowed_licenses` 的交叉对账 / `commercial_usable`), 并逐项重算 SHA-256 与 size_bytes。
  # ⚠ 此前本机 `full` 调的是**不带**该开关的版本 ⇒ 这条判据**只**存在于 CI
  # (`ci.yml:172` / `release.yml:297`), 本机 full 全绿也可以带着一份坏清单。
  # 实测代价 (本机 M2, 各 3 次): 不带 = 0.26 s (4 份 schema); 带 = 0.93 / 0.94 / 1.15 s
  # (8 条 `[ok]`, 多校验 `assets/**` 下 **4** 份清单 —— 根指针 + brand/models/samples ——
  #  其中 `assets/samples/manifest.json` 一条就含 20 594 项) ⇒ 约 +0.7 s。
  # 为什么**不**下放到 `light`: light 档的定位是"零编译, 任何机器都能跑", 而 schema 一族
  # 本来就只跑在 full(light 连 `gate_schemas` 都不调用); 把一条要求 8.9 MB 清单在场 +
  # `jsonschema` 依赖的判据塞进 light, 换来的不是安全, 而是"在没取回素材的机器上变成环境错误"。
  # 宁可慢一拍也不静默跳过 ⇒ 只在真正跑 schema 的 full 档加开关。
  run "schemas" python3 scripts/gates/validate_schemas.py --repo-assets
}

# 依赖许可清单漂移检查: 需要 cargo metadata (不编译, 只解析), 因此属于"零编译"一族。
# 为什么放进 light 档: 工作线反馈"加依赖 → 本机全绿 → CI 红"必然复现 —— 因为这条判据
# 只在 CI 的 checks job 里跑。一条判据如果本机能跑却只放在 CI, 就会制造无谓的红。
# 直接跑在 light 档里, 让它在提交前就能发现。
gate_license_inventory() {
  step "依赖许可清单漂移检查"
  run "licenses" python3 scripts/gates/license_inventory.py --check
}

gate_deny() {
  step "cargo deny check (开源合规)"
  # 优先用 PATH 里的 cargo-deny; 也可以用预编译二进制并通过 YEBAN_CARGO_DENY 指过来
  # (docs/DEV_WORKFLOW.md: 不要为了装它在本机做一次重编译)。
  local deny_bin="${YEBAN_CARGO_DENY:-$(command -v cargo-deny || true)}"
  if [[ -z "$deny_bin" ]]; then
    fail "cargo-deny 未安装 (CI 上由 EmbarkStudios/cargo-deny-action 提供; 本机见 docs/DEV_WORKFLOW.md)"
  fi
  run "cargo-deny" "$deny_bin" --all-features check
}

#: 这些 crate 的**重依赖挂在 feature 后面** ⇒ 本机可以用 `--no-default-features` 真编译真跑
#: (ADR-0001 D19)。比"整条跳过"更有价值: 仍然是零重依赖的本机验证, 但仍然不跑重活。
#:
#: ⚠ 刻意**不用关联数组**: 开发机 macOS 自带的是 **bash 3.2**, 它没有 `declare -A`
#: （实测: `${ARR[key]}` 会被当成**算术下标**, 于是 `key` 里的 `-` 让 bash 报
#: `yeban: unbound variable`, 而且 `bash -n` 语法检查**照样通过** —— 只有真跑才暴露）。
#: 用 `case` 表达同一件事, 在 bash 3.2 与 5.x 上都成立。
light_variant_of() {
  case "$1" in
    yeban-engine) printf '%s' "--no-default-features" ;;
    *) return 1 ;;
  esac
}

heavy_deps_of() {
  # ⚠ 必须看**传递**依赖, 不能只看本 crate 的清单。
  #
  # 为什么: `yeban-mcp` 自己的清单里没有任何重依赖, 但它现在依赖 `yeban-render`
  # ⇒ 传递拉进 rayon/hound/midly。旧实现只看本 crate 清单 ⇒ 本机会**真的编译**这些重依赖,
  # 直接违背"本机不跑重活、CI 在 GitHub 上跑"的纪律(人类负责人第 7 轮重申)。
  # 判定逻辑住在 `scripts/dev/heavy-deps.py`(可单独测): 0=含重依赖 / 1=不含 / 2=无法判定。
  # 由 `line/mcp-render` 的 needs-7 发现, 集成者落地。
  python3 scripts/dev/heavy-deps.py "$1" >/dev/null 2>&1
  [[ $? -ne 1 ]]   # 0 或 2 都按"含重依赖"处理(2 = 拿不到图, 保守跳过)
}

legacy_heavy_deps_of() {
  local crate="$1"
  # ① 先用清单里的直接匹配快速命中(绝大多数情况到此为止, 不启动 cargo)
  local manifest="crates/$1/Cargo.toml"
  [[ -f "$manifest" ]] || manifest="spikes/$1/Cargo.toml"
  [[ -f "$manifest" ]] || return 1
  if grep -E "$HEAVY_RE" "$manifest" 2>/dev/null | grep -v '^[[:space:]]*#' | grep -q .; then
    return 0
  fi
  # ② 再看依赖图(resolve 图, 不编译任何东西; 只在 ① 没命中时才走这条路)
  local metadata
  metadata="$(cargo metadata --format-version 1 --no-deps 2>/dev/null)" || return 1
  python3 - "$crate" <<'PY' <<<"$metadata"
import json, sys
crate = sys.argv[1]
heavy = ("slint", "cpal", "winit", "symphonia", "rubato", "rayon", "hound", "midly")
data = json.load(sys.stdin)
# 用**本 crate 的直接依赖名**再走一层: `--no-deps` 只给成员自己的清单,
# 所以对每个直接依赖查它的清单(成员 → 一次即可覆盖 crates/* 之间的边)。
members = {pkg["name"]: pkg for pkg in data["packages"]}
pkg = members.get(crate)
if pkg is None:
    sys.exit(1)
names = {dep["name"] for dep in pkg["dependencies"]}
sys.exit(0 if names & set(heavy) else 1)
PY
}

gate_crate() {
  local crate="$1" extra=()
  if [[ -z "${YEBAN_ALLOW_HEAVY:-}" ]] && heavy_deps_of "$crate"; then
    if variant="$(light_variant_of "$crate")"; then
      # 重依赖在 feature 后面 ⇒ 跑**本机轻量变体**(不编译重依赖), 而不是整条跳过。
      extra=("$variant")
      printf '\033[33mNOTE\033[0m %s 的 %s 变体零重依赖, 本机用该变体真跑 (D19)\n' "$crate" "$variant"
    else
      printf '\033[33mSKIP\033[0m %s 含重依赖, 本机不编译 (交给 GitHub CI; 见 docs/DEV_WORKFLOW.md)\n' "$crate"
      return 0
    fi
  fi
  step "crate $crate: clippy --all-targets -D warnings ${extra[*]:-}"
  # ⚠ `"${extra[@]}"` 在 **bash 3.2 + set -u** 下、当数组为空时会报 `extra[@]: unbound variable`
  # （实测: 开发机 /bin/bash 是 3.2 ⇒ **除 yeban-engine 外所有 crate 的本机 crate 档都跑不起来**）。
  # CI 的 bash 5 不受影响, 所以这个 bug 只在本地暴露 —— 由 `line/model-no-compat` 的接手者抓到。
  run "clippy[$crate]" cargo clippy -p "$crate" --all-targets ${extra[@]+"${extra[@]}"} -- -D warnings
  step "crate $crate: test ${extra[*]:-}"
  run "test[$crate]" cargo test -p "$crate" ${extra[@]+"${extra[@]}"}
}

case "$MODE" in
  light)
    gate_fmt
    gate_guards
    gate_docs
    gate_license_inventory
    ;;
  crate)
    [[ $# -ge 1 ]] || fail "用法: run-gates.sh crate <crate-name> [更多 crate...]"
    gate_fmt
    gate_guards
    gate_docs
    gate_license_inventory
    for crate in "$@"; do gate_crate "$crate"; done
    ;;
  deny)
    gate_deny
    ;;
  full)
    if [[ -z "${CI:-}" && -z "${YEBAN_ALLOW_HEAVY:-}" ]]; then
      fail "full 档位只能跑在 CI 上。本机请用 light / crate <name>, 或显式 YEBAN_ALLOW_HEAVY=1。"
    fi
    gate_fmt
    gate_guards
    gate_docs
    gate_license_inventory
    gate_schemas
    step "cargo clippy --workspace --all-targets -- -D warnings"
    run "clippy[workspace]" cargo clippy --workspace --all-targets -- -D warnings
    step "cargo test --workspace --all-targets"
    run "test[workspace]" cargo test --workspace --all-targets
    gate_deny
    ;;
  *)
    fail "未知档位 '$MODE' (可选: light | crate <name> | full)"
    ;;
esac

printf '\n\033[32m门禁通过\033[0m (mode=%s)\n' "$MODE"
