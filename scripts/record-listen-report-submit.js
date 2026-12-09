#!/usr/bin/env node
'use strict';

// 录制 `/api/listen/report` 的提交层用例，给 Rust 侧的「录制回放」测试用。
//
// 覆盖两段 JS：
// 1. `server/server.js` 的 `handlePlatformListenReport` 编排（journal、登录判定、
//    重复命中、netease scrobble 结果码、汽水提交、平台不支持分支）；
// 2. `server/qishui-api.js` 的 `handleQishuiReportRecentlyPlayed` 请求构造
//    （URL 参数顺序、header 顺序、Content-Length、超时与错误码）。
//
// 出网一律打桩：`getLoginInfo` / `scrobble` / `requestJson` 都是录制器注入的假实现，
// 录制过程不发任何真实请求。时间固定成 `FROZEN_NOW_MS`，保证 URL / journal 可复现。

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { extractSourceFunction } = require('./lib/extract-source-function.js');

const ROOT = path.resolve(__dirname, '..');
const SERVER_JS = fs.readFileSync(path.join(ROOT, 'server', 'server.js'), 'utf8');
const QISHUI_JS = fs.readFileSync(path.join(ROOT, 'server', 'qishui-api.js'), 'utf8');
const OUT = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures', 'listen-report-submit-recording.json');
const COOKIE_HEADER = path.join(ROOT, 'server', 'cookie-header.js');

const FROZEN_NOW_MS = 1700000000000;
const realNow = Date.now;
Date.now = () => FROZEN_NOW_MS;

function extract(source, names) {
  return names.map(name => extractSourceFunction(source, name)).join('\n\n');
}

function buildHandleModule(journalFile) {
  const functions = extract(SERVER_JS, [
    'loadListenSyncJournal',
    'listenSyncAccountKey',
    'listenSyncJournalKey',
    'persistListenSyncJournal',
    'rememberListenSyncSubmission',
    'normalizeApiCode',
    'normalizeApiMessage',
    'normalizeListenReportProvider',
    'listenReportSongId',
    'validateListenReport',
    'handlePlatformListenReport',
  ]);
  const source = `'use strict';
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const LISTEN_SYNC_JOURNAL_FILE = ${JSON.stringify(journalFile)};
const LISTEN_SYNC_JOURNAL_LIMIT = 600;
function qishuiCookieHasLogin(cookieText) {
  // 与 server/qishui-api.js 的登录判定一致：汽水会话 cookie 的任一键存在即已登录。
  return /(?:^|;\s*)(sessionid|sessionid_ss|sid_guard|sid_tt|uid_tt|uid_tt_ss)=/i.test(String(cookieText || ''));
}
let userCookie = '';
let qishuiCookie = '';
let getLoginInfo = async () => ({});
let scrobble = async () => ({});
let handleQishuiReportRecentlyPlayed = async () => ({});
${functions}
let listenSyncJournal = loadListenSyncJournal();
module.exports = {
  journalKey: listenSyncJournalKey,
  __configure(values) {
    if ('userCookie' in values) userCookie = values.userCookie;
    if ('qishuiCookie' in values) qishuiCookie = values.qishuiCookie;
    if ('getLoginInfo' in values) getLoginInfo = values.getLoginInfo;
    if ('scrobble' in values) scrobble = values.scrobble;
    if ('handleQishuiReportRecentlyPlayed' in values) handleQishuiReportRecentlyPlayed = values.handleQishuiReportRecentlyPlayed;
    if ('journal' in values) listenSyncJournal = { version: 1, entries: values.journal || {} };
  },
  __journal() { return JSON.parse(JSON.stringify(listenSyncJournal)); },
  __handle: handlePlatformListenReport,
};`;
  const module = { exports: {} };
  // eslint-disable-next-line no-new-func
  new Function('module', 'exports', 'require', '__dirname', source)(
    module, module.exports, require, path.join(ROOT, 'server'));
  return module.exports;
}

