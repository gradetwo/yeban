# SFZ 采样资源解析规则（asset-resolution）

本文件把「一份 SFZ 里写下的路径，最终读到哪个文件」这件事的全部规则收在一处。
每条规则都给出代码出处（文件 ＋ 函数），与代码不一致时**以代码为准**、并请顺手修本文件。

适用面：`yeban_load_sfz` 装载、`yeban_render_master` 渲染采样器轨、app 的
`--sfz` / `--track-sampler` / `--export-wav` 路径。三条面共用同一套解析语义；
两处实现（MCP 侧与 app 侧）是**同一份口径的两份代码**，注释里互相点名，改一处必须看另一处。

> 边界：本文件只讲「一份 SFZ 里写下的路径最终读到哪个文件」。`--track-sampler` 把
> 乐器**装到哪条轨**（`--sampler-track` 目标轨、位置配对、条数相等、主总线拒绝、
> 一次提交一次撤销）见 `docs/cli-reference.md` §7「采样器装载」；两份文档各管一面，
> 改一处时顺手核对另一处没有写反。

---

## 1. `sample=` 的路径解析

出处：`crates/yeban-mcp/src/domain/sfz.rs::resolve_sample_path`；
app 侧同一语义在 `crates/yeban-app/src/sfz_load.rs::resolve_sample_path`。
路径安全判定统一收口在共享函数 `crates/yeban-sfz/src/instrument.rs::resolve_sample_under_roots`
（:2060），库根由同文件的 `library_root_for_sfz`（:1874）算出；两处 wrapper 先算基准
（SFZ 父目录、库根）并归一分隔符，再把安全判定交给该共享函数。

1. **解析顺序**：先归一路径分隔符，再判绝对／相对（见规则 2、3），再过共享沙箱函数
   `crates/yeban-sfz/src/instrument.rs::resolve_sample_under_roots`（:2060）的三步：① 盘符检查
   （`C:/…` → `SampleAbsolutePath`，`C:foo` → `SampleEscape`，:2080-2089）；② 词法沙箱检查
   （把 `..` 归一后仍须落在库根内，否则 `SampleEscape`，不存在的绝对路径报
   `SampleAbsolutePath`，:2110-2123）；③ 规范化复核（`canonicalize` 后仍须落在库根内，缺文件时
   复核最近已存在祖先，符号链接逃逸亦报 `SampleEscape`，:2125-2156）。库根由同文件的
   `library_root_for_sfz`（:1874）算出。绝对路径在此步只判是否落在库根内，不拼 SFZ 目录（见规则 3）。
2. **`\` 是路径分隔符，不是转义**。SFZ 的 `opcode=value` 值里没有转义语法：
   解析器只去掉一层成对双引号（`crates/yeban-sfz/src/parser.rs::unquote`），其余字节原样进
   `Region::sample`。因此 `sample=arco\c4.wav` 里的 `\` 按 `/` 处理
   （`normalize_sample_path`，MCP 与 app 各一份、同一实现）。两个连续 `\` 变成两个 `/`，
   本函数**不折叠** `//`（操作系统会折叠，行为等价）。
3. **绝对路径受沙箱约束，不原样直用**：绝对路径先过共享沙箱函数
   `crates/yeban-sfz/src/instrument.rs::resolve_sample_under_roots`（:2060）——POSIX
   `/x/y` 只有落在库根内才被接受，落在库根外时不存在的报 `SampleAbsolutePath`、存在
   的报 `SampleEscape`（:2110-2123）；Windows 盘符形式 `C:/…` 一律报
   `SampleAbsolutePath`、盘符相对形式 `C:foo` 一律报 `SampleEscape`（:2080-2089）；
   UNC `\\server\share\x` 归一后以 `/` 开头，按 POSIX 绝对路径先判库根。绝对路径
   **不拼** SFZ 目录。
4. **相对路径相对 SFZ 文件所在目录**（SFZ 惯例）：`sfz_path.parent().join(sample)`；
   SFZ 路径没有父目录时退回原样相对路径。拼出的候选还要过库根约束：库根由
   `library_root_for_sfz`（`crates/yeban-sfz/src/instrument.rs:1874-1895`）提升到最近
   `Programs/` 祖先的父目录（没有 `Programs` 祖先时即 SFZ 父目录），词法归一后落在
   库根外的候选一律拒绝（`resolve_sample_under_roots`，同文件 :2110-2123）。库内 `..`
   是例外：`../Samples/…` 这类在库根内消解的相对路径照常用，不算逃逸。
