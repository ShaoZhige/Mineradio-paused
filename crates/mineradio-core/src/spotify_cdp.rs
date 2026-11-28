//! Spotify 本机客户端 CDP 桥的**表达式层与曲名比对层**。
//!
//! `server/spotify-cdp.js` 692 行里绝大多数是传输（`fetch /json/list` + WebSocket +
//! 一套 pending 表），那部分属于 P3 的桥接 crate。这里搬的是两边都不依赖网络的东西：
//!
//! 1. **注入到客户端里跑的 JS 源码** —— `STATE_EXPRESSION` 与两个表达式生成器。
//!    它们逐字节重要：改一个引号、少一个空格，客户端那边的行为就变了，而本地
//!    跑 Rust 测试完全看不出来。所以由 `spotify-cdp-cases.jsonl` 逐字节钉住。
//! 2. **曲名比对** —— `normalizeTrackKey` / `trackMatches`。判错了会把歌词整首错位，
//!    所以那一长串"去掉 (feat. …) / - Remastered / 引号"的清洗规则也得照搬。
//!
//! 两个表达式生成器里的 `p` 都是 `JSON.stringify` 出来的字面量（不拼字符串），
//! 所以这里用 [`crate::js::js_stringify`] 还原同样的字节。

use regex::Regex;
use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::js::{is_js_whitespace, js_string, js_stringify, js_truthy};

/// 一次 `Runtime.evaluate` 取回全部字段（见 `server/spotify-cdp.js` 的 `STATE_EXPRESSION`）。
///
/// 曲目名与艺人在 `now-playing-widget-v2` 的 innerText 里；进度优先取
/// `<input type=range>` 的 `aria-valuetext`（毫秒），退到 `playback-position` 的
/// "3:12"，最后才用 `input.value`（精度只到秒）。
pub fn state_expression() -> &'static str {
    STATE_EXPRESSION
}

const STATE_EXPRESSION: &str = r#"(() => {
  const q = s => document.querySelector(s);
  const widget = q("[data-testid=\"now-playing-widget-v2\"]");
  const button = q("[data-testid=\"control-button-playpause\"]");
  const progress = q("[data-testid=\"playback-progressbar\"] input");
  const volume = q("[data-testid=\"volume-bar\"] input");
  const positionLabel = q("[data-testid=\"playback-position\"]");
  const parseClock = s => { const m = /^(\d+):(\d{2})$/.exec(String(s || "").trim()); return m ? (Number(m[1]) * 60 + Number(m[2])) * 1000 : null; };
  const fineMs = progress ? parseClock(String(progress.getAttribute("aria-valuetext") || "").split("/")[0]) : null;
  const shownMs = parseClock(positionLabel ? positionLabel.textContent : "");
  const coarseMs = progress ? Number(progress.value) || 0 : 0;
  const parts = widget ? String(widget.innerText || "").split("\n").map(s => s.trim()).filter(Boolean) : [];
  const label = widget ? String(widget.getAttribute("aria-label") || "") : "";
  const buttonLabel = button ? String(button.getAttribute("aria-label") || "") : "";
  return JSON.stringify({
    label: label,
    title: parts[0] || "",
    artist: parts.slice(1).join(", "),
    playButton: buttonLabel,
    isPlaying: /暂停|pause/i.test(buttonLabel),
    positionMs: fineMs != null ? fineMs : (shownMs != null ? shownMs : coarseMs),
    durationMs: progress ? Number(progress.max) || 0 : 0,
    volume: volume ? Math.round((Number(volume.value) || 0) * 100) : 0,
    hasProgress: !!progress
  });
})()"#;

