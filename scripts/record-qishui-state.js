'use strict';

/**
 * `server/qishui-client-bridge.js` 宿主 IO / 状态机层的录制器。
 *
 * 这一层的难点是「它全在碰系统」：读目录、复制文件、写授权记录、拉进程、加载 .node。
 * 直接把 fs 换成假的而不改源码，办法是把源码包进 `new Function`，把所有自由变量
 * （require / process / os / Date / setTimeout / Buffer）当参数注入。
 * 源码里没有一处 `globalThis`，所以这套注入是完整的。
 *
 * 每个场景 = 一个全新的内存文件系统 + 一份注入环境 + 一串 op。回放侧照着 fixture
 * 重建同样的内存 fs，跑同样的 op 序列，逐条比 JSON。
 *
 * 输出：`crates/mineradio-core/tests/fixtures/qishui-state-cases.jsonl`
 *   - 第 1 行是表头（shape 版本号，不含用例）
 *   - 之后每行一个场景：`{note, head, ops, expected, finalFiles, calls}`
 *
 * ⚠️ 路径里有 `X:` 这种虚构盘符：内存 fs 不碰真盘，回放只做字符串比较与查表。
 *    只有 darwin / linux 场景的 `/Applications`、`/opt` 会经 `path.resolve()` 变成
 *    录制机的真实盘符 —— 同样只是字符串，不影响跨平台回放。
 */

const fs = require('fs');
const path = require('path');
const cryptoReal = require('crypto');

const ROOT = path.join(__dirname, '..');
const SRC = path.join(ROOT, 'server', 'qishui-client-bridge.js');
const OUT = path.join(
  ROOT,
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'qishui-state-cases.jsonl',
);

const SOURCE = fs.readFileSync(SRC, 'utf8');

// ── 内存文件系统 ──────────────────────────────────────────────────────────

/** 归一化：反斜杠转正斜杠、合并重复、去尾斜杠。盘符大小写保留。 */
function norm(input) {
  let text = String(input).replace(/\\/g, '/');
  text = text.replace(/\/{2,}/g, '/');
  if (text.length > 1 && text.endsWith('/')) text = text.slice(0, -1);
  return text;
}

function parentOf(key) {
  const index = key.lastIndexOf('/');
  if (index <= 0) return '';
  return key.slice(0, index);
}

function baseOf(key) {
  const index = key.lastIndexOf('/');
  return index < 0 ? key : key.slice(index + 1);
}

function byteSize(body) {
  return body.text !== undefined ? Buffer.byteLength(body.text, 'utf8') : body.size;
}

/** fixture 里的文件体：`{text}` 或 `{size}`，都带可选的 `exec`（可执行位）。 */
function normaliseBody(body) {
  const out = body.text !== undefined ? { text: body.text } : { size: body.size };
  if (body.exec) out.exec = true;
  return out;
}

/**
 * fs 的查表键：先按 `path.resolve` 解析（win32 上 `\Applications\x` 属于当前盘的根，
 * 不补盘符就对不上 `path.resolve('/Applications')` 建出来的那条），再归一化。
 */
function keyOf(target, pathModule) {
  return norm(pathModule.resolve(String(target)));
}

function enoent(target) {
  const error = new Error(`ENOENT: no such file or directory, open '${target}'`);
  error.code = 'ENOENT';
  return error;
}

/**
 * @param {{dirs: string[], files: Record<string, {text?:string,size?:number}>}} initial
 */
