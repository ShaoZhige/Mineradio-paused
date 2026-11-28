'use strict';

// 录制 server/dj-worker.js 的**协议层**，产出 Rust 回放用例。
//
//   node scripts/record-dj-worker.js           # 打印到 stdout
//   node scripts/record-dj-worker.js --write   # 写入 crates/mineradio-core/tests/fixtures/dj-worker-cases.jsonl
//   node scripts/record-dj-worker.js --check   # 比对，不一致非零退出（CI 用）
//
// 只录**进程内可观测的部分**：消息解析、fn 名映射、URL 校验、opts 归一、错误文案、
// 串行链的回复顺序。utilityProcess 的 fork / exit / kill 在 Rust 侧没有对应物
// （Tauri 直接用 tokio 任务），那部分不录，见 docs/REWRITE-PLAN.md 第十三刀。
//
// 两处必须靠桩才能录：
//   1. `startWorker()` 只认 `process.parentPort`，这里挂一个假 port，投递时按
//      `{ data: msg }` 的形状喂进去 —— 与 Electron 的 MessageEvent 一致。
//   2. 它内部的 `loadAnalyzer()` 是直接 `require('./dj-analyzer')`，会真的发 HTTP，
//      所以接管 Module._load，把 `./dj-analyzer` 换成可编程的假实现。
//      **只换这一个模块**，dj-worker 自己的校验 / 队列 / reply 包装全是真代码在跑。

const Module = require('module');
const fs = require('fs');
const path = require('path');

const OUT = path.join(__dirname, '..', 'crates', 'mineradio-core', 'tests', 'fixtures', 'dj-worker-cases.jsonl');

// ---------- 假 analyzer ----------

// behavior 按调用序消费，每条描述一次 analyze 调用的行为：
//   { value }        正常返回
//   { error }        抛 Error(error)
//   { throwRaw }     throw 一个非 Error 值（字符串/数字/对象/null）
//   { delayMs }      先等这么久再返回（用来制造完成顺序与投递顺序相反）
function createFakeAnalyzer(behavior) {
  const queue = behavior.slice();
  const calls = [];
  function next(fnName, audioUrl, opts) {
    calls.push({ fn: fnName, url: audioUrl === undefined ? null : audioUrl, opts: opts === undefined ? null : opts, optsType: Array.isArray(opts) ? 'array' : typeof opts });
    const step = queue.length ? queue.shift() : { value: { empty: true } };
    const wait = step.delayMs || 0;
    return new Promise(function (resolve, reject) {
      setTimeout(function () {
        if ('error' in step) return reject(new Error(step.error));
        if ('throwRaw' in step) return reject(step.throwRaw);
        resolve('value' in step ? step.value : null);
      }, wait);
    });
  }
  return {
    calls,
    api: {
      analyzePodcastDjStream: (audioUrl, opts) => next('analyzePodcastDjStream', audioUrl, opts),
      analyzePodcastDjIntro: (audioUrl, opts) => next('analyzePodcastDjIntro', audioUrl, opts),
    },
  };
}

// ---------- Module._load 接管 ----------

const HOLDER = { current: null };
const origLoad = Module._load;
Module._load = function (request, parent, isMain) {
  const fromWorker = parent && parent.filename && /[\\/]dj-worker\.js$/.test(parent.filename);
  if (fromWorker && request === './dj-analyzer') return HOLDER.current;
  return origLoad.call(this, request, parent, isMain);
};

// 录制期间不能让模块自己启动监听（被 require 时 parentPort 必须不存在）。
const savedParentPort = process.parentPort;
delete process.parentPort;
const dj = require('../server/dj-worker');

// ---------- 两条路径 ----------

async function taskCase(note, msg, behavior) {
  const fake = createFakeAnalyzer(behavior || [{ value: { beats: [] } }]);
  const base = { fn: 'runAnalyzeTask', note, msg, behavior: behavior || [{ value: { beats: [] } }] };
  try {
    const result = await dj.runAnalyzeTask(msg, fake.api);
    return Object.assign(base, { result, calls: fake.calls });
  } catch (err) {
    return Object.assign(base, { error: (err && err.message) || String(err), calls: fake.calls });
  }
}