/// DOM 兜底通道的命令表达式（桥注入失败时用）。
///
/// 注意 JS 那边的 `commandExpression(name, payload)` 里 **`name` 是死参数**：真正的名字
/// 从 `p.name` 读，而 `p` 是调用方 `Object.assign({ name }, payload)` 之后的对象。
/// 所以这里只接 `payload` —— 传进来之前要自己把 `name` 放进去（见 [`command_payload`]）。
///
/// `payload` 不是对象（`typeof !== 'object'`，含 `null` 与数组之外的标量）时换成 `{}`；
/// **数组会原样透传**，因为 `typeof [] === 'object'`。
pub fn command_expression(payload: &Value) -> String {
    let data = js_stringify(&object_or_empty(payload));
    format!("(() => {{\n  const p = {data};\n{COMMAND_BODY}")
}

const COMMAND_BODY: &str = r#"  const q = s => document.querySelector(s);
  const click = id => { const el = q("[data-testid=\"" + id + "\"]"); if (!el) return false; el.click(); return true; };
  const setRange = (input, value) => {
    if (!input) return false;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(input, String(value));
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  };
  const buttonLabel = () => { const b = q("[data-testid=\"control-button-playpause\"]"); return b ? String(b.getAttribute("aria-label") || "") : ""; };
  const playing = () => /暂停|pause/i.test(buttonLabel());
  let ok = false;
  switch (p.name) {
    case "Play": ok = playing() || click("control-button-playpause"); break;
    case "Pause": ok = !playing() || click("control-button-playpause"); break;
    case "TogglePlay": ok = click("control-button-playpause"); break;
    case "NextSong": ok = click("control-button-skip-forward"); break;
    case "PreviousSong": ok = click("control-button-skip-back"); break;
    case "Seek": ok = setRange(q("[data-testid=\"playback-progressbar\"] input"), Math.max(0, Math.round(Number(p.position) || 0))); break;
    case "SetVolume": ok = setRange(q("[data-testid=\"volume-bar\"] input"), Math.max(0, Math.min(1, Number(p.level) || 0))); break;
    default: return JSON.stringify({ ok: false, error: "unsupported command" });
  }
  return JSON.stringify({ ok: ok });
})()"#;

/// 搜索结果行的定位与点击表达式。
///
/// 只在 `[role="row"]` 内部找（侧边栏歌单、Top result 卡片上也有同名按钮，点上去会变成
/// "播放整个歌单"）；打分规则见 `server/spotify-cdp.js` 里的注释，这里只负责生成源码。
///
/// 两个参数都走 `String(title || '')`：`null` / `undefined` / 空串一律成空串。
pub fn pick_row_expression(title: Option<&Value>, artist: Option<&Value>) -> String {
    let mut payload = Map::new();
    payload.insert("title".to_string(), Value::String(text_or_empty(title)));
    payload.insert("artist".to_string(), Value::String(text_or_empty(artist)));
    let data = js_stringify(&Value::Object(payload));
    format!("(() => {{\n  const p = {data};\n{PICK_BODY}")
}

