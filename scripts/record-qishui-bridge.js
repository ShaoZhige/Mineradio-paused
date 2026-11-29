'use strict';

/**
 * 汽水客户端桥「纯逻辑层」的用例录制器 / Recorder for the qishui client bridge
 *
 * 这一层要测的是三件事，全都不碰网络、不加载原生模块：
 *
 *   1. 签名头的编解码（`buildHeaderLinePayload` / `parseHeaderLinePayload`）—— 纯字符串；
 *   2. 目录扫描（`findNativeModuleDir` / `nativeFilesIn` / `findClientExecutable`）——
 *      输入是「目录里有什么」，所以录制器在 tmpdir 下**建一棵真实的目录树**，
 *      然后调真实函数。录的是真实代码路径，不是模拟；
 *   3. 设备身份与缓存目录（`isUsableDeviceId` / `cacheDirFor` / `normalizeText`）。
 *
 * 目录树用固定名字（`<tmp>/mineradio-qishui-bridge-fixture`），每次录前先删后建，
 * 这样输出里的绝对路径稳定，fixture 可在任意机器上复现。
 *
 * 录出来的每条用例除了 `expected`，还一起带着 `tree`（目录 → 条目快照）。
 * Rust 侧拿 `tree` 当 lister，就不需要真的碰文件系统。
 *
 * 用法 / Usage:
 *   node scripts/record-qishui-bridge.js --write   重新生成 fixture
 *   node scripts/record-qishui-bridge.js --check   比对（CI 用）
 */

const fs = require('fs');
const os = require('os');
const path = require('path');

const FIXTURE = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qishui-bridge-cases.jsonl',
);
const ROOT = path.join(os.tmpdir(), 'mineradio-qishui-bridge-fixture');
const CACHE_ROOT = path.join(ROOT, '_cache');

const at = (...parts) => path.join(ROOT, ...parts);

// `CACHE_ROOT` 在模块加载时就求值了（`process.env.QISHUI_NATIVE_CACHE_DIR || 主目录`），
// 必须**在 require 之前**把它指到 fixture 树里，否则 `cacheDirFor` 会把录制者的
// 用户目录（`C://Users//<name>//...`）写进 fixture，换台机器就不一致了。
process.env.QISHUI_NATIVE_CACHE_DIR = CACHE_ROOT;
const bridge = require('../server/qishui-client-bridge');

// ---------------------------------------------------------------------------
// 造假目录树 / Build the fake installation tree
// ---------------------------------------------------------------------------

function writeFile(file, body) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, body == null ? '' : body);
}

/** 造一个指定大小的稀疏文件（不真占磁盘）。 */
function writeSparse(file, size) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, '');
  fs.truncateSync(file, size);
}

