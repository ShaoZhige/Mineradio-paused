#!/usr/bin/env node
/**
 * 录制 `/api/weather/ip-location` 的编排，产出回放 fixture。
 *
 * 路由体（`server.js:5169`）：
 *
 *     try { sendJSON(res, { ok: true, location: await fetchIpWeatherLocation() }); }
 *     catch (err) { console.error(...); sendJSON(res, { ok:false, error: err.message, location: null }, 500); }
 *
 * `fetchIpWeatherLocation` 与 `WEATHER_DEFAULT_LOCATION` 都从 `server.js` **原文切**，
 * 只把 `requestJson` 换成桩（按用例返回 body / 抛错）。于是「什么算失败、兜底值是什么」
 * 仍然是 JS 自己算的，不是手抄复述。
 *
 * 用法：
 *   node scripts/record-weather-ip-location.js --write
 *   node scripts/record-weather-ip-location.js --check
 */

const fs = require('fs');
const path = require('path');
const { extractSourceFunction } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'weather-ip-location-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

const ROUTE = '/api/weather/ip-location';

/** 按锚点切出路由块原文（4 空格 `return;` + 2 空格收花括号是这一段的固定收尾）。 */
function extractRoute(source, routePath) {
  const marker = `if (pn === '${routePath}') {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到路由块 ${routePath}`);
  const endMarker = '\n    return;\n  }\n';
  const end = source.indexOf(endMarker, start);
  if (end < 0) throw new Error(`路由块 ${routePath} 没有预期收尾`);
  return source.slice(start, end + endMarker.length);
}

/**
 * 切一个 `const NAME = {` 对象字面量（配平花括号）。
 * 只用于 `WEATHER_DEFAULT_LOCATION`，不追求通用。
 */
function extractConstObject(source, name) {
  const marker = `const ${name} = {`;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  let depth = 0;
  let index = source.indexOf('{', start);
  const begin = index;
  while (index < source.length) {
    const ch = source[index];
    if (ch === '{') depth += 1;
    else if (ch === '}') {
      depth -= 1;
      if (depth === 0) {
        index += 1;
        break;
      }
    }
    index += 1;
  }
  return `const ${name} = ${source.slice(begin, index)};`;
}

/** 切一个单行 `const NAME = ...;`（用于 `WEATHER_IP_LOCATION_URL` 这种字面量）。 */
function extractConstScalar(source, name) {
  const marker = `const ${name} = `;
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  const end = source.indexOf(';\n', start);
  if (end < 0) throw new Error(`常量 ${name} 没有分号收尾`);
  return source.slice(start, end + 1);
}

const ROUTE_BODY = extractRoute(fs.readFileSync(SOURCE, 'utf8'), ROUTE);

const PREAMBLE = `
let __script = null;
let __log = [];
let __response = null;

const UA = 'test-ua';

function __reset(cfg) {
  __script = cfg.script || {};
  __log = [];
  __response = null;
}

function __takeLog() { return __log.slice(); }
function __takeResponse() { return __response; }

// requestJson 桩：记录 URL，按用例返回 body 或抛错。
async function requestJson(targetUrl, opts) {
  __log.push({ kind: 'requestJson', url: String(targetUrl), ua: (opts && opts.headers && opts.headers['User-Agent']) || '' });
  if (__script.throw) throw new Error(__script.throw);
  return __script.body;
}

async function __route(pathAndQuery) {
  const url = new URL('http://127.0.0.1' + pathAndQuery);
  const pn = url.pathname;
  const res = {};
  const sendJSON = (target, data, status) => { __response = { status: status || 200, body: data }; };
  const console_ = { error: (...args) => __log.push({ kind: 'console.error', args: args.map(String) }) };
  const console = console_;

${ROUTE_BODY}

  return null;
}
`;