const PICK_BODY: &str = r#"  const norm = s => String(s || "").toLowerCase().replace(/\s+/g, " ").trim();
  const want = norm(p.title);
  const artist = norm(p.artist);
  if (!want) return JSON.stringify({ ok: false, reason: "no-title" });
  const rows = [...document.querySelectorAll("[role=\"row\"]")];
  const candidates = [];
  for (const row of rows) {
    const rowText = norm(row.innerText);
    if (rowText.indexOf(want) < 0) continue;
    // 播放按钮在 media 单元格里；more-button 的 aria-label 也含曲名，必须排除。
    const media = row.querySelector("[data-testid=\"media\"] button[aria-label], [data-testid=\"media\"] [role=\"button\"][aria-label]");
    const loose = [...row.querySelectorAll("button[aria-label], [role=\"button\"][aria-label]")]
      .filter(b => String(b.getAttribute("data-testid") || "") !== "more-button");
    const button = (media && norm(media.getAttribute("aria-label")).indexOf(want) >= 0)
      ? media
      : loose.find(b => norm(b.getAttribute("aria-label")).indexOf(want) >= 0);
    if (!button) continue;
    let score = media === button ? 12 : 10;
    if (rowText.indexOf(want + " ") === 0 || rowText === want) score += 2;
    if (artist && rowText.indexOf(artist) >= 0) score += 3;
    // 标签里那对引号中的才是曲名本身；完全相等的版本（原版）优先于 (Jazz Version) 之类。
    const quoted = (String(button.getAttribute("aria-label") || "").match(/[“"«„](.+?)[”"»«]/) || [])[1] || "";
    const shown = norm(quoted);
    if (shown && shown === want) score += 4;
    else if (shown && shown.indexOf(want) === 0) score += 1;
    // 目标本身不是现场/伴奏版时，别把别的版本当正主（离线搜不到原版时才会轮到这里）。
    if (!/(live|remix|karaoke|instrumental|acoustic|cover|demo|现场|翻唱|伴奏|纯音乐)/i.test(want) &&
        /(live|remix|karaoke|instrumental|acoustic|cover|demo|现场|翻唱|伴奏|纯音乐)/i.test(shown)) score -= 2;
    // 歌曲列表行有多个单元格；"最近播放/Top result"那种卡片行没有，别优先它。
    if (row.querySelectorAll("[role=\"gridcell\"]").length >= 3) score += 2;
    candidates.push({ button, score, label: String(button.getAttribute("aria-label") || ""), row: rowText.slice(0, 60) });
  }
  if (!candidates.length) return JSON.stringify({ ok: false, reason: "not-found", rows: rows.length });
  candidates.sort((a, b) => b.score - a.score);
  const best = candidates[0];
  best.button.click();
  return JSON.stringify({ ok: true, label: best.label, row: best.row, count: candidates.length });
})()"#;

/// 调用注入桥的表达式。桥的方法一律返回 JSON 字符串（CDP 的 evaluate 只回收标量）。
///
/// nonce 作为**实参**传进去、不写进源码字面量：`__MR__.cmd.toString()` 只能看到标识符，
/// 看不到值 —— 页面里别的脚本就没法伪造调用。
///
/// `arg_json` 为空串时**省略这个实参**（JS 写的是 `argJson ? ', ' + argJson : ''`）。
pub fn bridge_call_expression(method: &str, arg_json: Option<&str>, nonce: &str) -> String {
    let token = js_stringify(&Value::String(nonce.to_string()));
    let trailing = match arg_json {
        Some(text) if !text.is_empty() => format!(", {text}"),
        _ => String::new(),
    };
    [
        "(function () {".to_string(),
        "  if (!window.__MR__) return JSON.stringify({ ok: false, error: \"NO_BRIDGE\" });".to_string(),
        format!(
            "  if (typeof window.__MR__.{method} !== \"function\") return JSON.stringify({{ ok: false, error: \"NO_BRIDGE\" }});"
        ),
        format!("  return window.__MR__.{method}({token}{trailing});"),
        "})()".to_string(),
    ]
    .join("\n")
}

