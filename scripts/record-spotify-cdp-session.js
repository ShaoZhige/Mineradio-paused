'use strict';

// `createSpotifyCdp` 编排层的录制器：把虚拟时钟、脚本会话、日志、nonce 全部换掉，
// 让 `readState` / `command` / `playTrack` 在没有 Spotify 客户端的情况下跑完整条路径，
// 再逐步记下「第几步问了谁、等了多久、返回什么」。
//
// 用法：
//   node scripts/record-spotify-cdp-session.js --write   # 重新生成 fixture
//   node scripts/record-spotify-cdp-session.js --check    # 复跑并与 fixture 比对（CI 用）
//
// fixture 第一行是表达式池（去重后的注入源码），后续每行一条用例。
// 池化是必须的：`STATE_EXPRESSION` 两 KB 一段，一条点播用例会问它二十次。

const fs = require('node:fs');
const path = require('node:path');

const { createSpotifyCdp } = require('../server/spotify-cdp');

const FIXTURE = path.join(
  __dirname,
  '..',
  'crates',
  'mineradio-core',
  'tests',
  'fixtures',
  'spotify-cdp-session-cases.jsonl',
);

// 虚拟时钟的起点。选一个「整秒」的值，elapsedMs 之类的差值读起来直观。
const BASE_MS = 1700000000000;

// ── 表达式识别 ──────────────────────────────────────────────────────────
// 编排层只关心「这一步调的是哪一种表达式」，具体字节由 `spotifycdp:check` 那 62 条钉。
// 但这里仍然把整段源码存进池里 —— 顺手把「编排里用的是不是最新那段」也钉住。

function kindOf(expression) {
  const text = String(expression);
  if (text.startsWith('(function (NONCE) {')) return 'inject';
  if (text.includes('switch (p.name)')) return 'command';
  if (text.includes('candidates.push')) return 'pick';
  if (text.includes('now-playing-widget-v2') && text.includes('playButton')) return 'state';
  if (text.includes('ok: !!document.querySelector')) return 'ready';
  if (text.includes('getBoundingClientRect')) return 'searchBox';
  if (text.includes('window.__MR__.')) return 'bridge';
  return 'raw';
}