function buildTree() {
  fs.rmSync(ROOT, { recursive: true, force: true });
  fs.mkdirSync(ROOT, { recursive: true });

  // ① bdms.node 就在根目录。
  writeFile(at('direct', 'bdms.node'), 'native');
  writeFile(at('direct', 'metasecml.dll'), 'lib');

  // ② 要下两层才找到。
  writeFile(at('nested', 'bin', 'sub', 'bdms.node'), 'native');

  // ③ 文件名大小写不同：匹配走 toLowerCase()。
  writeFile(at('upper', 'BDMS.NODE'), 'native');

  // ④ 只有别的库，没有签名模块。
  writeFile(at('noModule', 'libfoo.dll'), 'lib');
  writeFile(at('noModule', 'readme.txt'), 'text');

  // ⑤ 前缀相同但不是 bdms.node。
  writeFile(at('shadow', 'bdms.nodex'), 'native');

  // ⑥ 超过 MAX_SCAN_DEPTH(8)：根算 depth 0，这里在第 10 层。
  writeFile(at('deep', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'bdms.node'), 'native');

  // ⑦ 广度优先的旁证。**名字的顺序是有意的**：`readdirSync` 按字典序给出
  //    `[aaa, zzz]`，浅路径 `aaa` 先进队列、也先出队列 → BFS 命中它；而「后进先出」
  //    会一头扎进 `zzz` 那条深链，最后命中 `zzz/yyy/xxx`。两者结果必须不同，
  //    这条用例才有意义（第一版把深路径命名成 `a`、浅路径命名成 `top`，字典序
  //    让深路径先入队，于是 BFS 与 DFS 碰巧同结果 —— 变异测试抓到了这个漏网）。
  writeFile(at('bfs', 'aaa', 'bdms.node'), 'native');
  writeFile(at('bfs', 'zzz', 'yyy', 'xxx', 'bdms.node'), 'native');

  // ⑧ nativeFilesIn：普通混合目录。
  writeFile(at('libs', 'normal', 'a.dll'), 'aaaa');
  writeFile(at('libs', 'normal', 'b.node'), 'bbbbbb');
  writeFile(at('libs', 'normal', 'c.so'), 'cc');
  writeFile(at('libs', 'normal', 'd.dylib'), 'd');
  writeFile(at('libs', 'normal', 'readme.txt'), 'ignored');
  writeFile(at('libs', 'normal', 'noext'), 'ignored');

  // ⑨ 超过 MAX_NATIVE_FILES(24)。
  for (let i = 0; i < 30; i += 1) {
    writeFile(at('libs', 'many', `lib${String(i).padStart(2, '0')}.dll`), 'x');
  }

  // ⑩ 超过 MAX_NATIVE_BYTES(64 MiB)：前两个小的先进，第三个 64 MiB 直接顶到上限之外。
  writeFile(at('libs', 'big', 'a.dll'), 'aaaa');
  writeSparse(at('libs', 'big', 'huge.dll'), 64 * 1024 * 1024);
  writeFile(at('libs', 'big', 'z.dll'), 'zz');

  // ⑪ 空目录。
  fs.mkdirSync(at('libs', 'empty'), { recursive: true });

  // ⑫ Windows 客户端目录：混着卸载器与安装器。
  writeFile(at('client', '汽水音乐.exe'), 'exe');
  writeFile(at('client', 'SodaMusicHelper.exe'), 'exe');
  writeFile(at('client', 'unins000.exe'), 'exe');
  writeFile(at('client', 'setup.exe'), 'exe');
  writeFile(at('client', 'crashpad_handler.exe'), 'exe');
  writeFile(at('client', 'elevate.exe'), 'exe');
  writeFile(at('client', 'version.dll'), 'dll');

  // ⑬ 都不匹配客户端名：退回第一个。
  writeFile(at('client2', 'alpha.exe'), 'exe');
  writeFile(at('client2', 'beta.exe'), 'exe');

  // ⑭ 全是卸载器/安装器。
  writeFile(at('client3', 'unins000.exe'), 'exe');
  writeFile(at('client3', 'Setup.exe'), 'exe');

  // ⑮ .app 包（macOS 分支）：MacOS 目录下有一个可执行、一个不可执行。
  writeFile(at('Soda.app', 'Contents', 'MacOS', 'SodaMusic'), 'bin');
  writeFile(at('Soda.app', 'Contents', 'MacOS', 'credits.rtf'), 'text');
  try {
    fs.chmodSync(at('Soda.app', 'Contents', 'MacOS', 'SodaMusic'), 0o755);
    fs.chmodSync(at('Soda.app', 'Contents', 'MacOS', 'credits.rtf'), 0o644);
  } catch (_) {
    // Windows 上 chmod 基本无效，录出来的结果如实记录（mac 分支由 Rust 单测覆盖）。
  }

  // ⑯ 空目录（客户端目录存在但什么都没有）。
  fs.mkdirSync(at('emptydir'), { recursive: true });

  // 缓存目录：`cacheDirFor` 只拼路径，不需要存在，但建出来更接近真实。
  fs.mkdirSync(CACHE_ROOT, { recursive: true });
}

// ---------------------------------------------------------------------------
// 快照 / Snapshot the tree so Rust can replay without touching the disk
// ---------------------------------------------------------------------------

/**
 * 把整棵树拍成 `{ "<绝对目录>": [ {name, path, isFile, isDir, size, executable} ] }`。
 *
 * 不存在的目录不写进快照 —— Rust 侧对未知键一律返回空列表，正好等于
 * `listDirectorySafe` 的 catch 分支。
 */