5. **`default_path` 在路径解析之前拼**：播放／读取用的是 `Region::sample_path()`
   （`crates/yeban-sfz/src/instrument.rs::sample_path`）——把 `<control> default_path=`
   前缀拼到 `sample` 前面（前缀末尾没有 `/` 时补一个）；`sample` 以 `/` 开头时不拼；
   `default_path` 为空串视为未设。拼好的串再走规则 2–4。
6. **内建静音不走路径解析**：`sample=*silence` 是内建静音伪样本，**只认小写、大小写
   敏感**（`is_builtin_silence_sample` 是逐字相等比较，`instrument.rs:1860-1861`；
   `*Silence` / `*SILENCE` 仍按普通样本路径处理）。判定用 `sample=` 的**原值**
   （`Region::is_builtin_silence`，⛔ 不用拼过 `default_path` 的串）。它不读盘、不进
   `sampleFailures`、渲染时写零（`crates/yeban-mcp/src/domain/sfz.rs` 的
   `BUILTIN_SILENCE_SOURCE`）。

## 2. `#include` 的沙箱纪律

出处：`crates/yeban-sfz/src/parser.rs` 的 `IncludeResolver`（`check_relative` /
`canonical_at` / `resolve_include_candidate` / `expand_file`）。装载方以
**主 SFZ 文件所在目录**为基准目录构造它
（`crates/yeban-mcp/src/domain/sfz.rs::resolve_include_sources`、
`crates/yeban-engine/src/sfz_instrument.rs`、`crates/yeban-app/src/sample_editor.rs`）。

7. **基准目录与回退**：`IncludeResolver::new(base_dir, limits)` 把主 SFZ 所在目录
   `fs::canonicalize` 后作为**第一候选**；同时从它向上找最近的、目录名恰为
   `Programs` 的祖先（大小写不敏感），作为**第二候选**。解析顺序固定为
   「入口目录 → `Programs/`」：入口目录命中即停止（⛔ 两个都存在时不得改用
   `Programs/` 版本）；只有第一处 `NotFound` 才试第二处；两处都缺才记
   `IncludeNotFound`。沙箱根随之扩到 `Programs/`（没有 `Programs` 祖先时仍是
   入口目录），`..` 仍在词法层拒绝，符号链接规范化后仍须落在沙箱根内。
8. **词法检查**（`check_relative`，在读任何文件之前）：路径为空 ⇒
   `IncludeEmptyPath`；含 NUL ⇒ `IncludeInvalidPath`；Windows 盘符绝对路径与
   `/` 开头的绝对路径 ⇒ `IncludeAbsolutePath`（盘符相对形式如 `C:foo` 同样判
   `IncludeAbsolutePath`：检查只看第二字节是否为 `:`，盘符后有无 `/` 不影响判定，
   `parser.rs:2660`）；先把 `\` 归一成 `/`，任一路径组件
   是 `..` ⇒ `IncludeEscape`；扩展名只认 `.sfz` / `.sfzh` / `.txt`（大小写不敏感），
   其余 ⇒ `IncludeUnsupportedExtension`。除空路径（`IncludeEmptyPath`，只有行号，
   `crates/yeban-sfz/src/error.rs:70-73`）外，全部错误都带行号与路径，响亮失败。
9. **规范化检查**（`canonical_at`）：候选路径 `fs::canonicalize` 后仍必须位于
   沙箱根之内（这条同时挡住**符号链接逃逸**）⇒ 越界是 `IncludeEscape`；
   目标不存在 ⇒ `IncludeNotFound`；不是文件 ⇒ `IncludeNotAFile`。
   命中记录（`IncludeHit`）写明**实际落盘的规范路径**与所用基准
   （`EntryDirectory` / `ProgramsDirectory`）；装载报告据此打印
   `include 回退：… 命中 /abs/path（Programs 基准）`。
10. **两档错误口径**：`IncludeResolver::resolve` 是**严格档**——缺失的 include 就是
    错误；`resolve_lossy` / `resolve_text_lossy` 是**容错档**——全部候选都不存在、
    glob 无匹配只记一条 `IncludeIssue`（`NotFound` / `NoMatch`）并继续展开其余部分；
    每条 `IncludeIssue` 的 `tried` 带**全部已试候选的绝对路径**（`crates/yeban-sfz/src/parser.rs:2727` 的
    `candidate_paths`，由 `candidate_roots` :2718 生成）：有 `Programs/` 回退时两个候选，无回退时只有
    入口目录一个候选；`Display` 把请求路径与已试候选一并写出。成环（`IncludeCycle`）、超深度（`IncludeDepthExceeded`）、
    超文件数、非 UTF-8、沙箱逃逸仍然是错误。**装载路径走容错档**（MCP 侧经
    `resolve_include_sources`，缺失项逐条进装载回执的 `includeIssues`
    数组与 `includeIssueCount` 计数，不让整台乐器因一条坏 include 不可加载）。
11. **纯文本解析不展开 include**：`parse_text`（无 I/O 的纯函数）遇到 `#include`
    只记 `Warning::IncludeIgnored`，⛔ 不得用它走装载路径；装载必须先经
    `IncludeResolver` 展开、再 `parse_sources`。
