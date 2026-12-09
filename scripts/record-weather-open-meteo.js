#!/usr/bin/env node
/**
 * 录制天气电台的两条外部上游与 `buildWeatherRadio` 编排。
 *
 * 为什么不用真网络：open-meteo 的应答会随天气变，录不了「可重放的一致性」。
 * 这里把 `requestJson` 换成本地桩（geocode / forecast 各一份预置应答），
 * 把 `handleSearch` 换成按关键词查表的桩 —— 函数原文全部从 `server.js` 切片，
 * 一行 JS 逻辑都不重写。
 *
 * 覆盖两块：
 * - `kind: "weather"` → `fetchOpenMeteoWeather(params)` 的完整输出（含 mood）
 * - `kind: "radio"`   → `buildWeatherRadio(params)` 的完整输出（含 4+2 搜索编排）
 *
 * 用法：
 *   node scripts/record-weather-open-meteo.js --write
 *   node scripts/record-weather-open-meteo.js --check
 */

const fs = require('fs');
const path = require('path');
const { loadProbe } = require('./lib/extract-source-function');

const REPO_ROOT = path.resolve(__dirname, '..');
const ZTEST = path.join(REPO_ROOT, 'ztest');
const FIXTURE_PATH = path.join(
  REPO_ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'weather-open-meteo-cases.jsonl',
);
const SOURCE = path.join(REPO_ROOT, 'server', 'server.js');

/** `Date.now()` / `new Date().getHours()` 都固定下来，否则回放没法逐字节比对。 */
const NOW = Date.parse('2026-01-01T04:00:00Z');

const HELPERS = [
  'clampNumber',
  'openMeteoWeatherLabel',
  'buildWeatherMood',
  'resolveOpenMeteoLocation',
  'fetchOpenMeteoWeather',
  'weatherRadioSeedQueries',
  'fallbackWeatherForRadio',
  'uniqueSongsByKey',
  'isLowSignalWeatherSong',
  'scoreWeatherSong',
  'weatherArtistKey',
  'weatherTitleKey',
  'uniqueWeatherTitles',
  'diversifyWeatherSongs',
  'orderWeatherSongs',
  'buildWeatherRadio',
];

const PREAMBLE = `
const UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36';
const OPEN_METEO_FORECAST_URL = 'https://api.open-meteo.com/v1/forecast';
const OPEN_METEO_GEOCODE_URL = 'https://geocoding-api.open-meteo.com/v1/search';
const WEATHER_DEFAULT_LOCATION = {
  name: '上海',
  country: 'China',
  latitude: 31.2304,
  longitude: 121.4737,
  timezone: 'Asia/Shanghai',
};

const __NOW = ${NOW};
Date.now = () => __NOW;
Date.prototype.getHours = function () { return __localHour; };

let __localHour = 10;
let __cfg = {};
let __urls = [];
let __searchCalls = [];

function __deepCopy(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function __reset(cfg) {
  __cfg = cfg || {};
  __localHour = __cfg.localHour === undefined ? 10 : __cfg.localHour;
  __urls = [];
  __searchCalls = [];
}

function __takeUrls() { return __urls.slice(); }
function __takeSearchCalls() { return __searchCalls.slice(); }

async function requestJson(targetUrl) {
  __urls.push(targetUrl);
  const isGeocode = targetUrl.startsWith(OPEN_METEO_GEOCODE_URL);
  const entry = isGeocode ? __cfg.geocode : __cfg.forecast;
  if (!entry) throw new Error('no scripted http response for ' + targetUrl);
  if (entry.throwError) {
    const error = new Error(entry.message || 'HTTP 500');
    error.statusCode = entry.status || 500;
    throw error;
  }
  return __deepCopy(entry.body);
}

async function handleSearch(keywords, limit) {
  __searchCalls.push({ keywords, limit });
  const entry = (__cfg.search || {})[keywords];
  if (entry === undefined) return [];
  if (entry && entry.throwError) throw new Error('search failed: ' + keywords);
  return __deepCopy(entry);
}

// loadProbe 只会自动导出切片函数的原名，桩的钩子得自己挂。
Object.assign(module.exports, { __reset, __takeUrls, __takeSearchCalls });
`;

