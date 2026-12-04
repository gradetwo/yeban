//! **常驻判据**（`T-FIX-1546` 后归属更新）：共享投影（`yeban-mix`）认的参数名，
//! 必须与 [`yeban_dsp::device_param`] 的拼写表**逐字同集**。
//!
//! ## 归属变更
//!
//! 四个投影中间态原先住在 `crates/yeban-engine/src/insert.rs`，本判据扫那份源码的
//! `impl StripProjection` / `ReverbProjection` / `TapeProjection` / `ConvProjection`。
//! `T-FIX-1546` 把投影下移到 model 级 `yeban-mix`，本判据随之改扫
//! `yeban-mix/src/lib.rs`（编译期 `include_str!`，⛔ 不运行期读盘）：
//!
//! - **strip**：共享层仍是手写 `impl StripProjection`（它要记 `eq.seen` 等中间态，
//!   dsp 的 `store` 表达不了）⇒ 继续扫 `fn apply` 的 `match` 臂与 `StripField::SPELLINGS` 对账；
//! - **reverb / tape**：共享层已改为直接读 dsp 的 `ReverbField::from_name` /
//!   `TapeField::from_name` ⇒ **不再有第二张表**，旧的镜像扫描失去对象。改为**行为判据**：
//!   遍历 dsp 的每一张拼写表，逐名构造设备，断言 `reverb_of` / `tape_of` 都认下；
//! - **conv**：标量 8 拼写直接读 `ConvolutionField::from_name`，IR 形状 4 键仍是
//!   `convolution_projection` 里的手写 `match` ⇒ 扫该函数的 `conv_ir_*` 臂并与登记的
//!   IR 形状集对账。
//!
//! 于是"改白名单只改 dsp 一处，三方同时跟随"这件事仍被机械化钉住。

use std::collections::BTreeSet;

use yeban_dsp::device_param::{ConvolutionField, ReverbField, StripField, TapeField};
use yeban_mix::{reverb_of, tape_of};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};

/// 被扫文件：**编译期固定**（⛔ 运行期读盘）。
const SOURCE: &str = include_str!("../../yeban-mix/src/lib.rs");

/// 实时侧额外认、但⛔ 不是自动化落点的 **IR 形状**键（构造期烘焙）。
const IR_SHAPE_NAMES: [&str; 4] = [
    "conv_ir_decay_s",
    "conv_ir_decay",
    "conv_ir_seed",
    "conv_ir_stereo",
];

/// 冻结读数：strip 手写臂 67；卷积 8 标量（dsp 表）＋ 4 IR 形状 = 12。
const FROZEN_STRIP: usize = 67;
const FROZEN_CONV_TOTAL: usize = 12;

fn device(name: &str) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Device".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![ParameterValue {
            name: name.to_owned(),
            value: 0.5,
            unit: None,
        }],
        latency_samples: 0,
        plugin: None,
    }
}

/// 取 `impl <header>` 块内 `fn apply(&mut self, name: &str, value: f32)` 的**臂名**列表。
fn apply_arm_names(impl_header: &str) -> Vec<String> {
    let block = impl_block(impl_header);
    let marker = "fn apply(&mut self, name: &str, value: f32) {";
    let starts: Vec<usize> = block.match_indices(marker).map(|(i, _)| i).collect();
    assert_eq!(
        starts.len(),
        1,
        "{impl_header} 里必须**恰好一个** `fn apply`（实读 {} 个）",
        starts.len()
    );
    let body = balanced(&block, starts[0] + marker.len() - 1);
    let mut names = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('"') {
            continue;
        }
        let Some((pattern, _)) = trimmed.split_once("=>") else {
            continue;
        };
        let mut rest = pattern;
        while let Some(open) = rest.find('"') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('"') else { break };
            names.push(after[..close].to_string());
            rest = &after[close + 1..];
        }
    }
    assert!(
        !names.is_empty(),
        "{impl_header} 的 `fn apply` 没解析出臂名"
    );
    names
}

