//! **SFZ 支持范围矩阵的活性判据（T-FIX-2003145）** —— 文档口径的「不许腐化」守卫。
//!
//! 动因：`docs/ledger/sfz-opcode-gaps-notes.md` 的 §5.3 与本仓 `sfz_instrument` 的模块头
//! 早已把 `off_shape` / `off_curve` 落地（stage 29），但台账 §5.3 的表格与 §2.3 的行内登记
//! 仍写着「未做」；同时 `sfz-core-notes.md` §5 第 2 条的「`ampeg_*`/`fileg_*`/`pitcheg_*`
//! 一律忽略」会被读成**产品不支持**（它其实只是解析层的历史范围自述）。
//! ⇒ 新建 `docs/sfz-support-matrix.md` 作为**唯一**范围入口，并把三条纪律钉成判据。
//!
//! | 判据 | 钉住什么 |
//! | :--- | :--- |
//! | [`the_matrix_exists_and_states_the_three_tiers`] | 矩阵存在，且 A/B/C 三档定义与「未知 opcode 只 warning、不失败」明写 |
//! | [`the_matrix_covers_every_family_that_the_census_measures`] | 普查脚本里每个族名都在矩阵 §3 出现（族表与脚本不许各说各话） |
//! | [`the_two_ledgers_point_at_the_matrix`] | 两份台账都带本单的追加修订段，且修订段点名 stage 29 / 矩阵 |
//! | [`the_gap_ledger_keeps_its_original_text`] | 台账纪律：`off_shape` 那一行的**原文仍在**（⛔ 只许追加，不许删旧结论） |
//! | [`the_matrix_is_honest_about_eq_and_region_delay`] | `eqN_*` 与 region 级 `delay` 必须标 A 档，并钉住关键接线锚点 |
//!
//! 红对照：删掉矩阵 §3 里任意一族 ⇒ 判据 2 红；删掉台账的追加段 ⇒ 判据 3 红；
//! 把 `off_shape` 那行原文改成「已做」 ⇒ 判据 4 红；把 `eqN_*` 或 region `delay` 行改回 C ⇒ 判据 5 红。

use std::path::PathBuf;

/// `crates/yeban-app/`。
fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = crate_dir().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()))
}

/// 矩阵正文。
fn matrix() -> String {
    read("../../docs/sfz-support-matrix.md")
}

#[test]
fn the_matrix_exists_and_states_the_three_tiers() {
    let doc = matrix();
    for needle in [
        "## §1 一句话结论",
        "**A 已接线**",
        "**B 已解析未接线**",
        // 矩阵在 aa6614e24 之后把 C 档写成「C 未识别 / 明确不支持」；钉住档名本身即可，
        // ⛔ 不要因为后缀补注而让守卫变红。
        "**C 未识别",
        // 「未知 opcode 不失败」必须是明写的结论，⛔ 不许只靠读者自行推断
        "`Warning::UnknownOpcode`",
        "不是错误、不是拒绝装载",
    ] {
        assert!(doc.contains(needle), "矩阵必须保留这段口径：{needle}");
    }
}

#[test]
fn the_matrix_covers_every_family_that_the_census_measures() {
    let script = read("../../tools/sfz_support_census.py");
    let doc = matrix();
    // 族名从脚本的 `FAMILIES` 表里取（`("loop", r"^…")` 的第一元），⛔ 不在这里另抄一份。
    let mut families: Vec<&str> = Vec::new();
    for line in script.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("(\"") {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("(\"")
            && let Some((name, _)) = rest.split_once('"')
            && !families.contains(&name)
        {
            families.push(name);
        }
    }
    assert!(
        families.len() >= 20,
        "普查脚本的族表应至少 20 个族，实得 {}：{families:?}",
        families.len()
    );
    let mut missing: Vec<&str> = Vec::new();
    for family in &families {
        if !doc.contains(&format!("`{family}`")) {
            missing.push(family);
        }
    }
    assert!(
        missing.is_empty(),
        "矩阵 §3 缺这些族（脚本有、文档没有 ⇒ 两份会各自漂移）：{missing:?}"
    );
}