function buildQishuiModule() {
  const functions = extract(QISHUI_JS, [
    'normalizeText',
    'urlWithParams',
    'qishuiPcUrl',
    'qishuiSessionCookieHeader',
    'qishuiPcStatusError',
    'qishuiCookieObject',
    'qishuiCookieHasLogin',
    'qishuiPcAppParams',
    'qishuiWebHeaders',
    'qishuiPcPostJson',
    'handleQishuiReportRecentlyPlayed',
  ]);
  const source = `'use strict';
const { normalizeCookieHeader } = require(${JSON.stringify(COOKIE_HEADER)});
const QISHUI_WEB_PC_API_BASE = 'https://api.qishui.com';
const QISHUI_PC_APP_UA = 'LunaPC/3.3.0(359450208)';
const QISHUI_WEB_UA = 'SodaMusic/3.1.0';
const qishuiWebLibraryCache = { clear() {} };
const normalizeQishuiCookieInput = normalizeCookieHeader;
let requestJsonImpl = async () => ({ status_code: 0 });
const requestJson = (...args) => requestJsonImpl(...args);
${functions}
module.exports = {
  __setRequestJson(fn) { requestJsonImpl = fn; },
  __handle: handleQishuiReportRecentlyPlayed,
};`;
  const module = { exports: {} };
  // eslint-disable-next-line no-new-func
  new Function('module', 'exports', 'require', '__dirname', source)(
    module, module.exports, require, path.join(ROOT, 'server'));
  return module.exports;
}

function errorFields(err) {
  return {
    message: String(err && err.message || ''),
    code: err && err.code ? String(err.code) : null,
    statusCode: err && err.statusCode != null ? Number(err.statusCode) : null,
  };
}

function scrobbleLogs(payload) {
  // `server/scrobble.js` 里 `logs` 字段的原文（表顺序与字段顺序都是契约）。
  return JSON.stringify([{
    action: 'play',
    json: {
      download: 0,
      end: 'playend',
      id: String(payload.id),
      sourceId: payload.sourceid,
      time: payload.time,
      type: 'song',
      wifi: 0,
      source: 'list',
      mainsite: 1,
      content: '',
    },
  }]);
}

async function recordHandleCases() {
  const journalDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mineradio-listen-record-'));
  const journalFile = path.join(journalDir, 'listen-sync-journal.json');
  const handle = buildHandleModule(journalFile);
  const session = 'session-1234567890';
  const song = { id: '12345', type: 'song' };
  const eligible = () => ({ provider: 'netease', song, sessionId: session, listenMs: 30000, durationMs: 30000 });
  const qishuiBody = () => ({ provider: 'qishui', song: { providerSongId: '7373000000000000001', type: 'song' }, sessionId: session, listenMs: 30000, durationMs: 30000 });

  const cases = [];
  let neteaseJournal = null;

  async function run(name, body, values) {
    fs.writeFileSync(journalFile, JSON.stringify({ version: 1, entries: values.journal || {} }), 'utf8');
    const calls = { scrobble: [], qishui: [], login: 0, loginResult: null };
    const getLoginInfo = values.getLoginInfo || (async () => ({ loggedIn: true, hasCookie: true }));
    const scrobble = async (payload) => {
      calls.scrobble.push({ ...payload, logs: scrobbleLogs(payload) });
      return values.scrobble ? values.scrobble(payload) : { status: 200, body: { code: 200, data: {} } };
    };
    const qishuiReport = async (trackId, cookie) => {
      calls.qishui.push({ trackId, cookie });
      if (values.qishuiError) throw values.qishuiError;
      return { ok: true };
    };
    handle.__configure({
      userCookie: values.userCookie == null ? 'MUSIC_U=netease-session' : values.userCookie,
      qishuiCookie: values.qishuiCookie == null ? 'sessionid=qishui-session; uid_tt=42' : values.qishuiCookie,
      journal: values.journal || {},
      getLoginInfo: async () => { calls.login += 1; calls.loginResult = await getLoginInfo(); return calls.loginResult; },
      scrobble,
      handleQishuiReportRecentlyPlayed: qishuiReport,
    });
    const before = handle.__journal();
    let result = null;
    let error = null;
    try {
      result = await handle.__handle(JSON.parse(JSON.stringify(body)));
    } catch (err) {
      error = errorFields(err);
    }
    const after = handle.__journal();
    cases.push({
      name,
      body,
      userCookie: values.userCookie == null ? 'MUSIC_U=netease-session' : values.userCookie,
      qishuiCookie: values.qishuiCookie == null ? 'sessionid=qishui-session; uid_tt=42' : values.qishuiCookie,
      journalBefore: before.entries,
      result,
      error,
      journalAfter: after.entries,
      calls,
    });
    return cases[cases.length - 1];
  }

  await run('not-eligible', { provider: 'netease', song, sessionId: session, listenMs: 1000, durationMs: 300000 }, {});
  await run('netease-login-required', eligible(), {
    getLoginInfo: async () => ({ loggedIn: false, hasCookie: true }),
  });
  neteaseJournal = (await run('netease-submitted', {
    ...eligible(),
    context: { playlistId: '67890' },
  }, {})).journalAfter;
  await run('netease-duplicate', {
    ...eligible(),
    context: { playlistId: '67890' },
  }, { journal: neteaseJournal });
  await run('netease-scrobble-error', eligible(), {
    scrobble: async () => ({ status: 301, body: { code: 301, msg: '操作频繁' } }),
  });
  await run('netease-missing-cookie', eligible(), { userCookie: '' });
  await run('qishui-login-required', qishuiBody(), { qishuiCookie: 'uid_tt=42' });
  await run('qishui-submitted', qishuiBody(), {});
  await run('qishui-upstream-error', qishuiBody(), {
    qishuiError: Object.assign(new Error('汽水接口返回异常'), { code: 'QISHUI_PC_1000016', statusCode: 1000016 }),
  });
  await run('platform-duration-unavailable', { provider: 'qq', song: { qqId: '003abc', type: 'song' }, sessionId: session, listenMs: 30000, durationMs: 30000 }, {});
  await run('local-file-not-eligible', { provider: 'netease', song: { id: '9', type: 'local' }, sessionId: session, listenMs: 30000, durationMs: 30000 }, {});

  fs.rmSync(journalDir, { recursive: true, force: true });
  return cases;
}

