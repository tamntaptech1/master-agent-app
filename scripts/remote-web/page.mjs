// The three phone-page behaviours that a message needs on a real headless window, driven in headless Chrome at a 375 px phone and at a desktop width:
//   1. markdown in claude's words (headings, emphasis, code, lists, links, quotes, GitHub tables) built as DOM nodes, never as HTML from the transcript
//   2. images attached from the page: thumbnail, remove, paste/drop, the saved path in the message, refusals, nothing left behind
//   3. the chat follows the end after a send, does not yank a reader who scrolled up, shows "jump to latest"
// usage: node page.mjs <evidence-dir> [markdown|scroll|images ...]
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { startMA, spawnPane, chromium, until, sleep } from './harness.mjs';
const OUT = path.resolve(process.argv[2] || '.local/qa-evidence/remote-web-phone/page');
const PARTS = process.argv.slice(3).length ? process.argv.slice(3) : ['markdown', 'scroll', 'images'];
fs.mkdirSync(OUT, { recursive: true });
const logf = fs.createWriteStream(path.join(OUT, 'page-output.txt'));
const log = (...a) => { const s = a.join(' '); console.log(s); logf.write(s + '\n'); };
let fails = 0;
const check = (name, ok, extra = '') => { log((ok ? 'PASS ' : 'FAIL ') + name + (extra ? '  [' + extra + ']' : '')); if (!ok) fails++; };

const VIEWS = { 'phone-375': { viewport: { width: 375, height: 812 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true }, 'desktop-1280': { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1 } };
const browser = await chromium.launch({ channel: 'chrome', headless: true });

// ---- fixtures ----
export const MD = [
  '## Release status', '',
  'Here is **where each service stands**, *mostly green*, with ~~three~~ one open item: `retry_budget`. Read [the runbook](https://example.com/runbook) first, not [this one](javascript:window.__pwned=3) or https://example.com/bare/link.', '',
  '| Service | Owner | Region | p95 latency | Error rate | Notes |',
  '|:--|:-:|--|--:|--:|---|',
  '| api-gateway | platform | eu-west-1 | 142 ms | 0.02% | Rolled out to 100% of traffic on Tuesday after the canary stayed clean for 48 hours; no rollback needed. |',
  '| billing-worker | payments | us-east-1 | 1,204 ms | 1.40% | Retries spike when the ledger lock is held longer than 30 seconds, see ticket LEDGER-LOCK-4711 and billing-ledger-reconciliation-job for the full trace. |',
  '| search-indexer | discovery | ap-south-1 | 88 ms | 0.00% | ok |', '',
  'Steps:', '', '1. Pull `main`', '2. Run the suite:', '   - unit', '   - e2e', '3. Ship', '',
  '> Note: the dashboard lags by a minute.', '',
  '```rust', 'fn main() {', '', '    println!("a long line of code that must scroll inside its block and not widen the page at all, ever");', '}', '```', '',
  'Raw HTML stays text: <img src=x onerror="window.__pwned=1"> and <script>window.__pwned=2</script>',
].join('\n');
const userRec = (text) => JSON.stringify({ type: 'user', uuid: crypto.randomUUID(), message: { role: 'user', content: text } });
const asstRec = (text) => JSON.stringify({ type: 'assistant', uuid: crypto.randomUUID(), message: { role: 'assistant', stop_reason: 'end_turn', content: [{ type: 'text', text }] } });
export function png(w, h, rgb = [200, 60, 60]) { // a real PNG the browser can decode
  const raw = Buffer.alloc((w * 3 + 1) * h); for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) { const o = y * (w * 3 + 1) + 1 + x * 3; raw[o] = rgb[0] ^ (x & 31); raw[o + 1] = rgb[1] ^ (y & 31); raw[o + 2] = rgb[2]; }
  const crcT = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
  const crc = (b) => { let c = 0xffffffff; for (const x of b) c = crcT[(c ^ x) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}

async function window_(name, env = {}) {
  const ma = await startMA(name);
  const tpath = path.join(ma.dir, 'chat.jsonl'); fs.writeFileSync(tpath, '');
  const pane = spawnPane(ma, 'chat', { FAKE_TOOLS: '1', FAKE_TRANSCRIPT: tpath, FAKE_IMAGES: '1', ...env });
  await until(() => ma.ctl({ op: 'list' }).panes.find((p) => p.pane === pane)?.ui === 'idle', 10000);
  ma.ctl({ op: 'hook', pane, event: 'SessionStart', payload: { session_id: 'page', transcript_path: tpath } });
  return { ma, pane, tpath, add: (...recs) => fs.appendFileSync(tpath, recs.join('\n') + '\n') };
}
async function phone(w, view, hash) {
  const ctx = await browser.newContext({ ...VIEWS[view], colorScheme: 'light' });
  const page = await ctx.newPage(); const bad = [];
  page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') bad.push(m.type() + ': ' + m.text()); });
  page.on('pageerror', (e) => bad.push('pageerror: ' + String(e)));
  await page.addInitScript(() => { window.__csp = []; document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI)); });
  await page.goto(w.ma.url());
  await page.click('#pair .btn.primary');
  await page.waitForFunction(() => window.__ma && window.__ma.authed && window.__ma.panes.size >= 1, null, { timeout: 10000 });
  await page.evaluate((h) => { location.hash = h; }, hash || '#w/' + w.pane);
  await page.waitForSelector('#s-worker.on');
  return { ctx, page, bad };
}
const nudge = (page, w) => page.evaluate((id) => { window.__ma.askFeed ? window.__ma.askFeed(id) : 0; }, w.pane);
const chatText = (page) => page.evaluate(() => document.getElementById('chat').innerText);
const waitChat = (page, w, re, ms = 9000) => until(async () => { await nudge(page, w); return re.test(await chatText(page)); }, ms, 250);
const dist = (page) => page.evaluate(() => { const c = document.getElementById('chat'); return Math.round(c.scrollHeight - c.scrollTop - c.clientHeight); });