function snapshotTree() {
  const tree = {};

  const walk = dir => {
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch (_) {
      return;
    }
    const items = [];
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      let size = null;
      let executable = false;
      try {
        const stat = fs.statSync(full);
        size = stat.size;
        executable = (stat.mode & 0o111) !== 0;
      } catch (_) {
        // statSync 失败：JS 侧 `nativeFilesIn` 会 continue，这里如实记 null。
      }
      items.push({
        name: entry.name,
        path: full,
        isFile: entry.isFile(),
        isDir: entry.isDirectory(),
        size,
        executable,
      });
    }
    tree[dir] = items;
    for (const item of items) {
      if (item.isDir) walk(item.path);
    }
  };

  walk(ROOT);
  return tree;
}

// ---------------------------------------------------------------------------
// 用例 / Cases
// ---------------------------------------------------------------------------

const t = bridge._test;

/**
 * 每条用例：`{ kind, note, args, expected }`。
 *
 * - `header`（buildHeaderLinePayload）：args = [headers]
 * - `parse`（parseHeaderLinePayload）：args = [text]
 * - `device`（isUsableDeviceId）：args = [value]
 * - `cache`（cacheDirFor）：args = [sourceDir]，`cacheRoot` 走环境
 * - `scan`（findNativeModuleDir）：args = [root]
 * - `files`（nativeFilesIn）：args = [dir]
 * - `exe`（findClientExecutable）：args = [clientDir]
 * - `text`（normalizeText）：args = [value]
 */