/** 一首「能被 orderWeatherSongs 留下」的歌：name/id 都在，且不是低信号标题。 */
function song(id, name, artist, extra) {
  return {
    id,
    name,
    artist,
    album: (extra && extra.album) || '专辑',
    cover: 'https://p1.music.126.net/cover' + id + '.jpg',
    duration: 240000,
    ...(extra || {}),
  };
}

const GEOCODE_HANGZHOU = {
  body: {
    results: [
      {
        name: '杭州',
        country: 'China',
        admin1: 'Zhejiang',
        latitude: 30.29365,
        longitude: 120.16142,
        timezone: 'Asia/Shanghai',
      },
    ],
  },
};

const FORECAST_CLOUDY = {
  body: {
    timezone: 'Asia/Shanghai',
    current: {
      time: '2026-01-01T12:00',
      weather_code: 3,
      temperature_2m: 12.5,
      relative_humidity_2m: 66,
      apparent_temperature: 11.2,
      is_day: 1,
      precipitation: 0,
      rain: 0,
      showers: 0,
      snowfall: 0,
      cloud_cover: 88,
      wind_speed_10m: 9.4,
      wind_gusts_10m: 15.1,
    },
    hourly: {
      precipitation_probability: [0, 0, 10],
      weather_code: [3, 3, 2],
      temperature_2m: [12, 12.5, 13],
    },
  },
};

const FORECAST_RAIN = {
  body: {
    timezone: 'Asia/Shanghai',
    current: {
      time: '2026-01-01T12:00',
      weather_code: 61,
      temperature_2m: 18,
      relative_humidity_2m: 92,
      apparent_temperature: 17,
      is_day: 1,
      precipitation: 2.4,
      rain: 2.4,
      showers: 0,
      snowfall: 0,
      cloud_cover: 100,
      wind_speed_10m: 6,
      wind_gusts_10m: 11,
    },
  },
};