/// `Object.assign({ name }, payload || {})`：`name` 先占位，`payload` 的同名键改值不改位置。
///
/// JS 的 `Object.assign` 对已存在的键是**赋值**，不改变插入序 —— 用 `IndexMap` 的
/// `insert` 语义正好一样（`preserve_order` 已开）。
///
/// 只摊开对象与数组：数组按 `Object.assign` 的规则变成 `"0"`、`"1"` 索引键。
/// 注意**序列化时的键序**由 [`crate::js::js_stringify`] 决定 —— JS 引擎枚举属性时
/// 数组下标键永远排在字符串键前面，所以 `Object.assign({ name }, [7, 8])` 序列化出来是
/// `{"0":7,"1":8,"name":"Play"}`，不是 `name` 打头（回放里有这条用例）。
/// 字符串/数字/布尔这些标量在 JS 里会把字符摊开或直接忽略 —— 这条路径走不到
/// （`payload` 来自请求体的 JSON，只能是对象、数组或 null），所以不实现。
pub fn command_payload(name: &str, payload: Option<&Value>) -> Value {
    let mut map = Map::new();
    map.insert("name".to_string(), Value::String(name.to_string()));
    match payload {
        Some(Value::Object(extra)) => {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        Some(Value::Array(items)) => {
            for (index, value) in items.iter().enumerate() {
                map.insert(index.to_string(), value.clone());
            }
        }
        _ => {}
    }
    Value::Object(map)
}

/// 曲名比对前的清洗：`(feat. …)` / `[ft. …]` / `- 2011 Remastered` / 各种引号 / 连续空白。
///
/// 括号里的 `(feat. X)` 不参与比较，否则同一首永远对不上；`(Live)` 这类后缀在
/// `- Live` 形态下也去掉，因为客户端返回的标题经常在两种写法间摇摆。
pub fn normalize_track_key(text: Option<&Value>) -> String {
    let raw = text_or_empty(text).to_lowercase();
    let mut out = feat_paren().replace_all(&raw, " ").into_owned();
    out = feat_bracket().replace_all(&out, " ").into_owned();
    out = version_suffix().replace_all(&out, " ").into_owned();
    out = quotes().replace_all(&out, "").into_owned();
    out = spaces().replace_all(&out, " ").into_owned();
    out.trim_matches(is_js_whitespace).to_string()
}

/// 客户端播的到底是不是我们要的那一首。
///
/// 宁可漏判（上层会重发一次点播），也不能误判 —— 误判的代价是整首歌词错位。
/// 只有当 `state.title` 缺失或者彼此互不包含时才判否；`normalizeTrackKey` 之后
/// 两边都为空也算否（"读到一首空歌"不是目标曲目）。
pub fn track_matches(song: Option<&Value>, state: Option<&Value>) -> bool {
    let (Some(song), Some(state)) = (song, state) else {
        return false;
    };
    // `song.name || song.title`
    let name = match song.get("name") {
        Some(value) if js_truthy(value) => Some(value),
        _ => song.get("title"),
    };
    let want = normalize_track_key(name);
    let actual = normalize_track_key(state.get("title"));
    if want.is_empty() || actual.is_empty() {
        return false;
    }
    if want == actual {
        return true;
    }
    actual.contains(&want) || want.contains(&actual)
}

// ── 内部 ──────────────────────────────────────────────────────────────────

/// JS 的空白字符集（与 JS 的 `\s` 一致：含 `U+FEFF`，不含 `U+0085`）。
///
/// Rust 正则的 `\s` 是 Unicode `White_Space` 属性，与 JS 差一个 `U+FEFF`、
/// 多一个 `U+0085`。把字符类写死，`\s+` 的替换结果才能和 JS 逐字节一致。
///
/// 常量**自带中括号**，拼在 `+` 前面就是个完整的 `\s+`（第一版忘了中括号，
/// `[...]+` 退化成「一整串字面量 + 最后一个字符加号」，两条单测立刻红）。
const JS_WS: &str = "[\\t\\n\\u{0B}\\u{0C}\\r \\u{A0}\\u{1680}\\u{2000}-\\u{200A}\\u{2028}\\u{2029}\\u{202F}\\u{205F}\\u{3000}\\u{FEFF}]";

/// `\((?:feat|ft|with)\.?[^)]*\)`
fn feat_paren() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\((?:feat|ft|with)\.?[^)]*\)").expect("feat 括号"))
}

/// `\[(?:feat|ft|with)\.?[^\]]*\]`
fn feat_bracket() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\[(?:feat|ft|with)\.?[^\]]*\]").expect("feat 方括号"))
}

