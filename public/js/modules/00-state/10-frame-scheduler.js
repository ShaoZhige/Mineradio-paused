function createFrameGate(name, defaultFps) {
  return {
    name: String(name || 'frame-gate'),
    defaultFps: Math.max(0, Number(defaultFps) || 0),
    targetFps: Math.max(0, Number(defaultFps) || 0),
    lastRunAt: 0,
    cadenceCredit: 0,
    pendingDt: 0,
    runs: 0,
    skips: 0,
    lastDt: 0,
    lastReason: '',
    // 探针的计数键只跟名字有关，构造时算一次就够。主循环有 7 个门，原来每帧都要现拼
    // `'frameGate.' + name + '.runs'/'.skipped'`，也就是每秒上千次没人用的字符串拼接。
    // The probe's counter keys depend only on the name, so build them once here. The main loop
    // has seven gates and used to concatenate these strings on every frame — thousands of
    // allocations per second that nothing reads.
    perfRunKey: 'frameGate.' + String(name || 'frame-gate') + '.runs',
    perfSkipKey: 'frameGate.' + String(name || 'frame-gate') + '.skipped'
  };
}

function consumeFrameGate(gate, now, dt, fps, force, reason) {
  if (!gate) return Math.max(0, Number(dt) || 0);
  now = Number(now) || performance.now();
  dt = Math.max(0, Number(dt) || 0);
  var targetFps = fps == null ? gate.defaultFps : Number(fps);
  if (!isFinite(targetFps) || targetFps < 0) targetFps = gate.defaultFps;
  gate.targetFps = targetFps;
  gate.pendingDt += dt;
  gate.lastReason = reason || gate.lastReason || '';
  if (!targetFps || force) {
    gate.cadenceCredit = 0;
    return runFrameGate(gate, now, dt);
  }
  // 目标帧率已经不低于屏幕刷新率时，rAF 本身就是严格上限，再按最小间隔裁只会
  // 因为几毫秒的抖动随机丢帧（60 目标在 60Hz 屏上曾被裁成约 40fps、间隔
  // 16.7/33.4ms 交替）。低于刷新率的目标改成按 dt 累积“帧额度”，这样 54 就是
  // 约 54fps，而不是“每两帧跑一次”的 30fps。
  // A target at or above the display refresh gains nothing from skipping: rAF
  // already paces us at the panel rate. Comparing against a min gap here used
  // to drop frames at random when the target sat on the refresh rate (a 60fps
  // gate on a 60Hz panel ran at ~40fps with an uneven 16.7/33.4ms cadence).
  // Targets below the refresh accumulate dt-based credit instead, so 54 means
  // roughly 54fps rather than "every second frame".
  var displayHz = (typeof estimatedDisplayRefreshHz === 'function') ? estimatedDisplayRefreshHz() : 60;
  if (targetFps >= displayHz * 0.98) {
    gate.cadenceCredit = 0;
    return runFrameGate(gate, now, dt);
  }
  // 不把额度截到 1：截断会丢掉超出部分，54fps 这类目标就退化成“隔帧跑”的
  // 30fps。让额度自然累积、每次运行时扣 1 即可平滑到目标平均帧率。
  // Do not clamp credit to 1: discarding the excess turns a 54fps target into a
  // 30fps "every second frame" cadence. Let it accumulate and pay 1 per run.
  gate.cadenceCredit = (Number(gate.cadenceCredit) || 0) + dt * targetFps;
  if (gate.cadenceCredit < 0.999) {
    gate.skips += 1;
    if (window.__mineradioPerf && window.__mineradioPerf.count) {
      window.__mineradioPerf.count(gate.perfSkipKey || ('frameGate.' + gate.name + '.skipped'));
    }
    return 0;
  }
  gate.cadenceCredit = Math.max(0, gate.cadenceCredit - 1);
  return runFrameGate(gate, now, dt);
}

function runFrameGate(gate, now, fallbackDt) {
  var stepDt = gate.pendingDt || fallbackDt || 0;
  gate.pendingDt = 0;
  gate.lastRunAt = now;
  gate.lastDt = Math.min(stepDt, 0.18);
  gate.runs += 1;
  if (window.__mineradioPerf && window.__mineradioPerf.count) {
    window.__mineradioPerf.count(gate.perfRunKey || ('frameGate.' + gate.name + '.runs'));
  }
  return gate.lastDt;
}

function resetFrameGate(gate, now) {
  if (!gate) return;
  gate.lastRunAt = Number(now) || performance.now();
  gate.cadenceCredit = 0;
  gate.pendingDt = 0;
  gate.lastDt = 0;
  gate.lastReason = 'reset';
}

function collectFrameGateSnapshot(gates) {
  var out = {};
  Object.keys(gates || {}).forEach(function (key) {
    var gate = gates[key];
    if (!gate) return;
    out[key] = {
      name: gate.name,
      targetFps: gate.targetFps,
      runs: gate.runs,
      skips: gate.skips,
      lastDt: Math.round((gate.lastDt || 0) * 10000) / 10000,
      pendingDt: Math.round((gate.pendingDt || 0) * 10000) / 10000,
      lastReason: gate.lastReason
    };
  });
  return out;
}
