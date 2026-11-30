//! T-FIX-2002189 红对照：GUI `load-sfz` 成功回执必须在装载当刻报样本核对结果。
//!
//! 这个判据刻意只读生产源码：修复前 `load-sfz` 的成功臂只调
//! `load_sfz_with_instrument` 并写 `sample_source`，从不调用
//! `build_region_samples`，也没有任何 `samples_*` 字段/可见警告。
//! 因此修复前本测试会红；接上“装载后解码核对 + 回执字段 + 可见警告”后转绿。

const HOST_SRC: &str = include_str!("../src/host.rs");

fn gui_load_sfz_success_arm() -> &'static str {
    let marker = "match crate::sfz_load::load_sfz_with_instrument(";
    let start = HOST_SRC
        .find(marker)
        .expect("host.rs 里必须只有 GUI load-sfz 的成功臂标记");
    &HOST_SRC[start..HOST_SRC.len().min(start + 3_000)]
}

#[test]
fn gui_load_sfz_success_receipt_reports_sample_health() {
    let arm = gui_load_sfz_success_arm();

    assert!(
        arm.contains("build_region_samples"),
        "GUI load-sfz 成功臂必须在装载当刻调用 build_region_samples 核对样本；\
         不能只解析/校验后写 sample_source"
    );
    assert!(
        arm.contains("sfz_load_sample_health_fields"),
        "成功臂必须走样本核对字段函数（samples_checked / samples_missing）"
    );
    assert!(
        HOST_SRC.contains("samples_checked=yes") && HOST_SRC.contains("samples_checked=no"),
        "回执必须显式写 samples_checked=yes（核查过）或 samples_checked=no（未核查）"
    );
    assert!(
        HOST_SRC.contains("samples_missing="),
        "回执必须写缺样本计数 samples_missing=N"
    );
    assert!(
        HOST_SRC.contains("samples_missing_first="),
        "缺样本非零时回执必须写前几条文件名 samples_missing_first=..."
    );
    assert!(
        arm.contains("report_notice"),
        "缺样本非零时必须有可见警告（report_notice），不能只落 stderr"
    );
}