function build() {
  return [
    // ── buildHeaderLinePayload ──────────────────────────────────────────────
    {
      kind: 'header',
      note: '两个头：key\\r\\nvalue 用 \\n 连接，保持插入序',
      args: [{ Accept: 'application/json', Origin: 'https://example.test' }],
    },
    {
      kind: 'header',
      note: '空串、null 被过滤，其余保留',
      args: [{ a: '', b: null, c: 'v', d: undefined }],
    },
    {
      kind: 'header',
      note: '数字 0 与布尔 false 是「有值」，必须保留',
      args: [{ zero: 0, no: false, empty: '', yes: true }],
    },
    {
      kind: 'header',
      note: '空对象 → 空串',
      args: [{}],
    },
    {
      kind: 'header',
      note: '缺参 → 空串（headers || {}）',
      args: [],
    },
    {
      kind: 'header',
      note: '数字键排在字符串键之前（Object.keys 的枚举序）',
      args: [{ beta: '1', 10: '2', alpha: '3' }],
    },
    {
      kind: 'header',
      note: '值里含 \\r\\n 与 emoji 时原样透传',
      args: [{ X: 'a\r\nb', Y: '🎵' }],
    },

    // ── parseHeaderLinePayload ──────────────────────────────────────────────
    {
      kind: 'parse',
      note: '「Name: value」多行',
      args: ['X-Helios: abc\nX-Medusa: def'],
    },
    {
      kind: 'parse',
      note: '「Name\\nValue」交替行',
      args: ['X-Helios\nabc\nX-Medusa\ndef'],
    },
    {
      kind: 'parse',
      note: 'CRLF 换行等价于 LF',
      args: ['X-A: 1\r\nX-B: 2\r\n'],
    },
    {
      kind: 'parse',
      note: '空行被跳过，不影响配对',
      args: ['X-A: 1\n\n\nX-B: 2'],
    },
    {
      kind: 'parse',
      note: '值里还有冒号：只按第一个切',
      args: ['X-Date: Mon, 01 Jan 2026 00:00:00 GMT: trailing'],
    },
    {
      kind: 'parse',
      note: '名字只有 1 个字符 → 不认，落到交替行逻辑',
      args: ['A: 1'],
    },
    {
      kind: 'parse',
      note: '名字含下划线 → 不认',
      args: ['X_Helios: abc'],
    },
    {
      kind: 'parse',
      note: '名字超过 64 字符 → 不认',
      args: [`${'A'.repeat(65)}: v`],
    },
    {
      kind: 'parse',
      note: '行首冒号（separator === 0）→ 不认',
      args: [': value'],
    },
    {
      kind: 'parse',
      note: '纯数字名字：JS 对象会把整数键排到最前',
      args: ['12345\nvalue12345\nX-A: 1'],
    },
    {
      kind: 'parse',
      note: '整数键**后**插入也要排到最前（重排，不只是巧合）',
      args: ['X-A: 1\n12345\nvalue12345'],
    },
    {
      kind: 'parse',
      note: '交替行里 pendingName 被「Name: value」打断',
      args: ['X-A\nX-B: 2\nX-B\nvalueB'],
    },
    {
      kind: 'parse',
      note: '未配对的最后一个 pendingName 被丢弃',
      args: ['X-A\nabc\nX-Dangling'],
    },
    {
      kind: 'parse',
      note: '空输入 / null / undefined 都是空对象',
      args: [''],
    },
    {
      kind: 'parse',
      note: 'null → 空对象',
      args: [null],
    },
    {
      kind: 'parse',
      note: '值两侧空白被 trim（「Name: value」这条路径）',
      args: ['X-A:    spaced   '],
    },
    {
      kind: 'parse',
      note: '交替行的值不做 trim',
      args: ['X-A\n   spaced   '],
    },

    // ── isUsableDeviceId ───────────────────────────────────────────────────
    { kind: 'device', note: '6 位数字：可用', args: ['123456'] },
    { kind: 'device', note: '5 位：不可用', args: ['12345'] },
    { kind: 'device', note: '24 位：可用', args: ['1'.repeat(24)] },
    { kind: 'device', note: '25 位：不可用', args: ['1'.repeat(25)] },
    { kind: 'device', note: '两侧空白先 trim', args: ['  123456  '] },
    { kind: 'device', note: '含字母：不可用', args: ['12345a'] },
    { kind: 'device', note: '全角数字：\\d 不带 u flag 只认 ASCII', args: ['１２３４５６'] },
    { kind: 'device', note: '负数：不可用', args: ['-123456'] },
    { kind: 'device', note: '数字类型会先 String()', args: [123456] },
    { kind: 'device', note: 'null → 空串 → 不可用', args: [null] },

    // ── cacheDirFor ────────────────────────────────────────────────────────
    { kind: 'cache', note: '安装路径取 sha1 前 12 位', args: ['C:\\Program Files\\汽水音乐'] },
    { kind: 'cache', note: '空串也有确定结果', args: [''] },
    { kind: 'cache', note: '非 ASCII 路径', args: ['/opt/汽水音乐'] },

    // ── normalizeText ──────────────────────────────────────────────────────
    { kind: 'text', note: 'trim 掉 ASCII 空白', args: ['  abc  '] },
    { kind: 'text', note: 'trim 掉 U+FEFF（JS 的 \\s 含它）', args: ['\uFEFFabc\uFEFF'] },
    { kind: 'text', note: 'U+0085 不是 JS 空白，保留', args: ['\u0085abc'] },
    { kind: 'text', note: 'null → 空串', args: [null] },
    { kind: 'text', note: 'undefined → 空串', args: [] },
    { kind: 'text', note: '对象 → [object Object]', args: [{}] },

    // ── findNativeModuleDir（真实目录树） ──────────────────────────────────
    { kind: 'scan', note: '根目录就有 bdms.node', args: [at('direct')] },
    { kind: 'scan', note: '下两层才找到', args: [at('nested')] },
    { kind: 'scan', note: '文件名大小写不敏感', args: [at('upper')] },
    { kind: 'scan', note: '没有签名模块 → 空串', args: [at('noModule')] },
    { kind: 'scan', note: 'bdms.nodex 不算', args: [at('shadow')] },
    { kind: 'scan', note: '超过深度上限 → 空串', args: [at('deep')] },
    { kind: 'scan', note: '广度优先：命中较浅的那个', args: [at('bfs')] },
    { kind: 'scan', note: '目录不存在 → 空串', args: [at('nope')] },
    { kind: 'scan', note: '空目录 → 空串', args: [at('emptydir')] },

    // ── nativeFilesIn ──────────────────────────────────────────────────────
    { kind: 'files', note: '只收原生库扩展名', args: [at('libs', 'normal')] },
    { kind: 'files', note: '超过 24 个文件就停', args: [at('libs', 'many')] },
    { kind: 'files', note: '总字节超过 64 MiB 就停', args: [at('libs', 'big')] },
    { kind: 'files', note: '空目录 → 空数组', args: [at('libs', 'empty')] },
    { kind: 'files', note: '目录不存在 → 空数组', args: [at('libs', 'nope')] },

    // ── findClientExecutable ───────────────────────────────────────────────
    { kind: 'exe', note: '名字含客户端名的优先，卸载器/安装器被排除', args: [at('client')] },
    { kind: 'exe', note: '都不匹配 → 第一个 exe', args: [at('client2')] },
    { kind: 'exe', note: '只剩卸载器与安装器 → 空串', args: [at('client3')] },
    { kind: 'exe', note: '空目录 → 空串', args: [at('emptydir')] },
    { kind: 'exe', note: '目录不存在 → 空串', args: [at('nope')] },
    { kind: 'exe', note: '.app 包：只认可执行位', args: [at('Soda.app')] },
  ];
}

