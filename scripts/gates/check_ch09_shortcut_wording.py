#!/usr/bin/env python3
"""Guard: the ch09 shortcut chapter and the app's shortcut labels stay one story.

Audit 204 (T-FIX-2019497) found three wording defects that the manual and the UI both
carried, each one a claim the code does not make:

  * A/B blind audition was described as one toggle flipped back and forth, while
    `input.rs` binds `[` and `]` to *different* sides and repeating a key is idempotent.
  * three menu entries read as one-way verbs although the actions are toggles
    (unified browser, automation lanes, console maximise).
  * the IME paragraph existed once per language but had drifted into two overlapping
    halves in several languages.

The manual is nine separate files, and the UI labels live in Rust and Slint, so nothing
in the type system ties them together. This gate does: one entry per language names the
sentences and labels that must be there and the ones that may not, so drift fails here
instead of shipping.

What it checks:
  1. A/B: exactly one paragraph per language, carrying both directions and the
     "pressing it again does nothing" clause; the old flip-flop sentence is banned.
  2. IME: exactly one pass-through paragraph per language, and it still lists the full
     whitelist (Esc, arrows, the six editing chords, every other Cmd/Ctrl and Alt).
  3. Toggle labels: the Rust strategy table, the two Slint menu titles and the nine
     chapters all name both directions; the one-way forms are banned.
  4. Invariants: the strategy table still has 86 rows.

Usage: python3 scripts/gates/check_ch09_shortcut_wording.py [--repo-root DIR]
Exit 0 clean, 1 on any finding.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

MANUAL_REL = Path('docs/manual-latex/user-guide')
CLI_REL = Path('crates/yeban-app/src/cli.rs')
SLINT_RELS = (Path('crates/yeban-app/ui/modals.slint'), Path('crates/yeban-app/ui/app.slint'))
STRATEGY_ROWS = 86

# Per language:
#   repeat   - the clause saying a second press of the same key changes nothing;
#   dirs     - the two directions of `[` and `]`;
#   ime      - the four groups the single pass-through sentence must still list;
#   toggles  - the three toggle labels: (browser item, automation item, console row);
#   menu     - the strategy-table/menu row that mirrors the Slint title;
#   banned   - old wording that must be gone.
LANGS = {
    'zh': {
        'repeat': '重复按不变',
        'dirs': ('试听并定死主线', '试听并定死 AI 提案分支'),
        'ime': ('Esc', '方向键', 'Cmd/Ctrl+C/V/X/A/Z/Y', '其余 Cmd/Ctrl 与 Alt'),
        'toggles': (
            ('打开/关闭统一浏览器（全部/音色/效果/采样）。', '打开统一浏览器（全部/音色/效果/采样）。'),
            ('\\item[Cmd/Ctrl+Shift+A] 自动化泳道显示/隐藏。', '\\item[Cmd/Ctrl+Shift+A] 自动化泳道显示。'),
            ('控制台最大化/还原 \\\\', '控制台最大化 \\\\'),
        ),
        'menu': ('打开/关闭浏览器 · 全部/音色/效果/采样', '打开/关闭浏览器 · 音色/采样/效果'),
        'preset': '预设',
        'banned': (),
    },
    'en': {
        'repeat': 'pressing the same key again changes nothing',
        'dirs': ('pins the main line', 'pins the AI proposal branch'),
        'ime': ('Esc', 'arrow keys', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'every other Cmd/Ctrl and Alt'),
        'toggles': (
            ('Open/close the unified browser (category chips', 'Open the unified browser (category chips'),
            ('\\item[Cmd/Ctrl+Shift+A] Show/hide automation lanes.', '\\item[Cmd/Ctrl+Shift+A] Show automation lanes.'),
            ('Maximize/restore the console \\\\', 'Maximize the console \\\\'),
        ),
        'menu': ('Open/close Browser · All/Sounds/Effects/Samples', 'Open/close Browser · Sounds/Samples/Effects'),
        'preset': 'preset',
        'banned': (),
    },
    'de': {
        'repeat': 'erneutes Drücken derselben Taste ändert nichts mehr',
        'dirs': ('fixiert die Hauptlinie', 'fixiert den KI-Vorschlagszweig'),
        'ime': ('Esc', 'Pfeiltasten', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'alle übrigen Cmd/Ctrl- und Alt'),
        'toggles': (
            ('Den einheitlichen Browser öffnen/schließen (Alle', 'Den einheitlichen Browser öffnen (Alle'),
            ('\\item[Cmd/Ctrl+Shift+A] Automations-Lanes anzeigen/ausblenden.',
             '\\item[Cmd/Ctrl+Shift+A] Automations-Lanes anzeigen.'),
            ('Konsole maximieren/wiederherstellen \\\\', 'Konsole maximieren \\\\'),
        ),
        'menu': ('Browser öffnen/schließen · Alle/Sounds/Effekte/Samples', 'Browser öffnen/schließen · Sounds/Samples/Effekte'),
        'preset': 'preset',
        'banned': ('denselben Umschalter', 'erneutes Drücken kehrt zur Hauptlinie zurück'),
    },
    'es': {
        'repeat': 'pulsar la misma tecla otra vez no cambia nada',
        'dirs': ('fija la línea principal', 'fija la rama de propuesta de IA'),
        'ime': ('Esc', 'las flechas', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'todas las demás combinaciones Cmd/Ctrl y Alt'),
        'toggles': (
            ('Abrir/cerrar el navegador unificado (todo', 'Abrir el navegador unificado (todo'),
            ('\\item[Cmd/Ctrl+Shift+A] Mostrar/ocultar carriles de automatización.',
             '\\item[Cmd/Ctrl+Shift+A] Mostrar carriles de automatización.'),
            ('Maximizar/restaurar la consola \\\\', 'Maximizar la consola \\\\'),
        ),
        'menu': ('Abrir/cerrar el explorador · Todo/Sonidos/Efectos/Samples',
                 'Abrir/cerrar el explorador · Sonidos/Samples/Efectos'),
        'preset': 'preset',
        'banned': (),
    },
    'fr': {
        'repeat': 'appuyer à nouveau sur la même touche ne change rien',
        'dirs': ('fixe la ligne principale', 'fixe la branche de proposition IA'),
        'ime': ('Échap', 'les flèches', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'toutes les autres combinaisons Cmd/Ctrl et Alt'),
        'toggles': (
            ('Ouvrir/fermer le navigateur unifié (tout', 'Ouvrir le navigateur unifié (tout'),
            ("\\item[Cmd/Ctrl+Shift+A] Afficher/masquer les voies d'automatisation.",
             "\\item[Cmd/Ctrl+Shift+A] Afficher les voies d'automatisation."),
            ('Agrandir/restaurer la console \\\\', 'Agrandir la console en plein écran \\\\'),
        ),
        'menu': ('Ouvrir/fermer le navigateur · Tout/Sons/Effets/Échantillons',
                 'Ouvrir/fermer le navigateur · Sons/Échantillons/Effets'),
        'preset': 'preset',
        'banned': (),
    },
    'ja': {
        'repeat': '同じキーをもう一度押しても何も変わりません',
        'dirs': ('メインラインを固定', 'AI 提案ブランチを固定'),
        'ime': ('Esc', '方向キー', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'その他の Cmd/Ctrl および Alt'),
        'toggles': (
            ('統合ブラウザ（すべて／音色／エフェクト／サンプル）を開く／閉じる。',
             '統合ブラウザ（すべて／音色／エフェクト／サンプル）を開く。'),
            ('\\item[Cmd/Ctrl+Shift+A] オートメーションレーンを表示／非表示。',
             '\\item[Cmd/Ctrl+Shift+A] オートメーションレーンを表示。'),
            ('コンソールを最大化／元に戻す \\\\', 'コンソールを最大化 \\\\'),
        ),
        'menu': ('ブラウザを開く／閉じる · すべて/サウンド/エフェクト/サンプル', 'ブラウザを開く／閉じる · サウンド/サンプル/エフェクト'),
        'preset': 'プリセット',
        'banned': (),
    },
    'ko': {
        'repeat': '같은 키를 다시 눌러도 아무 것도 바뀌지 않습니다',
        'dirs': ('메인 라인을 고정', 'AI 제안 브랜치를 고정'),
        'ime': ('Esc', '방향키', 'Cmd/Ctrl+C/V/X/A/Z/Y', '그 밖의 모든 Cmd/Ctrl 및 Alt'),
        'toggles': (
            ('통합 브라우저(전체/음색/이펙트/샘플)를 열고 닫는다.', '통합 브라우저(전체/음색/이펙트/샘플)를 연다.'),
            ('\\item[Cmd/Ctrl+Shift+A] 오토메이션 레인을 표시하거나 숨긴다.',
             '\\item[Cmd/Ctrl+Shift+A] 오토메이션 레인을 표시한다.'),
            ('콘솔 최대화/복원 \\\\', '콘솔 최대화 \\\\'),
        ),
        'menu': ('브라우저 열기/닫기 · 전체/사운드/효과/샘플', '브라우저 열기/닫기 · 사운드/샘플/효과'),
        'preset': '프리셋',
        'banned': (),
    },
    'pt-BR': {
        'repeat': 'pressionar a mesma tecla de novo não muda nada',
        'dirs': ('fixa a linha principal', 'fixa a ramificação de proposta de IA'),
        'ime': ('Esc', 'as setas', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'todas as outras combinações Cmd/Ctrl e Alt'),
        'toggles': (
            ('Abrir/fechar o navegador unificado (tudo', 'Abrir o navegador unificado (tudo'),
            ('\\item[Cmd/Ctrl+Shift+A] Mostrar/ocultar lanes de automação.',
             '\\item[Cmd/Ctrl+Shift+A] Mostrar lanes de automação.'),
            ('Maximizar/restaurar o console \\\\', 'Maximizar o console \\\\'),
        ),
        'menu': ('Abrir/fechar o navegador · Tudo/Sons/Efeitos/Samples', 'Abrir/fechar o navegador · Sons/Samples/Efeitos'),
        'preset': 'preset',
        'banned': (),
    },
    'ru': {
        'repeat': 'повторное нажатие той же клавиши ничего не меняет',
        'dirs': ('фиксирует основную линию', 'фиксирует ветку предложения ИИ'),
        'ime': ('Esc', 'стрелки', 'Cmd/Ctrl+C/V/X/A/Z/Y', 'все остальные сочетания Cmd/Ctrl и Alt'),
        'toggles': (
            ('Открыть/закрыть единый браузер (все', 'Открыть единый браузер (все'),
            ('\\item[Cmd/Ctrl+Shift+A] Показать/скрыть полосы автоматизации.',
             '\\item[Cmd/Ctrl+Shift+A] Показать полосы автоматизации.'),
            ('Развернуть/восстановить консоль \\\\', 'Развернуть консоль \\\\'),
        ),
        'menu': ('Открыть/закрыть браузер · Все/Звуки/Эффекты/Сэмплы', 'Открыть/закрыть браузер · Звуки/Сэмплы/Эффекты'),
        'preset': 'пресет',
        'banned': (),
    },
}

# The Rust strategy table and the Slint titles ship untranslated Chinese.
CLI_LABELS = {
    'browser': ('打开/关闭统一浏览器（全部/音色/效果/采样）', '→ 打开统一浏览器'),
    'automation': ('自动化泳道显示/隐藏', '→ 自动化泳道显示"'),
    'console': ('控制台最大化/还原', '→ 控制台最大化"'),
}
SLINT_TITLE = ('打开/关闭浏览器 · 全部/音色/效果/采样', '打开/关闭浏览器 · 音色/采样/效果')


def blocks(text: str) -> list[str]:
    """Blank-line separated blocks: LaTeX paragraphs, headings and table rows alike."""
    return [b for b in text.split('\n\n')]


def check_language(lang: str, spec: dict, chapter: Path, findings: list[str]) -> None:
    if not chapter.is_file():
        findings.append(f'{lang}: missing {chapter}')
        return
    text = chapter.read_text(encoding='utf-8')
    parts = blocks(text)

    for bad in spec['banned']:
        if bad in text:
            findings.append(f'{lang}: banned A/B wording survived: {bad!r}')

    blind = [b for b in parts if 'A/B' in b and b.lstrip().startswith('\\paragraph')]
    if len(blind) != 1:
        findings.append(f'{lang}: expected exactly 1 A/B paragraph, found {len(blind)}')
    else:
        for needle in (*spec['dirs'], spec['repeat']):
            if needle not in blind[0]:
                findings.append(f'{lang}: A/B paragraph is missing {needle!r}')

    pass_through = [b for b in parts if 'PassThrough' in b]
    if len(pass_through) != 1:
        findings.append(f'{lang}: expected exactly 1 pass-through paragraph, found {len(pass_through)}')
    else:
        for needle in spec['ime']:
            if needle not in pass_through[0]:
                findings.append(f'{lang}: IME whitelist lost {needle!r}')

    for new, old in spec['toggles']:
        if old in text:
            findings.append(f'{lang}: one-way toggle label survived: {old!r}')
        if new not in text:
            findings.append(f'{lang}: toggle label must name both directions: {new!r}')

    menu_new, menu_old = spec['menu']
    if menu_old in text:
        findings.append(f'{lang}: stale browser menu title survived: {menu_old!r}')
    if menu_new not in text:
        findings.append(f'{lang}: browser menu row must read {menu_new!r}')
    # Audit 280 D2: the browser has no preset category, so the toggle-browser
    # row may not name one (preset-library prose elsewhere is legitimate).
    for line in text.splitlines():
        if 'toggle-browser' in line and spec['preset'] in line.casefold():
            findings.append(f'{lang}: toggle-browser row names a preset category: {line.strip()!r}')


def check_code(root: Path, findings: list[str]) -> None:
    cli = (root / CLI_REL).read_text(encoding='utf-8')
    rows = cli.count('    sc!(')
    if rows != STRATEGY_ROWS:
        findings.append(f'cli.rs: strategy table must keep {STRATEGY_ROWS} rows, found {rows}')
    for key, (new, old) in CLI_LABELS.items():
        if cli.count(new) != 1:
            findings.append(f'cli.rs: {key} label must read {new!r} exactly once')
        if old in cli:
            findings.append(f'cli.rs: one-way label survived: {old!r}')

    for rel in SLINT_RELS:
        slint = (root / rel).read_text(encoding='utf-8')
        if SLINT_TITLE[1] in slint:
            findings.append(f'{rel}: stale browser title survived')
        if SLINT_TITLE[0] not in slint:
            findings.append(f'{rel}: browser title must read {SLINT_TITLE[0]!r}')
        for line in slint.splitlines():
            if 'toggle-browser' in line and '预设' in line:
                findings.append(f'{rel}: browser title names a preset category')


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument('--repo-root', default='.')
    args = parser.parse_args()
    root = Path(args.repo_root).resolve()

    findings: list[str] = []
    for lang, spec in LANGS.items():
        check_language(lang, spec, root / MANUAL_REL / lang / 'chapters' / 'ch09-shortcuts.tex', findings)
    check_code(root, findings)

    if findings:
        for finding in findings:
            print(f'FAIL: {finding}')
        return 1
    print(
        f'OK: {len(LANGS)} chapters carry one directional A/B sentence and one complete IME '
        f'sentence, toggle labels name both directions in cli.rs + {len(SLINT_RELS)} slint files, '
        f'{STRATEGY_ROWS} strategy rows intact'
    )
    return 0


if __name__ == '__main__':
    sys.exit(main())