function createFs(initial, pathModule) {
  const resolveOne = item => norm(pathModule.resolve(String(item)));
  const dirs = new Set((initial.dirs || []).map(resolveOne));
  const files = new Map();
  for (const [target, body] of Object.entries(initial.files || {})) {
    files.set(resolveOne(target), normaliseBody(body));
  }
  const calls = [];

  const api = {
    statSync(target) {
      calls.push(['stat', keyOf(target, pathModule)]);
      const key = keyOf(target, pathModule);
      if (dirs.has(key)) {
        return { isDirectory: () => true, isFile: () => false, size: 0, mode: 0o40700 };
      }
      if (files.has(key)) {
        const body = files.get(key);
        return {
          isDirectory: () => false,
          isFile: () => true,
          size: byteSize(body),
          mode: body.exec ? 0o100755 : 0o100600,
        };
      }
      throw enoent(target);
    },
    readdirSync(target) {
      calls.push(['readdir', keyOf(target, pathModule)]);
      const key = keyOf(target, pathModule);
      if (!dirs.has(key)) throw enoent(target);
      const entries = [];
      for (const dir of dirs) {
        if (dir !== key && parentOf(dir) === key) {
          entries.push({
            name: baseOf(dir),
            isFile: () => false,
            isDirectory: () => true,
          });
        }
      }
      for (const file of files.keys()) {
        if (parentOf(file) === key) {
          entries.push({ name: baseOf(file), isFile: () => true, isDirectory: () => false });
        }
      }
      // Node 在 Windows 上按名字排序；固定下来，回放才可比。
      entries.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
      return entries;
    },
    readFileSync(target, encoding) {
      calls.push(['read', keyOf(target, pathModule)]);
      const body = files.get(keyOf(target, pathModule));
      if (!body) throw enoent(target);
      if (body.text !== undefined) return body.text;
      // 二进制在 fixture 里只有大小，没有内容；这一层从不用 utf8 读它。
      return '';
    },
    writeFileSync(target, data) {
      calls.push(['write', keyOf(target, pathModule)]);
      const key = keyOf(target, pathModule);
      if (!dirs.has(parentOf(key))) throw enoent(target);
      files.set(key, { text: String(data) });
    },
    mkdirSync(target) {
      calls.push(['mkdir', keyOf(target, pathModule)]);
      const chain = [];
      let key = keyOf(target, pathModule);
      while (key && !dirs.has(key)) {
        chain.push(key);
        key = parentOf(key);
      }
      for (const dir of chain) dirs.add(dir);
    },
    copyFileSync(from, to) {
      calls.push(['copy', keyOf(from, pathModule), keyOf(to, pathModule)]);
      const body = files.get(keyOf(from, pathModule));
      if (!body) throw enoent(from);
      if (!dirs.has(parentOf(keyOf(to, pathModule)))) throw enoent(to);
      files.set(keyOf(to, pathModule), { ...body });
    },
    chmodSync(target) {
      calls.push(['chmod', keyOf(target, pathModule)]);
      if (!files.has(keyOf(target, pathModule)) && !dirs.has(keyOf(target, pathModule))) throw enoent(target);
    },
    rmSync(target, options) {
      calls.push(['rm', keyOf(target, pathModule)]);
      const key = keyOf(target, pathModule);
      const existed = files.delete(key) || dirs.delete(key);
      if (!existed && !(options && options.force)) throw enoent(target);
    },
  };

  function snapshot() {
    const out = {};
    for (const [key, body] of [...files.entries()].sort((left, right) =>
      left[0] < right[0] ? -1 : 1,
    )) {
      out[key] = normaliseBody(body);
    }
    return out;
  }

  return { api, files, dirs, calls, snapshot };
}

// ── 注入环境 ──────────────────────────────────────────────────────────────

/**
 * 用 `new Function` 把源码包起来，注入所有自由变量。
 * @param {object} head 场景表头
 * @param {ReturnType<typeof createFs>} disk
 */
