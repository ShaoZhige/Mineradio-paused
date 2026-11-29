//! `server/spotify-cdp-bridge.js` 的 Rust 移植：注入到 Spotify 渲染进程主世界的桥源码。
//!
//! 这个模块只做一件事 —— 按 nonce 拼出那段 IIFE。它没有任何逻辑，但**一个字节都不能错**：
//! 源码是 `Runtime.evaluate` 到客户端里执行的，少一个转义就是语法错误，本地编译全绿也看不出来。
//! 所以行模板是从 JS 侧的真实输出直接生成的（`ztest/gen-cdp-bridge.js`），
//! 回放测试再逐字节比对。
//!
//! 为什么 nonce 走 IIFE 参数而不是字面量：`__MR__.cmd.toString()` 只能看到标识符，
//! 看不到值。它挡的是顺手，不是刻意 —— 见 JS 侧注释。
//!
//! 改动须知：行模板不要手改。改 `server/spotify-cdp-bridge.js` 之后
//! 跑 `npm run spotifycdp:record` 之外，还要重跑生成器，否则两边会分叉。

use serde_json::Value;

use crate::js::js_stringify;

/// 注入源码的行模板（不含尾行的 `})(<nonce>)`）。
///
/// 生成自 `buildBridgeSource('__NONCE__')`，共 199 行。
const BRIDGE_LINES: &[&str] = &[
    r##"(function (NONCE) {"##,
    r##"  var PLAYER = Symbol.for("PlayerAPI");"##,
    r##"  var PLAYBACK = Symbol.for("PlaybackAPI");"##,
    r##"  if (window.__MR__ && window.__MR__.version === 2 && window.__MR__.ready && window.__MR__.ready()"##,
    r##"      && typeof window.__MR__.verify === "function" && window.__MR__.verify(NONCE) === true) {"##,
    r##"    return JSON.stringify({ ok: true, mode: "api", cached: true });"##,
    r##"  }"##,
    r##""##,
    r##"  function authorized(token) {"##,
    r##"    return typeof token === "string" && token.length === NONCE.length && token === NONCE;"##,
    r##"  }"##,
    r##""##,
    r##"  function denied() { return JSON.stringify({ ok: false, error: "E_TOKEN" }); }"##,
    r##""##,
    r##"  function isRegistry(v) {"##,
    r##"    return !!v && typeof v === "object" && typeof v.resolve === "function""##,
    r##"      && v._map && typeof v._map.get === "function";"##,
    r##"  }"##,
    r##""##,
    r##"  // DI 容器是 PlatformProvider 的入参，只存在于 fiber 的 memoizedProps 里。"##,
    r##"  function findRegistry() {"##,
    r##"    var slots = ["#main", "body > div", "[data-testid=\"now-playing-bar\"]","##,
    r##"                 "[data-testid=\"now-playing-widget-v2\"]", ".Root"];"##,
    r##"    var seeds = [];"##,
    r##"    for (var i = 0; i < slots.length; i++) {"##,
    r##"      var el = null;"##,
    r##"      try { el = document.querySelector(slots[i]); } catch (e) { el = null; }"##,
    r##"      if (!el) continue;"##,
    r##"      var keys = Object.keys(el);"##,
    r##"      for (var k = 0; k < keys.length; k++) {"##,
    r##"        if (keys[k].indexOf("__reactFiber$") === 0 || keys[k].indexOf("__reactContainer$") === 0) {"##,
    r##"          seeds.push(el[keys[k]]);"##,
    r##"          break;"##,
    r##"        }"##,
    r##"      }"##,
    r##"    }"##,
    r##"    if (!seeds.length) return null;"##,
    r##"    var seen = new WeakSet();"##,
    r##"    for (var s = 0; s < seeds.length; s++) {"##,
    r##"      var stack = [seeds[s]];"##,
    r##"      var guard = 0;"##,
    r##"      while (stack.length && guard < 14000) {"##,
    r##"        var f = stack.pop();"##,
    r##"        guard++;"##,
    r##"        if (!f || typeof f !== "object" || seen.has(f)) continue;"##,
    r##"        seen.add(f);"##,
    r##"        var props = f.memoizedProps;"##,
    r##"        if (props && typeof props === "object") {"##,
    r##"          if (isRegistry(props.registry)) return props.registry;"##,
    r##"          if (isRegistry(props)) return props;"##,
    r##"          if (props.platform) {"##,
    r##"            if (isRegistry(props.platform.Registry)) return props.platform.Registry;"##,
    r##"            if (isRegistry(props.platform)) return props.platform;"##,
    r##"          }"##,
    r##"        }"##,
    r##"        if (f.child) stack.push(f.child);"##,
    r##"        if (f.sibling) stack.push(f.sibling);"##,
    r##"      }"##,
    r##"    }"##,
    r##"    return null;"##,
    r##"  }"##,
    r##""##,
    r##"  function ensure() {"##,
    r##"    var cached = window.__MR__;"##,
    r##"    if (cached && cached.player && cached.version === 2) {"##,
    r##"      try { if (cached.player._state) return cached; } catch (e) { /* 句柄失效，重建 */ }"##,
    r##"    }"##,
    r##"    var reg = findRegistry();"##,
    r##"    if (!reg) return null;"##,
    r##"    var player = null;"##,
    r##"    try { player = reg.resolve(PLAYER); } catch (e) { player = null; }"##,
    r##"    if (!player) return null;"##,
    r##"    var playback = null;"##,
    r##"    try { playback = reg.resolve(PLAYBACK); } catch (e) { playback = null; }"##,
    r##"    window.__MR__ = {"##,
    r##"      version: 2, player: player, playback: playback, registry: reg, at: Date.now(),"##,
    r##"      ready: ready, read: read, cmd: cmd, play: play, volume: volume, verify: verify,"##,
    r##"    };"##,
    r##"    return window.__MR__;"##,
    r##"  }"##,
    r##""##,
    r##"  function verify(token) { return authorized(token) === true; }"##,
    r##""##,
    r##"  function ready() {"##,
    r##"    var b = window.__MR__;"##,
    r##"    if (!b || !b.player) return false;"##,
    r##"    try { return !!b.player._state; } catch (e) { return false; }"##,
    r##"  }"##,
    r##""##,
    r##"  // 进度是真值：positionAsOfTimestamp 是"某个时刻的位置"，timestamp 是那个时刻，"##,
    r##"  // 播放中要按经过时间外推，暂停/缓冲时不能外推。"##,
    r##"  function read(token) {"##,
    r##"    if (!authorized(token)) return denied();"##,
    r##"    var b = ensure();"##,
    r##"    if (!b) return JSON.stringify({ ok: false, error: "NO_BRIDGE" });"##,
    r##"    var st = null;"##,
    r##"    try { st = b.player._state; } catch (e) { st = null; }"##,
    r##"    if (!st) return JSON.stringify({ ok: false, error: "NO_STATE" });"##,
    r##"    var item = st.item || {};"##,
    r##"    var dur = Number(st.duration) || Number(item.duration && item.duration.milliseconds) || 0;"##,
    r##"    var pos = Number(st.positionAsOfTimestamp) || 0;"##,
    r##"    if (!st.isPaused && st.timestamp) pos += Math.max(0, Date.now() - Number(st.timestamp));"##,
    r##"    if (dur > 0 && pos > dur) pos = dur;"##,
    r##"    if (!(pos >= 0)) pos = 0;"##,
    r##"    var artists = [];"##,
    r##"    if (Object.prototype.toString.call(item.artists) === "[object Array]") {"##,
    r##"      for (var i = 0; i < item.artists.length; i++) {"##,
    r##"        var a = item.artists[i];"##,
    r##"        if (a && a.name) artists.push(String(a.name));"##,
    r##"      }"##,
    r##"    }"##,
    r##"    var vol = null;"##,
    r##"    try {"##,
    r##"      if (b.playback && typeof b.playback.__volume === "number") {"##,
    r##"        vol = Math.round(b.playback.__volume * 100);"##,
    r##"      }"##,
    r##"    } catch (e) { vol = null; }"##,
    r##"    return JSON.stringify({"##,
    r##"      ok: true,"##,
    r##"      state: {"##,
    r##"        uri: String(item.uri || ""),"##,
    r##"        title: String(item.name || ""),"##,
    r##"        artist: artists.join(", "),"##,
    r##"        album: String((item.metadata && item.metadata.album_title) || ""),"##,
    r##"        durationMs: Math.round(dur),"##,
    r##"        positionMs: Math.round(pos),"##,
    r##"        isPlaying: !st.isPaused,"##,
    r##"        isBuffering: !!st.isBuffering,"##,
    r##"        volume: vol,"##,
    r##"        hasProgress: dur > 0,"##,
    r##"        source: "api","##,
    r##"      },"##,
    r##"    });"##,
    r##"  }"##,
    r##""##,
    r##"  function cmd(token, name, payload) {"##,
    r##"    if (!authorized(token)) return denied();"##,
    r##"    var b = ensure();"##,
    r##"    if (!b) return JSON.stringify({ ok: false, error: "NO_BRIDGE" });"##,
    r##"    var p = payload || {};"##,
    r##"    var done = function () { return JSON.stringify({ ok: true }); };"##,
    r##"    var fail = function (e) {"##,
    r##"      return JSON.stringify({ ok: false, error: String((e && e.message) || e || "COMMAND_FAILED") });"##,
    r##"    };"##,
    r##"    var wrap = function (v) { return (v && typeof v.then === "function") ? v.then(done, fail) : done(); };"##,
    r##"    try {"##,
    r##"      var st = b.player._state || {};"##,
    r##"      switch (name) {"##,
    r##"        case "Play": return st.isPaused ? wrap(b.player.resume()) : done();"##,
    r##"        case "Pause": return st.isPaused ? done() : wrap(b.player.pause());"##,
    r##"        case "TogglePlay": return wrap(st.isPaused ? b.player.resume() : b.player.pause());"##,
    r##"        case "NextSong": return wrap(b.player.skipToNext());"##,
    r##"        case "PreviousSong": return wrap(b.player.skipToPrevious());"##,
    r##"        case "Seek": return wrap(b.player.seekTo(Math.max(0, Math.round(Number(p.position) || 0))));"##,
    r##"        case "SetVolume":"##,
    r##"          if (!b.playback) return JSON.stringify({ ok: false, error: "NO_PLAYBACK_API" });"##,
    r##"          return wrap(b.playback.setVolume(Math.max(0, Math.min(1, Number(p.level) || 0))));"##,
    r##"        default: return JSON.stringify({ ok: false, error: "unsupported command" });"##,
    r##"      }"##,
    r##"    } catch (e) { return fail(e); }"##,
    r##"  }"##,
    r##""##,
    r##"  // 给 URI 就直接播，不搜索、不点 DOM，也不会播成另一版录音。"##,
    r##"  function play(token, uri) {"##,
    r##"    if (!authorized(token)) return denied();"##,
    r##"    var b = ensure();"##,
    r##"    if (!b) return JSON.stringify({ ok: false, error: "NO_BRIDGE" });"##,
    r##"    var target = String(uri || "");"##,
    r##"    if (!target) return JSON.stringify({ ok: false, error: "NO_URI" });"##,
    r##"    var done = function () { return JSON.stringify({ ok: true, uri: target }); };"##,
    r##"    var fail = function (e) {"##,
    r##"      return JSON.stringify({ ok: false, error: String((e && e.message) || e || "PLAY_FAILED") });"##,
    r##"    };"##,
    r##"    try {"##,
    r##"      var r = b.player.play({ uri: target }, {}, {});"##,
    r##"      return (r && typeof r.then === "function") ? r.then(done, fail) : done();"##,
    r##"    } catch (e) { return fail(e); }"##,
    r##"  }"##,
    r##""##,
    r##"  // PlaybackAPI.getVolume() 返回 Promise<number>，域是 0..1。"##,
    r##"  function volume(token) {"##,
    r##"    if (!authorized(token)) return denied();"##,
    r##"    var b = ensure();"##,
    r##"    if (!b || !b.playback) return JSON.stringify({ ok: false, error: "NO_PLAYBACK_API" });"##,
    r##"    var fmt = function (n) {"##,
    r##"      var level = typeof n === "number" ? n : null;"##,
    r##"      return JSON.stringify({ ok: level != null, volume: level });"##,
    r##"    };"##,
    r##"    try {"##,
    r##"      var v = b.playback.getVolume();"##,
    r##"      return (v && typeof v.then === "function") ? v.then(fmt, function () { return JSON.stringify({ ok: false }); }) : fmt(v);"##,
    r##"    } catch (e) {"##,
    r##"      return JSON.stringify({ ok: false, error: String((e && e.message) || e) });"##,
    r##"    }"##,
    r##"  }"##,
    r##""##,
    r##"  var handle = ensure();"##,
    r##"  if (!handle) return JSON.stringify({ ok: false, error: "NO_REGISTRY" });"##,
    r##"  return JSON.stringify({ ok: true, mode: "api", cached: false, ready: ready() });"##,
];

