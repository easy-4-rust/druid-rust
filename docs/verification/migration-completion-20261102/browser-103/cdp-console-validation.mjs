// 10.3 真实浏览器验收驱动：Chrome headless + CDP（Node 内置 fetch/WebSocket，零依赖）。
// 关键路径：登录 → 概览 → 数据源列表 → 数据源详情 → SQL 列表 → 分页 → SQL 详情 →
// 慢 SQL → 采集健康 → 驱动能力 → Wall → 移动端视口抽查。
// 用法：node cdp-console-validation.mjs <adminBaseUrl> <mockNodeNote>
// 产物：本目录 screenshots + validation-result.json + console-errors.json。

import { spawn } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const ADMIN = process.argv[2] || 'http://127.0.0.1:8790';
const CHROME_CANDIDATES = [
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
];
const OUT_DIR = new URL('.', import.meta.url).pathname.replace(/^\/([A-Za-z]):/, '$1:');
const SHOT_DIR = join(OUT_DIR, 'screenshots');

mkdirSync(SHOT_DIR, { recursive: true });

const steps = [];
const consoleErrors = [];
let ws = null;
let nextId = 1;
const pending = new Map();
const eventWaiters = [];
const sessions = new Set();
let pageSession = null;

function send(method, params = {}, sessionId = pageSession) {
  const id = nextId++;
  const message = { id, method, params };
  if (sessionId) message.sessionId = sessionId;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject, method });
    ws.send(JSON.stringify(message));
    setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id);
        reject(new Error(`CDP timeout: ${method}`));
      }
    }, 30000);
  });
}

function waitEvent(method, sessionId = pageSession, timeoutMs = 20000) {
  return new Promise((resolve, reject) => {
    const waiter = { method, sessionId, resolve };
    eventWaiters.push(waiter);
    setTimeout(() => {
      const index = eventWaiters.indexOf(waiter);
      if (index >= 0) {
        eventWaiters.splice(index, 1);
        reject(new Error(`event timeout: ${method}`));
      }
    }, timeoutMs);
  });
}

async function evaluate(expression) {
  const result = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    throw new Error(`page evaluate failed: ${JSON.stringify(result.exceptionDetails).slice(0, 400)}`);
  }
  return result.result.value;
}

async function screenshot(name) {
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(join(SHOT_DIR, name), Buffer.from(shot.data, 'base64'));
  steps.push({ step: name, screenshot: `screenshots/${name}` });
}

async function navigate(url) {
  const loaded = waitEvent('Page.loadEventFired').catch(() => {});
  await send('Page.navigate', { url });
  await loaded;
  await new Promise((resolve) => setTimeout(resolve, 400));
}

async function waitFor(expression, description, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    try {
      last = await evaluate(expression);
      if (last) return last;
    } catch {
      // 页面跳转中途 evaluate 可能失败；继续轮询。
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
  }
  throw new Error(`waitFor failed: ${description}; last=${JSON.stringify(last)}`);
}

async function assertStep(name, fn) {
  const started = Date.now();
  try {
    const detail = await fn();
    steps.push({ step: name, ok: true, ms: Date.now() - started, ...(detail ?? {}) });
    console.log(`PASS ${name}`);
  } catch (error) {
    steps.push({ step: name, ok: false, ms: Date.now() - started, error: String(error) });
    console.log(`FAIL ${name}: ${error}`);
    throw error;
  }
}