#[test]
fn the_two_ledgers_point_at_the_matrix() {
    let gaps = read("../../docs/ledger/sfz-opcode-gaps-notes.md");
    assert!(
        gaps.contains("2026-11-30 追加修订段（本单 T-FIX-2003145）"),
        "缺口台账必须带本单的追加修订段（纪律：追加式，⛔ 不删旧结论）"
    );
    assert!(
        gaps.contains("stage 29"),
        "修订段必须点名 `off_shape`/`off_curve` 落地的分片（stage 29），否则读者无从复核"
    );
    let core = read("../../docs/ledger/sfz-core-notes.md");
    assert!(
        core.contains("2026-11-30 追加修订段（本单 T-FIX-2003145）"),
        "解析层台账必须带本单的追加修订段"
    );
    assert!(
        core.contains("docs/sfz-support-matrix.md"),
        "解析层台账的修订段必须指向矩阵（产品范围以矩阵为准）"
    );
    let census = read("../../docs/ledger/sfz-support-census.md");
    assert!(
        census.contains("tools/sfz_support_census.py"),
        "普查快照必须写明生成命令，否则数字不可复算"
    );
}

#[test]
fn the_gap_ledger_keeps_its_original_text() {
    let gaps = read("../../docs/ledger/sfz-opcode-gaps-notes.md");
    // 台账纪律的机械口径：被修订的**旧结论原文**仍在文件里，修订段另起一段追加。
    assert!(
        gaps.contains(
            "| `off_shape` / `off_curve`（`off_mode=time` 的淡出曲线） | 未做（用既有指数淡出） |"
        ),
        "§5.3 的旧结论原文必须保留（⛔ 不许就地改写历史读数）"
    );
    assert!(
        gaps.contains("`off_shape` / `off_curve`（ARIA 的淡出曲线控制）**仍未做**"),
        "§2.3 的行内旧登记原句必须保留"
    );
    // §5.5 的两处 effect 旧句同理（issue `ISS-MX3EA1PM-61A006` 第 3／4 点）：
    // 旧句留在原处，修订段在它**后面**追加。
    assert!(
        gaps.contains("region 级** `effect1`/`effect2`（SFZ v1 的发送量）仍不读"),
        "§5.5「边界」段的旧句必须保留"
    );
    assert!(
        gaps.contains("⛔ **仍没做的**：引擎侧读取与 DSP"),
        "§5.5「追加」段的旧句必须保留"
    );
    assert!(
        gaps.contains("EFFECT_SEND_KEYS"),
        "两处修订段必须点名 `EFFECT_SEND_KEYS`（解析层的真身），否则读者无从复核"
    );
}

#[test]
fn the_matrix_is_honest_about_eq_and_region_delay() {
    let doc = matrix();
    let row = doc
        .lines()
        .find(|line| line.contains("`eqN_*`（EQ 段）"))
        .expect("矩阵必须有 `eqN_*` 这一行");
    assert!(
        row.contains("**A（已接线）**"),
        "`eqN_*` 必须标 A 档（已接线）：语料 14 个名字 / 120 处全部被消费：{row}"
    );
    for anchor in ["EQ_FREQ_KEYS", "read_eq_bands", "Region.eq", "ThreeBandEq"] {
        assert!(
            row.contains(anchor),
            "`eqN_*` 的 A 档必须钉住接线锚点 `{anchor}`：{row}"
        );
    }
    for stale in ["C（真缺口）", "不出声", "整段没做"] {
        assert!(
            !row.contains(stale),
            "`eqN_*` 行不得保留过期断言 `{stale}`：{row}"
        );
    }

    // region 级 `delay` 同样已从 C 档升到 A 档：解析字段与引擎推迟发声均在位。
    let delay_row = doc
        .lines()
        .find(|line| line.contains("region 级 `delay`"))
        .expect("矩阵必须有 region 级 `delay` 这一行");
    assert!(
        delay_row.contains("**A（已接线）**"),
        "region 级 `delay` 必须标 A 档：{delay_row}"
    );
    for anchor in [
        "Region.delay",
        "delay_ccs",
        "delay_seconds_at",
        "delay_frames",
    ] {
        assert!(
            delay_row.contains(anchor),
            "region 级 `delay` 的 A 档必须钉住接线锚点 `{anchor}`：{delay_row}"
        );
    }
    for stale in ["C（真缺口）", "本仓没有", "只有 `ampeg_delay`"] {
        assert!(
            !delay_row.contains(stale),
            "region 级 `delay` 行不得保留过期断言 `{stale}`：{delay_row}"
        );
    }
}