// 串行链：投一批消息进假 port，收集全部 reply（附带投递顺序与完成顺序的对照）。
async function workerCase(note, msgs, behavior, opts) {
  opts = opts || {};
  const fake = createFakeAnalyzer(behavior);
  HOLDER.current = fake.api;
  const replies = [];
  const throwList = (opts.throwAt || []).slice();
  let sent = 0;
  const port = {
    listeners: [],
    on(event, cb) { if (event === 'message') this.listeners.push(cb); },
    postMessage(msg) {
      // 按「第几次投递」判定，不能用 replies.length —— 抛掉的那次不 push，
      // 计数就不动了，会让后面每一条都跟着抛。
      const index = sent++;
      if (throwList.includes(index)) throw new Error('parent gone');
      replies.push(msg);
    },
  };
  process.parentPort = port;
  const started = dj.startWorker();
  msgs.forEach((msg) => port.listeners.forEach((cb) => cb({ data: msg })));
  const deadline = Date.now() + 8000;
  while (sent < msgs.length && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 4));
  }
  delete process.parentPort;
  // calls 的顺序就是「真正开始的顺序」；replies 的顺序是「回复的顺序」。
  // 串行时两者一致；并行时会相反 —— 这正是要钉住的。
  return {
    fn: 'startWorker',
    note,
    msgs,
    behavior,
    throwAt: opts.throwAt || [],
    started,
    calls: fake.calls,
    replies,
  };
}

// ---------- 用例 ----------

const URL_OK = 'https://example.test/podcast.mp3';

