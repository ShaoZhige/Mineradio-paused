#!/usr/bin/env node
// 录制 `server/spotify-cdp.js` 里**不碰网络**的那一层，供 Rust 侧逐字节回放比对。
//
// 这一层只有两类东西：
//   1. 两个表达式生成器（`commandExpression` / `pickRowExpression`）与一个常量
//      （`STATE_EXPRESSION`）、一个桥调用生成器（`bridgeCallExpression`）。
//      它们是**要注入到 Spotify 客户端里跑的源码**，改一个空格都可能让点击失效，
//      本地跑 Rust 测试完全看不出来 —— 所以整段整段地钉。
//   2. `normalizeTrackKey` / `trackMatches`：判断"客户端现在放的是不是这一首"。
//      判错会让整首歌词错位。
//
// 用例里 `undefined` 在 JSON 数组里会变成 `null`，Rust 侧一律按「缺参」处理；
// 这是刻意的：`String(undefined || '')` 与 `String(null || '')` 本来就同值。
//
// 用法：node scripts/record-spotify-cdp.js --write | --check

const fs = require('fs');
const path = require('path');

const OUT = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-cdp-cases.jsonl',
);
const MODULE = path.join(__dirname, '..', 'server', 'spotify-cdp.js');

// ── 用例 ──────────────────────────────────────────────────────────────────