// 桥调用的四个方法。表达式里先出现 `typeof window.__MR__.cmd !== "function"`（不带括号），
// 所以必须要求方法名后面紧跟 `(`。
function bridgeMethod(expression) {
  const matched = /window\.__MR__\.(read|cmd|play|volume)\(/.exec(String(expression));
  return matched ? matched[1] : '';
}

// ── 世界（可编程的假客户端）────────────────────────────────────────────

function makeWorld(plan, calls) {
  plan = plan || {};
  let virtualNow = BASE_MS;
  const sleeps = [];
  const logs = [];
  const nonces = [];
  const sessions = [];
  const exprPool = [];
  const exprIndex = new Map();
  let nonceCursor = 0;

  const noteExpr = expression => {
    const key = String(expression);
    if (!exprIndex.has(key)) {
      exprIndex.set(key, exprPool.length);
      exprPool.push(key);
    }
    return exprIndex.get(key);
  };

  // 虚拟时钟：时间只在 sleep() 与用例显式 advance() 时前进。
  // 不记「读了几次时钟」—— 编排层里 `Date.now()` 有二十几处，按次对齐既脆又没多少收益；
  // 真正有语义的是「等了多久」，那由 sleeps 顺序钉住。
  const now = () => virtualNow;

  const io = {
    now,
    sleep: async ms => {
      const value = Math.max(0, ms);
      sleeps.push(value);
      virtualNow += value;
    },
    log: (event, fields) => {
      logs.push({ event, fields: fields || {} });
    },
    nonce: () => {
      const value =
        (plan.nonces && plan.nonces[nonceCursor]) || '0'.repeat(31) + String(nonceCursor + 1);
      nonceCursor += 1;
      nonces.push(value);
      return value;
    },
    openSession: async (port, timeoutMs) => {
      if (plan.onOpen) {
        const failure = plan.onOpen({ port, timeoutMs, index: sessions.length });
        if (failure) throw failure instanceof Error ? failure : new Error(String(failure));
      }
      const session = { port, timeoutMs, steps: [] };
      sessions.push(session);
      return {
        send: async (method, params) => {
          const answer = plan.onSend
            ? plan.onSend({ method, params: params || {}, session, index: session.steps.length })
            : {};
          const result = answer === undefined ? {} : answer;
          session.steps.push({ kind: 'send', method, params: params || {}, result });
          return result;
        },
        evaluate: async expression => {
          const kind = kindOf(expression);
          let outcome;
          if (plan.onEval) {
            // 用例既可以 `return new Error(...)` 也可以直接 `throw`。后者如果不接住，
            // 这一步就不会进 fixture —— 回放时 Rust 侧会撞上「该是求值，实际是 close」。
            try {
              outcome = plan.onEval({
                kind,
                method: bridgeMethod(expression),
                expression,
                session,
                index: session.steps.length,
                sessions: sessions.length,
              });
            } catch (thrown) {
              outcome = thrown instanceof Error ? thrown : new Error(String(thrown));
            }
          } else {
            outcome = { ok: true };
          }
          if (outcome instanceof Error) {
            session.steps.push({ kind: 'eval', expr: noteExpr(expression), throws: outcome.message });
            throw outcome;
          }
          session.steps.push({ kind: 'eval', expr: noteExpr(expression), result: outcome });
          return outcome;
        },
        close: () => {
          session.steps.push({ kind: 'close' });
        },
      };
    },
  };

  // 用例在两次调用之间推进时间。记成一次 `@advance` 调用，回放时按同位置推进虚拟时钟。
  const advance = ms => {
    const value = Math.max(0, ms);
    calls.push({ m: '@advance', args: [value] });
    virtualNow += value;
  };

  // `cdp.port` 是 getter，Proxy 拦不到，也不该算成方法调用。要断言端口就在这里显式记一笔。
  const portOf = cdp => {
    calls.push({ m: '@port', args: [] });
    return cdp.port;
  };

  return {
    io,
    advance,
    portOf,
    exprPool,
    dump: () => ({ sleeps, logs, nonces, sessions }),
  };
}

// ── 用例素材 ────────────────────────────────────────────────────────────

const TARGET = {
  uri: 'spotify:track:0VjIjW4GlUZAMYd2vXMi3b',
  title: '晴天',
  artist: '周杰伦',
  durationMs: 269000,
  positionMs: 1000,
  isPlaying: true,
  isBuffering: false,
  volume: 70,
  hasProgress: true,
  source: 'api',
};

const OTHER = Object.assign({}, TARGET, {
  uri: 'spotify:track:other',
  title: '夜曲',
  artist: '周杰伦',
});

// 桥 `read` 的返回：`{ ok: true, state }`
const apiState = state => () => ({ ok: true, state: Object.assign({}, state) });

// DOM 版状态（STATE_EXPRESSION 的返回）
const domState = (state, extra) =>
  Object.assign(
    {
      label: '',
      title: state.title,
      artist: state.artist,
      playButton: state.isPlaying ? '暂停' : '播放',
      isPlaying: state.isPlaying,
      positionMs: state.positionMs,
      durationMs: state.durationMs,
      volume: state.volume,
      hasProgress: true,
    },
    extra || {},
  );

const bridgeRead = (state, extra) =>
  Object.assign({ ok: true }, { state: Object.assign({}, state) }, extra || {});

// ── 用例 ────────────────────────────────────────────────────────────────

const cases = [];
const add = (note, run, plan, extra) => {
  cases.push(Object.assign({ note, run, plan: plan || {} }, extra || {}));
};

// ---------- readState ----------

add(
  'readState：700ms 内第二次读走缓存，不再开会话',
  async cdp => {
    const first = await cdp.readState(true);
    const second = await cdp.readState();
    return [first, second];
  },
  { onEval: apiState(TARGET) },
);

add(
  'readState：越过 700ms 缓存失效，重新读',
  async (cdp, world) => {
    const first = await cdp.readState(true);
    world.advance(800);
    const second = await cdp.readState();
    return [first, second];
  },
  { onEval: apiState(TARGET) },
);

add(
  'readState：force 为真时无视缓存',
  async cdp => {
    const first = await cdp.readState(true);
    const second = await cdp.readState(true);
    return [first, second];
  },
  { onEval: apiState(TARGET) },
);

add(
  'readState：桥不可用，退回 DOM 读',
  async cdp => cdp.readState(true),
  {
    onEval: ({ kind }) => {
      if (kind === 'bridge') return new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      return domState(TARGET);
    },
  },
);

add(
  'readState：桥返回 NO_BRIDGE 时先重注入一次再读',
  async cdp => cdp.readState(true),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'inject') return { ok: true, mode: 'api', cached: false, ready: true };
      if (kind === 'bridge' && method === 'read') {
        // 第一次 NO_BRIDGE，注入后再读就必须成功 —— 计数器由本用例自己维护。
        if (!responded) {
          responded = true;
          return { ok: false, error: 'NO_BRIDGE' };
        }
        return bridgeRead(TARGET);
      }
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

// 上面那条用到的状态位，放在模块级（用例串行执行，不会互相踩）。
let responded = false;

add(
  'readState：桥与 DOM 都拿到空壳（客户端还在启动）+ 缓存不足 10s → stale',
  async (cdp, world) => {
    const first = await cdp.readState(true);
    world.advance(1000);
    const second = await cdp.readState(true);
    return [first, second];
  },
  {
    onEval: ({ kind }) => {
      if (kind === 'bridge') throw new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      // 第一次给真数据，第二次给空壳。
      if (!bootingOnce) {
        bootingOnce = true;
        return domState(TARGET);
      }
      return { label: '', title: '', artist: '', playButton: '', isPlaying: false, positionMs: 0, durationMs: 0, volume: 0, hasProgress: false };
    },
  },
);

let bootingOnce = false;

add(
  'readState：两条通道都失败且没有缓存 → ok:false',
  async cdp => cdp.readState(true),
  {
    onEval: () => new Error('SPOTIFY_CDP_WS_ERROR'),
    onOpen: () => null,
  },
);

add(
  'readState：两条通道都失败，缓存已过 10s → 不再给旧状态',
  async (cdp, world) => {
    const first = await cdp.readState(true);
    world.advance(11000);
    const second = await cdp.readState(true);
    return [first, second];
  },
  {
    onEval: ({ kind }) => {
      if (!staleAfter) {
        staleAfter = true;
        return kind === 'bridge' ? bridgeRead(TARGET) : domState(TARGET);
      }
      throw new Error('SPOTIFY_CDP_WS_CLOSED');
    },
  },
);

let staleAfter = false;

add(
  'readState：先记一次 channel-miss，恢复后补一条 channel-ok',
  async (cdp, world) => {
    const miss = await cdp.readState(true);
    world.advance(20000);
    const back = await cdp.readState(true);
    return [miss, back];
  },
  {
    onEval: ({ kind }) => {
      if (!recovered) return new Error('SPOTIFY_CDP_WS_ERROR');
      return kind === 'bridge' ? bridgeRead(TARGET) : domState(TARGET);
    },
  },
);

let recovered = false;

// ---------- command ----------

add(
  'command：桥直接执行成功',
  async cdp => cdp.command('Pause', {}),
  { onEval: () => ({ ok: true }) },
);

add(
  'command：桥返回 NO_BRIDGE → 重注入 → 重试成功',
  async cdp => cdp.command('NextSong'),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'inject') return { ok: true, mode: 'api', cached: false, ready: true };
      if (kind === 'bridge' && method === 'cmd') {
        if (!cmdRetried) {
          cmdRetried = true;
          return { ok: false, error: 'NO_BRIDGE' };
        }
        return { ok: true };
      }
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

let cmdRetried = false;

add(
  'command：桥抛错，退回 DOM 点击',
  async cdp => cdp.command('Seek', { position: 61000 }),
  {
    onEval: ({ kind }) => {
      if (kind === 'bridge') throw new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      return { ok: true };
    },
  },
);

add(
  'command：两条通道都不行 → ok:false 且记一次 command-failed',
  async cdp => cdp.command('SetVolume', { level: 0.4 }),
  {
    onEval: ({ kind }) => {
      if (kind === 'bridge') throw new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      return { ok: false, error: 'unsupported command' };
    },
  },
);

add(
  'command：同一条命令连续失败两次，日志只记一条',
  async cdp => {
    const first = await cdp.command('Pause');
    const second = await cdp.command('Pause');
    return [first, second];
  },
  {
    onEval: () => {
      throw new Error('SPOTIFY_CDP_WS_ERROR');
    },
  },
);

add(
  'command：桥与 DOM 都拒绝，错误文案取 DOM 侧',
  async cdp => cdp.command('TogglePlay'),
  {
    onEval: ({ kind }) => {
      if (kind === 'bridge') return { ok: false, error: 'E_TOKEN' };
      return { ok: false, error: 'DOM_REJECTED' };
    },
  },
);

// ---------- playTrack ----------

add(
  'playTrack：既没有曲名也没有 URI → NO_TITLE',
  async cdp => cdp.playTrack({}),
  {},
);

add(
  'playTrack：页面一直没起来 → PAGE_NOT_READY',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦' }),
  { onEval: () => ({ ok: false }) },
);

add(
  'playTrack：客户端本来就在放这一首 → already，不再搜索',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦', uri: TARGET.uri }),
  {
    onEval: ({ kind }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge') return bridgeRead(TARGET);
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：已经在放但是暂停状态 → 补发一次 Play',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦', uri: TARGET.uri }),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge' && method === 'read') {
        return bridgeRead(Object.assign({}, TARGET, { isPlaying: false }));
      }
      if (kind === 'bridge' && method === 'cmd') return { ok: true };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：有 URI 时精确点播，轮询确认后成功',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦', uri: TARGET.uri }),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge' && method === 'read') {
        // 第一次读到的是别的歌，之后读到目标曲目。
        if (!confirmCounted) {
          confirmCounted = true;
          return bridgeRead(OTHER);
        }
        return bridgeRead(TARGET);
      }
      if (kind === 'bridge' && method === 'play') return { ok: true, uri: TARGET.uri };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

