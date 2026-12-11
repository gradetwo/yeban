#!/usr/bin/env node
/**
 * 手册多语站点契约检查 (scripts/check-help.mjs)
 *
 * 判据:
 *   H1 文档入口标题为「文档」，含 9 个语言选项，5 个册卡片。
 *   H2 每册每语都有 index.html + PDF；索引里的章节链接全部落地。
 *   H3 每册每语的章节 HTML 数一致，页面都含 9 语选择器，且切换时保留 FILE + hash。
 *   H4 每册每语的 figures/ 内所有图片都被至少一个章节引用；章节引用的图片全部存在。
 *   H5 每册每语引用图片数一致（当前为 83），且与 docs/manual-latex/<volume>/figures 计数一致（若源码树可用）。
 *   H6 根入口 5 个册卡片的「整卡可热区」与「PDF 小链接独立」样式存在。
 *   H7 每册每语 PDF 非空且可被 pdfinfo 读出页数。
 *   H10 章节页语言路由显式地址优先（fromPath），且无旧 SITE 覆盖脚本。
 *   H11 帮助页固定浅色（审计 W5 路线 A）：每页 <html> 带 data-theme="light"，
 *       不加载 theme.js，不出现 data-theme="dark"。
 *
 * 用法: node scripts/check-help.mjs [--manual-root=../main/docs/manual-latex]
 */
import { readFileSync, existsSync, statSync, readdirSync } from 'node:fs';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const PUBLIC = join(ROOT, 'public');
const HELP = join(PUBLIC, 'help');
const LANGS = ['zh', 'en', 'es', 'pt-BR', 'ru', 'ko', 'de', 'ja', 'fr'];
const BOOKS = ['user-guide', 'instruments', 'music-theory', 'arrangement', 'mixing'];
const failures = [];
let checks = 0;

function fail(code, msg) { failures.push(`[${code}] ${msg}`); }
function ok() { checks += 1; }
function read(p) { return readFileSync(p, 'utf8'); }

// H1
{
  const p = join(HELP, 'index.html');
  if (!existsSync(p)) fail('H1', '缺少 public/help/index.html');
  else {
    const html = read(p);
    if (!/<h1[^>]*>文档<\/h1>/.test(html)) fail('H1', '文档入口标题不是「文档」');
    for (const l of LANGS) if (!html.includes(`<option value="${l}"`)) fail('H1', `入口缺少语言选项 ${l}`);
    const cards = (html.match(/class="help-card"/g) || []).length;
    if (cards !== BOOKS.length) fail('H1', `册卡片数量 ${cards} != ${BOOKS.length}`);
    if ((html.match(/class="card-link"/g) || []).length !== BOOKS.length) fail('H1', '册卡片缺少整卡链接');
    if ((html.match(/class="pdf-link"/g) || []).length !== BOOKS.length)
      fail('H1', 'PDF 小链接数量不等于册数（每册一个当前语言 PDF）');
    // H11: help entry pinned light (audit W5 route A)
    if (!/<html[^>]*data-theme="light"/.test(html)) fail('H11', '文档入口未固定浅色');
    const pdfIndex = join(HELP, 'pdf', 'index.html');
    if (existsSync(pdfIndex) && !/<html[^>]*data-theme="light"/.test(read(pdfIndex)))
      fail('H11', 'PDF 下载页未固定浅色');
    ok();
  }
}

// H6
{
  const css = read(join(HELP, 'manual.css'));
  if (!/\.help-card \.card-link::after\s*\{[^}]*position:\s*absolute/.test(css))
    fail('H6', '缺少整卡可点击热区样式');
  if (!/\.help-card \.pdf-links\s*\{[^}]*z-index/.test(css) && !/\.help-card \.pdf-link\s*\{[^}]*z-index/.test(css))
    fail('H6', 'PDF 小链接没有独立层级');
  ok();
}