async function main() {
  const chrome = CHROME_CANDIDATES.find((path) => existsSync(path));
  if (!chrome) throw new Error('no Chrome executable found');
  const profile = mkdtempSync(join(tmpdir(), 'druid-console-103-'));
  const debugPort = 9333;
  const cdp = spawn(chrome, [
    '--headless=new',
    `--remote-debugging-port=${debugPort}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--disable-gpu',
    '--window-size=1280,1024',
    'about:blank',
  ], { stdio: 'ignore' });
  try {
    // 等待 DevTools 端口就绪。
    let version = null;
    for (let i = 0; i < 60; i += 1) {
      try {
        const response = await fetch(`http://127.0.0.1:${debugPort}/json/version`);
        version = await response.json();
        break;
      } catch {
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
    }
    if (!version) throw new Error('Chrome DevTools endpoint never became ready');

    ws = new WebSocket(version.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      ws.onopen = resolve;
      ws.onerror = reject;
    });
    ws.onmessage = (raw) => {
      const message = JSON.parse(raw.data);
      if (message.id && pending.has(message.id)) {
        const waiter = pending.get(message.id);
        pending.delete(message.id);
        if (message.error) waiter.reject(new Error(`${waiter.method}: ${message.error.message}`));
        else waiter.resolve(message.result);
        return;
      }
      if (message.method === 'Runtime.consoleAPICalled' && message.params.type === 'error') {
        consoleErrors.push({ source: 'console', text: JSON.stringify(message.params.args) });
      }
      if (message.method === 'Runtime.exceptionThrown') {
        consoleErrors.push({ source: 'exception', text: JSON.stringify(message.params.exceptionDetails).slice(0, 500) });
      }
      if (message.method === 'Log.entryAdded' && message.params.entry.level === 'error'
        && message.params.entry.source !== 'network') {
        // 网络层噪声（如 favicon 404）不算页面运行错误；只记录 JS/渲染层错误。
        consoleErrors.push({ source: 'log', text: `${message.params.entry.source}: ${message.params.entry.text}` });
      }
      for (let i = eventWaiters.length - 1; i >= 0; i -= 1) {
        const waiter = eventWaiters[i];
        if (waiter.method === message.method && waiter.sessionId === message.sessionId) {
          eventWaiters.splice(i, 1);
          waiter.resolve(message.params);
        }
      }
    };

    const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
    pageSession = sessionId;
    sessions.add(sessionId);
    await send('Page.enable');
    await send('Runtime.enable');
    await send('Log.enable');

    // 1. 未登录访问控制台 → 被重定向到登录页。
    await assertStep('01-unauthenticated-redirects-to-login', async () => {
      await navigate(`${ADMIN}/druid/console/`);
      const url = await evaluate('window.location.href');
      const hasForm = await waitFor(
        "!!document.querySelector('input[name=loginUsername]')",
        'login form rendered',
      );
      if (!hasForm) throw new Error(`expected login form, at ${url}`);
      return { url };
    });
    await screenshot('01-login-page.png');

    // 2. 错误凭据：页面显示错误提示且不跳转。
    await assertStep('02-wrong-password-shows-alert', async () => {
      await evaluate(`document.querySelector('input[name=loginUsername]').value='admin';
        document.querySelector('input[name=loginPassword]').value='nope';
        document.querySelector('#loginBtn').click(); true`);
      await waitFor("document.querySelector('#alertInfo') && document.querySelector('#alertInfo').style.display !== 'none'", 'error alert visible');
      const url = await evaluate('window.location.href');
      if (url.includes('console')) throw new Error('wrong credentials must not enter the console');
      return { url };
    });
    await screenshot('02-login-error.png');

    // 3. 正确凭据登录 → 进入 hash 路由控制台。
    await assertStep('03-login-enters-console', async () => {
      await evaluate(`document.querySelector('input[name=loginUsername]').value='admin';
        document.querySelector('input[name=loginPassword]').value='secret';
        document.querySelector('#loginBtn').click(); true`);
      await waitFor("window.location.hash.includes('/overview')", 'console overview hash', 20000);
      return { url: await evaluate('window.location.href') };
    });

    // 4. 概览页渲染真实 poll 数据。
    await assertStep('04-overview-renders', async () => {
      const rows = await waitFor(
        "document.querySelectorAll('.el-table__row').length",
        'overview tables render rows',
        20000,
      );
      if (!rows || rows === 0) throw new Error('overview has no rendered rows');
      const text = await evaluate('document.body.innerText');
      if (!text.includes('orders-pool')) throw new Error('overview does not show the polled pool');
      return { renderedRows: rows };
    });
    await screenshot('04-overview-desktop.png');

    // 5. 数据源列表。
    await assertStep('05-datasources-list', async () => {
      await evaluate("window.location.hash='#/datasources'; true");
      const rows = await waitFor(
        "Array.from(document.querySelectorAll('.el-table__row')).filter(r=>r.innerText.includes('orders-pool')).length",
        'datasource row appears',
        15000,
      );
      if (!rows) throw new Error('datasource list missing orders-pool');
      return { rows };
    });
    await screenshot('05-datasources.png');

    // 6. 数据源详情（hash 参数路由）。
    await assertStep('06-datasource-detail', async () => {
      await evaluate("window.location.hash='#/datasources/1'; true");
      await waitFor("window.location.hash.startsWith('#/datasources/1')", 'detail hash');
      const text = await waitFor(
        "document.body.innerText.includes('orders-pool') ? document.body.innerText.slice(0,0)+'ok' : null",
        'detail renders the pool',
        15000,
      );
      return { rendered: text };
    });
    await screenshot('06-datasource-detail.png');

    // 7. SQL 列表：服务端分页 total=55，第一页 50 行。
    await assertStep('07-sql-list-pagination', async () => {
      await evaluate("window.location.hash='#/sql'; true");
      await waitFor(
        "document.body.innerText.match(/55/) && document.querySelectorAll('.el-table__row').length > 0",
        'sql rows render',
        20000,
      );
      const firstPageRows = await evaluate("document.querySelectorAll('.el-table__row').length");
      const text = await evaluate('document.body.innerText');
      if (!text.includes('55')) throw new Error('SQL total 55 not displayed');
      await screenshot('07-sql-page1.png');
      // 点击下一页。
      await evaluate("const b=document.querySelector('.el-pagination .btn-next'); if(!b) throw new Error('no next page button'); b.click(); true");
      await new Promise((resolve) => setTimeout(resolve, 1200));
      const secondPageRows = await evaluate("document.querySelectorAll('.el-table__row').length");
      if (secondPageRows >= firstPageRows) {
        throw new Error(`page 2 should hold the remainder, got ${secondPageRows} vs ${firstPageRows}`);
      }
      return { firstPageRows, secondPageRows };
    });
    await screenshot('08-sql-page2.png');

    // 8. SQL 详情：点击列表第一行的「详情」进入参数完整的详情路由。
    await assertStep('09-sql-detail', async () => {
      await evaluate(`const rows=document.querySelectorAll('.el-table__row');
        if(!rows.length) throw new Error('sql list has no rows to click');
        const link=Array.from(rows[0].querySelectorAll('button')).find(b=>b.innerText.trim()==='详情');
        if(!link) throw new Error('detail button missing');
        link.click(); true`);
      await waitFor("window.location.hash.startsWith('#/sql/')", 'detail hash after click', 10000);
      await waitFor(
        "!!document.querySelector('.el-page-header')",
        'sql detail page header renders',
        15000,
      );
      return { hash: await evaluate('window.location.hash') };
    });
    await screenshot('09-sql-detail.png');

    // 9. 慢 SQL：mock 中恰好 5 条 MaxTimespan>=1000 的语句。
    await assertStep('10-slow-sql-threshold', async () => {
      await evaluate("window.location.hash='#/slow-sql'; true");
      const rows = await waitFor(
        "document.querySelectorAll('.el-table__row').length > 0 ? document.querySelectorAll('.el-table__row').length : null",
        'slow sql rows render',
        20000,
      );
      if (rows !== 5) {
        throw new Error(`expected exactly 5 slow statements above the 1000ms threshold, got ${rows}`);
      }
      return { rows };
    });
    await screenshot('10-slow-sql.png');

    // 10. 采集健康 + 能力 + Wall 空态。
    await assertStep('11-health-capabilities-wall', async () => {
      await evaluate("window.location.hash='#/health'; true");
      await new Promise((resolve) => setTimeout(resolve, 1500));
      await screenshot('11-health.png');
      await evaluate("window.location.hash='#/capabilities'; true");
      await new Promise((resolve) => setTimeout(resolve, 1500));
      await screenshot('12-capabilities.png');
      await evaluate("window.location.hash='#/wall'; true");
      await new Promise((resolve) => setTimeout(resolve, 1500));
      const wallText = await evaluate('document.body.innerText');
      if (!wallText.includes('Wall') && !wallText.includes('防火墙')) {
        throw new Error('wall page did not render');
      }
      await screenshot('13-wall.png');
      return {};
    });

    // 11. 移动端视口抽查（390x884）。
    await assertStep('12-mobile-viewport', async () => {
      await send('Emulation.setDeviceMetricsOverride', {
        width: 390, height: 884, deviceScaleFactor: 2, mobile: true,
      });
      await evaluate("window.location.hash='#/overview'; true");
      await new Promise((resolve) => setTimeout(resolve, 1500));
      const overflow = await evaluate(
        "document.documentElement.scrollWidth > document.documentElement.clientWidth + 1",
      );
      await screenshot('14-overview-mobile.png');
      await send('Emulation.clearDeviceMetricsOverride');
      if (overflow) throw new Error('mobile overview has page-level horizontal overflow');
      return { pageLevelOverflow: overflow };
    });

    // 12. 控制台零运行错误。
    await assertStep('13-no-console-errors', async () => {
      if (consoleErrors.length > 0) {
        throw new Error(`browser reported errors: ${JSON.stringify(consoleErrors)}`);
      }
      return { errors: 0 };
    });

    writeFileSync(join(OUT_DIR, 'validation-result.json'), JSON.stringify({
      admin: ADMIN,
      steps,
      consoleErrors,
    }, null, 2));
    console.log('ALL STEPS PASSED');
  } finally {
    try { cdp.kill(); } catch { /* 进程可能已退出 */ }
    try { rmSync(profile, { recursive: true, force: true }); } catch { /* 临时目录清理失败不阻塞 */ }
  }
}

main().catch((error) => {
  writeFileSync(join(OUT_DIR, 'validation-result.json'), JSON.stringify({
    admin: ADMIN,
    steps,
    consoleErrors,
    fatal: String(error),
  }, null, 2));
  console.error('BROWSER VALIDATION FAILED:', error);
  process.exit(1);
});