/// 取出 `impl <header>` 的整个块（含大括号配对）。
fn impl_block(header: &str) -> String {
    let Some(at) = SOURCE.find(header) else {
        panic!("yeban-mix/src/lib.rs 里找不到 {header} ⇒ 本判据的归属口径已陈旧");
    };
    let open = at + header.len() - 1;
    balanced(&SOURCE[open..], 0)
}

/// 从 `src[start] == '{'` 起返回配对到闭合 `}` 的子串（含两端）。
fn balanced(src: &str, start: usize) -> String {
    assert!(
        src[start..].starts_with('{'),
        "期望从 `{{` 起算，实读 {:?}",
        &src[start..(start + 8).min(src.len())]
    );
    let mut depth = 0usize;
    for (i, ch) in src[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return src[start..=start + i].to_string();
                }
            }
            _ => {}
        }
    }
    panic!("大括号未配对 ⇒ 解析器退化（⛔ 不当作空集通过）");
}

fn dsp_names<T>(spellings: &[(&'static str, T)]) -> BTreeSet<String> {
    spellings
        .iter()
        .map(|(name, _)| (*name).to_string())
        .collect()
}

/// **通道条 67 拼写**：共享层手写臂集 == [`StripField::SPELLINGS`]，且非真空。
#[test]
fn the_shared_strip_arms_are_the_dsp_strip_spellings() {
    let arms = apply_arm_names("impl StripProjection {");
    let got: BTreeSet<String> = arms.iter().cloned().collect();
    assert_eq!(arms.len(), got.len(), "共享通道条臂里有重复拼写：{arms:?}");
    assert_eq!(
        got.len(),
        FROZEN_STRIP,
        "共享通道条解析出 {} 个拼写",
        got.len()
    );
    assert_eq!(
        got,
        dsp_names(StripField::SPELLINGS),
        "共享层与 dsp 的通道条拼写表不一致"
    );
}

/// **混响**：共享层直接读 dsp 表 ⇒ 遍历 `ReverbField::SPELLINGS` 逐名验证被认。
#[test]
fn the_shared_reverb_recognises_every_dsp_reverb_spelling() {
    for &(name, _) in ReverbField::SPELLINGS {
        assert!(
            reverb_of(&device(name)).is_some(),
            "`{name}` 必须被共享混响投影认下"
        );
    }
}

/// **磁带饱和**：共享层直接读 dsp 表 ⇒ 遍历 `TapeField::SPELLINGS` 逐名验证被认。
#[test]
fn the_shared_saturation_recognises_every_dsp_tape_spelling() {
    for &(name, _) in TapeField::SPELLINGS {
        assert!(
            tape_of(&device(name)).is_some(),
            "`{name}` 必须被共享饱和投影认下"
        );
    }
}

/// **卷积**：手写 IR 形状臂 == 登记的 4 键；其余标量由 `ConvolutionField` 唯一表提供。
#[test]
fn the_shared_convolution_adds_only_the_registered_ir_shapes() {
    // 扫 convolution_projection 函数体里以 conv_ir_ 起始的臂。
    let at = SOURCE
        .find("pub fn convolution_projection(")
        .expect("共享实现里应有 convolution_projection");
    let open = SOURCE[at..].find('{').expect("函数体起点") + at;
    let body = balanced(&SOURCE[open..], 0);
    let mut shapes = BTreeSet::new();
    for line in body.lines() {
        let t = line.trim_start();
        if !t.starts_with('"') {
            continue;
        }
        if let Some((pattern, _)) = t.split_once("=>") {
            for token in pattern.split('|') {
                let s = token.trim().trim_matches('"');
                if s.starts_with("conv_ir_") {
                    shapes.insert(s.to_string());
                }
            }
        }
    }
    let expected: BTreeSet<String> = IR_SHAPE_NAMES.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(shapes, expected, "IR 形状臂与登记差集不一致");
    // 卷积标量 8 + IR 形状 4 = 12（冻结读数仍能对账）。
    assert_eq!(
        ConvolutionField::SPELLINGS.len() + IR_SHAPE_NAMES.len(),
        FROZEN_CONV_TOTAL
    );
}