// ---------------------------------------------------------------------------
// 跑用例 / Run
// ---------------------------------------------------------------------------

function call(kind, args) {
  switch (kind) {
    case 'header':
      return t.buildHeaderLinePayload(args[0]);
    case 'parse':
      return t.parseHeaderLinePayload(args[0]);
    case 'device':
      return t.isUsableDeviceId(args[0]);
    case 'cache':
      return t.cacheDirFor(args[0]);
    case 'text':
      return t.normalizeText(args[0]);
    case 'scan':
      return t.findNativeModuleDir(args[0]);
    case 'files':
      return t.nativeFilesIn(args[0]).map(file => ({
        name: file.name,
        path: file.path || file.full,
        size: file.size,
      }));
    case 'exe':
      return t.findClientExecutable(args[0]);
    default:
      throw new Error(`未知用例类型 ${kind}`);
  }
}

const ROOT_PLACEHOLDER = '{{ROOT}}';

/** 递归把字符串里的 ROOT 前缀换成占位符。 */
function mask(value) {
  if (typeof value === 'string') return value.split(ROOT).join(ROOT_PLACEHOLDER);
  if (Array.isArray(value)) return value.map(mask);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value)) out[mask(key)] = mask(value[key]);
    return out;
  }
  return value;
}

function main() {
  const write = process.argv.includes('--write');
  buildTree();
  const tree = snapshotTree();

  const head = {
    kind: 'header-row',
    note: '表头：目录快照与缓存根。Rust 侧用它当 lister。',
    root: ROOT,
    cacheRoot: CACHE_ROOT,
    platform: process.platform,
    tree,
  };

  const cases = [];
  for (const spec of build()) {
    const args = spec.args === undefined ? [] : spec.args;
    // 参数也要能表达「没传这个实参」，用长度区分：`args: []` 就是零参数调用。
    const value = call(spec.kind, args);
    cases.push({
      kind: spec.kind,
      note: spec.note,
      argc: args.length,
      args: JSON.parse(JSON.stringify(args)),
      expected: JSON.parse(JSON.stringify(value === undefined ? null : value)),
    });
  }

  // 录制者的临时目录（`D:////Temp` / `/tmp`）因机器而异，全部换成 {{ROOT}}。
  // Rust 侧用同一个占位符拼虚拟路径 —— 回放不碰文件系统，路径只是字符串。
  const headOut = mask(head);
  const casesOut = cases.map(item => mask(item));

  const body = [JSON.stringify(headOut)]
    .concat(casesOut.map(item => JSON.stringify(item)))
    .join('\n')
    .concat('\n');

  if (!write) {
    let current = '';
    try {
      current = fs.readFileSync(FIXTURE, 'utf8');
    } catch (_) {
      process.stderr.write(`fixture 不存在：${FIXTURE}\n`);
      process.exit(1);
    }
    if (current === body) {
      process.stdout.write(`qishui-bridge fixture 一致（${cases.length} 条）\n`);
      return;
    }
    const a = current.split('\n');
    const b = body.split('\n');
    const index = a.findIndex((line, at) => line !== b[at]);
    process.stderr.write(
      `第 ${index + 1} 行不一致\n  fixture: ${String(a[index]).slice(0, 240)}\n  现在  : ${String(b[index]).slice(0, 240)}\n`,
    );
    process.exit(1);
  }

  fs.mkdirSync(path.dirname(FIXTURE), { recursive: true });
  fs.writeFileSync(FIXTURE, body, 'utf8');
  process.stdout.write(`写入 ${cases.length} 条用例 → ${FIXTURE}\n`);
}

main();