12. **glob 形式**（`*` / `?` / `**`）先从第一候选向下遍历；无匹配时才在
    `Programs/` 第二候选再遍历一次（有匹配就停）；均不跟随符号链接，
    受 `ParseLimits` 的 `max_glob_matches` / `max_glob_scanned` / `max_glob_depth`
    三重上限约束；`#define` 宏在展开 include 路径之前先行展开；未定义宏原样保留（不告警），随后通常因找不到文件而记 NotFound。

## 3. 采样文件的读取与失败记账

出处：`crates/yeban-mcp/src/domain/sfz.rs` 的 `read_sample_file` / `SampleCache` /
`SampleLimits`。

13. **按后缀分腿解码**（`is_plain_wav_suffix`，只决定走哪条腿、⛔ 不决定成败，
    也不做内容嗅探）：后缀 `.wav` / `.wave`（大小写不敏感）走 hound 腿读 PCM，声道
    原样保留（立体声不折单声道）；其余后缀交给 `yeban_decode::decode_path` 按**内容**探测容器，同样保声道。
    `yeban-decode` 的支持清单是明确的：WAV、FLAC、OGG / Vorbis、ADPCM
    （`crates/yeban-decode/src/lib.rs` 模块文档）；上游的 Matroska、MP3、AAC、
    ALAC、AIFF、CAF、ISO-MP4 **一律不启用**，这类文件会解码失败并进 `sampleFailures`。
14. **单文件上限 256 MiB**（`MAX_SAMPLE_FILE_BYTES`）：读之前先看 `metadata.len()`，
    超限直接拒绝读取并把原因写进失败记账，⛔ **绝不截断**（截断会让听到的与
    文件里的不是同一段音频）。路径是目录、文件不存在同样是逐条失败，不是装载失败。
15. **装载／渲染预算**（`SampleLimits`，逐轨记账、解码结果跨轨共享于
    `SampleStore`）：不同样本文件数缺省上限 1024（`MAX_SAMPLE_FILES_READ`）、
    累计解码帧数缺省上限 134,217,728（`MAX_SAMPLE_FRAMES_TOTAL`，2026-11-18
    由 64,000,000 升到 2^27：等于 256 MiB 单文件门以 16-bit 单声道计的帧数，
    任何过单文件门的文件必过本门，本门只约束同轨多文件合计）；运行期可用
    `yeban_load_sfz` / `yeban_render_master` 的 `maxSampleFiles` /
    `maxSampleFrames` 覆盖，`0` ＝ 不限。任一上限命中即**停止再读**，
    并把 `sampleReadsTruncated` 置 `true`——响亮报告，⛔ 不静默丢弃。
    命中明细进 `sampleTruncation` 结构化记账（按上限分计被跳过文件数），
    装载回执另发 `sfzSampleBudgetTruncated` 警告（命中上限名＋值、跳过
    文件数、因此静音的区域数、改法）；单文件上限（第 14 条）的拒绝同样
    计入该记账并置 `sampleReadsTruncated`，且不进 `sfzSamplesUnreadable`
    的计数（那条只管文件缺失／读不出，改法不同）。
    预算只对本次渲染**会发声的已用子集**记账（按需装载 `DemandLoadFilter`）；
    已用子集自身超预算仍然响亮拒绝。