function loadBridge(head, disk) {
  // win32 用 path.win32（录制机的真实语义），其余平台用 path.posix —— 否则
  // `/Applications` 会被解析成「当前盘的根」，macOS 场景就录不成干净的 POSIX 路径。
  const pathModule = head.platform === 'win32' ? path.win32 : path.posix;
  const random = [...(head.random || [])];
  const fakeCrypto = {
    createHash: cryptoReal.createHash,
    randomInt(min, max) {
      if (!random.length) throw new Error('random sequence exhausted');
      const value = random.shift();
      if (value < min || value >= max) throw new Error(`random ${value} out of [${min}, ${max})`);
      return value;
    },
  };
  const fakeOs = { homedir: () => head.home };
  const fakeProcess = { env: head.env || {}, platform: head.platform };

  const binding = makeBinding(head);
  const fakeChild = {
    spawn(executable) {
      if (head.spawn === 'error') {
        throw Object.assign(new Error(head.spawnError || `spawn ${executable} ENOENT`), {
          code: 'ENOENT',
        });
      }
      return { once() {}, unref() {} };
    },
  };

  function fakeRequire(id) {
    switch (id) {
      case 'fs':
        return disk.api;
      case 'child_process':
        return fakeChild;
      case 'crypto':
        return fakeCrypto;
      case 'os':
        return fakeOs;
      case 'path':
        return pathModule;
      default:
        break;
    }
    if (/\.node$/i.test(id)) {
      if (head.binding === 'load_failed') {
        throw new Error(head.bindingError || `dlopen failed: ${id}`);
      }
      return binding;
    }
    return require(id);
  }

  const moduleObject = { exports: {} };
  const factory = new Function(
    'require',
    'module',
    'exports',
    '__dirname',
    'process',
    'Buffer',
    'setTimeout',
    'Date',
    SOURCE,
  );
  factory(
    fakeRequire,
    moduleObject,
    moduleObject.exports,
    path.dirname(SRC),
    fakeProcess,
    Buffer,
    // launchClient 里那个 400ms 只是「等客户端起来」的假等待，立即兑现即可。
    fn => fn(),
    { now: () => head.now },
  );
  return moduleObject.exports;
}

function makeBinding(head) {
  const sign = (url, payload) => {
    if (head.signMode === 'throw') throw new Error(head.signError || 'signature engine crashed');
    if (head.signMode === 'empty') return '';
    const digest = text =>
      cryptoReal.createHash('sha1').update(String(text)).digest('hex').slice(0, 12);
    // 签名值同时覆盖 URL 与请求头，证明两者都被喂给了原生模块。
    return `X-Helios: ${digest(url)}\r\nX-Medusa: ${digest(payload)}`;
  };
  const ready = {
    init(options) {
      if (head.binding === 'init_failed') {
        throw new Error(head.initError || 'init rejected device id');
      }
      if (!options || typeof options !== 'object') {
        throw new Error('init expects an object');
      }
    },
    generateHttpSignatureHeaders: sign,
  };
  if (head.binding === 'unsupported') return {};
  if (head.binding === 'callable') {
    // 有些构建的导出是一个「返回真实对象」的工厂函数，normalizeBinding 会试着调一次。
    return () => ready;
  }
  return ready;
}

// ── 场景 ──────────────────────────────────────────────────────────────────

const CACHE = 'X:\\home\\cache';
const INSTALL = 'X:\\Users\\u\\AppData\\Local\\Programs\\汽水音乐';
const NATIVE_DIR = `${INSTALL}\\resources\\native`;
const MODULE = `${NATIVE_DIR}\\bdms.node`;

/** 一轮标准的 win32 环境：装好了客户端，原生模块齐全。 */
function win32Head(overrides) {
  return {
    platform: 'win32',
    enabled: true,
    home: 'X:\\home',
    cacheRoot: CACHE,
    env: {
      LOCALAPPDATA: 'X:\\Users\\u\\AppData\\Local',
      APPDATA: 'X:\\Users\\u\\AppData\\Roaming',
      ProgramFiles: 'X:\\Program Files',
      QISHUI_NATIVE_CACHE_DIR: CACHE,
    },
    dirs: [
      'X:\\Users\\u',
      'X:\\Users\\u\\AppData',
      'X:\\Users\\u\\AppData\\Local',
      'X:\\Users\\u\\AppData\\Local\\Programs',
      INSTALL,
      `${INSTALL}\\resources`,
      NATIVE_DIR,
      'X:\\home',
      CACHE,
    ],
    files: {
      [`${INSTALL}\\汽水音乐.exe`]: { size: 4096 },
      [`${INSTALL}\\unins000.exe`]: { size: 2048 },
      [MODULE]: { size: 1048576 },
      [`${NATIVE_DIR}\\metasecml.dll`]: { size: 524288 },
    },
    random: [7, 3, 9, 1, 5, 2, 8, 4, 6, 0, 3, 7, 1, 9, 2, 5, 8, 4, 6, 0],
    now: 1750000000000,
    binding: 'ready',
    signMode: 'ok',
    spawn: 'ok',
    ...overrides,
  };
}