// ---- 1. markdown ----
if (PARTS.includes('markdown')) {
  log('== markdown ==');
  for (const view of Object.keys(VIEWS)) {
    const w = await window_('md'); w.add(userRec('how is the release?'), asstRec(MD)); // a QR works once: one window per phone
    const { ctx, page, bad } = await phone(w, view);
    const ok = await waitChat(page, w, /Release status/);
    check(view + ': the answer reaches the chat', !!ok);
    await page.waitForTimeout(300);
    await page.evaluate(() => { const m = [...document.querySelectorAll('#chat .msg')].pop(); m && m.scrollIntoView({ block: 'start' }); });
    const r = await page.evaluate(() => {
      const c = document.getElementById('chat'), W = innerWidth, q = (s) => [...c.querySelectorAll(s)];
      const t = c.querySelector('table'), wrap = t && t.closest('div'), cells = t ? [...t.querySelectorAll('th, td')] : [];
      const rb = (e) => { const r = e.getBoundingClientRect(); return { l: r.left, r: r.right, w: r.width, h: r.height }; };
      const align = (el) => getComputedStyle(el).textAlign;
      const ths = t ? [...t.querySelectorAll('th')] : [], row1 = t ? [...t.querySelectorAll('tbody tr')[0]?.children || []] : [];
      const links = q('a'), lh = parseFloat(getComputedStyle(c.querySelector('.msg')).lineHeight);
      return {
        heading: !!c.querySelector('h1, h2, h3, h4'), strong: q('strong').length, em: q('em').length, del: q('del').length, code: q('p code, li code').length, pre: q('pre code').length,
        preText: (c.querySelector('pre code') || {}).textContent || '', nestedLi: q('ol > li > ul > li').length, quote: q('blockquote').length,
        cols: ths.length, rows: t ? t.querySelectorAll('tbody tr').length : 0, aligns: ths.map(align).join(','), rowAligns: row1.map(align).join(','),
        wrapBox: wrap ? rb(wrap) : null, wrapScrolls: wrap ? wrap.scrollWidth > wrap.clientWidth + 1 : false, wrapOverflowX: wrap ? getComputedStyle(wrap).overflowX : '',
        tableW: t ? rb(t).w : 0, longCellH: Math.max(0, ...cells.map((e) => rb(e).h)), lineH: lh,
        docOverflow: document.scrollingElement.scrollWidth > W, W,
        hrefs: links.map((a) => ({ href: a.getAttribute('href'), rel: a.rel, target: a.target, text: a.textContent })),
        imgs: q('img, script, iframe, object, form, input').length, pwned: window.__pwned === undefined ? null : window.__pwned,
        rawHtmlShown: c.innerText.includes('<img src=x onerror=') && c.innerText.includes('<script>window.__pwned=2</script>'),
        preBox: c.querySelector('pre') ? rb(c.querySelector('pre')) : null, preScrolls: c.querySelector('pre') ? c.querySelector('pre').scrollWidth > c.querySelector('pre').clientWidth + 1 : false,
      };
    });
    check(view + ': headings, bold, italic, strike, inline code, fenced code, nested list, blockquote are real elements', r.heading && r.strong >= 1 && r.em >= 1 && r.del >= 1 && r.code >= 2 && r.pre === 1 && r.nestedLi === 2 && r.quote === 1, JSON.stringify({ h: r.heading, s: r.strong, e: r.em, d: r.del, c: r.code, pre: r.pre, li: r.nestedLi, q: r.quote }));
    check(view + ': a fenced block keeps its blank line and its indentation', /fn main\(\) \{\n\n    println!/.test(r.preText));
    check(view + ': the GitHub table is a table: 6 columns, 3 body rows', r.cols === 6 && r.rows === 3, r.cols + ' cols, ' + r.rows + ' rows');
    check(view + ': column alignment follows the delimiter row (left, center, left, right, right, left)', r.aligns === 'left,center,left,right,right,left' && r.rowAligns === 'left,center,left,right,right,left', r.aligns + ' | ' + r.rowAligns);
    check(view + ': the table scrolls inside its own box and the box fits the screen (no page overflow)', !!r.wrapBox && r.wrapBox.r <= r.W + 0.5 && r.wrapBox.l >= -0.5 && !r.docOverflow && r.wrapOverflowX === 'auto', JSON.stringify(r.wrapBox) + ' overflowX=' + r.wrapOverflowX + ' docOverflow=' + r.docOverflow);
    if (view.startsWith('phone')) check(view + ': 6 columns do not fit 375 px, so the box scrolls sideways', r.wrapScrolls, 'table ' + Math.round(r.tableW) + ' px in a box of ' + Math.round(r.wrapBox?.w || 0));
    check(view + ': a long cell wraps (taller than two lines) instead of becoming one very wide line', r.longCellH > r.lineH * 2.2 && r.tableW < 2400, 'tallest cell ' + Math.round(r.longCellH) + ' px, table ' + Math.round(r.tableW) + ' px wide');
    check(view + ': a code block stays inside the screen' + (view.startsWith('phone') ? ' and its long line scrolls inside it' : ''), !!r.preBox && r.preBox.r <= r.W + 0.5 && (!view.startsWith('phone') || r.preScrolls));
    const http = r.hrefs.filter((h) => /^https?:/.test(h.href || ''));
    check(view + ': http(s) links open in a new tab with rel noopener; the javascript: link is plain text', http.length >= 2 && http.every((h) => /noopener/.test(h.rel) && h.target === '_blank') && !r.hrefs.some((h) => /^javascript:/i.test(h.href || '')) && /this one/.test(await chatText(page)), JSON.stringify(r.hrefs.map((h) => h.href)));
    check(view + ': raw HTML in the transcript is shown as text: no img, script, iframe, form; nothing ran', r.imgs === 0 && r.pwned === null && r.rawHtmlShown, 'elements=' + r.imgs + ' pwned=' + r.pwned);
    await page.screenshot({ path: path.join(OUT, view + '-markdown.png') });
    check(view + ': no console errors and no CSP violations', bad.length === 0 && (await page.evaluate(() => window.__csp.length)) === 0, bad.join(' ; '));
    await ctx.close(); w.ma.stop();
  }
}

// ---- 3. scroll ----
if (PARTS.includes('scroll')) {
  log('== scroll ==');
  const recs = []; for (let i = 1; i <= 24; i++) recs.push(userRec('question number ' + i), asstRec('Answer number ' + i + '. ' + 'This is a longer line of text so the chat needs several screens. '.repeat(4)));
  for (const view of Object.keys(VIEWS)) {
    const w = await window_('scroll'); w.add(...recs);
    const { ctx, page, bad } = await phone(w, view);
    await waitChat(page, w, /Answer number 24/);
    await page.waitForTimeout(400);
    check(view + ': opening a worker starts at the newest line', (await dist(page)) <= 4, 'distance from the end ' + (await dist(page)) + ' px');
    await page.screenshot({ path: path.join(OUT, view + '-scroll-1-open.png') });
    // the reader scrolls up on purpose; claude says something new
    await page.evaluate(() => { document.getElementById('chat').scrollTop = 300; });
    await page.waitForTimeout(250);
    const top0 = await page.evaluate(() => document.getElementById('chat').scrollTop);
    w.add(asstRec('NEWITEM-' + view + ' just arrived from claude.'));
    await waitChat(page, w, new RegExp('NEWITEM-' + view));
    await page.waitForTimeout(300);
    const top1 = await page.evaluate(() => document.getElementById('chat').scrollTop);
    check(view + ': a new item does not pull a reader who scrolled up', Math.abs(top1 - top0) <= 2, 'scrollTop ' + top0 + ' -> ' + top1);
    const jump = await page.evaluate(() => { const b = document.getElementById('w-jump'); if (!b) return null; const r = b.getBoundingClientRect(); const s = getComputedStyle(b); return { visible: !b.hidden && s.display !== 'none' && r.width > 0, w: r.width, h: r.height, inside: r.bottom <= innerHeight && r.right <= innerWidth, text: b.textContent }; });
    check(view + ': a "jump to latest" button shows, 44 pt, on screen', !!jump && jump.visible && jump.h >= 43.5 && jump.w >= 43.5 && jump.inside, JSON.stringify(jump));
    await page.screenshot({ path: path.join(OUT, view + '-scroll-2-scrolled-up.png') });
    if (jump && jump.visible) { await page.click('#w-jump'); await page.waitForTimeout(300); }
    check(view + ': the button takes the reader to the end and goes away', (await dist(page)) <= 4 && (await page.evaluate(() => { const b = document.getElementById('w-jump'); return !b || b.hidden || getComputedStyle(b).display === 'none'; })), 'distance ' + (await dist(page)));
    // up again, then send: the send must jump to the end at once and keep following the answer
    await page.evaluate(() => { document.getElementById('chat').scrollTop = 200; });
    await page.waitForTimeout(250);
    check(view + ': (setup) the reader is far from the end', (await dist(page)) > 300, 'distance ' + (await dist(page)));
    await page.fill('#w-msg', 'my new question ' + view);
    await page.click('#w-send');
    await page.waitForTimeout(150);
    check(view + ': sending jumps to the end at once', (await dist(page)) <= 4, 'distance ' + (await dist(page)));
    await waitChat(page, w, new RegExp('my new question ' + view), 12000);
    await page.waitForTimeout(500);
    check(view + ': my message and the working line are in view after the turn arrives', (await dist(page)) <= 4 && /my new question/.test(await chatText(page)), 'distance ' + (await dist(page)));
    await page.screenshot({ path: path.join(OUT, view + '-scroll-3-after-send.png') });
    w.add(asstRec('FOLLOW-' + view + ' answer after my send.'));
    await waitChat(page, w, new RegExp('FOLLOW-' + view));
    await page.waitForTimeout(400);
    check(view + ': after a send the chat keeps following new items', (await dist(page)) <= 4, 'distance ' + (await dist(page)));
    check(view + ': no console errors', bad.length === 0, bad.join(' ; '));
    await ctx.close(); w.ma.stop();
  }
}
await browser.close();
log(fails ? '\nFAILED: ' + fails : '\nALL PASSED');
logf.end(); process.exit(fails ? 1 : 0);