function loadProbe() {
  fs.mkdirSync(ZTEST, { recursive: true });
  const source = fs.readFileSync(SOURCE, 'utf8');
  const pieces = [
    extractConstScalar(source, 'WEATHER_IP_LOCATION_URL'),
    extractConstObject(source, 'WEATHER_DEFAULT_LOCATION'),
    extractSourceFunction(source, 'fetchIpWeatherLocation'),
  ];
  const temp = path.join(ZTEST, `.probe-weather-ip-${process.pid}.js`);
  const tail = `Object.assign(module.exports, { __reset, __takeLog, __takeResponse, __route });\n`;
  fs.writeFileSync(temp, `${PREAMBLE}\n\n${pieces.join('\n')}\n\n${tail}`, 'utf8');
  try {
    delete require.cache[temp];
    return require(temp);
  } finally {
    try {
      fs.unlinkSync(temp);
    } catch (_) {
      /* 删不掉不该让录制失败 */
    }
  }
}

// ---------------------------------------------------------------------------
// case 构造：重点在「什么算失败」与「兜底值」
// ---------------------------------------------------------------------------

const OK_BASE = {
  success: true,
  city: '杭州',
  region: '浙江',
  country: 'China',
  latitude: 30.2936,
  longitude: 120.1614,
  timezone: { id: 'Asia/Shanghai' },
  ip: '1.2.3.4',
};

const cases = [
  { name: '正常成功', script: { body: OK_BASE } },
  { name: 'success:false + message', script: { body: { success: false, message: 'reserved range' } } },
  { name: 'success:false 无 message', script: { body: { success: false } } },
  { name: 'success 缺键但仍给经纬度（通过）', script: { body: { latitude: 1, longitude: 2 } } },
  { name: 'success:true 字符串（不是显式 false，通过）', script: { body: { success: 'yes', latitude: 1, longitude: 2 } } },
  { name: '缺 latitude（undefined → NaN，失败）', script: { body: { longitude: 1 } } },
  { name: 'latitude 是 null（Number(null)=0，通过）', script: { body: { latitude: null, longitude: 1 } } },
  { name: 'latitude 是空串（Number("")=0，通过）', script: { body: { latitude: '', longitude: 1 } } },
  { name: 'latitude 是 "abc"（NaN，失败）', script: { body: { latitude: 'abc', longitude: 1 } } },
  { name: 'body 是 null（失败）', script: { body: null } },
  { name: 'body 是空数组（真值，但 lat 是 undefined → 失败）', script: { body: [] } },
  { name: 'city 空串 → 兜底上海', script: { body: { ...OK_BASE, city: '' } } },
  { name: 'city 缺键 → 兜底上海', script: { body: { latitude: 1, longitude: 2 } } },
  { name: 'region/country/ip 缺键 → 空串', script: { body: { latitude: 1, longitude: 2 } } },
  { name: 'timezone 缺键 → auto', script: { body: { latitude: 1, longitude: 2 } } },
  { name: 'timezone 无 id → auto', script: { body: { latitude: 1, longitude: 2, timezone: { name: 'CST' } } } },
  { name: '上游抛错（HTTP 500）', script: { throw: 'HTTP 500' } },
  { name: '上游抛错（Invalid JSON）', script: { throw: 'Invalid JSON from https://ipwho.is/?lang=zh-CN' } },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe();
  const recorded = [];

  for (const item of cases) {
    probe.__reset({ script: item.script });
    await probe.__route(ROUTE);
    const result = probe.__takeResponse();
    recorded.push({
      kind: 'weather_ip_location',
      name: item.name,
      script: item.script,
      upstream: probe.__takeLog().filter((entry) => entry.kind === 'requestJson'),
      result,
      // `Value` 的 `PartialEq` 不看键顺序；前端若按序渲染，顺序也是契约。
      bodyText: JSON.stringify(result.body),
    });
  }

  const text = recorded.map((item) => JSON.stringify(item)).join('\n') + '\n';

  if (mode === 'write') {
    fs.mkdirSync(path.dirname(FIXTURE_PATH), { recursive: true });
    fs.writeFileSync(FIXTURE_PATH, text, 'utf8');
    process.stdout.write(`写入 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
    return;
  }
  const current = fs.existsSync(FIXTURE_PATH) ? fs.readFileSync(FIXTURE_PATH, 'utf8') : '';
  if (current !== text) {
    process.stderr.write(
      `漂移：${path.basename(FIXTURE_PATH)} 与 JS 现状不一致（跑 --write 重录）\n`,
    );
    process.exit(1);
  }
  process.stdout.write(`一致 ${path.basename(FIXTURE_PATH)}：${recorded.length} 条\n`);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