const cases = [
  // ---------------- fetchOpenMeteoWeather ----------------
  {
    name: 'weather: 明确坐标 → 跳过 geocode，名字取 city',
    kind: 'weather',
    params: { city: '杭州', lat: '30.29', lon: '120.16' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 只有坐标没有城市 → 当前位置',
    kind: 'weather',
    params: { lat: '31.2', lon: '121.4' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 坐标越界 → clamp 到 ±90 / ±180',
    kind: 'weather',
    params: { lat: '999', lon: '-999' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 空串坐标算「没坐标」→ 走 geocode',
    kind: 'weather',
    params: { city: '杭州', lat: '', lon: '' },
    localHour: 10,
    geocode: GEOCODE_HANGZHOU,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 只有 lat 没有 lon → 仍走 geocode',
    kind: 'weather',
    params: { city: '杭州', lat: '30.29' },
    localHour: 10,
    geocode: GEOCODE_HANGZHOU,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: geocode 查不到 → 上海 + fallback',
    kind: 'weather',
    params: { city: '不存在的地方' },
    localHour: 10,
    geocode: { body: { results: [] } },
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 什么都不给 → 默认上海',
    kind: 'weather',
    params: {},
    localHour: 10,
    forecast: FORECAST_CLOUDY,
  },
  {
    name: 'weather: 雨天码 + 夜里 → mood 走 rain + night 前缀',
    kind: 'weather',
    params: { lat: '31.2', lon: '121.4' },
    localHour: 22,
    forecast: FORECAST_RAIN,
  },
  {
    name: 'weather: forecast 缺 current → 全部 null，label 兜底「天气」',
    kind: 'weather',
    params: { lat: '31.2', lon: '121.4' },
    localHour: 10,
    forecast: { body: { timezone: 'Asia/Shanghai' } },
  },
  {
    name: 'weather: forecast 500 → 抛出 HTTP 500',
    kind: 'weather',
    params: { city: '杭州', lat: '30.29', lon: '120.16' },
    localHour: 10,
    forecast: { throwError: true, status: 500, message: 'HTTP 500' },
  },
  {
    name: 'weather: geocode 抛错 → 整条失败',
    kind: 'weather',
    params: { city: '杭州' },
    localHour: 10,
    geocode: { throwError: true, status: 502, message: 'HTTP 502' },
    forecast: FORECAST_CLOUDY,
  },

  // ---------------- buildWeatherRadio ----------------
  {
    name: 'radio: 首轮 4 条各 3 首（≥10）→ 不再补量',
    kind: 'radio',
    params: { city: '杭州', lat: '30.29', lon: '120.16' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
    search: {
      '陈奕迅 好久不见': [song(1, '好久不见', '陈奕迅'), song(2, '阴天快乐', '陈奕迅')],
      '莫文蔚 阴天': [song(3, '阴天', '莫文蔚'), song(4, '盛夏的果实', '莫文蔚')],
      '李健 贝加尔湖畔': [song(5, '贝加尔湖畔', '李健')],
      '朴树 平凡之路': [song(6, '平凡之路', '朴树')],
    },
  },
  {
    name: 'radio: 首轮只有 4 首 → 用 mood.keywords 补一轮',
    kind: 'radio',
    params: { city: '杭州', lat: '30.29', lon: '120.16' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
    search: {
      '陈奕迅 好久不见': [song(1, '好久不见', '陈奕迅')],
      '莫文蔚 阴天': [song(3, '阴天', '莫文蔚')],
      '李健 贝加尔湖畔': [song(5, '贝加尔湖畔', '李健')],
      '朴树 平凡之路': [song(6, '平凡之路', '朴树')],
      '冬天 民谣': [song(7, '南山南', '马頔'), song(8, '董小姐', '宋冬野')],
      'ambient piano': [song(9, 'River Flows in You', 'Yiruma')],
    },
  },
  {
    name: 'radio: 天气失败 → 用 fallback 情绪 + 默认关键词',
    kind: 'radio',
    params: { city: '杭州' },
    localHour: 10,
    geocode: { throwError: true, status: 502, message: 'HTTP 502' },
    forecast: FORECAST_CLOUDY,
    search: {
      '孙燕姿 天黑黑': [song(11, '天黑黑', '孙燕姿'), song(12, '遇见', '孙燕姿')],
      '周杰伦 晴天': [song(13, '晴天', '周杰伦')],
    },
  },
  {
    name: 'radio: 搜索全部失败 → songs 空数组（allSettled 吞掉）',
    kind: 'radio',
    params: { lat: '31.2', lon: '121.4' },
    localHour: 10,
    forecast: FORECAST_CLOUDY,
    search: {},
  },
];

async function main() {
  const mode = process.argv.includes('--write') ? 'write' : 'check';
  const probe = loadProbe(SOURCE, HELPERS, ZTEST, PREAMBLE);
  const recorded = [];

  for (const item of cases) {
    probe.__reset(item);
    let expect;
    let error = null;
    try {
      if (item.kind === 'weather') {
        expect = await probe.fetchOpenMeteoWeather(item.params);
      } else {
        expect = await probe.buildWeatherRadio(item.params);
      }
    } catch (caught) {
      error = caught && caught.message ? caught.message : String(caught);
    }
    recorded.push({
      name: item.name,
      kind: item.kind,
      params: item.params,
      localHour: item.localHour,
      geocode: item.geocode || null,
      forecast: item.forecast || null,
      search: item.search || {},
      urls: probe.__takeUrls(),
      searchCalls: probe.__takeSearchCalls(),
      error,
      expect: expect === undefined ? null : expect,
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
