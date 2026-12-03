#!/usr/bin/env node
/**
 * `server/server.js` 的**播客映射 + 天气电台**录制器。
 *
 * 两组纯函数：
 * - 播客：`mapPodcastRadio` / `mapPodcastProgram` / `mapPodcastVoice` /
 *   `mapPodcastCollectionRadio` / `podcastCollectionMeta` / `firstArrayFrom`
 * - 天气：WMO 码牌、情绪合成、种子查询、低信号过滤、打分与多样性排序
 *
 * 🔴 不 require `server.js`（顶层第 419 行读凭据会触发 safeStorage 主密钥覆盖），
 * 用 `scripts/lib/extract-source-function.js` 切片。切片函数引用的模块级常量
 * `WEATHER_DEFAULT_LOCATION` 由 preamble 补齐；`Date.now` 固定成常数，
 * 否则 `fallbackWeatherForRadio` 的 `updatedAt` 每次都变。
 *
 * `buildWeatherMood(weather, date)` 的第二个参数在 JS 里是 `Date` 对象，JSON 存不下，
 * 所以 args 记 `hour`（0~23），invoke 时塞 `{ getHours: () => hour }` —— 函数体只读
 * `getHours()` 一个方法，替身足够。
 *
 * 产出两个 fixture：`podcast-mapping-cases.jsonl` 与 `weather-radio-cases.jsonl`。
 *
 * 用法：`node scripts/record-podcast-weather.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const FIXTURE_DIR = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');

const FIXED_NOW = 1700000000000;
Date.now = () => FIXED_NOW;

const PODCAST_NAMES = [
  'mapPodcastRadio',
  'mapPodcastProgram',
  'mapArtists',
  'firstArrayFrom',
  'mapPodcastVoice',
  'mapPodcastCollectionRadio',
  'podcastCollectionMeta',
];

const WEATHER_NAMES = [
  'openMeteoWeatherLabel',
  'buildWeatherMood',
  'weatherRadioSeedQueries',
  'fallbackWeatherForRadio',
  'isLowSignalWeatherSong',
  'scoreWeatherSong',
  'weatherArtistKey',
  'weatherTitleKey',
  'uniqueWeatherTitles',
  'diversifyWeatherSongs',
  'orderWeatherSongs',
  'uniqueSongsByKey',
];

const weatherPreamble = `
const WEATHER_DEFAULT_LOCATION = {
  name: '上海',
  country: 'China',
  latitude: 31.2304,
  longitude: 121.4737,
  timezone: 'Asia/Shanghai',
};
`;

const SOURCE = path.join(ROOT, 'server', 'server.js');
const podcastProbe = loadProbe(SOURCE, PODCAST_NAMES, path.join(ROOT, 'ztest'));
const weatherProbe = loadProbe(SOURCE, WEATHER_NAMES, path.join(ROOT, 'ztest'), weatherPreamble);

const podcastCases = [];
const weatherCases = [];

function record(list, kind, note, args, invoke) {
  list.push({ kind, note, args, expected: invoke() });
}

// ================================================================ 播客：mapPodcastRadio
const radioInputs = [
  ['完整字段', {
    id: 1001,
    name: '午夜电台',
    picUrl: 'https://p1.music.126.net/a.jpg',
    desc: '随便聊聊',
    category: '情感',
    programCount: 88,
    subCount: 1200,
    dj: { nickname: '主播A' },
  }],
  ['只有 djSimple', { rid: 1002, radioName: '副台', djSimple: { nickname: '主播B' } }],
  ['只有 creator', { radioId: 1003, name: '第三台', creator: { nickname: '主播C' } }],
  ['djUser 优先于 creator', {
    id: 1004,
    djUser: { nickname: '先' },
    creator: { nickname: '后' },
  }],
  ['cover 走 picURL', { id: 1005, picURL: 'https://x/picURL.jpg' }],
  ['cover 走 coverUrl', { id: 1006, coverUrl: 'https://x/coverUrl.jpg' }],
  ['cover 走 coverImgUrl', { id: 1007, coverImgUrl: 'https://x/coverImgUrl.jpg' }],
  ['cover 走 avatarUrl', { id: 1008, avatarUrl: 'https://x/avatarUrl.jpg' }],
  ['desc 走 description', { id: 1009, description: '描述' }],
  ['desc 走 rcmdText', { id: 1010, rcmdText: '推荐语' }],
  ['djName 走 r.nickname', { id: 1011, nickname: '顶层昵称' }],
  ['category 走 categoryName', { id: 1012, categoryName: '知识' }],
  ['programCount 走 programNum', { id: 1013, programNum: 42 }],
  ['programCount 走 programCnt', { id: 1014, programCnt: 43 }],
  ['subCount 走 subedCount', { id: 1015, subedCount: 7 }],
  ['subCount 走 subscriberCount', { id: 1016, subscriberCount: 8 }],
  ['programCount 为 0 落默认', { id: 1017, programCount: 0 }],
  ['id 与 rid 同时存在时 id 优先', { id: 9001, rid: 9002, radioId: 9003 }],
  ['programCount 是字符串则原样保留', { id: 1018, programCount: '88' }],
  ['subCount 是字符串则原样保留', { id: 1019, subCount: '77' }],
  ['programCount 是小数则原样保留', { id: 1020, programCount: 1.5 }],
  ['三键全缺', { name: '无 id' }],
  ['空对象', {}],
  ['null', null],
  ['字符串', 'abc'],
  ['数字', 5],
];

radioInputs.forEach(([note, input]) => {
  record(podcastCases, 'map-podcast-radio', note, [input], () => podcastProbe.mapPodcastRadio(input));
});

// ================================================================ 播客：mapPodcastProgram
const programInputs = [
  ['完整字段', {
    id: 2001,
    name: '第一期',
    coverUrl: 'https://x/cover.jpg',
    description: '简介',
    createTime: 1700000000000,
    serialNum: 3,
    mainSong: {
      id: 3001,
      name: '歌曲名',
      fee: 0,
      dt: 180000,
      ar: [{ id: 11, name: '艺人1' }, { id: 12, name: '艺人2' }],
      al: { name: '专辑名', picUrl: 'https://x/al.jpg' },
    },
    radio: { id: 4001, name: '电台名' },
  }],
  ['无 radio 用 fallbackRadio', {
    id: 2002,
    mainSong: { id: 3002, ar: [{ id: 21, name: '艺人3' }] },
  }],
  ['mainSong 用法 song', { id: 2003, song: { id: 3003, name: '歌名2' } }],
  ['mainSong 用 mainTrack', { id: 2004, mainTrack: { id: 3004 } }],
  ['artists 键兜底', { id: 2005, mainSong: { id: 3005, artists: [{ id: 31, name: 'A' }] } }],
  ['album 走 al.album', { id: 2006, mainSong: { id: 3006, album: { name: '专辑二' } } }],
  ['playableId 走 mainSongId', { id: 2007, mainSongId: 3007 }],
  ['playableId 走 songId', { id: 2008, songId: 3008 }],
  ['programId 走 programId', { programId: 2009 }],
  ['cover 走 blurCoverUrl', { id: 2010, blurCoverUrl: 'https://x/blur.jpg' }],
  ['cover 走 radio cover', { id: 2011, radio: { id: 4011, coverUrl: 'https://x/rc.jpg' } }],
  ['cover 走 album picUrl', { id: 2012, mainSong: { al: { picUrl: 'https://x/ap.jpg' } } }],
  ['duration 走 mainSong.dt', { id: 2013, mainSong: { dt: 60000 } }],
  ['duration 走 mainSong.duration', { id: 2014, mainSong: { duration: 61000 } }],
  ['fee 保留', { id: 2015, mainSong: { fee: 1 } }],
  ['dj 走 p.dj', { id: 2016, dj: { nickname: '节目主播' } }],
  ['dj 走 radio.dj', { id: 2017, radio: { dj: { nickname: '电台主播' } } }],
  ['desc 走 desc', { id: 2018, desc: '短简介' }],
  ['serialNum 走 serial', { id: 2019, serial: 9 }],
  ['duration 是字符串则原样保留', { id: 2021, duration: '30000' }],
  ['radio 为空对象时不吃 fallbackRadio', { id: 2022, radio: {} }],
  ['全空', {}],
  ['null', null],
  ['artist 用 artists join', {
    fallbackRadio: false,
    value: { id: 2020, mainSong: { ar: [{ id: 41, name: 'X' }, { id: 42, name: 'Y' }] } },
  }],
];

programInputs.forEach(([note, input]) => {
  if (input && input.value) {
    const radio = { id: 9001 };
    record(podcastCases, 'map-podcast-program', note, [input.value, radio], () => (
      podcastProbe.mapPodcastProgram(input.value, radio)
    ));
    return;
  }
  const radio = note.includes('fallbackRadio') ? { id: 9002, name: '兜底台', djName: '兜底主播' } : undefined;
  record(podcastCases, 'map-podcast-program', note, [input, radio || null], () => (
    podcastProbe.mapPodcastProgram(input, radio)
  ));
});

// ================================================================ 播客：firstArrayFrom
const firstArrayInputs = [
  ['直接数组', { djRadios: [1, 2] }, ['djRadios', 'radios']],
  ['走 list', { djRadios: { list: [3] } }, ['djRadios', 'radios']],
  ['走 data', { djRadios: { data: [4] } }, ['djRadios']],
  ['走 resources', { radios: { resources: [5] } }, ['djRadios', 'radios']],
  ['后面的键命中', { radios: [6] }, ['djRadios', 'radios']],
  ['都没有', { other: [7] }, ['djRadios', 'radios']],
  ['空对象', {}, ['data']],
  ['null', null, ['data']],
  ['值不是数组也不是对象', { data: 'x' }, ['data']],
];

firstArrayInputs.forEach(([note, obj, keys]) => {
  record(podcastCases, 'first-array-from', note, [obj, keys], () => podcastProbe.firstArrayFrom(obj, keys));
});

// ================================================================ 播客：mapPodcastVoice
const voiceInputs = [
  ['直接对象', {
    id: 5001,
    name: '声音1',
    trackId: 6001,
    voiceId: 7001,
    duration: 30000,
    coverUrl: 'https://x/v.jpg',
    djName: '声音主播',
    desc: '声音简介',
    radioId: 8001,
    podcastName: '播客名',
  }],
  ['resource 包裹', { resource: { id: 5002, name: '声音2', trackId: 6002 } }],
  ['voice 包裹', { voice: { id: 5003, name: '声音3' } }],
  ['data 包裹', { data: { id: 5004, name: '声音4' } }],
  ['program 包裹', { program: { id: 5005, name: '声音5' } }],
  ['mainSong 提供 id', { id: 5006, mainSong: { id: 6006, name: '主歌' } }],
  ['track 提供 id', { id: 5007, track: { id: 6007 } }],
  ['radio.voiceListId 作 radioId', { id: 5008, radio: { voiceListId: 8101 } }],
  ['voiceList 包裹', { id: 5009, voiceList: { id: 8102, name: '列表名' } }],
  ['podcast 包裹', { id: 5010, podcast: { id: 8103, name: '播客台' } }],
  ['songName 兜底 name', { id: 5011, songName: '歌名兜底' }],
  ['title 兜底 name', { id: 5012, title: '标题兜底' }],
  ['artist 全缺走 Voice', { id: 5013 }],
  ['durationMs 兜底', { id: 5014, durationMs: 12345 }],
  ['mainSong.duration 兜底', { id: 5015, mainSong: { duration: 55555 } }],
  ['radio.dj.nickname 作 djName', { id: 5016, radio: { dj: { nickname: '主播X' } } }],
  ['radioName 走 podcastName', { id: 5017, podcastName: '播客名2' }],
  ['description 兜底 desc', { id: 5018, description: '简介2' }],
  ['duration 是字符串则原样保留', { id: 5019, duration: '1234' }],
  ['空对象', {}],
  ['null', null],
];

voiceInputs.forEach(([note, input]) => {
  record(podcastCases, 'map-podcast-voice', note, [input], () => podcastProbe.mapPodcastVoice(input));
});

// ================================================================ 播客：collection radio / meta
const collectionInputs = [
  ['collect', { id: 3001, name: '收藏台', djName: '主播A', cover: 'https://x/c.jpg' }, 'collect'],
  ['created', { id: 3002, name: '创建台', category: '情感' }, 'created'],
  ['无 key', { id: 3003, name: '无键台' }, null],
  ['category 兜底 artist', { id: 3004, category: '知识' }, 'paid'],
  ['全空', {}, 'collect'],
  ['null', null, 'collect'],
];

collectionInputs.forEach(([note, input, key]) => {
  record(podcastCases, 'map-podcast-collection-radio', note, [input, key], () => (
    podcastProbe.mapPodcastCollectionRadio(input, key)
  ));
});

const metaInputs = [
  ['collect', 'collect', [{ cover: 'https://x/a.jpg' }, { cover: 'https://x/b.jpg' }]],
  ['created', 'created', [{ picUrl: 'https://x/p.jpg' }]],
  ['liked', 'liked', []],
  ['未知 key', 'weird', [{ coverUrl: 'https://x/cu.jpg' }]],
  ['items 非数组', 'collect', 'x'],
  ['items null', 'liked', null],
  ['首项无封面', 'collect', [{}, { cover: 'https://x/d.jpg' }]],
  ['items 是数字时 count 缺席', 'collect', 5],
  ['items 是字符串时取长度与首字符', 'collect', 'xy'],
];

metaInputs.forEach(([note, key, items]) => {
  record(podcastCases, 'podcast-collection-meta', note, [key, items], () => (
    podcastProbe.podcastCollectionMeta(key, items)
  ));
});

// ================================================================ 天气：WMO 码牌
const weatherCodes = [
  0, 1, 2, 3, 45, 48, 51, 53, 55, 56, 57, 61, 63, 65, 66, 67,
  71, 73, 75, 77, 80, 81, 82, 85, 86, 95, 96, 99,
  4, 44, 100, -1, 3.5, 0.0,
  '3', '61', '', null, true, false, 'abc',
];
// 注意：`undefined` 不作为样本 —— `JSON.stringify` 会把它在数组里写成 `null`，
// 重建后 `Number(null)` 是 `0`（命中山晴）而不是 `Number(undefined)` 的 `NaN`。
// `NaN` 这条路用 `'abc'` 覆盖（`Number('abc')` 同样是 `NaN`）。

weatherCodes.forEach((code) => {
  record(weatherCases, 'weather-label', `code=${String(code)}`, [code], () => (
    weatherProbe.openMeteoWeatherLabel(code)
  ));
});

// ================================================================ 天气：buildWeatherMood
const moodScenarios = [
  ['晴·白天中段', { weatherCode: 0, temperature: 20, apparentTemperature: 20, isDay: 1 }, 14],
  ['少云', { weatherCode: 1, temperature: 18, isDay: 1 }, 13],
  ['阴', { weatherCode: 3, temperature: 15, isDay: 1 }, 13],
  ['雾', { weatherCode: 45, temperature: 10, isDay: 1 }, 13],
  ['毛毛雨', { weatherCode: 51, temperature: 12, isDay: 1 }, 13],
  ['冻雨(56)', { weatherCode: 56, temperature: 2, isDay: 1 }, 13],
  ['雨', { weatherCode: 61, temperature: 12, isDay: 1 }, 13],
  ['冻雨(66)', { weatherCode: 66, temperature: 1, isDay: 1 }, 13],
  ['雪', { weatherCode: 71, temperature: -3, isDay: 1 }, 13],
  ['阵雨', { weatherCode: 80, temperature: 16, isDay: 1 }, 13],
  ['阵雪', { weatherCode: 85, temperature: -1, isDay: 1 }, 13],
  ['雷雨', { weatherCode: 95, temperature: 22, isDay: 1 }, 13],
  ['雷雨优先于雨', { weatherCode: 99, temperature: 22, isDay: 1 }, 13],
  ['precipitation>0 触发雨', { weatherCode: 0, temperature: 20, precipitation: 1.2, isDay: 1 }, 13],
  ['低温触发冷空气', { weatherCode: 0, temperature: 1, apparentTemperature: 2, isDay: 1 }, 13],
  ['体感低温触发', { weatherCode: 0, temperature: 10, apparentTemperature: 1, isDay: 1 }, 13],
  ['高温触发闷热', { weatherCode: 0, temperature: 33, apparentTemperature: 33, isDay: 1 }, 13],
  ['高湿触发闷热', { weatherCode: 0, temperature: 20, apparentTemperature: 20, humidity: 80, isDay: 1 }, 13],
  ['大风提升能量', { weatherCode: 0, temperature: 20, apparentTemperature: 20, windSpeed: 30, isDay: 1 }, 13],
  ['大风刚好 28', { weatherCode: 0, temperature: 20, apparentTemperature: 20, windSpeed: 28, isDay: 1 }, 13],
  ['大风 27.9 不够', { weatherCode: 0, temperature: 20, apparentTemperature: 20, windSpeed: 27.9, isDay: 1 }, 13],
  ['夜间 isDay=0', { weatherCode: 0, temperature: 20, isDay: 0 }, 14],
  ['夜间 hour=3', { weatherCode: 0, temperature: 20, isDay: 1 }, 3],
  ['夜间 hour=20', { weatherCode: 0, temperature: 20, isDay: 1 }, 20],
  ['夜间 hour=23', { weatherCode: 61, temperature: 12, isDay: 1 }, 23],
  ['清晨 hour=5', { weatherCode: 0, temperature: 20, isDay: 1 }, 5],
  ['清晨 hour=10', { weatherCode: 61, temperature: 12, isDay: 1 }, 10],
  ['清晨 hour=11 已过', { weatherCode: 0, temperature: 20, isDay: 1 }, 11],
  ['黄昏 hour=17', { weatherCode: 0, temperature: 20, isDay: 1 }, 17],
  ['黄昏 hour=19', { weatherCode: 61, temperature: 12, isDay: 1 }, 19],
  ['白天 hour=12', { weatherCode: 0, temperature: 20, isDay: 1 }, 12],
  ['夜间加大风', { weatherCode: 3, temperature: 20, windSpeed: 40, isDay: 0 }, 22],
  ['空 weather', {}, 14],
  ['weather null', null, 14],
  ['字符串 weather', 'abc', 14],
  ['apparent 缺失用 temp', { weatherCode: 0, temperature: 2 }, 14],
  ['precipitation 为字符串', { weatherCode: 0, temperature: 20, precipitation: '1.5', isDay: 1 }, 14],
  ['humidity 为字符串数字', { weatherCode: 0, temperature: 20, humidity: '80', isDay: 1 }, 14],
];

moodScenarios.forEach(([note, weather, hour]) => {
  const date = { getHours: () => hour };
  record(weatherCases, 'weather-mood', note, [weather, hour], () => (
    weatherProbe.buildWeatherMood(weather, date)
  ));
});

// ================================================================ 天气：seed queries
const seedMoods = [
  ['rain', { key: 'rain' }],
  ['rain-night', { key: 'rain-night' }],
  ['storm', { key: 'storm' }],
  ['storm-night', { key: 'storm-night' }],
  ['snow', { key: 'snow' }],
  ['cloudy', { key: 'cloudy-night' }],
  ['humid', { key: 'humid' }],
  ['night', { key: 'clear-night' }],
  ['clear', { key: 'clear' }],
  ['fallback', { key: 'fallback' }],
  ['空对象', {}],
  ['null', null],
  ['key 是数字', { key: 5 }],
];

seedMoods.forEach(([note, mood]) => {
  record(weatherCases, 'weather-seed-queries', note, [mood], () => weatherProbe.weatherRadioSeedQueries(mood));
});

// ================================================================ 天气：fallback
const fallbackParams = [
  ['city', { city: '北京' }],
  ['q 兜底', { q: '杭州' }],
  ['location 兜底', { location: '成都' }],
  ['city 为空走默认', { city: '' }],
  ['city 空白走默认', { city: '   ' }],
  ['timezone 传递', { city: '深圳', timezone: 'Asia/Tokyo' }],
  ['空对象', {}],
  ['null', null],
];

fallbackParams.forEach(([note, params]) => {
  record(weatherCases, 'weather-fallback-no-error', note, [params, null], () => (
    weatherProbe.fallbackWeatherForRadio(params, null)
  ));
  const err = new Error('network down');
  record(weatherCases, 'weather-fallback-with-error', note, [params, 'network down'], () => (
    weatherProbe.fallbackWeatherForRadio(params, err)
  ));
});

// ================================================================ 天气：低信号过滤
const lowSignalSongs = [
  ['空对象', {}],
  ['正常歌', { name: '晴天', artist: '周杰伦', album: '叶惠美' }],
  ['只有名字', { name: '某某' }],
  ['AI 空格分隔', { name: 'AI 生成曲' }],
  ['小写 ai song', { name: 'ai song' }],
  ['ai 后面直接中文', { name: 'ai歌' }],
  ['Sailor 不命中边界', { name: 'Sailor Song' }],
  ['suno', { name: 'Made by Suno' }],
  ['udio', { artist: 'Udio Bot' }],
  ['人工智能', { name: '人工智能作品' }],
  ['生成歌曲', { name: '生成歌曲 01' }],
  ['ai歌曲', { name: 'ai歌曲合集' }],
  ['虚拟歌手', { artist: '虚拟歌手' }],
  ['测试音频', { name: '测试音频' }],
  ['demo', { name: 'Demo Track' }],
  ['beat maker', { name: 'beat maker vol1' }],
  ['翻自', { name: '翻自某某' }],
  ['翻唱', { name: '翻唱版' }],
  ['cover', { name: 'Cover Song' }],
  ['remix', { name: 'Song (Remix)' }],
  ['伴奏', { name: '伴奏带' }],
  ['纯音乐', { name: '纯音乐欣赏' }],
  ['钢琴', { name: '钢琴曲' }],
  ['dj', { name: 'DJ 混音' }],
  ['live 版', { name: 'live 版现场' }],
  ['live版', { name: 'Live版' }],
  ['唯美钢琴', { name: '唯美钢琴曲' }],
  ['karaoke', { name: 'Karaoke 版本' }],
  ['instrumental', { name: 'Instrumental Only' }],
  ['白噪音', { name: '白噪音 雨' }],
  ['雨声', { name: '雨声 30 分钟' }],
  ['睡眠', { name: '帮助睡眠' }],
  ['助眠', { name: '助眠音乐' }],
  ['冥想', { name: '冥想引导' }],
  ['疗愈频率', { name: '疗愈频率 528Hz' }],
  ['环境音', { name: '森林环境音' }],
  ['自然声音', { name: '自然声音采集' }],
  ['asmr', { name: 'ASMR 轻声' }],
  ['括号 r&b', { name: '夜色 (R&B)' }],
  ['括号 lofi', { name: 'study (lofi)' }],
  ['括号 dj', { name: 'party（dj）' }],
  ['括号 edm', { name: 'drop (EDM)' }],
  ['括号 trap', { name: 'beat (trap)' }],
  ['括号 伴奏', { name: '歌 (伴奏)' }],
  ['括号 纯音乐', { name: '曲（纯音乐）' }],
  ['括号 钢琴', { name: '小曲 (钢琴)' }],
  ['括号 电子', { name: '梦 (电子)' }],
  ['括号 治愈', { name: '晚 (治愈)' }],
  ['括号 古风', { name: '词 (古风)' }],
  ['括号 女声', { name: '调 (女声)' }],
  ['括号 男声', { name: '调 (男声)' }],
  ['括号 英文', { name: '歌 (英文)' }],
  ['括号 中文版', { name: '歌 (中文版)' }],
  ['括号 抖音', { name: '歌 (抖音)' }],
  ['括号 ai', { name: '歌 (AI)' }],
  ['纯标题 纯音乐', { name: '纯音乐' }],
  ['纯标题 轻音乐', { name: '轻音乐' }],
  ['纯标题 治愈系', { name: '治愈系' }],
  ['纯标题 放松', { name: '放松' }],
  ['纯标题 睡眠', { name: '睡眠' }],
  ['纯标题 雨天', { name: '雨天' }],
  ['纯标题 阴天', { name: '阴天' }],
  ['纯标题 夜晚', { name: '夜晚' }],
  ['纯标题 夏日', { name: '夏日' }],
  ['纯标题 海边', { name: '海边' }],
  ['纯标题带空格不命中', { name: ' 雨天 ' }],
  ['专辑命中关键词', { name: '正常', album: '钢琴集' }],
  ['null', null],
];

lowSignalSongs.forEach(([note, song]) => {
  record(weatherCases, 'weather-low-signal', note, [song], () => weatherProbe.isLowSignalWeatherSong(song));
});

// ================================================================ 天气：打分
const scoreCases = [
  ['空对象·clear', {}, { key: 'clear' }],
  ['全字段齐', { cover: 'c', duration: 1000, weatherSource: 'daily', name: '晴天', artist: '周杰伦' }, { key: 'clear' }],
  ['private 源', { weatherSource: 'private' }, { key: 'clear' }],
  ['其它源', { weatherSource: 'other' }, { key: 'clear' }],
  ['知名艺人命中', { name: '歌', artist: '陈奕迅' }, { key: 'clear' }],
  ['rain 关键词', { name: '雨下一整晚', artist: '周杰伦' }, { key: 'rain' }],
  ['rain 但无关词', { name: '晴天', artist: '未知' }, { key: 'rain' }],
  ['humid 关键词', { name: '夏天', artist: '落日飞车' }, { key: 'humid' }],
  ['night 关键词', { name: '夜太黑', artist: '林忆莲' }, { key: 'clear-night' }],
  ['cloudy 关键词', { name: '阴天', artist: '莫文蔚' }, { key: 'cloudy' }],
  ['mood null', { name: '晴天' }, null],
  ['mood 空', { name: '晴天' }, {}],
  ['name null', { name: null, artist: '陈奕迅' }, { key: 'rain' }],
  ['null song', null, { key: 'clear' }],
  ['cover 为空串不加分', { cover: '', duration: 0 }, { key: 'clear' }],
  ['album 参与匹配', { album: '雨夜' }, { key: 'rain' }],
];

scoreCases.forEach(([note, song, mood]) => {
  record(weatherCases, 'weather-score', note, [song, mood], () => weatherProbe.scoreWeatherSong(song, mood));
});

// ================================================================ 天气：key 归一
const keyCases = [
  ['普通', { artist: '周杰伦' }],
  ['斜杠取首', { artist: 'A / B' }],
  ['顿号取首', { artist: 'A、B' }],
  ['逗号取首', { artist: 'A, B' }],
  ['与号取首', { artist: 'A & B' }],
  ['无 artist 用 name', { name: '独奏' }],
  ['大写转小写', { artist: 'ABC' }],
  ['空白 name', { artist: '   ' }],
  ['空对象', {}],
  ['null', null],
];

keyCases.forEach(([note, song]) => {
  record(weatherCases, 'weather-artist-key', note, [song], () => weatherProbe.weatherArtistKey(song));
});

const titleCases = [
  ['普通', { name: '晴天' }],
  ['半角括号移除', { name: '晴天 (Live)' }],
  ['全角括号移除', { name: '晴天（Live）' }],
  ['多个括号', { name: 'A (x) B (y)' }],
  ['空白移除', { name: 'a b\tc' }],
  ['点与下划线', { name: 'a.b_c' }],
  ['连字符与间隔号', { name: 'a-b·c' }],
  ['引号系列', { name: 'a\'b"c“d”' }],
  ['书名号与括号', { name: '「a」《b》' }],
  ['冒号与斜杠', { name: 'a:b/c\\d' }],
  ['大写', { name: 'ABC' }],
  ['空', { name: '' }],
  ['null name', { name: null }],
  ['空对象', {}],
  ['null', null],
];

titleCases.forEach(([note, song]) => {
  record(weatherCases, 'weather-title-key', note, [song], () => weatherProbe.weatherTitleKey(song));
});

const uniqueTitleCases = [
  ['无重复', [{ name: 'a' }, { name: 'b' }]],
  ['重复标题保留首个', [{ name: 'a' }, { name: 'a' }]],
  ['括号视为同一首', [{ name: '晴天' }, { name: '晴天 (Live)' }]],
  ['大小写视为同一首', [{ name: 'ABC' }, { name: 'abc' }]],
  ['空标题不参与去重', [{ name: '' }, { name: '' }, { name: 'x' }]],
  ['null 元素', [null, { name: 'a' }]],
  ['空数组', []],
  ['null', null],
];

uniqueTitleCases.forEach(([note, list]) => {
  record(weatherCases, 'weather-unique-titles', note, [list], () => weatherProbe.uniqueWeatherTitles(list));
});

const diversifyCases = [
  ['limit 2', [
    { name: 'a1', artist: 'A' }, { name: 'a2', artist: 'A' }, { name: 'a3', artist: 'A' },
    { name: 'b1', artist: 'B' }, { name: 'b2', artist: 'B' }, { name: 'b3', artist: 'B' },
    { name: 'c1', artist: 'C' }, { name: 'c2', artist: 'C' },
    { name: 'd1', artist: 'D' },
  ], 2],
  ['limit 1', [
    { name: 'a1', artist: 'A' }, { name: 'a2', artist: 'A' }, { name: 'a3', artist: 'A' },
    { name: 'b1', artist: 'B' }, { name: 'b2', artist: 'B' }, { name: 'b3', artist: 'B' },
    { name: 'c1', artist: 'C' }, { name: 'c2', artist: 'C' },
    { name: 'd1', artist: 'D' }, { name: 'e1', artist: 'E' },
  ], 1],
  ['limit 0 全进 deferred', [{ name: 'a1', artist: 'A' }, { name: 'b1', artist: 'B' }], 0],
  ['primary 不足 8 补 deferred', [
    { name: 'a1', artist: 'A' }, { name: 'a2', artist: 'A' }, { name: 'a3', artist: 'A' },
    { name: 'b1', artist: 'B' }, { name: 'b2', artist: 'B' }, { name: 'b3', artist: 'B' },
  ], 2],
  ['deferred 不够补', [
    { name: 'a1', artist: 'A' }, { name: 'a2', artist: 'A' }, { name: 'a3', artist: 'A' },
  ], 2],
  ['恰好 8 首', [
    { name: 'a1', artist: 'A' }, { name: 'b1', artist: 'B' }, { name: 'c1', artist: 'C' },
    { name: 'd1', artist: 'D' }, { name: 'e1', artist: 'E' }, { name: 'f1', artist: 'F' },
    { name: 'g1', artist: 'G' }, { name: 'h1', artist: 'H' },
  ], 1],
  ['无 artist 同归 unknown', [{ name: 'a' }, { name: 'b' }, { name: 'c' }], 1],
  ['空数组', [], 2],
  ['null', null, 2],
];

diversifyCases.forEach(([note, list, limit]) => {
  record(weatherCases, 'weather-diversify', note, [list, limit], () => (
    weatherProbe.diversifyWeatherSongs(list, limit)
  ));
});

const orderCases = [
  ['基本排序', [
    { id: 1, name: '雨下一整晚', artist: '周杰伦' },
    { id: 2, name: '晴天', artist: '未知' },
    { id: 3, name: '不留名' },
  ], { key: 'rain' }],
  ['去重按 id', [
    { id: 1, name: 'a', artist: 'A' },
    { id: 1, name: 'a', artist: 'A' },
    { id: 2, name: 'b', artist: 'B' },
  ], { key: 'clear' }],
  ['无 id 用 name|artist 去重', [
    { name: 'a', artist: 'A' },
    { name: 'a', artist: 'A' },
    { name: 'b', artist: 'B' },
  ], { key: 'clear' }],
  ['id 为 0 被过滤', [
    { id: 0, name: 'a', artist: 'A' },
    { id: 1, name: 'b', artist: 'B' },
  ], { key: 'clear' }],
  ['低信号被过滤', [
    { id: 1, name: '钢琴曲', artist: 'A' },
    { id: 2, name: '晴天', artist: '周杰伦' },
  ], { key: 'clear' }],
  ['同名不同版只留一个', [
    { id: 1, name: '晴天', artist: '周杰伦' },
    { id: 2, name: '晴天 (Live)', artist: '周杰伦' },
    { id: 3, name: '稻香', artist: '周杰伦' },
  ], { key: 'clear' }],
  ['同分保序', [
    { id: 1, name: 'a1', artist: 'A' },
    { id: 2, name: 'a2', artist: 'A' },
    { id: 3, name: 'b1', artist: 'B' },
  ], { key: 'clear' }],
  ['daily 源优先', [
    { id: 1, name: 'a', artist: 'A' },
    { id: 2, name: 'b', artist: 'B', weatherSource: 'daily' },
  ], { key: 'clear' }],
  ['空数组', [], { key: 'clear' }],
  ['null', null, { key: 'clear' }],
  ['mood null', [{ id: 1, name: 'a', artist: 'A' }], null],
  ['40 首全同分·暴露排序稳定性', Array.from({ length: 40 }, (_, i) => ({
    id: 1000 + i,
    name: `同分曲目 ${i}`,
    artist: `歌手 ${i}`,
  })), { key: 'clear' }],
  ['大量跨艺人', [
    { id: 1, name: 'a1', artist: 'A' }, { id: 2, name: 'a2', artist: 'A' },
    { id: 3, name: 'a3', artist: 'A' }, { id: 4, name: 'b1', artist: 'B' },
    { id: 5, name: 'b2', artist: 'B' }, { id: 6, name: 'b3', artist: 'B' },
    { id: 7, name: 'c1', artist: 'C' }, { id: 8, name: 'c2', artist: 'C' },
    { id: 9, name: 'd1', artist: 'D' }, { id: 10, name: 'e1', artist: 'E' },
  ], { key: 'night' }],
];

orderCases.forEach(([note, list, mood]) => {
  record(weatherCases, 'weather-order', note, [list, mood], () => (
    weatherProbe.orderWeatherSongs(list, mood)
  ));
});

// ================================================================ 落盘
function writeFixture(name, list) {
  const file = path.join(FIXTURE_DIR, name);
  const lines = list.map((item) => JSON.stringify(item));
  if (process.argv.includes('--check')) {
    const existing = (() => {
      try {
        return fs.readFileSync(file, 'utf8');
      } catch (error) {
        return '';
      }
    })().split('\n').filter(Boolean);
    if (existing.length !== lines.length) {
      console.error(`${name} 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
      process.exit(1);
    }
    for (let index = 0; index < lines.length; index += 1) {
      if (existing[index] !== lines[index]) {
        console.error(`${name} 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`);
        process.exit(1);
      }
    }
    console.log(`${name} 一致（${lines.length} 条）`);
    return;
  }
  fs.writeFileSync(file, `${lines.join('\n')}\n`, 'utf8');
  console.log(`${name} 已写入（${lines.length} 条）`);
}

writeFixture('podcast-mapping-cases.jsonl', podcastCases);
writeFixture('weather-radio-cases.jsonl', weatherCases);