async function build() {
  const lines = [];

  // ---- 正常路径：fn 映射与参数透传 ----
  lines.push(await taskCase('stream → analyzePodcastDjStream，opts 原样透传', {
    id: 7,
    fn: 'stream',
    audioUrl: URL_OK,
    opts: { durationSec: 600, userAgent: 'UA/1' },
  }, [{ value: { partial: false, beats: [{ time: 1.5 }] } }]));

  lines.push(await taskCase('intro → analyzePodcastDjIntro', {
    id: 8,
    fn: 'intro',
    audioUrl: 'http://cdn.example.test/x.mp3',
    opts: { introSec: 120 },
  }, [{ value: { partial: true } }]));

  lines.push(await taskCase('大写协议头 HTTP:// 也认（正则带 i 标志）', {
    id: 9,
    fn: 'stream',
    audioUrl: 'HTTP://EXAMPLE.TEST/A.MP3',
  }, [{ value: { ok: 1 } }]));

  // ---- opts 归一：只有 null/非 object 才换成 {} ----
  lines.push(await taskCase('opts 缺失 → {}', { id: 10, fn: 'stream', audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('opts 是 null → {}（null 是 falsy）', { id: 11, fn: 'stream', audioUrl: URL_OK, opts: null }, [{ value: {} }]));
  lines.push(await taskCase('opts 是字符串 → {}', { id: 12, fn: 'stream', audioUrl: URL_OK, opts: 'x' }, [{ value: {} }]));
  lines.push(await taskCase('opts 是数组 → 原样（typeof [] 是 object，truthy）', { id: 13, fn: 'stream', audioUrl: URL_OK, opts: [1, 2] }, [{ value: {} }]));
  lines.push(await taskCase('opts 是数字 0 → {}（0 是 falsy，虽然 typeof 是 number）', { id: 14, fn: 'stream', audioUrl: URL_OK, opts: 0 }, [{ value: {} }]));

  // ---- fn 名不认 ----
  lines.push(await taskCase('fn 是未知字符串', { id: 15, fn: 'range', audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('fn 是 null', { id: 16, fn: null, audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('fn 键缺失（undefined）', { id: 17, audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('msg 是 null：连 fn 都取不到，id 也是 null', null, [{ value: {} }]));
  lines.push(await taskCase('fn 是数字 1', { id: 18, fn: 1, audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase(
    'fn 与 URL 同时非法：先报 fn（顺序错了这条会红）',
    { id: 23, fn: 'nope', audioUrl: 'ftp://x/y.mp3' },
    [{ value: {} }],
  ));

  // ---- URL 校验 ----
  lines.push(await taskCase('audioUrl 缺失', { id: 19, fn: 'stream' }, [{ value: {} }]));
  lines.push(await taskCase('audioUrl 是 ftp://', { id: 20, fn: 'stream', audioUrl: 'ftp://x/y.mp3' }, [{ value: {} }]));
  lines.push(await taskCase('audioUrl 是空串', { id: 21, fn: 'stream', audioUrl: '' }, [{ value: {} }]));
  lines.push(await taskCase('audioUrl 是 https 前缀但不是 URL（https:// 就够，不解析）', {
    id: 22, fn: 'stream', audioUrl: 'https://',
  }, [{ value: { loose: true } }]));

  // ---- id 回传的各种边角 ----
  lines.push(await taskCase('id 是 0（falsy 但 msg 本身 truthy）', { id: 0, fn: 'stream', audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('id 是空串', { id: '', fn: 'stream', audioUrl: URL_OK }, [{ value: {} }]));
  lines.push(await taskCase('id 是对象', { id: { seq: 1 }, fn: 'stream', audioUrl: URL_OK }, [{ value: {} }]));

  // ---- 抛错的四种形态 ----
  lines.push(await taskCase('analyzer 抛 Error', { id: 30, fn: 'stream', audioUrl: URL_OK }, [{ error: 'boom' }]));
  lines.push(await taskCase('analyzer 抛字符串：走 String(err)', { id: 31, fn: 'stream', audioUrl: URL_OK }, [{ throwRaw: 'raw-boom' }]));
  lines.push(await taskCase('analyzer 抛对象：String({}) 是 [object Object]', { id: 32, fn: 'stream', audioUrl: URL_OK }, [{ throwRaw: { code: 1 } }]));
  lines.push(await taskCase('analyzer 抛 42', { id: 33, fn: 'stream', audioUrl: URL_OK }, [{ throwRaw: 42 }]));
  lines.push(await taskCase('analyzer 抛 null', { id: 34, fn: 'stream', audioUrl: URL_OK }, [{ throwRaw: null }]));

  // ---- startWorker：串行链 ----
  lines.push(await workerCase(
    '三条依次跑完，reply 顺序 = 投递顺序',
    [
      { id: 1, fn: 'stream', audioUrl: URL_OK },
      { id: 2, fn: 'intro', audioUrl: URL_OK },
      { id: 3, fn: 'stream', audioUrl: URL_OK },
    ],
    [{ value: { n: 1 } }, { value: { n: 2 } }, { value: { n: 3 } }],
  ));

  // 第一条慢 40ms，后两条立刻返回。若并行，reply 会倒序；串行则仍是 1,2,3。
  lines.push(await workerCase(
    '第一条慢 40ms：串行下 reply 仍是投递顺序（并行会倒序）',
    [
      { id: 1, fn: 'stream', audioUrl: URL_OK },
      { id: 2, fn: 'stream', audioUrl: URL_OK },
      { id: 3, fn: 'stream', audioUrl: URL_OK },
    ],
    [{ value: { n: 1 }, delayMs: 40 }, { value: { n: 2 }, delayMs: 0 }, { value: { n: 3 }, delayMs: 0 }],
  ));

  lines.push(await workerCase(
    '中间一条抛错：变成 ok:false，后面的照跑',
    [
      { id: 1, fn: 'stream', audioUrl: URL_OK },
      { id: 2, fn: 'evil', audioUrl: URL_OK },
      { id: 3, fn: 'intro', audioUrl: URL_OK },
    ],
    [{ value: { n: 1 } }, { value: { unreachable: true } }, { value: { n: 3 } }],
  ));

  lines.push(await workerCase(
    '两条非法 URL：不进 analyzer，直接 ok:false',
    [
      { id: 1, fn: 'stream', audioUrl: 'ftp://x/y' },
      { id: 2, fn: 'stream', audioUrl: '' },
    ],
    [],
  ));

  lines.push(await workerCase(
    'postMessage 抛错的那条被吞掉，其余照常回复',
    [
      { id: 1, fn: 'stream', audioUrl: URL_OK },
      { id: 2, fn: 'stream', audioUrl: URL_OK },
      { id: 3, fn: 'stream', audioUrl: URL_OK },
    ],
    [{ value: { n: 1 } }, { value: { n: 2 } }, { value: { n: 3 } }],
    { throwAt: [1] },
  ));

  lines.push(await workerCase(
    'msg 是 null 投进来：id 为 null、错误是 Unknown analyze fn: null',
    [null],
    [],
  ));

  return lines;
}

// ---------- CLI ----------

async function main() {
  const lines = await build();
  const body = lines.map((line) => JSON.stringify(line)).join('\n') + '\n';
  process.parentPort = savedParentPort;
  if (process.argv.includes('--write')) {
    fs.mkdirSync(path.dirname(OUT), { recursive: true });
    fs.writeFileSync(OUT, body, 'utf8');
    console.log('已写入 ' + lines.length + ' 条 → ' + OUT + '（' + (body.length / 1024).toFixed(1) + ' KB）');
    return;
  }
  if (process.argv.includes('--check')) {
    let current = '';
    try {
      current = fs.readFileSync(OUT, 'utf8');
    } catch (_) {
      current = '';
    }
    if (current === body) {
      console.log('dj-worker fixture 与当前实现一致（' + lines.length + ' 条）');
      return;
    }
    const old = current.trim().split('\n').filter(Boolean);
    console.error('dj-worker fixture 已过期：文件 ' + old.length + ' 条，实际 ' + lines.length + ' 条');
    for (let i = 0; i < Math.max(old.length, lines.length); i++) {
      if (old[i] !== JSON.stringify(lines[i])) {
        console.error('首个差异在第 ' + (i + 1) + ' 条：');
        console.error('  文件 ' + String(old[i]).slice(0, 300));
        console.error('  实际 ' + JSON.stringify(lines[i]).slice(0, 300));
        break;
      }
    }
    process.exitCode = 1;
    return;
  }
  process.stdout.write(body);
}

main().catch((err) => {
  console.error(err && err.stack ? err.stack : err);
  process.exitCode = 1;
});