let confirmCounted = false;

add(
  'playTrack：fast 模式下桥接受点播就返回 pending，不等确认',
  async cdp => {
    const warm = await cdp.readState(true);
    const played = await cdp.playTrack({
      title: '晴天',
      artist: '周杰伦',
      uri: TARGET.uri,
      fast: true,
    });
    return [warm, played];
  },
  {
    onEval: ({ kind, method }) => {
      if (kind === 'bridge' && method === 'read') return bridgeRead(OTHER);
      if (kind === 'bridge' && method === 'play') return { ok: true, uri: TARGET.uri };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：URI 点播被拒，退回 DOM 搜索点击',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦', uri: TARGET.uri }),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge' && method === 'read') return bridgeRead(OTHER);
      if (kind === 'bridge' && method === 'play') return { ok: false, error: 'PLAY_FAILED' };
      if (kind === 'searchBox') return { ok: true, x: 240, y: 96 };
      if (kind === 'pick') return { ok: true, label: '播放“晴天”', row: '晴天 周杰伦', count: 3 };
      if (kind === 'state') return domState(TARGET);
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：DOM 搜索框一直没出现 → 点播失败',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦' }),
  {
    onEval: ({ kind }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge') throw new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      if (kind === 'state') return { label: '', title: '', artist: '', playButton: '', isPlaying: false, positionMs: 0, durationMs: 0, volume: 0, hasProgress: false };
      if (kind === 'searchBox') return { ok: false };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：DOM 搜不到结果 → SEARCH_NO_RESULT',
  async cdp => cdp.playTrack({ title: '不存在的歌', artist: '无名' }),
  {
    onEval: ({ kind }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge') throw new Error('SPOTIFY_CDP_EVAL_FAILED: no bridge');
      if (kind === 'state') return domState(OTHER);
      if (kind === 'searchBox') return { ok: true, x: 240, y: 96 };
      if (kind === 'pick') return { ok: false, reason: 'not-found', rows: 12 };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

add(
  'playTrack：URI 点播后一直读不到目标曲目 → PLAY_UNCONFIRMED',
  async cdp => cdp.playTrack({ title: '晴天', artist: '周杰伦', uri: TARGET.uri }),
  {
    onEval: ({ kind, method }) => {
      if (kind === 'ready') return { ok: true };
      if (kind === 'bridge' && method === 'read') return bridgeRead(OTHER);
      if (kind === 'bridge' && method === 'play') return { ok: true, uri: TARGET.uri };
      return { ok: false, error: 'UNEXPECTED' };
    },
  },
);

// ---------- status / setPort ----------

add(
  'status：初始态什么都没有',
  async cdp => cdp.status(),
  {},
);

add(
  'status：成功读一次后 available 为真，15 秒后转假',
  async (cdp, world) => {
    const read = await cdp.readState(true);
    const fresh = cdp.status();
    world.advance(16000);
    const aged = cdp.status();
    return [read, fresh, aged];
  },
  { onEval: apiState(TARGET) },
);

add(
  'setPort：换端口会清掉缓存与通道模式',
  async (cdp, world) => {
    const read = await cdp.readState(true);
    const changed = cdp.setPort(9233);
    const after = await cdp.readState(true);
    return [read, changed, after, world.portOf(cdp)];
  },
  { onEval: apiState(TARGET) },
);

add(
  'setPort：非法端口被拒，端口保持不变',
  async cdp => {
    const bad = [cdp.setPort(0), cdp.setPort(70000), cdp.setPort('abc'), cdp.setPort(3.5)];
    const same = cdp.setPort(9222);
    // 摊平：outcomes 的元素与 calls 一一对应，别塞嵌套数组。
    return bad.concat(same);
  },
  {},
);

add(
  'resetPort：从随机端口退回 9222，已经是 9222 时返回 false',
  async cdp => {
    const first = cdp.resetPort();
    const second = cdp.resetPort();
    return [first, second];
  },
  {},
  { port: 9411 },
);

// ── 执行 ────────────────────────────────────────────────────────────────

async function runCase(spec) {
  const calls = [];
  const world = makeWorld(spec.plan, calls);
  const initialPort = spec.port === undefined ? 9222 : spec.port;
  const cdp = createSpotifyCdp({ initialPort, io: world.io });
  const proxy = new Proxy(cdp, {
    get(target, property) {
      const value = target[property];
      if (typeof value !== 'function') return value;
      return (...args) => {
        calls.push({ m: String(property), args: JSON.parse(JSON.stringify(args)) });
        return value.apply(target, args);
      };
    },
  });
  const raw = await spec.run(proxy, world);
  const dumped = world.dump();
  // 统一成数组：Rust 侧按调用序列收集结果，单个返回值也占一格。
  const value = raw === undefined ? null : raw;
  const outcomes = Array.isArray(value) ? value : [value];
  return {
    note: spec.note,
    port: initialPort,
    calls,
    outcomes: JSON.parse(JSON.stringify(outcomes)),
    sleeps: dumped.sleeps,
    logs: dumped.logs,
    nonces: dumped.nonces,
    sessions: dumped.sessions,
    exprPool: world.exprPool,
  };
}

async function build() {
  const pool = [];
  const poolIndex = new Map();
  const rows = [];
  for (const spec of cases) {
    // 用例串行：模块级状态位（responded / recovered 之类）都在闭包里，并行会互相踩。
    const one = await runCase(spec);
    const exprPool = one.exprPool;
    delete one.exprPool;
    // 把这一条用到的表达式并入全局池，步骤里换成全局下标。
    const remap = new Map();
    exprPool.forEach((expression, index) => {
      if (!poolIndex.has(expression)) {
        poolIndex.set(expression, pool.length);
        pool.push(expression);
      }
      remap.set(index, poolIndex.get(expression));
    });
    for (const session of one.sessions) {
      for (const step of session.steps) {
        if (typeof step.expr === 'number') step.expr = remap.get(step.expr);
      }
    }
    rows.push(one);
  }
  return { pool, rows };
}

async function main() {
  const mode = process.argv.includes('--check') ? 'check' : 'write';
  const { pool, rows } = await build();
  const body = [JSON.stringify({ kind: 'exprs', items: pool, baseMs: BASE_MS })].concat(
    rows.map(row => JSON.stringify(row)),
  );
  const text = body.join('\n') + '\n';

  if (mode === 'write') {
    fs.writeFileSync(FIXTURE, text, 'utf8');
    process.stdout.write(
      `wrote ${rows.length} cases, ${pool.length} exprs, ${Buffer.byteLength(text, 'utf8')} bytes\n`,
    );
    return;
  }

  if (!fs.existsSync(FIXTURE)) {
    process.stderr.write('missing fixture: ' + FIXTURE + '\n');
    process.exit(1);
  }
  const current = fs.readFileSync(FIXTURE, 'utf8');
  if (current === text) {
    process.stdout.write(`ok: ${rows.length} cases match\n`);
    return;
  }
  // 逐行找第一处不同，报出来比整段 diff 有用。
  const a = current.split('\n');
  const b = text.split('\n');
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    if (a[i] !== b[i]) {
      process.stderr.write(
        `mismatch at line ${i + 1}\n  fixture: ${String(a[i]).slice(0, 400)}\n  now    : ${String(b[i]).slice(0, 400)}\n`,
      );
      break;
    }
  }
  process.exit(1);
}

main().catch(error => {
  process.stderr.write('failed: ' + (error && error.stack ? error.stack : String(error)) + '\n');
  process.exit(1);
});
