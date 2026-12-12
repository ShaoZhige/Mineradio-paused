'use strict';

// 流光歌词 CDP 冒烟：启动隐藏壳（Electron/Tauri 由 MINERADIO_QA_SHELL 选择），注入一行六词歌词，验证渲染/逐词状态/动效/颜色/辉光开关。
// 与 ztest 里的手工脚本不同，这里以断言为准，失败退出码非 0，可直接进 CI。

const fs = require('fs');
const path = require('path');

// P6 双壳 QA：MINERADIO_QA_SHELL=tauri 时同一份断言跑 Tauri 壳（默认 electron 保持原行为）。
const { SHELL, launch, waitForPageTarget, stopShell, sleep } = require('./shell');

const WORK = path.join(__dirname, '.tmp');
// 每个壳一份独立的 userData/WebView2 data dir，避免 Electron profile 与 WebView2 profile 互相污染。
const QA = path.join(WORK, `userdata-${SHELL}`);
const PORT = Number(process.env.MINERADIO_QA_PORT || 9432);

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

(async () => {
  try { fs.rmSync(QA, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch (_) { }
  fs.mkdirSync(QA, { recursive: true });
  // 隔离数据目录 + 隐藏 + 兜底退出三件套由 qa/shell.js 统一处理；两个壳同名同义。
  const child = launch({ port: PORT, userData: QA });
  console.log(`[qa] shell=${SHELL} port=${PORT} userData=${QA}`);
  let ws = null;
  let id = 0;
  const pending = new Map();
  const call = (method, params = {}) => new Promise((resolve, reject) => { const seq = ++id; pending.set(seq, { resolve, reject }); ws.send(JSON.stringify({ id: seq, method, params })); });
  const evaluate = async (expression) => {
    const res = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (res.exceptionDetails) throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
    return res.result.value;
  };
  // 当前“活着”的歌词行。被替换下来的行会短暂保留为 .is-out 幽灵（280ms 后移除），
  // 按第一个 .folia-classic-line 取会拿到幽灵并读到旧状态，所以所有读取都排除 .is-out。
  const LIVE_LINE = "document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)')";
  // 隐藏壳会节流 rAF（见 16-folia-classic-lyrics.js 里 __mineradioFoliaTick 的注释），
  // 词典就绪后的重建、镜头过渡都可能晚于固定 sleep，所以读状态一律「手动推帧 + 轮询等到位」。
  const waitForEval = async (expression, ok, timeoutMs = 2500) => {
    const deadline = Date.now() + timeoutMs;
    let last = null;
    for (;;) {
      last = await evaluate(expression);
      if (ok(last) || Date.now() >= deadline) return last;
      // 隐藏壳的 rAF 会被节流；每次轮询都顺手推一帧，让状态机真正向前走。
      await evaluate("document.body.classList.remove('empty-home-active','splash-active'); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'pump'");
      await sleep(80);
    }
  };
  const settleFoliaState = "(function(){var r=document.getElementById('folia-classic-lyrics');var lines=r?r.querySelectorAll('.folia-classic-line'):[];var live=r?r.querySelector('.folia-classic-line:not(.is-out)'):null;return {show:!!(r&&r.classList.contains('show')),total:lines.length,out:r?r.querySelectorAll('.folia-classic-line.is-out').length:0,words:live?live.querySelectorAll('.folia-classic-word').length:0,err:window.__mineradioFoliaLastError||null,style:(typeof fx!=='undefined'?fx.lyricStyle:null),lines:(typeof lyricsLines!=='undefined'?lyricsLines.length:null),token:(typeof trackSwitchToken!=='undefined'?trackSwitchToken:null),body:[].slice.call(document.body.classList)};})()";
  const isSettled = (s) => !!s && s.show && s.total === 1 && s.out === 0 && s.words === 6;
  // Tauri 壳的页面启动比 Electron 晚一拍：splash 收尾后会补 empty-home-active 等 home 空态类，
  // foliaLyricsUsable() 见到它们就 clearOverlay。先等启动流程落定，再注入歌词。
  const waitForAppStartup = async (timeoutMs = 6000) => {
    const deadline = Date.now() + timeoutMs;
    let last = null;
    for (;;) {
      last = await evaluate("(function(){var s=document.getElementById('splash');var b=document.body;return {splashHidden:!!(s&&s.classList.contains('hide')),splashActive:!!(b&&b.classList.contains('splash-active')),progressed:!!(b&&(b.classList.contains('home-wallpaper-preview')||b.classList.contains('cursor-hidden')||b.classList.contains('simple-mode'))),hooks:typeof setLyricStyle==='function'&&typeof lyricsLines!=='undefined',body:[].slice.call(document.body.classList)};})()");
      if (last && last.hooks && (last.splashHidden || !last.splashActive || last.progressed)) return last;
      if (Date.now() >= deadline) {
        console.log('app-startup-timeout:', JSON.stringify(last));
        return last;
      }
      await sleep(200);
    }
  };
  // 词典就绪后的重建 / 切歌 quiet 窗口都会 clearOverlay，等叠层重新 show 且只剩一行 6 词活动行。
  const settleFolia = async (timeoutMs = 4000) => {
    const deadline = Date.now() + timeoutMs;
    let last = null;
    for (;;) {
      await evaluate("document.body.classList.remove('empty-home-active','splash-active'); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'tick'");
      last = await evaluate(settleFoliaState);
      if (isSettled(last)) return last;
      if (Date.now() >= deadline) {
        console.log('folia-settle-timeout:', JSON.stringify(last));
        return last;
      }
      await sleep(80);
    }
  };
  try {
    // 两个壳共用同一套程序化等待：Tauri 的调试端口来自 MINERADIO_WEBVIEW2_DEBUG_PORT，
    // 但 /json/list 的入口与 target 形状和 Electron 完全一致。
    const target = await waitForPageTarget(PORT);
    assert(target, `CDP target not found (shell=${SHELL}, port=${PORT})`);
    ws = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => { ws.addEventListener('open', resolve, { once: true }); ws.addEventListener('error', reject, { once: true }); });
    ws.addEventListener('message', (ev) => {
      const m = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
      if (m.method === 'Runtime.exceptionThrown') {
        const d = m.params && m.params.exceptionDetails;
        console.error('PAGE-ERROR', d && (d.exception && d.exception.description || d.text));
      }
      const w = pending.get(m.id);
      if (!w) return;
      pending.delete(m.id);
      if (m.error) w.reject(new Error(JSON.stringify(m.error))); else w.resolve(m.result);
    });
    await call('Page.enable');
    await call('Runtime.enable');
    for (let i = 0; i < 120; i += 1) {
      if (await evaluate("typeof setLyricStyle === 'function' && typeof lyricsLines !== 'undefined'")) break;
      await sleep(250);
    }
    const startup = await waitForAppStartup();
    console.log('startup:', JSON.stringify(startup));
    await evaluate("if (typeof dismissSplash === 'function') dismissSplash({ instant: true }); 'ok'");
    await sleep(1200);
    await evaluate("var st=document.createElement('style'); st.id='folia-qa-hide-ui'; st.textContent='#empty-home,#search-area,#top-actions,#playlist-panel,#bottom-bar,.bottom-bar,#player-bar,#top-bar,#home-dashboard,#home-shell,#home-view{display:none!important}'; document.head.appendChild(st); 'ui hidden'");
    await call('Emulation.setDeviceMetricsOverride', { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
    // 1.2s leaves the second word active. At 1.8s the middle word is active and
    // sits on the line centre, so the correct camera offset is ~0px and the
    // "camera follows the active word" assertion cannot test anything.
    await evaluate("var text='晚风穿过城市灯火慢慢亮起'; var words=[]; var chunks=['晚风','穿过','城市','灯火','慢慢','亮起']; var c0=0; for(var i=0;i<chunks.length;i++){var w=chunks[i]; words.push({text:w,t:0.6+i*0.5,d:0.5,c0:c0,c1:c0+w.length}); c0+=w.length;} lyricsLines=[{t:0.6,duration:3.4,text:text,words:words,charCount:text.length,source:'yrc-word',translation:'晚风穿过城市，灯火慢慢亮起'}]; window.__foliaNow=1.2; getAdjustedLyricPlaybackTime=function(){return window.__foliaNow;}; document.body.classList.remove('empty-home-active','splash-active'); fx.lyricStyle='classic'; if(typeof updateLyricStyleControls==='function')updateLyricStyleControls(); 'ok'");
    for (let i = 0; i < 6; i += 1) {
      await evaluate("document.body.classList.remove('empty-home-active','splash-active'); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'tick'");
      await sleep(200);
    }
    await sleep(350);
    await evaluate("window.cjkWordSegmenter && cjkWordSegmenter.ensureLoaded(); 'started'");
    for (let i = 0; i < 50; i++) {
      if (await evaluate('!!(window.cjkWordSegmenter && cjkWordSegmenter.isReady())')) break;
      await sleep(100);
    }
    const dictState = await evaluate("(function(){var s=window.cjkWordSegmenter;return {ready:!!(s&&s.isReady()), words:s?s.segment('愿与愁'):[], failed:s?!!s.hasFailed():true, vis:document.visibilityState};})()");
    console.log('dictState:', JSON.stringify(dictState));
    assert(dictState.ready, 'jieba dictionary did not load in the app runtime');
    assert(dictState.words.length === 1 && dictState.words[0] === '愿与愁', 'known single-character title was not merged: ' + JSON.stringify(dictState.words));
    // The dictionary-ready rebuild retires the previous line into a 280ms ghost.
    await settleFolia();
    const state = await waitForEval("(function(){var root=document.getElementById('folia-classic-lyrics');var line=" + LIVE_LINE + ";var chars=line?line.querySelectorAll('.folia-classic-word'):[];return {shown:!!(root&&root.classList.contains('show')),words:chars.length,active:line?line.querySelectorAll('.folia-classic-word.is-active').length:0,passed:line?line.querySelectorAll('.folia-classic-word.is-passed').length:0,waiting:line?line.querySelectorAll('.folia-classic-word.is-waiting').length:0};})()", (s) => !!s && s.shown && s.words === 6, 3000);
    console.log('state:', JSON.stringify(state));
    assert(state.shown, 'overlay is not shown');
    assert(state.words === 6, `expected 6 words, got ${state.words}`);
    assert(state.active >= 1, 'no active word');
    assert(state.passed >= 1, 'no passed word');
    assert(state.active + state.passed + state.waiting === 6, 'word state counts do not add up');
    const pose = await evaluate("(function(){var root=document.getElementById('folia-classic-lyrics');var line=root&&root.querySelector('.folia-classic-line:not(.is-out)');var cs=line?getComputedStyle(line):null;var act=line&&line.querySelector('.folia-classic-word.is-active');var all=line?Array.prototype.slice.call(line.querySelectorAll('.folia-word-ring')):[];var hosts=line?line.querySelectorAll('.folia-word-rings'):[];var layer=hosts[0];var host=layer&&layer.parentNode; return {inline:line?line.style.transform:'',computed:cs?cs.transform:'none',order:line?Array.prototype.map.call(line.querySelectorAll('.folia-classic-word'),function(w){return w.dataset.text||w.textContent;}).join(''):'',camera:line?line.style.translate:'',ringCount:all.length,hostCount:hosts.length,activeRings:act?act.querySelectorAll('.folia-word-ring').length:0,hostActive:!!(host&&host.classList.contains('is-active')),hostDisplay:layer?getComputedStyle(layer).display:'',hostIndex:host?Array.prototype.indexOf.call(line.querySelectorAll('.folia-classic-word'),host):-1,ringWidths:all.map(function(r){return parseFloat(getComputedStyle(r).width);}),ringLefts:all.map(function(r){return parseFloat(getComputedStyle(r).left);}),wordDur:act?getComputedStyle(act).animationDuration:'',wordDelay:act?getComputedStyle(act).animationDelay:'',lineDur:line?line.style.animationDuration:''};})()");
    console.log('pose:', JSON.stringify(pose));
    assert(pose.inline && pose.inline.indexOf('rotate(') >= 0, 'line has no random rotation');
    assert(pose.computed.indexOf('matrix(') === 0, 'line pose must stay 2D (no perspective)');
    assert(pose.order === '晚风穿过城市灯火慢慢亮起', 'word order was reordered');
    assert(Math.abs(parseFloat(pose.camera || '0')) > 0.2, 'camera did not follow the active word');
    assert(pose.ringCount >= 1 && pose.ringCount <= 2, 'a line should have one or two halo rings, got ' + pose.ringCount);
    assert(pose.hostCount === 1, 'halo rings should live on exactly one host word, got ' + pose.hostCount);
    if (pose.ringCount > 1) {
      assert(pose.ringWidths[1] > pose.ringWidths[0], 'halo rings should grow from left to right');
      assert(pose.ringLefts[0] < pose.ringLefts[1], 'halo rings should travel left to right');
    }
    assert(pose.activeRings === 0 || pose.activeRings === pose.ringCount, 'only the active host word may show halos');
    assert(pose.hostDisplay === (pose.hostActive ? 'block' : 'none'), 'halo layer should only be visible on its active host');
    if (pose.hostIndex >= 0) {
      const hostTime = 0.75 + pose.hostIndex * 0.5;
      await evaluate("window.__foliaNow=" + hostTime + "; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'host'");
      const hostExpr = "(function(){var line=" + LIVE_LINE + ";var layer=line&&line.querySelector('.folia-word-rings');return {active:!!(layer&&layer.parentNode.classList.contains('is-active')),display:layer?getComputedStyle(layer).display:'',rings:layer?layer.querySelectorAll('.folia-word-ring').length:0};})()";
      // 隐藏壳里镜头/状态更新可能晚一拍，轮询等 host 词亮起；超时交给下面的断言报失败。
      let hostState = await waitForEval(hostExpr, (s) => !!s && s.active === true && s.display === 'block');
      if (!hostState) hostState = { active: false, display: '', rings: 0 };
      console.log('ring-host:', JSON.stringify(hostState));
      assert(hostState.active, 'ring host word did not become active');
      assert(hostState.display === 'block', 'halo layer did not show on its active host');
      assert(hostState.rings === pose.ringCount, 'host ring count changed');
      await evaluate("window.__foliaNow=1.2; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'restore'");
    }
    assert(parseFloat(pose.wordDur) <= 0.2, 'word entrance is too slow: ' + pose.wordDur);
    assert(parseFloat(pose.wordDelay) <= 0.1, 'first word entrance is delayed: ' + pose.wordDelay);
    assert(parseFloat(pose.lineDur) <= 0.2, 'line entrance is too slow: ' + pose.lineDur);
    await evaluate("fx.lyricStyle='default'; if(typeof updateLyricStyleControls==='function')updateLyricStyleControls(); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); fx.lyricStyle='classic'; if(typeof updateLyricStyleControls==='function')updateLyricStyleControls(); window.__foliaNow=0.6; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'restart'");
    await sleep(90);
    const latency = await evaluate("(function(){var a=document.querySelector('#folia-classic-lyrics .folia-classic-word.is-active');return a?getComputedStyle(a).opacity:'0';})()");
    console.log('latency:', latency);
    assert(parseFloat(latency) > 0.8, 'first active word is not visible quickly: ' + latency);
    await evaluate("window.__foliaNow=1.8; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'resume'");
    await sleep(80);
    await evaluate("fx.lyricMotionStyle='glitch'; fx.lyricOffsetX=0.9; fx.lyricOffsetY=-0.4; fx.lyricTiltY=14; fx.lyricScale=0.92; fx.lyricLetterSpacing=1.5; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'motion'");
    await sleep(450);
    const motion = await evaluate("(function(){var r=document.getElementById('folia-classic-lyrics');var l=r&&r.querySelector('.folia-classic-line:not(.is-out)');return {motion:r&&r.dataset.motion,transform:r&&r.style.transform,spacing:l&&getComputedStyle(l).letterSpacing};})()");
    console.log('motion:', JSON.stringify(motion));
    assert(motion.motion === 'glitch', 'motion style did not apply');
    assert(/scale|translate|rotate/.test(motion.transform || ''), 'motion transform missing');
    await evaluate("fx.lyricMotionStyle='float'; fx.lyricOffsetX=0; fx.lyricOffsetY=0; fx.lyricTiltY=0; fx.lyricScale=1; fx.lyricLetterSpacing=0; setLyricColorCustom('#ff7a59', true); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'reset'");
    await sleep(500);
    const color = await evaluate("(function(){var l=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)');var b=l&&l.querySelector('.folia-classic-body');return b?getComputedStyle(b).color:null;})()");
    console.log('color:', color);
    assert(color && color !== 'rgb(255, 255, 255)', 'custom color did not apply');
    const glow = await evaluate("(async function(){function wait(ms){return new Promise(function(r){setTimeout(r,ms);});}function read(){var root=document.getElementById('folia-classic-lyrics');var body=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out) .folia-classic-word.is-active .folia-classic-body');return {level:root?root.style.getPropertyValue('--folia-glow-level'):null,rgb:root?root.style.getPropertyValue('--folia-glow-rgb'):null,shadow:body?getComputedStyle(body).textShadow:null};}fx.lyricGlow=false;window.__mineradioFoliaTick&&window.__mineradioFoliaTick();await wait(500);var off=read();fx.lyricGlow=true;fx.lyricGlowStrength=0.85;fx.lyricGlowLinked=true;window.__mineradioFoliaTick&&window.__mineradioFoliaTick();await wait(500);var full=read();fx.lyricGlowLinked=false;fx.lyricGlowColor='#ff0000';window.__mineradioFoliaTick&&window.__mineradioFoliaTick();await wait(500);var custom=read();fx.lyricGlowStrength=0.28;fx.lyricGlowLinked=true;window.__mineradioFoliaTick&&window.__mineradioFoliaTick();await wait(500);return {off:off,full:full,custom:custom};})()");
    console.log('glow:', JSON.stringify(glow));
    assert(Number(glow.off.level) === 0, 'glow off level is not 0');
    assert(Number(glow.full.level) > 1, 'glow strength did not scale up');
    assert(/255, 0, 0/.test(glow.custom.rgb || ''), 'custom glow color not applied');

    // Seam test: retire a line while its camera is off-centre and verify the
    // outgoing node keeps its frozen camera/pose instead of snapping, while the
    // incoming node inherits the previous pose. This is the regression that
    // produced the sideways jump and the double-image stutter at every switch.
    await evaluate("lyricsLines=[{t:0.6,duration:2.0,text:text,words:words,charCount:text.length,source:'yrc-word'},{t:2.8,duration:2.0,text:'第二行测试文字',words:[{text:'第二',t:2.8,d:0.5,c0:0,c1:2},{text:'行测',t:3.3,d:0.5,c0:2,c1:4},{text:'试文',t:3.8,d:0.5,c0:4,c1:6},{text:'字',t:4.3,d:0.5,c0:6,c1:7}],charCount:7,source:'yrc-word'}]; window.__foliaNow=1.2; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); var __l=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)'); if(__l) __l.style.transition='none'; 'two-lines'");
    // 镜头的 translate 有 .55s 过渡；隐藏壳 rAF 被节流时相机只在我们手动 tick 后写入。
    // 轮询等到 computed translate 连续两次稳定在离中位置；最后把「读 pre」和「切到 3.2s 行」
    // 放进同一次 evaluate，避免 drift 旋转在两次 CDP 往返之间继续变化导致偶发比对失败。
    // 相机位置读**内联** style.translate：隐藏壳里合成器不产帧，CSS transition/animation
    // 的 computed 值会冻在起点（曾导致 cam 稳定读到 0、assert 误报）。内联值是 tick()
    // 亲手写的权威值，与可见性无关。
    const preExpr = "(function(){var l=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)');var cs=l?getComputedStyle(l):null;return {cam:l?(parseFloat(l.style.translate)||0):0,camComputed:cs?(parseFloat(cs.translate)||0):0,rotate:cs?cs.rotate:'',left:l?l.offsetLeft:-1,top:l?l.offsetTop:-1};})()";
    let pre = null;
    let prevCam = null;
    for (let k = 0; k < 40; k += 1) {
      pre = await evaluate(preExpr);
      const cam = pre && pre.cam;
      const settled = pre && Math.abs(pre.camComputed - pre.cam) < 0.2;
      if (cam != null && Math.abs(cam) > 0.2 && settled && prevCam != null && Math.abs(cam - prevCam) < 0.05) break;
      prevCam = cam;
      // 隐藏壳里合成器可能一帧都不出：.55s 的 translate transition 永不启动，
      // computed 冻在起点，退场快照会把错误的相机值写进 ghost。去掉当前行的
      // transition 后 computed 立即等于内联目标，seam 快照才是可复现的。
      await evaluate("document.body.classList.remove('empty-home-active','splash-active'); var __l=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)'); if(__l) __l.style.transition='none'; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'pump'");
      await sleep(80);
    }
    pre = await evaluate("(function(){var l=document.querySelector('#folia-classic-lyrics .folia-classic-line:not(.is-out)');var cs=l?getComputedStyle(l):null;var p={cam:l?(parseFloat(l.style.translate)||0):0,camComputed:cs?(parseFloat(cs.translate)||0):0,rotate:cs?cs.rotate:'',left:l?l.offsetLeft:-1,top:l?l.offsetTop:-1};window.__foliaNow=3.2;window.__mineradioFoliaTick&&window.__mineradioFoliaTick();return p;})()");
    await sleep(150);
    const seam = await evaluate("(function(){var root=document.getElementById('folia-classic-lyrics');var out=root&&root.querySelector('.folia-classic-line.is-out');var inn=root&&root.querySelector('.folia-classic-line.is-in');var ocs=out?getComputedStyle(out):null;return {outCam:out?(parseFloat(out.style.translate)||0):0,outInline:out?out.style.translate:'',outTranslate:ocs?ocs.translate:'',outRotate:ocs?ocs.rotate:'',outDur:out?parseFloat(out.style.animationDuration):0,outAnims:out?out.getAnimations().map(function(a){return {name:a.animationName,dur:a.effect&&a.effect.getTiming().duration};}):[],outLeft:out?out.offsetLeft:-1,outTop:out?out.offsetTop:-1,inCount:root?root.querySelectorAll('.folia-classic-line.is-in').length:0,outCount:root?root.querySelectorAll('.folia-classic-line.is-out').length:0,prev:inn?inn.style.getPropertyValue('--pose-prev-transform'):'',inDur:inn?inn.style.animationDuration:''};})()");
    console.log('pre-switch:', JSON.stringify(pre));
    console.log('seam:', JSON.stringify(seam));
    assert(Math.abs(pre.cam) > 0.2, 'pre-switch camera is not off-centre');
    assert(Math.abs(pre.camComputed - pre.cam) < 0.2, 'pre-switch camera transition did not settle: inline=' + pre.cam + ' computed=' + pre.camComputed);
    assert(seam.outCount === 1 && seam.inCount === 1, 'expected exactly one outgoing and one incoming line');
    assert(Math.abs(seam.outCam - pre.cam) < 0.2, 'outgoing line lost its camera translate');
    // 冻结可见性下 computed translate 可能停在动画起点；内联 translate 才是冻结值。
    // 只有 computed 真的非零（合成器在跑）时才额外核对它，避免把渲染节流当产品回归。
    assert(Math.abs((parseFloat(seam.outInline) || 0) - pre.cam) < 0.2, 'outgoing line lost its inline camera translate');
    assert(Math.abs((parseFloat(seam.outTranslate) || 0) - pre.cam) < 0.2, 'outgoing line animated its translate away: ' + seam.outTranslate);
    assert(Math.abs(seam.outDur - 0.22) < 0.01, 'outgoing line exit duration is wrong: ' + seam.outDur);
    assert(seam.outAnims.some(function (a) { return a.name === 'folia-classic-line-out' && Math.abs(a.dur - 220) < 1; }), 'outgoing line has no running exit animation (reduced-motion?)');
    assert(Math.abs(seam.outLeft - pre.left) < 1, 'outgoing line jumped horizontally: ' + pre.left + ' -> ' + seam.outLeft);
    assert(Math.abs(seam.outTop - pre.top) < 1, 'outgoing line jumped vertically: ' + pre.top + ' -> ' + seam.outTop);
    assert(!!seam.prev, 'incoming line has no previous-pose handoff');
    assert(parseFloat(seam.inDur) <= 0.2, 'incoming line entrance is too slow: ' + seam.inDur);
    // 隐藏壳里定时器被节流，收尸的 setTimeout 可能晚于 220ms；轮询等它真的执行。
    let ghosts = -1;
    const ghostDeadline = Date.now() + 5000;
    while (ghosts !== 0 && Date.now() < ghostDeadline) {
      ghosts = await evaluate("document.querySelectorAll('#folia-classic-lyrics .folia-classic-line.is-out').length");
      if (ghosts === 0) break;
      await sleep(120);
    }
    console.log('ghosts:', ghosts);
    assert(ghosts === 0, 'outgoing line was not removed after the fade: ' + ghosts);

    // 行级（LRC）歌词：下一行在 20 秒后（句后是间奏），逐字点亮必须按演唱时长收束，
    // 不能跟着间隔一路拖到 18 秒——那正是「歌词跟不上嘴」的来源。
    await evaluate("lyricsLines=[{t:0,duration:20,text:'晚风穿过城市灯火慢慢亮起'},{t:20,duration:4,text:'下一句歌词'}]; window.__foliaNow=1.0; window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'lrc-gap'");
    await sleep(150);
    const lrcSpan = await evaluate("(function(){var w=window.__mineradioFoliaWords?window.__mineradioFoliaWords():[];return {count:w.length,first:w.length?w[0].start:-1,last:w.length?w[w.length-1].end:-1};})()");
    console.log('lrc-span:', JSON.stringify(lrcSpan));
    assert(lrcSpan.count > 1, 'LRC line did not split into words');
    assert(lrcSpan.first >= 0 && lrcSpan.first < 0.2, 'LRC first word must start at the line start: ' + lrcSpan.first);
    assert(lrcSpan.last > 3.8 && lrcSpan.last < 5.4, 'LRC long-gap line must be clamped to the sung estimate, got ' + lrcSpan.last);

    await evaluate("fx.lyricStyle='default'; if(typeof updateLyricStyleControls==='function')updateLyricStyleControls(); window.__mineradioFoliaTick && window.__mineradioFoliaTick(); 'off'");
    await sleep(600);
    const off = await evaluate("(function(){var root=document.getElementById('folia-classic-lyrics');return {shown:!!(root&&root.classList.contains('show'))};})()");
    console.log('off:', JSON.stringify(off));
    assert(off.shown === false, 'overlay did not hide after switching style');
    console.log('QA lyrics-classic: PASS');
  } catch (err) {
    console.error('QA lyrics-classic: FAIL', err && err.stack || err);
    process.exitCode = 1;
  } finally {
    try { if (ws) ws.close(); } catch (_) { }
    // taskkill /T 连 WebView2 / Electron 子进程树一起收，别在 QA 之外留下运行中的 app。
    stopShell(child);
    await sleep(800);
  }
})();
