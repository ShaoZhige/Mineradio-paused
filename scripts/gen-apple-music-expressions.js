'use strict';
// 把 Apple Music 页内表达式要用的六个函数源码抽成 Rust 常量。
//
// 为什么必须生成而不是手抄：那六个函数会被 `toString()` 原样塞进
// `requestExpression`，Rust 侧如果抄一份（哪怕只差一个空格）就会让页内执行的是
// 另一份逻辑 —— 而页内没有测试，只有"点歌没反应"。所以单一来源留在
// `desktop/apple-music/*.cjs`，这里只做搬运。
//
//   node scripts/gen-apple-music-expressions.js          重写目标文件
//   node scripts/gen-apple-music-expressions.js --check  与磁盘比对，不一致就红
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const target = path.join(root, 'crates', 'mineradio-core', 'src', 'apple_music_page.rs');

const { readFromPage } = require(path.join(root, 'desktop', 'apple-music', 'companionRequests.cjs'));
const { controlQueue } = require(path.join(root, 'desktop', 'apple-music', 'companionQueue.cjs'));
const { updateFavorite } = require(path.join(root, 'desktop', 'apple-music', 'companionFavorites.cjs'));
const { addPlaylistTracks } = require(path.join(root, 'desktop', 'apple-music', 'companionPlaylist.cjs'));
const { readPersonalStation } = require(path.join(root, 'desktop', 'apple-music', 'companionRadio.cjs'));
const { alignStorefront } = require(path.join(root, 'desktop', 'apple-music', 'companionStorefront.cjs'));

// Raw string 的分隔符必须比源码里最长的一串 `"##` 更长，否则生成的 Rust 直接编不过。
function rawString(source) {
  let hashes = '##';
  while (source.includes('"' + hashes)) hashes += '#';
  return `r${hashes}"${source}"${hashes}`;
}

const functions = [
  ['READ_FROM_PAGE', readFromPage, 'companionRequests.cjs'],
  ['CONTROL_QUEUE', controlQueue, 'companionQueue.cjs'],
  ['UPDATE_FAVORITE', updateFavorite, 'companionFavorites.cjs'],
  ['ADD_PLAYLIST_TRACKS', addPlaylistTracks, 'companionPlaylist.cjs'],
  ['READ_PERSONAL_STATION', readPersonalStation, 'companionRadio.cjs'],
  ['ALIGN_STOREFRONT', alignStorefront, 'companionStorefront.cjs'],
];

const lines = [
  '//! Apple Music 页内表达式用的六个函数源码。',
  '//!',
  '//! **这个文件是生成的，不要手改**：`scripts/gen-apple-music-expressions.js`。',
  '//! 单一来源是 `desktop/apple-music/*.cjs` —— 那六个函数会被 `toString()` 塞进页内',
  '//! 表达式，Rust 必须和 JS 用的是**同一份文本**，差一个字符就是另一份逻辑。',
  '//! 改了 `companion*.cjs` 就跑 `npm run applemusicexpr:gen`，`applemusicexpr:check`',
  '//! 会拦住漂移（CI 里跑的就是它）。',
  '',
];

for (const [name, fn, file] of functions) {
  lines.push(`/// \`${fn.name}\`（来自 \`desktop/apple-music/${file}\`）。`);
  lines.push(`pub const ${name}: &str = ${rawString(fn.toString())};`);
  lines.push('');
}

// 末尾不留空行，`cargo fmt` 才稳定。
const output = lines.join('\n').replace(/\n+$/, '\n');

if (process.argv.includes('--check')) {
  const existing = fs.existsSync(target) ? fs.readFileSync(target, 'utf8') : '';
  if (existing === output) {
    const bytes = Buffer.byteLength(output);
    console.log(`applemusicexpr:check ok（6 个函数 / ${bytes} 字节）`);
    process.exit(0);
  }
  const existingLines = existing.split('\n');
  const outputLines = output.split('\n');
  const index = outputLines.findIndex((line, i) => line !== existingLines[i]);
  console.error(`applemusicexpr:check FAILED：${path.relative(root, target)} 与 JS 源码不一致`);
  console.error(`  第一处不一致在第 ${index + 1} 行`);
  console.error(`  跑 npm run applemusicexpr:gen 重新生成，然后看 diff 里的那一段`);
  process.exit(1);
}

fs.writeFileSync(target, output, 'utf8');
console.log(`已生成 ${path.relative(root, target)}（${Buffer.byteLength(output)} 字节）`);