16. **失败记账的形状**（装载与渲染回执同口径）：`sampleFailures` 是逐条字符串数组
    （路径 ＋ 原因）；同批读数还有 `sampleFilesReadCount` /
    `sampleFilesFailedCount` / `sampleFramesLoaded` / `sampleReadsTruncated` /
    回显本次预算的 `sampleLimits`；每个 region 另有 `sample_file_state`
    （读到的描述串，或 `unreadable(<路径>): <原因>`、`builtin-silence(*silence)`、
    `noSampleOpcode`、`skippedDemandLoad` 之一）。
17. **缺样本的后果**：MCP 的装载／渲染路径上，读不到样本的 region 是**数字静音**
    并计入 `silentRegionCount`（引擎摊平口径：缺样本 ＋ 内建静音），
    ⛔ **没有正弦回退**。正弦回退只存在于试听面：app 的
    `crates/yeban-app/src/sfz_load.rs::region_sample_for` 读不到时回退内存正弦，
    并把原因写进来源文案（不假装读到了文件）；`yeban_render_sfz_wav` 同理。

## 4. 渲染时采样器绑定的解析（容器池优先、磁盘其次）

出处：`crates/yeban-mcp/src/domain/render.rs::prepare_sampler_track` /
`resolve_sampler_path`；内嵌装载在 `crates/yeban-mcp/src/domain/sfz.rs::load_with_embedded`，
内嵌映射的收集在 `crates/yeban-mcp/src/domain/embed_samples.rs`。

18. **内嵌腿（容器池优先）**：音轨的采样器绑定串（`TrackV3::sampler`）若命中工程的
    `embedded_samples` 表（绑定路径 → SHA-256），SFZ 文本与全部样本字节都取自
    会话 CAS 池（`AssetStore`），⛔ 不读盘；`sample=` 的解析锚点是**绑定路径原样**
    （拼出的就是内嵌映射表的键，见 `embedded_sample_key`）。内嵌 SFZ 文本含
    `#include` ⇒ 响亮失败（`RENDER_FAILED` / `samplerUnreadable`）：保存侧从不
    内嵌这类 SFZ，要渲染请用磁盘上的原文件。哈希非法、资产不在池里、文本非
    UTF-8 同样是 `samplerUnreadable`，⛔ 不回退磁盘腿蒙混。
19. **磁盘腿（未内嵌时）**：`resolve_sampler_path` 按顺序试候选、第一个
    `is_file` 命中即用，全不中 ⇒ `RENDER_FAILED` 并在报文里列出**试过的全部路径**：
    - 绑定串是绝对路径 ⇒ 只试它本身；
    - 相对路径依次试：① 工程文件所在目录 ＋ 原串；② 采样库根
      （`sample_roots::library_root`）＋ 剥掉 `assets/samples/` 前缀后的相对路径
      （与 app 及下载脚本 `--dest` 同一条规则）；③ 仓库根
      （`sample_roots::repo_root`）＋ 原串；④ 原串本身（相对进程 cwd）。
    app 变体口径差（`crates/yeban-app/src/sfz_load.rs::resolve_sampler_path` :2382，与本规则
    同为四档候选）：绝对路径 app 原样返回、不查存在性（缺文件由后续 `Read` 错误兜住），MCP 侧
    先 `is_file` 判一次、失败即报 `samplerUnreadable`；cwd 档 app 的候选是 `cwd.join(raw)`（绝对），
    MCP 侧把原样相对路径作为候选与返回值；二者解析到同一个文件。app 侧相对路径另先做历史
    demo 路径精确重定向（`legacy_sfz_redirect`，sfz_load.rs:2390-2392）。两处口径差已在
    `crates/yeban-mcp/src/domain/render.rs:7076-7083` 如实登记。
20. **绑定串的存入改写**：经 `yeban_edit_notes` 的 `setTrackSampler` 绑定时，
    落在采样库根之下的绝对路径会被改写成 `assets/samples/` ＋ 库根下相对部分
    存入工程（换机器仍可经规则 19 的第②档解析回原文件）；其余形式原样留痕。
    绑定当刻对**真的换了绑定**的轨跑**非阻塞预检**（`sampler_binding_warnings_for_changed_tracks`，
    `mod.rs:11333`）：`sfz::probe_samples`（`sfz.rs:2328`）只读 SFZ 文本与样本文件头、不解码
    PCM，读不到的进 `samplerWarnings[]`（`sfz_missing` / `sample_missing` /
    `sample_unsupported` / `sample_unreadable`），⛔ 不阻断绑定；解绑不查。读不到的样本
    在渲染时仍按规则 18／19 响亮失败。