/// `\s+-\s+(?:\d{4}\s+)?(?:remaster(?:ed)?|remaster\s+\d{4}|single version|radio edit|live|acoustic)\b.*$`
///
/// JS 的 `$` 不带 `/m` 就是「输入末尾」，所以这里写成 `\z`（某些引擎的 `$` 会放过
/// 末尾换行，`\z` 不会）。末尾的 `\b` 展开成 `(?:\z|[^0-9A-Za-z_])`：JS 的 `\b` 只认
/// **ASCII** 词字符，Rust 的 `\b` 认 Unicode 词字符 —— `Song - Live版` 里 JS 认为
/// `e` 与 `版` 之间有词界（能匹配），Rust 认为没有（匹配不上）。`regex` crate 不支持
/// 断言（`(?!)` 直接报 "look-around is not supported"），所以写成等价的
/// `(?:\z|[^0-9A-Za-z_])`：断言的下一位要么没有了，要么不是 ASCII 词字符。
fn version_suffix() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(&format!(
            "{ws}+-{ws}+(?:\\d{{4}}{ws}+)?(?:remaster(?:ed)?|remaster{ws}+\\d{{4}}|single version|radio edit|live|acoustic)(?:\\z|[^0-9A-Za-z_]).*\\z",
            ws = JS_WS
        ))
        .expect("版本后缀")
    })
}

/// `[“”"'’‘`]`
fn quotes() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new("[“”\"'’‘`]").expect("引号"))
}

/// `\s+`
fn spaces() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(&format!("{}+", JS_WS)).expect("空白"))
}

/// JS 的 `String(v || '')`：假值一律成空串。
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(item) if js_truthy(item) => js_string(item),
        _ => String::new(),
    }
}

