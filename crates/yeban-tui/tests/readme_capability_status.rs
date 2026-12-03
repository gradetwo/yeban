//! T-FIX-1497：README 能力状态不得自相矛盾。
//!
//! 语言前提：产品文案固定为中文（zh-CN），本判据断言 `README.md` 的中文源码
//! 字面量，不读取系统 `LANG` / `LC_ALL`，也不依赖运行环境的本地化。
//!
//! 口径：README 的「能力状态（v1，活尖端）」表是唯一状态来源；键位表同一能力
//! 必须与它一致。每条「已接/未接」都要能指到源码或测试落点。
//!
//! 尖端适配（T-FIX-2004854 返工，基线 e4a109ede）：原补丁基线 495f9102 之后，
//! 新建工程（T-FIX-1493）、换乐器/加设备/效果（`:browse`，T-FIX-2002052）、
//! 循环/节拍器（T-FIX-1492）均已接，F3 已进 `keymap` 映射——本判据按尖端
//! 实况断言，不照搬原补丁的旧行文。

const README: &str = include_str!("../README.md");
const README_LANGUAGE: &str = "zh-CN";

fn capability_section() -> &'static str {
    README
        .split("## 能力状态（v1，活尖端）")
        .nth(1)
        .expect("README 必须有「能力状态（v1，活尖端）」一节")
        .split("## v1 其他已知缺口")
        .next()
        .expect("能力状态节必须以「v1 其他已知缺口」结束")
}

#[test]
fn t_fix_1497_readme_language_is_pinned_to_chinese() {
    assert_eq!(README_LANGUAGE, "zh-CN");
    assert!(
        README.contains("夜半终端界面"),
        "README 必须是中文产品文案；语言开关不在本单范围"
    );
    assert!(
        !README.contains("RECORDING: CONNECTED"),
        "判据只认中文源码字面量，不应混入另一套英文状态文案"
    );
}

#[test]
fn t_fix_1497_readme_does_not_contradict_record_or_realtime_status() {
    // 录音：同一条 README 里不得再出现「录音 ... 未接」的笼统缺口。
    for line in README.lines().filter(|line| line.contains("录音")) {
        assert!(
            !line.contains("未接"),
            "README 同一文件不得同时说录音已接/未接；矛盾行：{line}"
        );
    }
    assert!(
        README.contains("录音开/关"),
        "README 必须保留录音能力的明确条目"
    );
    assert!(
        README.contains("录音开/关（`R` / `:record`） | 已接"),
        "录音必须明确写「已接」"
    );

    // 实时输出：不得再出现「有音频设备的实时输出未接」的绝对否定。
    assert!(
        !README.contains("有音频设备的实时输出未接"),
        "README 不得再写「有音频设备的实时输出未接」"
    );
    assert!(
        README.contains("实时输出：默认") && README.contains("默认控制面模式，墙钟泵送、**无声**"),
        "README 必须写清默认墙钟无声的条件"
    );
    assert!(
        README.contains("实时输出：`:device on` 成功后")
            && README.contains("音频线程由真实设备时钟驱动"),
        "README 必须写清 `:device on` 成功后的真实设备输出"
    );
    assert!(
        README.contains("打开失败**响亮报错**并留在墙钟泵送"),
        "README 必须写清设备打开失败响亮回退"
    );
}

#[test]
fn t_fix_1497_capability_rows_all_name_source_or_test_evidence() {
    let section = capability_section();
    let mut rows = 0usize;
    for row in section
        .lines()
        .filter(|line| line.starts_with("| "))
        .filter(|line| !line.contains("---") && !line.contains("| 能力 |"))
    {
        rows += 1;
        assert!(
            row.contains("已接") || row.contains("未接"),
            "能力状态行必须明确写已接/未接：{row}"
        );
        assert!(
            row.contains("`src/") || row.contains("`tests/") || row.contains("`crates/"),
            "能力状态行必须指到源码或测试落点：{row}"
        );
    }
    assert!(rows >= 9, "能力状态表至少覆盖 9 行，实际 {rows}");
}

#[test]
fn t_fix_1497_key_table_states_f3_and_digit_prefix() {
    // F3：尖端 keymap 已映射 F3（keymap.rs:289），分发落响亮日志；README 的
    // F3 段落必须写明控制台页签未实现，不能把未接写成已接，也不能再写
    // “F3 不在 keymap 映射里”（尖端已假）。
    assert!(
        README.contains("`F3` / `F7` / `F8` / `F9` 的 GUI 控制台标签在 TUI v1 未实现"),
        "README 必须说明 F3 控制台页签在 TUI v1 未实现"
    );
    assert!(
        !README.contains("`F3` 不在 `keymap` 映射里"),
        "F3 已进 keymap 映射（keymap.rs:289），不得再写映射里没有 F3"
    );
    // 裸数字：K1 分工表必须保留，裸 1–5 归 Vi 计数前缀。
    assert!(
        README.contains("数字键分工（K1") && README.contains("保留为 Vi 计数前缀"),
        "README 必须保留 K1 数字键分工：裸 1–5 归 Vi 计数前缀"
    );
    assert!(
        README.contains("单独 `1` 只是计数待定"),
        "README 必须说明单独按 1 不会触发 GUI 工具选择"
    );
    // 新建轨道：键位表该行必须保留 TUI 的 Ctrl+N（T-FIX-1491 钉死的前缀）。
    assert!(
        README.contains("| 新建轨道 | `Ctrl+N`"),
        "新建轨道的键位表行必须保留 Ctrl+N"
    );
}