const AUTH_RECORD = {
  text: JSON.stringify(
    { at: 1749990000000, deviceId: '1234567890123456', clientDir: INSTALL, nativeDir: NATIVE_DIR, launched: true },
    null,
    2,
  ),
};

const scenarios = [
  {
    note: 'win32 装好 + 已授权：探测、状态、签名一条链',
    head: win32Head({ files: { ...win32Head().files, [`${CACHE}\\authorization.json`]: AUTH_RECORD } }),
    ops: [
      { op: 'roots' },
      { op: 'status' },
      { op: 'sign', args: ['https://api.qishui.com/luna/pc/track_v2?aid=386088', { Accept: 'application/json' }] },
      { op: 'sign', args: ['https://api.qishui.com/luna/pc/track_v2', { Accept: '' }] },
      { op: 'files' },
    ],
  },
  {
    note: 'win32 未安装：三种入口都给出 client_not_found',
    head: win32Head({
      dirs: ['X:\\Users\\u\\AppData\\Local\\Programs', 'X:\\home', CACHE],
      files: {},
    }),
    ops: [{ op: 'roots' }, { op: 'status' }, { op: 'authorize' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: '桥被禁用：连目录都不扫',
    head: win32Head({ enabled: false }),
    ops: [{ op: 'status' }, { op: 'authorize' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: '原生模块导出形状不支持（没有 generateHttpSignatureHeaders）',
    head: win32Head({ binding: 'unsupported' }),
    ops: [{ op: 'status' }, { op: 'authorize' }],
  },
  {
    note: '原生模块导出是工厂函数：normalizeBinding 会调一次',
    head: win32Head({ binding: 'callable' }),
    ops: [{ op: 'status' }],
  },
  {
    note: 'require 抛错：错误消息进 status.error，并被截断到 300 字符',
    head: win32Head({ binding: 'load_failed', bindingError: 'dlopen: cannot load bdms.node (126)' }),
    ops: [{ op: 'status' }],
  },
  {
    note: '目录里有 dll 但没有 bdms.node',
    head: win32Head({
      files: {
        [`${INSTALL}\\汽水音乐.exe`]: { size: 4096 },
        [`${NATIVE_DIR}\\metasecml.dll`]: { size: 524288 },
      },
    }),
    ops: [{ op: 'status' }],
  },
  {
    note: '授权记录还在，但原生模块被移走：先撞 native_module_missing，授权随之失效',
    head: win32Head({
      files: {
        ...withoutModule(win32Head().files),
        [`${CACHE}\\authorization.json`]: AUTH_RECORD,
      },
    }),
    ops: [{ op: 'status' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: '授权记录指向的 nativeDir 已消失：status.authorized=false',
    head: win32Head({
      files: {
        ...win32Head().files,
        [`${CACHE}\\authorization.json`]: {
          text: JSON.stringify(
            { at: 1749990000000, deviceId: '1234567890123456', clientDir: INSTALL, nativeDir: 'X:\\gone', launched: true },
            null,
            2,
          ),
        },
      },
    }),
    ops: [{ op: 'status' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: '首次授权：拉起客户端、写设备号与授权记录、自检签名',
    head: win32Head(),
    ops: [{ op: 'status' }, { op: 'deviceId' }, { op: 'authorize' }, { op: 'status' }, { op: 'sign', args: ['https://x/y'] }, { op: 'files' }],
  },
  {
    note: '授权时拒绝拉起客户端（options.launch=false）',
    head: win32Head(),
    ops: [{ op: 'authorize', args: [{ launch: false }] }, { op: 'files' }],
  },
  {
    note: '拉起客户端抛错：launched=false 但授权仍然成功',
    head: win32Head({ spawn: 'error', spawnError: 'spawn ENOENT' }),
    ops: [{ op: 'authorize' }, { op: 'files' }],
  },
  {
    note: '原生模块 init 拒绝设备号：授权失败，且 status 被改成 native_init_failed',
    head: win32Head({ binding: 'init_failed', initError: 'bad device id' }),
    ops: [{ op: 'authorize' }, { op: 'status' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: '签名引擎返回空串：empty_signature',
    head: win32Head({
      files: { ...win32Head().files, [`${CACHE}\\authorization.json`]: AUTH_RECORD },
      signMode: 'empty',
    }),
    ops: [{ op: 'sign', args: ['https://x/y'] }, { op: 'authorize' }],
  },
  {
    note: '签名引擎抛错：sign_failed + error，自检失败也会让 authorize 失败',
    head: win32Head({ signMode: 'throw', signError: 'engine exploded' }),
    ops: [{ op: 'authorize' }, { op: 'sign', args: ['https://x/y'] }],
  },
  {
    note: 'URL 为空 / 只有空白：missing_url，不碰任何状态',
    head: win32Head(),
    ops: [
      { op: 'sign' },
      { op: 'sign', args: [''] },
      { op: 'sign', args: ['   '] },
      { op: 'status' },
    ],
  },
  {
    note: '设备号：首选值合法则落盘；非法则读已有文件；再没有就生成 16 位数字',
    head: win32Head({ files: {} }),
    ops: [
      { op: 'deviceId' },
      { op: 'deviceId', args: ['1234567890123456'] },
      { op: 'deviceId', args: ['12'] },
      { op: 'deviceId', args: [123456789] },
      { op: 'files' },
      { op: 'reset' },
      { op: 'deviceId' },
      { op: 'files' },
    ],
  },
  {
    note: '设备号：首选值合法但文件还不存在 —— JS 的 try 被 readFileSync 打断，不补写',
    head: win32Head({ files: {} }),
    ops: [{ op: 'deviceId', args: ['1234567890123456'] }, { op: 'files' }],
  },
  {
    note: '设备号：文件里已有合法值就直接用，不再消费随机数',
    head: win32Head({ files: { [`${CACHE}\\device-id.txt`]: { text: '9988776655443322\n' } } }),
    ops: [{ op: 'deviceId' }],
  },
  {
    note: '设备号：首选值合法但文件里是别的值 → 覆盖写',
    head: win32Head({ files: { [`${CACHE}\\device-id.txt`]: { text: '1111111111111111' } } }),
    ops: [{ op: 'deviceId', args: ['2222222222222222'] }, { op: 'files' }],
  },
  {
    note: '设备号：文件内容不可用（含字母）→ 视为没有，重新生成',
    head: win32Head({ files: { [`${CACHE}\\device-id.txt`]: { text: 'abc' } } }),
    ops: [{ op: 'deviceId' }],
  },
  {
    note: '安装目录用环境变量显式覆盖，并与常规候选去重',
    head: win32Head({
      env: {
        LOCALAPPDATA: 'X:\\Users\\u\\AppData\\Local',
        APPDATA: 'X:\\Users\\u\\AppData\\Roaming',
        ProgramFiles: 'X:\\Program Files',
        QISHUI_NATIVE_CACHE_DIR: CACHE,
        QISHUI_CLIENT_DIR: INSTALL,
      },
    }),
    ops: [{ op: 'roots' }],
  },
  {
    note: '浅扫一层：LOCALAPPDATA\\Programs 下名字像客户端的目录被收进候选',
    head: win32Head({
      dirs: [
        'X:\\Users\\u\\AppData\\Local',
        'X:\\Users\\u\\AppData\\Local\\Programs',
        'X:\\Users\\u\\AppData\\Local\\Programs\\汽水音乐-2.1.0',
        'X:\\Users\\u\\AppData\\Local\\Programs\\Soda Music',
        'X:\\Users\\u\\AppData\\Local\\Programs\\Other App',
        'X:\\home',
        CACHE,
      ],
      files: {},
    }),
    ops: [{ op: 'roots' }],
  },
  {
    note: '缓存目录里已有同大小的原生库：跳过复制（只 stat 不 copy）',
    head: withStagedCopy(),
    ops: [{ op: 'status' }],
  },
  {
    note: 'reset 之后重新探测：失败缓存被清掉',
    head: win32Head({ dirs: ['X:\\home', CACHE], files: {} }),
    ops: [{ op: 'status' }, { op: 'status' }, { op: 'reset' }, { op: 'status' }],
  },
  {
    note: '撤销授权：删记录、清签名缓存；再签就走 client_not_authorized',
    head: win32Head({ files: { ...win32Head().files, [`${CACHE}\\authorization.json`]: AUTH_RECORD } }),
    ops: [{ op: 'status' }, { op: 'revoke' }, { op: 'status' }, { op: 'sign', args: ['https://x/y'] }, { op: 'files' }],
  },
  {
    note: 'macOS：/Applications 下的 .app 包与可执行位',
    head: macHead(),
    ops: [{ op: 'roots' }, { op: 'status' }],
  },
  {
    note: 'Linux：home 下的 .local/share、/opt、以及 wine 痕迹',
    head: linuxHead(),
    ops: [{ op: 'roots' }, { op: 'status' }],
  },
];

/** 把 bdms.node 从文件表里拿掉，其余保留（模块「被移走」）。 */
function withoutModule(files) {
  const out = { ...files };
  delete out[MODULE];
  return out;
}

/** 缓存目录里已经有一份同大小的原生库：stage 应该只 stat、不 copy。 */
function withStagedCopy() {
  const base = win32Head();
  const staged = `${CACHE}\\${sha12(NATIVE_DIR)}`;
  return {
    ...base,
    dirs: [...base.dirs, staged],
    files: {
      ...base.files,
      [`${staged}\\bdms.node`]: { size: 1048576 },
      [`${staged}\\metasecml.dll`]: { size: 524288 },
    },
  };
}

function sha12(text) {
  return cryptoReal.createHash('sha1').update(text).digest('hex').slice(0, 12);
}

function macHead() {
  // darwin 场景刻意用 POSIX 路径：源码里的 `/Applications` 在 win32 的 path.join 下会变成
  // `\Applications`，再经 path.resolve 补上录制机的盘符 —— 那既不是 macOS 的样子，
  // 回放侧也没法在不碰真盘的前提下复现。注入 path.posix 之后两边都是干净的正斜杠。
  const apps = '/Applications';
  const bundle = `${apps}/汽水音乐.app`;
  return {
    platform: 'darwin',
    enabled: true,
    home: '/Users/u',
    cacheRoot: '/Users/u/Library/Caches/mineradio/qishui-native',
    env: { QISHUI_NATIVE_CACHE_DIR: '/Users/u/Library/Caches/mineradio/qishui-native' },
    dirs: [
      apps,
      bundle,
      `${bundle}/Contents`,
      `${bundle}/Contents/MacOS`,
      '/Users/u',
      '/Users/u/Applications',
      '/Users/u/Library',
      '/Users/u/Library/Caches',
      '/Users/u/Library/Caches/mineradio',
      '/Users/u/Library/Caches/mineradio/qishui-native',
    ],
    files: {
      [`${bundle}/Contents/MacOS/汽水音乐`]: { size: 8192, exec: true },
      [`${bundle}/Contents/MacOS/bdms.node`]: { size: 1048576 },
    },
    random: [5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5],
    now: 1750000000000,
    binding: 'ready',
    signMode: 'ok',
    spawn: 'ok',
  };
}

function linuxHead() {
  const home = '/home/u';
  const cache = `${home}/cache`;
  const wineUser = `${home}/.wine/drive_c/users/steamuser`;
  const winePrograms = `${wineUser}/AppData/Local/Programs`;
  const wineInstall = `${winePrograms}/汽水音乐`;
  const local = `${home}/.local/share/SodaMusic`;
  return {
    platform: 'linux',
    enabled: true,
    home,
    cacheRoot: cache,
    env: { QISHUI_NATIVE_CACHE_DIR: cache },
    dirs: [
      home,
      `${home}/.local`,
      `${home}/.local/share`,
      local,
      `${local}/native`,
      `${home}/Applications`,
      '/opt',
      '/opt/汽水音乐',
      `${home}/.wine`,
      `${home}/.wine/drive_c`,
      `${home}/.wine/drive_c/users`,
      wineUser,
      winePrograms,
      wineInstall,
      cache,
    ],
    files: {
      [`${local}/native/bdms.node`]: { size: 1048576 },
      [`${wineInstall}/bdms.node`]: { size: 2097152 },
      [`${wineInstall}/汽水音乐.exe`]: { size: 4096 },
    },
    random: [9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9],
    now: 1750000000000,
    binding: 'ready',
    signMode: 'ok',
    spawn: 'ok',
  };
}

// ── 执行 ──────────────────────────────────────────────────────────────────

async function runScenario(scenario) {
  // fixture 里的路径一律写成 `path.resolve()` 的结果：源码里每一条候选路径都要过
  // `existingDirectory`，落进结果集的是 resolve 之后的形式。写成原始串会让回放侧
  // 拼出的路径与 JS 不一致（sha1 进缓存目录名，差一个分隔符就换目录）。
  // 真正的总开关是 `process.env.QISHUI_CLIENT_BRIDGE !== '0'`，`enabled: false` 是写法糖。
  const env = { ...(scenario.head.env || {}) };
  if (scenario.head.enabled === false) env.QISHUI_CLIENT_BRIDGE = '0';
  delete scenario.head.enabled;
  const pathModule = scenario.head.platform === 'win32' ? path.win32 : path.posix;
  const head = {
    ...scenario.head,
    env,
    dirs: scenario.head.dirs.map(item => pathModule.resolve(item)),
    files: Object.fromEntries(
      Object.entries(scenario.head.files).map(([target, body]) => [
        pathModule.resolve(target),
        body,
      ]),
    ),
  };
  const disk = createFs({ dirs: head.dirs, files: head.files }, pathModule);
  const api = loadBridge(head, disk);
  const expected = [];

  for (const op of scenario.ops) {
    const args = op.args || [];
    switch (op.op) {
      case 'roots':
        expected.push(api._test.candidateClientRoots());
        break;
      case 'status':
        expected.push(api.getQishuiClientBridgeStatus());
        break;
      case 'deviceId':
        expected.push(api.getQishuiClientDeviceId(...args));
        break;
      case 'authorize':
        expected.push(await api.authorizeQishuiClientBridge(...args));
        break;
      case 'revoke':
        expected.push(api.revokeQishuiClientAuthorization());
        break;
      case 'sign':
        expected.push(api.signQishuiClientRequest(...args));
        break;
      case 'reset':
        api.resetQishuiClientBridge();
        expected.push(null);
        break;
      case 'files':
        expected.push(disk.snapshot());
        break;
      default:
        throw new Error(`未知 op ${op.op}`);
    }
  }

  return {
    note: scenario.note,
    head,
    ops: scenario.ops,
    expected,
    finalFiles: disk.snapshot(),
  };
}

async function main() {
  const write = process.argv.includes('--write');
  // 表头刻意不含时间戳与运行平台：`--check` 要能在 CI 上逐字节比。
  const lines = [
    JSON.stringify({
      shape: 'qishui-state/1',
      note: '由 scripts/record-qishui-state.js 生成；不要手改',
    }),
  ];
  for (const scenario of scenarios) {
    lines.push(JSON.stringify(await runScenario(scenario)));
    process.stderr.write(`  ${scenario.note}\n`);
  }
  const body = lines.join('\n') + '\n';

  if (!write) {
    let current = '';
    try {
      current = fs.readFileSync(OUT, 'utf8');
    } catch (_) {
      process.stderr.write(`fixture 不存在：${OUT}\n`);
      process.exit(1);
    }
    if (current === body) {
      process.stdout.write(`qishui-state fixture 一致（${scenarios.length} 个场景）\n`);
      return;
    }
    const before = current.split('\n');
    const after = body.split('\n');
    const index = before.findIndex((line, at) => line !== after[at]);
    process.stderr.write(
      `第 ${index + 1} 行不一致\n  fixture: ${String(before[index]).slice(0, 240)}\n  现在  : ${String(after[index]).slice(0, 240)}\n`,
    );
    process.exit(1);
  }

  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, body, 'utf8');
  process.stdout.write(`写入 ${scenarios.length} 个场景 → ${OUT}\n`);
}

main().catch(error => {
  process.stderr.write(`${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