/// `buildBridgeSource(nonce)`。
///
/// JS 里是 `String(nonce || '')` 再 `JSON.stringify` —— 空串与 null 都变成 `""`。
pub fn build_bridge_source(nonce: &str) -> String {
    let secret = js_stringify(&Value::String(nonce.to_string()));
    let mut out = String::with_capacity(4096);
    for line in BRIDGE_LINES {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("})(");
    out.push_str(&secret);
    out.push(')');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_starts_with_the_iife_and_ends_with_the_nonce_call() {
        let source = build_bridge_source("abc123");
        assert!(source.starts_with("(function (NONCE) {\n"));
        assert!(source.ends_with("})(\"abc123\")"));
        // 行数与模板一致（尾行是拼出来的，不占模板）。
        assert_eq!(source.lines().count(), BRIDGE_LINES.len() + 1);
    }

    #[test]
    fn the_nonce_is_the_only_thing_that_changes() {
        let a = build_bridge_source("aaaa");
        let b = build_bridge_source("bbbb");
        assert_eq!(a.len(), b.len(), "同长度的 nonce 生成的源码长度相同");
        let diff: Vec<&str> = a
            .lines()
            .zip(b.lines())
            .filter(|(left, right)| left != right)
            .map(|(left, _)| left)
            .collect();
        assert_eq!(diff.len(), 1, "只有尾行不同");
        assert!(diff[0].starts_with("})("));
    }

    #[test]
    fn quotes_in_the_nonce_are_json_escaped_not_inlined() {
        let source = build_bridge_source("a\"b");
        assert!(
            source.ends_with("})(\"a\\\"b\")"),
            "拿到的是 {}",
            &source[source.len() - 20..]
        );
        // 不能出现裸的引号夹字面量：那会把 IIFE 的实参断开。
        assert!(!source.contains("(\"a\"b\")"));
    }

    #[test]
    fn empty_nonce_still_produces_valid_syntax() {
        let source = build_bridge_source("");
        assert!(source.ends_with("})(\"\")"));
    }
}