async function recordQishuiCases() {
  const qishui = buildQishuiModule();
  const cases = [];
  const run = async (name, trackId, cookie, response) => {
    const requests = [];
    qishui.__setRequestJson(async (url, opts, body) => {
      requests.push({
        url: String(url),
        method: opts && opts.method || null,
        headers: opts && opts.headers || {},
        headerOrder: Object.keys(opts && opts.headers || {}),
        body: body == null ? null : String(body),
      });
      if (response instanceof Error) throw response;
      return response;
    });
    let result = null;
    let error = null;
    try {
      result = await qishui.__handle(trackId, cookie);
    } catch (err) {
      error = errorFields(err);
    }
    cases.push({ name, trackId, cookie, requests, response: response instanceof Error ? null : response, result, error });
  };

  await run('reports-track', '7373000000000000001', 'sessionid=abc123; uid_tt=42', { status_code: 0, data: {} });
  await run('normalizes-messy-cookie', '123', '  sessionid = abc ; Path=/; Domain=.qishui.com; fresh=1 ', { status_code: 0 });
  await run('missing-login-cookie', '123', 'uid_tt=42; fresh=1', { status_code: 0 });
  await run('missing-track-id', '', 'sessionid=abc123', { status_code: 0 });
  await run('platform-status-error', '123', 'sessionid=abc123', { status_code: 1000016, status_info: { status_msg: '登录失效' } });
  await run('platform-error-fallback', '123', 'sessionid=abc123', { status_code: 400 });
  await run('http-status-error', '123', 'sessionid=abc123', Object.assign(new Error('HTTP 500'), { statusCode: 500 }));
  await run('timeout-error', '123', 'sessionid=abc123', Object.assign(new Error('汽水接口请求超时，请稍后重试。'), { code: 'QISHUI_REQUEST_TIMEOUT' }));
  return cases;
}

(async () => {
  const fixture = {
    version: 1,
    generatedBy: 'scripts/record-listen-report-submit.js',
    frozenNowMs: FROZEN_NOW_MS,
    frozenBase: 'https://api.qishui.com',
    handleCases: await recordHandleCases(),
    qishuiCases: await recordQishuiCases(),
  };
  Date.now = realNow;
  const text = JSON.stringify(fixture, null, 2) + '\n';
  const summary = `${fixture.handleCases.length} handle cases, ${fixture.qishuiCases.length} qishui cases`;

  // 与其它 recorder 一致：默认只校验，`--write` 才落盘。
  if (process.argv.includes('--write')) {
    fs.mkdirSync(path.dirname(OUT), { recursive: true });
    fs.writeFileSync(OUT, text, 'utf8');
    console.log(`wrote ${path.relative(ROOT, OUT)}: ${summary}`);
    return;
  }
  const current = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
  if (current !== text) {
    console.error(
      `漂移：${path.relative(ROOT, OUT)} 与 JS 现状不一致（跑 node scripts/record-listen-report-submit.js --write 重录）`,
    );
    process.exit(1);
  }
  console.log(`一致 ${path.relative(ROOT, OUT)}: ${summary}`);
})().catch(err => {
  Date.now = realNow;
  console.error(err);
  process.exit(1);
});
