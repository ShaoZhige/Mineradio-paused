// 用代码算 parity 进度，替掉「凭肉眼维护」的数字。
//
// 口径（与 docs/STATUS.md §0 写的一致）：
//   total   = src/api_routes.rs 里 `/api/...` 去重 path 数
//   claimed = src/handlers.rs `dispatch()` 那个 match 块里出现过的 `/api/...` 去重 path
//   pending = total - claimed
//
// 默认只校验：把算出来的数字和 STATUS.md §0 的三处数字对比，不一致就退出 1，
// 并打印「应该改成什么」。这样数字漂移会在闸门里当场暴露，而不是等下次人工发现。
//
// 用法：
//   node scripts/parity-status.js          # 校验（默认）
//   node scripts/parity-status.js --json   # 只输出 JSON，方便其它脚本消费
'use strict';

const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const ROUTES = path.join(ROOT, 'crates', 'mineradio-core', 'src', 'api_routes.rs');
const HANDLERS = path.join(ROOT, 'crates', 'mineradio-server', 'src', 'handlers.rs');
const STATUS = path.join(ROOT, 'docs', 'STATUS.md');

const routesSrc = fs.readFileSync(ROUTES, 'utf8');
const total = new Set([...routesSrc.matchAll(/path:\s*"(\/api\/[^"]*)"/g)].map((m) => m[1]));

const handlersSrc = fs.readFileSync(HANDLERS, 'utf8');
const dispatchStart = handlersSrc.indexOf('async fn dispatch(');
if (dispatchStart < 0) {
  console.error('找不到 handlers.rs 的 dispatch()，口径失效，需要更新 scripts/parity-status.js');
  process.exit(2);
}
const dispatchEnd = handlersSrc.indexOf('_ =>', dispatchStart);
const dispatchBody = handlersSrc.slice(dispatchStart, dispatchEnd);
const claimed = new Set([...dispatchBody.matchAll(/"(\/api\/[^"]*)"/g)].map((m) => m[1]));

const unknown = [...claimed].filter((p) => !total.has(p));
const summary = {
  total: total.size,
  claimed: [...total].filter((p) => claimed.has(p)).length,
  pending: total.size - claimed.size,
};

if (process.argv.includes('--json')) {
  console.log(JSON.stringify({ ...summary, unknown }, null, 2));
  process.exit(unknown.length ? 1 : 0);
}

if (unknown.length) {
  console.error(`dispatch 里有 ${unknown.length} 条不在 api_routes.rs 中：`);
  for (const p of unknown) console.error(`  ${p}`);
  process.exit(1);
}

const status = fs.readFileSync(STATUS, 'utf8');
const expected = [
  { re: /(\d+) 条 `\/api`/, value: summary.total, label: 'total' },
  { re: /\*\*(\d+) 条\*\*接了真实 handler/, value: summary.claimed, label: 'claimed' },
  { re: /其余 (\d+) 条/, value: summary.pending, label: 'pending' },
];

const stale = [];
for (const item of expected) {
  const m = status.match(item.re);
  if (!m) {
    stale.push(`${item.label}: STATUS 里找不到匹配的句子（正则 ${item.re}）`);
  } else if (Number(m[1]) !== item.value) {
    stale.push(`${item.label}: 文档写 ${m[1]}，实际 ${item.value}`);
  }
}

const line = `parity ${summary.claimed}/${summary.total}（剩 ${summary.pending} 条 501）`;
if (stale.length) {
  console.error(`[parity] ${line}，但 STATUS.md §0 已漂移：`);
  for (const s of stale) console.error(`  - ${s}`);
  console.error('  改 docs/STATUS.md 第 11~13 行附近的三个数字后重跑。');
  process.exit(1);
}
console.log(`[parity] ${line}，STATUS.md 一致`);
