#!/usr/bin/env node
/**
 * 官网静态契约检查 (scripts/check-site.mjs) —— 新版首页 (Next 静态导出) 口径
 *
 * 检查项 (每一条都能失败):
 *   C1 必备文件存在: index.html / 404.html / robots.txt / sitemap.xml /
 *      site.webmanifest / wrangler.toml / favicon.svg / help/index.html
 *   C2 首页与 404 的站内 href/src 指向的文件真实存在于 public/；另抽验
 *      help 栏目 10% 页面（排序后每 10 个取 1 个，确定性抽样）的站内引用
 *   C3 站内链接不含 http:// 明文（本机回环示例地址除外）
 *   C4 首页含文档入口 (/help/) 与关键区块锚点 (#docs/#features/#contact)
 *   C5 首页 <title> 非空且含品牌名
 *   C6 (审计 W6) sitemap 列出全部已部署 help 页且无死链
 *
 * 用法: node scripts/check-site.mjs
 * 退出码: 0 全过, 1 有失败项。
 */

import { readFileSync, existsSync, readdirSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const PUBLIC = join(ROOT, "public");
const failures = [];

function fail(check, message) {
  failures.push(`[${check}] ${message}`);
}

const REQUIRED = [
  "public/index.html",
  "public/404.html",
  "public/robots.txt",
  "public/sitemap.xml",
  "public/site.webmanifest",
  "public/favicon.svg",
  "public/help/index.html",
  "wrangler.toml",
];
for (const rel of REQUIRED) {
  if (!existsSync(join(ROOT, rel))) fail("C1", `缺少文件: ${rel}`);
}

const htmlFiles = ["index.html", "404.html"];
const htmlByFile = {};
for (const f of htmlFiles) {
  const path = join(PUBLIC, f);
  htmlByFile[f] = existsSync(path) ? readFileSync(path, "utf8") : "";
}

function checkReference(rawRef, where, baseDir = PUBLIC) {
  if (!rawRef) return;
  if (/^(https?:|mailto:|#|data:)/.test(rawRef)) {
    // 本机回环地址是手册里的本地服务示例（如 http://127.0.0.1:8000），
    // 不是明文外链，不构成混合内容；豁免回环，其余 http:// 照常报红。
    if (rawRef.startsWith("http://") && !/^http:\/\/(127\.0\.0\.1|localhost|\[::1\])([:/?#]|$)/.test(rawRef)) {
      fail("C3", `${where} 使用了明文 http:// : ${rawRef}`);
    }
    return;
  }
  const clean = rawRef.split(/[?#]/)[0];
  if (!clean) return;
  // Absolute (/...) refs resolve from the site root; relative refs resolve
  // from the referring page's directory (help pages link siblings like
  // ch01-overview.html and figures/*.png relatively).
  const resolved = clean.startsWith("/") ? join(PUBLIC, clean.slice(1)) : join(baseDir, clean);
  const candidates = clean.endsWith("/")
    ? [join(resolved, "index.html")]
    : [resolved, join(resolved, "index.html")];
  if (!candidates.some((c) => existsSync(c))) {
    fail("C2", `${where} 引用了不存在的文件: ${rawRef}`);
  }
}

for (const f of htmlFiles) {
  const html = htmlByFile[f].replace(/<script>[\s\S]*?<\/script>/g, "");
  for (const m of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
    checkReference(m[1], `public/${f}`);
  }
}

// C2 (audit W14): deterministic 10% sample of help pages — every 10th file
// in sorted order — same reference check as the homepage.
{
  const helpFiles = [];
  const collect = (dir, prefix) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const rel = `${prefix}${e.name}`;
      if (e.isDirectory()) collect(join(dir, e.name), `${rel}/`);
      else if (e.name.endsWith(".html")) helpFiles.push(rel);
    }
  };
  collect(join(PUBLIC, "help"), "help/");
  helpFiles.sort();
  let sampled = 0;
  helpFiles.forEach((rel, i) => {
    if (i % 10 !== 0) return;
    sampled += 1;
    const html = readFileSync(join(PUBLIC, rel), "utf8").replace(/<script>[\s\S]*?<\/script>/g, "");
    for (const m of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
      checkReference(m[1], `public/${rel}`, dirname(join(PUBLIC, rel)));
    }
  });
  if (sampled === 0) fail("C2", "help 抽样为空");
}

const home = htmlByFile["index.html"];
if (!home.includes("yeban.wangda.today/help") && !home.includes('href="/help')) {
  fail("C4", "首页缺少文档入口 (/help/)");
}
for (const id of ["docs", "features", "contact"]) {
  if (!home.includes(`id="${id}"`)) fail("C4", `首页缺少区块 #${id}`);
}

const title = home.match(/<title>([^<]*)<\/title>/)?.[1]?.trim() ?? "";
if (!title || !title.includes("夜半")) fail("C5", `首页 <title> 异常: "${title}"`);

// C6 (audit W6): sitemap lists every deployed help page and no dead links.
{
  const sm = existsSync(join(PUBLIC, "sitemap.xml")) ? readFileSync(join(PUBLIC, "sitemap.xml"), "utf8") : "";
  const listed = new Set([...sm.matchAll(/<loc>https:\/\/yeban\.wangda\.today([^<]*)<\/loc>/g)].map((m) => m[1]));
  const expected = new Set(["/", "/help/"]);
  const walk = (dir, prefix) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const rel = `${prefix}${e.name}`;
      if (e.isDirectory()) walk(join(dir, e.name), `${rel}/`);
      else if (e.name.endsWith(".html")) expected.add(e.name === "index.html" ? `/${prefix}` : `/${rel}`);
    }
  };
  walk(join(PUBLIC, "help"), "help/");
  if (existsSync(join(PUBLIC, "download", "index.html"))) expected.add("/download/");
  for (const u of expected) if (!listed.has(u)) fail("C6", `sitemap 缺少已部署页面: ${u}`);
  for (const u of listed) {
    if (u.includes("?")) { fail("C6", `sitemap 含查询串死链: ${u}`); continue; }
    const file = u.endsWith("/") ? join(PUBLIC, u.slice(1), "index.html") : join(PUBLIC, u.slice(1));
    if (!existsSync(file)) fail("C6", `sitemap 指向不存在的文件: ${u}`);
  }
  if (listed.size !== expected.size) fail("C6", `sitemap 条数 ${listed.size} != 已部署页面 ${expected.size}`);
}

if (failures.length) {
  console.error(`站点契约检查失败 (${failures.length} 项):`);
  for (const f of failures) console.error(`  ${f}`);
  process.exit(1);
}
console.log("站点契约检查通过。");
