#!/usr/bin/env node
/**
 * 浏览器端到端核验 + 截图 (scripts/visual-check.mjs) —— 新版首页口径
 *
 * 断言 (每一条都能失败):
 *   A1 无控制台错误、无失败的网络请求
 *   A2 关键区块锚点 (#docs/#features/#contact) 都在
 *   A3 文档入口链接指向 /help/ 且可达 (200)
 *   A4 移动端 390px 宽无横向溢出 (scrollWidth <= innerWidth + 1)
 *   A5 404 页面可访问
 * 截图 (artifact): desktop / mobile / help / notfound
 *
 * 用法: BASE_URL=http://127.0.0.1:8099 node scripts/visual-check.mjs
 *       (未设 BASE_URL 时脚本自己起一个静态服务器)
 */

import { chromium } from "playwright";
import { createServer } from "node:http";
import { readFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { join, resolve, dirname, extname } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const PUBLIC = join(ROOT, "public");
const OUT = join(ROOT, "artifacts", "screenshots");
const failures = [];

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".txt": "text/plain; charset=utf-8",
  ".xml": "application/xml; charset=utf-8",
  ".webmanifest": "application/manifest+json",
  ".pdf": "application/pdf",
  ".woff2": "font/woff2",
};

function serve() {
  return new Promise((ok) => {
    const server = createServer((req, res) => {
      let path = decodeURIComponent(req.url.split("?")[0]);
      if (path.endsWith("/")) path += "index.html";
      const file = resolve(PUBLIC, path.replace(/^\//, ""));
      if (existsSync(file) && statSync(file).isFile()) {
        res.writeHead(200, { "content-type": MIME[extname(file)] ?? "application/octet-stream" });
        res.end(readFileSync(file));
      } else {
        res.writeHead(404, { "content-type": MIME[".html"] });
        res.end(readFileSync(join(PUBLIC, "404.html")));
      }
    });
    server.listen(0, "127.0.0.1", () => ok({ server, port: server.address().port }));
  });
}

function fail(id, message) {
  failures.push(`[${id}] ${message}`);
}

const { server, port } = process.env.BASE_URL ? { server: null, port: null } : await serve();
const BASE = process.env.BASE_URL ?? `http://127.0.0.1:${port}`;
if (!existsSync(OUT)) mkdirSync(OUT, { recursive: true });

const browser = await chromium.launch();
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const consoleErrors = [];
  const failedRequests = [];
  page.on("console", (m) => { if (m.type() === "error") consoleErrors.push(m.text()); });
  // GTM/GA beacons (GTM-5WC4DS5B) may be blocked in CI; analytics
  // request failures are not site defects. All other failures still fail A1.
  page.on("requestfailed", (r) => {
    if (/googletagmanager\.com|google-analytics\.com/.test(r.url())) return;
    failedRequests.push(`${r.url()} ${r.failure()?.errorText}`);
  });

  await page.goto(BASE + "/", { waitUntil: "networkidle" });
  if (consoleErrors.length) fail("A1", `控制台错误: ${consoleErrors.join(" | ")}`);
  if (failedRequests.length) fail("A1", `请求失败: ${failedRequests.join(" | ")}`);

  for (const id of ["docs", "features", "contact"]) {
    if ((await page.$(`#${id}`)) === null) fail("A2", `缺少区块 #${id}`);
  }

  const helpHref = await page.$eval('a[href*="/help"]', (a) => a.href).catch(() => null);
  if (!helpHref) fail("A3", "首页缺少 /help/ 文档入口");
  const helpResp = await page.goto(BASE + "/help/", { waitUntil: "domcontentloaded" });
  if (!helpResp || helpResp.status() !== 200) fail("A3", `/help/ 返回 ${helpResp?.status()}`);
  await page.screenshot({ path: join(OUT, "help.png") });

  await page.goto(BASE + "/", { waitUntil: "networkidle" });
  await page.screenshot({ path: join(OUT, "desktop.png"), fullPage: true });

  const mobile = await browser.newContext({ viewport: { width: 390, height: 844 } });
  const mpage = await mobile.newPage();
  await mpage.goto(BASE + "/", { waitUntil: "networkidle" });
  const overflow = await mpage.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  if (overflow > 1) fail("A4", `移动端横向溢出 ${overflow}px`);
  await mpage.screenshot({ path: join(OUT, "mobile.png"), fullPage: true });

  const nf = await page.goto(BASE + "/no-such-page-check", { waitUntil: "domcontentloaded" });
  if (!nf || nf.status() !== 404) fail("A5", `404 页面返回 ${nf?.status()}`);
  await page.screenshot({ path: join(OUT, "notfound.png") });
} finally {
  await browser.close();
  if (server) server.close();
}

if (failures.length) {
  console.error(`浏览器核验失败 (${failures.length} 项):`);
  for (const f of failures) console.error(`  ${f}`);
  process.exit(1);
}
console.log(`浏览器核验通过。截图已写入 ${OUT}`);