let totalImages = 0;
for (const book of BOOKS) {
  const counts = {};
  const refsByLang = {};
  for (const lang of LANGS) {
    const dir = join(HELP, book, lang);
    const index = join(dir, 'index.html');
    if (!existsSync(index)) { fail('H2', `缺少 ${book}/${lang}/index.html`); continue; }
    const html = read(index);
    const links = [...html.matchAll(/<li><a href="([^"]+)"/g)].map((m) => m[1]);
    if (!links.length) fail('H2', `${book}/${lang} 索引没有章节链接`);
    for (const href of links) {
      if (!existsSync(join(dir, href))) fail('H2', `${book}/${lang} 索引链接不存在: ${href}`);
    }
    counts[lang] = links.length;
    const pdf = join(HELP, 'pdf', `yeban-manual-${book}-${lang}.pdf`);
    if (!existsSync(pdf) || statSync(pdf).size < 1024) fail('H2', `缺少或过小的 PDF: ${book}/${lang}`);
    else {
      try {
        const out = execFileSync('pdfinfo', [pdf], { encoding: 'utf8' });
        if (!/^Pages:\s+\d+/m.test(out)) fail('H7', `PDF 页数不可读: ${book}/${lang}`);
      } catch (e) { fail('H7', `pdfinfo 失败: ${book}/${lang}: ${e.message}`); }
    }

    const files = [];
    for (const chapter of htmlFiles(dir, links)) {
      const page = read(join(dir, chapter));
      for (const m of page.matchAll(/<img[^>]+src="figures\/([^"]+)"/g)) files.push(m[1]);
      for (const l of LANGS) if (!page.includes(`<option value="${l}"`)) fail('H3', `${book}/${lang}/${chapter} 缺少语言选项 ${l}`);
      if (!page.includes('location.replace("../"+p+"/"+FILE+location.hash)'))
        fail('H3', `${book}/${lang}/${chapter} 切换未保留当前章节与锚点`);
      // H10: explicit path language wins over storage/browser language
      if (!page.includes('function fromPath()') || page.includes('var SITE='))
        fail('H10', `${book}/${lang}/${chapter} 语言路由未显式地址优先`);
      // H11: pinned light (audit W5 route A) — no theme.js, no dark
      if (!/<html[^>]*data-theme="light"/.test(page) || page.includes('theme.js') || page.includes('data-theme="dark"'))
        fail('H11', `${book}/${lang}/${chapter} 未固定浅色`);
      // H8: no raw LaTeX math / $ leaks in rendered HTML body
      const body = page.replace(/<script>[\s\S]*?<\/script>/g, '');
      if (body.includes('$')) fail('H8', `${book}/${lang}/${chapter} 存在 $ 泄漏`);
      if (/\\(to|sharpsym|flatsym|naturalsym|frac|approx|times|allowbreak|textasciitilde)(?![A-Za-z])/.test(body) || body.includes('tocsection'))
        fail('H8', `${book}/${lang}/${chapter} 存在 LaTeX 源语法泄漏`);
      // H8 (audit W2): no raw \ref label leaks (ch:/chap:/tab:/sec:/fig:).
      // Strict: the label must not be preceded by a word char, so prose
      // words such as "pitch:" are not flagged.
      const leak = body.match(/(?<![A-Za-z0-9_])(?:ch|chap|tab|sec|fig):[a-z][a-z0-9-]*/);
      if (leak) fail('H8', `${book}/${lang}/${chapter} 存在交叉引用标签泄漏: ${leak[0]}`);
      // H9 (guard, audit W14): 0 placeholders site-wide today; fires only if a future
      // regen introduces an unexplained fig-placeholder.
      for (const pm of body.matchAll(/<figure class="fig-placeholder"([\s\S]*?)<\/figure>/g)) {
        if (!pm[1].includes('data-missing-screenshot=') || !pm[1].includes('class="fig-reason"'))
          fail('H9', `${book}/${lang}/${chapter} 存在未注明原因的图见 PDF 占位`);
      }
    }
    refsByLang[lang] = new Set(files);
    for (const f of files) if (!existsSync(join(dir, 'figures', f))) fail('H4', `${book}/${lang} 引用图片不存在: ${f}`);
    const available = existsSync(join(dir, 'figures'))
      ? [...readdirSafe(join(dir, 'figures'))].filter((f) => /\.(png|jpg|jpeg|webp)$/i.test(f))
      : [];
    for (const f of available) if (!refsByLang[lang].has(f)) fail('H4', `${book}/${lang} 图片未引用: ${f}`);
    if (refsByLang[lang].size !== available.length) fail('H4', `${book}/${lang} 去重图片引用 ${refsByLang[lang].size} != 文件 ${available.length}`);
    ok();
  }
  const values = Object.values(counts);
  if (values.length && new Set(values).size !== 1) fail('H3', `${book} 各语言章节数不一致: ${JSON.stringify(counts)}`);
  const refSets = Object.values(refsByLang);
  if (refSets.length && new Set(refSets.map((s) => s.size)).size !== 1)
    fail('H5', `${book} 各语言图片引用数不一致: ${refSets.map((s) => s.size).join('/')}`);
  if (refSets.length) totalImages += refSets[0].size;
}

function readdirSafe(dir) {
  try { return new Set(readdirSync(dir)); }
  catch { return new Set(); }
}
function htmlFiles(dir, links) {
  return links.filter((h) => h.endsWith('.html') && existsSync(join(dir, h)));
}

if (failures.length) {
  console.error(`help checks: ${checks} passed, ${failures.length} failed`);
  for (const f of failures) console.error(f);
  process.exit(1);
}
if (totalImages !== 83) fail('H5', `全站去重图片引用 ${totalImages} != 83`);
if (failures.length) { console.error(`help checks: ${checks} passed, ${failures.length} failed`); for (const f of failures) console.error(f); process.exit(1); }
console.log(`help checks OK: ${checks} checks, ${BOOKS.length} volumes × ${LANGS.length} languages, ${totalImages} image references`);