/// `payload && typeof payload === 'object' ? payload : {}`。
///
/// 数组也是 `'object'`，原样透传 —— 这正是 JS 那个 `typeof` 检查的边角。
fn object_or_empty(value: &Value) -> Value {
    match value {
        Value::Object(_) | Value::Array(_) => value.clone(),
        _ => Value::Object(Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn command_payload_keeps_name_first_even_when_overridden() {
        let payload = json!({ "name": "Seek", "position": 1234 });
        let merged = command_payload("Play", Some(&payload));
        let keys: Vec<&str> = merged
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["name", "position"], "Object.assign 改值不改位置");
        assert_eq!(
            merged["name"],
            json!("Seek"),
            "payload 的 name 覆盖第一个实参"
        );
        assert_eq!(merged["position"], json!(1234));
    }

    #[test]
    fn command_expression_accepts_objects_and_arrays_but_replaces_scalars() {
        assert!(command_expression(&json!({ "name": "Play" }))
            .contains(r#"const p = {"name":"Play"};"#));
        // `typeof [] === 'object'`：数组原样进去。
        assert!(command_expression(&json!([1, 2])).contains("const p = [1,2];"));
        // 合并进来的数组摊成索引键，而且**排在 name 前面**：JS 枚举属性时
        // 数组下标键先升序、再是字符串键的插入序。
        let merged = command_payload("Play", Some(&json!([7, 8])));
        assert!(
            command_expression(&merged).contains(r#"const p = {"0":7,"1":8,"name":"Play"};"#),
            "数组下标键要排在字符串键前面"
        );
        // 标量与 null 换成空对象。
        for scalar in [json!(null), json!(7), json!("Play"), json!(true)] {
            assert!(
                command_expression(&scalar).contains("const p = {};"),
                "{scalar} 应换成 {{}}"
            );
        }
    }

    #[test]
    fn pick_row_expression_coerces_both_fields_with_or_empty() {
        let built = pick_row_expression(Some(&json!("晴天 (Live)")), Some(&json!("周杰伦")));
        assert!(built.contains(r#"const p = {"title":"晴天 (Live)","artist":"周杰伦"};"#));
        assert!(built.ends_with("})()"), "表达式以 }})() 结尾");
        // null / 缺参 / 空串都成空串；数字按 String() 走。
        let blank = pick_row_expression(None, Some(&json!(null)));
        assert!(blank.contains(r#"const p = {"title":"","artist":""};"#));
        let numeric = pick_row_expression(Some(&json!(1988)), None);
        assert!(numeric.contains(r#"const p = {"title":"1988","artist":""};"#));
    }

    #[test]
    fn bridge_call_omits_an_empty_argument_list() {
        let plain = bridge_call_expression("read", None, "abc");
        assert!(plain.contains(r#"return window.__MR__.read("abc");"#));
        let empty = bridge_call_expression("read", Some(""), "abc");
        assert_eq!(plain, empty, "空串与缺参等价");
        let with_arg = bridge_call_expression("cmd", Some("\"Play\", {}"), "abc");
        assert!(with_arg.contains(r#"return window.__MR__.cmd("abc", "Play", {});"#));
        // nonce 走 JSON.stringify：特殊字符要被转义，不能直接拼进源码。
        let escaped = bridge_call_expression("read", None, "a\"b");
        assert!(escaped.contains(r#"window.__MR__.read("a\"b")"#));
    }

    #[test]
    fn normalize_strips_feat_brackets_and_version_suffixes() {
        assert_eq!(
            normalize_track_key(Some(&json!("晴天 (feat. 某歌手)"))),
            "晴天"
        );
        assert_eq!(
            normalize_track_key(Some(&json!("晴天 [ft. 某歌手]"))),
            "晴天"
        );
        assert_eq!(
            normalize_track_key(Some(&json!("Yesterday - Remastered 2009"))),
            "yesterday"
        );
        assert_eq!(
            normalize_track_key(Some(&json!("Song - 2011 Remaster"))),
            "song"
        );
        assert_eq!(normalize_track_key(Some(&json!("Song - Live"))), "song");
        assert_eq!(normalize_track_key(Some(&json!("“晴天”"))), "晴天");
    }

    #[test]
    fn normalize_collapses_js_whitespace_including_bom() {
        // U+00A0 与 U+FEFF 在 JS 的 `\s` 里，Rust 的 `\s` 不认 U+FEFF。
        assert_eq!(
            normalize_track_key(Some(&json!("晴天\u{a0}\u{feff} 雨"))),
            "晴天 雨"
        );
        assert_eq!(normalize_track_key(Some(&json!("  晴天  "))), "晴天");
    }

    #[test]
    fn normalize_falsy_input_is_an_empty_string() {
        assert_eq!(normalize_track_key(None), "");
        assert_eq!(normalize_track_key(Some(&json!(null))), "");
        assert_eq!(normalize_track_key(Some(&json!(""))), "");
        assert_eq!(normalize_track_key(Some(&json!(0))), "");
        assert_eq!(normalize_track_key(Some(&json!(1988))), "1988");
    }

    #[test]
    fn track_matches_prefers_name_then_title_and_requires_a_side_to_be_nonempty() {
        let song = json!({ "name": "", "title": "晴天" });
        assert!(track_matches(
            Some(&song),
            Some(&json!({ "title": "晴天" }))
        ));
        // 互相包含也算同一首（客户端会在标题后加 "(Live)" 之类）。
        assert!(track_matches(
            Some(&json!({ "name": "晴天" })),
            Some(&json!({ "title": "晴天 - Live" }))
        ));
        // 两边都清洗成空 → 否，不能把「读到一首空歌」当成目标曲目。
        assert!(!track_matches(
            Some(&json!({ "name": "   " })),
            Some(&json!({ "title": "  " }))
        ));
        assert!(!track_matches(None, Some(&json!({ "title": "晴天" }))));
    }

    #[test]
    fn state_expression_reads_the_fields_the_bridge_returns() {
        let source = state_expression();
        assert!(source.starts_with("(() => {"));
        assert!(source.ends_with("})()"));
        // 进度优先级：aria-valuetext → playback-position → input.value。
        assert!(source.contains(r#"[data-testid=\"playback-progressbar\"] input"#));
        assert!(source.contains(
            "positionMs: fineMs != null ? fineMs : (shownMs != null ? shownMs : coarseMs)"
        ));
        // 行分隔符是真实的换行，不是字面量 \n。
        assert_eq!(source.lines().count(), 26);
    }
}