function build() {
  const cdp = require(MODULE);
  const lines = [];
  const add = (note, kind, args, expected) => lines.push({ note, kind, args, expected });

  // ── 状态表达式 ───────────────────────────────────────────────────────
  add('状态表达式：整段逐字节', 'state', [], cdp.STATE_EXPRESSION);

  // ── 命令表达式 ───────────────────────────────────────────────────────
  // 调用点是 `commandExpression(name, Object.assign({ name }, payload || {}))`，
  // 这里照抄同一行，保证 args 的形状与生产一致。
  const commandCase = (note, name, payload) => {
    const data = Object.assign({ name }, payload || {});
    add(note, 'command', [name, payload === undefined ? null : payload], cdp.commandExpression(name, data));
  };

  for (const name of [
    'Play',
    'Pause',
    'TogglePlay',
    'NextSong',
    'PreviousSong',
    'Seek',
    'SetVolume',
    'TotallyUnknown',
  ]) {
    commandCase(`${name}：无 payload`, name, undefined);
  }
  commandCase('Seek：位置按 JSON 数字写进字面量', 'Seek', { position: 1234 });
  commandCase('Seek：位置是小数时原样保留', 'Seek', { position: 1234.5 });
  commandCase('Seek：位置是字符串（JS 侧之后才 Number）', 'Seek', { position: '1500' });
  commandCase('SetVolume：level 0.35', 'SetVolume', { level: 0.35 });
  commandCase('SetVolume：level 超界（夹到 1 由脚本里的 Math.min 做）', 'SetVolume', { level: 2 });
  commandCase('payload 是空对象', 'Play', {});
  commandCase('payload 里带 name 会覆盖第一个实参', 'Play', { name: 'Seek', position: 9 });
  commandCase('payload 是数组：Object.assign 摊成索引键', 'Play', [7, 8]);
  commandCase('payload 带多余键：键序 = name 先占位', 'Play', { foo: 1, bar: 'x' });

  // ── 搜索结果行表达式 ─────────────────────────────────────────────────
  const pick = (note, title, artist) =>
    add(note, 'pick', [title === undefined ? null : title, artist === undefined ? null : artist],
      cdp.pickRowExpression(title, artist));
  pick('常规：中文标题 + 艺人', '晴天 (Live)', '周杰伦');
  pick('两个参数都缺省', undefined, undefined);
  pick('空串', '', '');
  pick('数字标题按 String() 走', 1988, null);
  pick('双引号与反斜杠要转义', 'a"b', 'c\\d');
  pick('弯引号与 emoji', '引号“x”🎵', '艺人');
  pick('制表符与换行', 'tab\there', 'line\nbreak');

  // ── 桥调用表达式 ─────────────────────────────────────────────────────
  add('桥：无实参', 'bridge', ['read', null, 'abc'], cdp.bridgeCallExpressionWithNonce('read', null, 'abc'));
  add(
    '桥：带实参',
    'bridge',
    ['cmd', '"Play", {}', 'abc'],
    cdp.bridgeCallExpressionWithNonce('cmd', '"Play", {}', 'abc'),
  );
  add('桥：空串实参视同缺省', 'bridge', ['read', '', 'abc'], cdp.bridgeCallExpressionWithNonce('read', '', 'abc'));
  add(
    '桥：nonce 里的引号要转义',
    'bridge',
    ['read', null, 'a"b'],
    cdp.bridgeCallExpressionWithNonce('read', null, 'a"b'),
  );
  add('桥：空 nonce', 'bridge', ['read', null, ''], cdp.bridgeCallExpressionWithNonce('read', null, ''));

  // ── 曲名清洗 ─────────────────────────────────────────────────────────
  const norm = (note, input) =>
    add(note, 'normalize', [input === undefined ? null : input], cdp.normalizeTrackKey(input));
  norm('feat 括号', '晴天 (feat. 某歌手)');
  norm('ft 括号带点', '晴天 (ft. X)');
  norm('with 方括号', '(with. someone) 夜曲');
  norm('feat 方括号', '晴天 [ft. 某歌手]');
  norm('Remastered 年份', 'Yesterday - Remastered 2009');
  norm('年份 + Remaster', 'Song - 2011 Remaster');
  norm('single version', 'Song - Single Version');
  norm('Radio Edit', 'Song - Radio Edit');
  norm('- Live', 'Song - Live');
  // 这一条盯着 `\b`：JS 的 \b 只认 ASCII 词字符，`e` 与 `版` 之间有词界 → 匹配；
  // Rust 的 \b 认 Unicode 词字符 → 不匹配。Rust 侧用显式否定断言对齐。
  norm('Live 后面紧跟汉字（词界分叉点）', 'Song - Live版');
  norm('整段大写', 'SONG - REMASTERED');
  norm('en dash 不算连字符', 'Song – Live');
  norm('弯引号', '“晴天”');
  norm('直角引号与撇号', "「晴天」 it's");
  norm('NBSP 与 BOM 之间', '晴天\u00a0\ufeff 雨');
  norm('首尾空白', '  晴天  ');
  norm('连续空白折成一个', 'a   b\t\tc');
  norm('换行也算空白', 'a\nb');
  norm('空串', '');
  norm('undefined', undefined);
  norm('null', null);
  norm('数字', 1988);
  norm('零（假值 → 空串）', 0);

  // ── 曲目比对 ─────────────────────────────────────────────────────────
  const match = (note, song, state) => add(note, 'matches', [song, state], cdp.trackMatches(song, state));
  match('name 为空时回退到 title', { name: '', title: '晴天' }, { title: '晴天' });
  match('完全相等', { name: '晴天' }, { title: '晴天' });
  match('客户端标题带 - Live', { name: '晴天' }, { title: '晴天 - Live' });
  match('标题互不包含', { name: '晴天' }, { title: '雨' });
  match('客户端标题是目标的子串', { name: '晴天 (Live)' }, { title: '晴天' });
  match('两边都清成空（读不到歌）', { name: '   ' }, { title: '  ' });
  match('song 缺失', null, { title: '晴天' });
  match('state 缺失', { name: '晴天' }, null);
  match('name 是数字', { name: 1988 }, { title: '1988' });

  return lines;
}

// ── CLI ───────────────────────────────────────────────────────────────────

const body = build().map((item) => JSON.stringify(item)).join('\n') + '\n';
if (process.argv.includes('--write')) {
  fs.writeFileSync(OUT, body, 'utf8');
  console.log(`wrote ${body.split('\n').length - 1} cases → ${path.relative(process.cwd(), OUT)}`);
} else {
  const current = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
  if (current !== body) {
    console.error('fixture 与 JS 行为不一致，重跑 `npm run spotifycdp:record`');
    process.exit(1);
  }
  console.log(`ok: ${body.split('\n').length - 1} cases match`);
}
