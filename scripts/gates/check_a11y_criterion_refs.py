#!/usr/bin/env python3
"""a11y/注册表判据名引用存在性门禁（T-FIX-2019737，审计 R1741-3 残留）。

台账曾引用 23 个活代码里不存在的 a11y/注册表判据名，其中
`slint_accessible_ids_and_registry_cover_each_other` 被引 13 处而
`crates/` 零命中。本门禁范围**只限这 23 个名字**（跨域其余缺失引用
不在本单范围）：

* REBUILT（12）：已在 `crates/yeban-app/src/elements.rs` 按名重建，
  每个名字必须在 `crates/` 里有 `fn <name>` 定义，删判据即红；
* DELETED（11）：活代码无此判据，台账引用已删除/改写，
  这些名字不得再出现在 `docs/` 里，复活引用即红。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

REBUILT = [
    "slint_accessible_ids_and_registry_cover_each_other",
    "console_tab_buttons_cover_every_declared_tab",
    "iteration_order_is_sorted_and_stable",
    "component_paths_point_at_real_slint_files",
    "slint_manifest_matches_adr_0001_d2",
    "track_color_swatches_carry_the_projected_hex",
    "per_track_semantic_families_are_complete",
    "model_driven_families_scope_is_exact",
    "registry_follows_the_projected_project",
    "registry_carries_one_element_per_lane",
    "lane_count_follows_the_project",
    "lane_element_ids_match_the_slint_template",
]

DELETED = [
    "space_while_composing_never_plays",
    "tab_in_text_input_does_not_switch_view",
    "compact_breakpoint_matches_the_spec_table",
    "composing_swallows_every_bare_shortcut",
    "digits_are_swallowed_in_a_text_field",
    "tab_switches_view_only_on_the_main_canvas",
    "mixer_console_is_driven_by_the_projection_and_the_meter_arrays",
    "host_setters_match_the_declared_slint_properties",
    "forwarded_mixer_properties_exist_in_the_target_components",
    "slint_text_contracts_for_colors_and_pitch_lanes",
    "every_listed_id_exists_in_the_registry",
]


def main() -> int:
    problems: list[str] = []
    crate_sources = [
        p.read_text(encoding="utf-8", errors="replace")
        for p in (REPO / "crates").rglob("*.rs")
    ]
    for name in REBUILT:
        if not any(re.search(rf"\bfn {re.escape(name)}\b", src) for src in crate_sources):
            problems.append(f"rebuilt criterion {name} has no fn definition in crates/")
    for path in (REPO / "docs").rglob("*.md"):
        text = path.read_text(encoding="utf-8", errors="replace")
        for name in DELETED:
            if name in text:
                problems.append(
                    f"deleted criterion {name} still referenced in "
                    f"{path.relative_to(REPO)}"
                )
    if problems:
        print("a11y criterion refs gate FAILED:")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print(
        f"a11y criterion refs ok: {len(REBUILT)} rebuilt present, "
        f"{len(DELETED)} deleted unreferenced"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
