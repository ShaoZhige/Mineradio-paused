//! JS 值语义的 Rust 复刻：`Number()` / `String()` / 真值判断 / 数字格式化。
//!
//! 这些函数原先长在 [`crate::qq_vip`] 里（QQ 会员判定是第一块需要它们的移植）。
//! 现在搬出来共用，因为 Spotify 的 pathfinder 通道同样要在一堆"看着像 JSON、
//! 实际按 JS 规则解释"的字段上做判断 —— 两处各写一份迟早会走偏。
//!
//! 公开路径不变：`qq_vip::js_number` 之类仍可用（那边做了 re-export）。

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// JS 的 `Number(v)`。
///
/// 与 `parseInt` / `f64::from_str` 都不同：空串与纯空白是 `0`（不是 `NaN`）、
/// 十六进制/二进制/八进制前缀认、数组先 `join(',')` 再解析、对象一律 `NaN`。
pub fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => parse_js_number(text),
        // `Number([1,2])` 是 `Number('1,2')` → NaN；`Number([])` 是 `Number('')` → 0。
        Value::Array(items) => parse_js_number(&js_array_join(items)),
        Value::Object(_) => f64::NAN,
    }
}

/// `Number` 形状的 JSON 值：整数值写成整数。
///
/// JS 的 `JSON.stringify(1)` 是 `"1"`，而 `serde_json` 把 `1.0_f64` 写成 `"1.0"` ——
/// 前端 `JSON.parse` 后都是 number，但走 `js_stringify` / 逐字节比对时就是实打实的差异。
/// 凡是「`Number(x)` 之后放进应答」的地方都要过这一层（`vipType: 0`、经纬度 `1`）。
///
/// 规则：有限且整数值写成 i64；其它有限值走 `from_f64`；`NaN` / `Infinity` 给 `null`
/// （JS 的 `JSON.stringify(NaN)` 就是 `"null"`）。`-0.0` 落成 `0`，与 JS 一致。
pub fn json_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        Value::from(value as i64)
    } else if value.is_finite() {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

/// JS 的 `String(v)`。
pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(number) => js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => js_array_join(items),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `Array.prototype.join(',')`：`null` 与 `undefined` 元素变成空串（不是 `"null"`）。
pub(crate) fn js_array_join(items: &[Value]) -> String {
    items
        .iter()
        .map(|item| match item {
            Value::Null => String::new(),
            other => js_string(other),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// `application/x-www-form-urlencoded` 的组件编码：空格 → `+`，保留 `A-Za-z0-9*-._`。
///
/// 对应 `URLSearchParams.toString()` 里逐个键值做的事（Spotify 的查询串、网易云的请求体）。
pub fn form_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// `encodeURIComponent`：空格是 `%20`（**不是** `+`），另外保留 `` !~*'() `` 六个字符。
///
/// 和 [`form_encode`] 的差别只有两处，但混用会让 cookie 头整个变样。
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(*byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// JS 的真值判断。`"0"`、`[]`、`{}` 都是真，只有 `null` / `false` / `0` / `""` 是假。
pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|n| n != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `Object.assign(target, extra)` / `{ ...extra }` 的语义：键序按 `extra` 的插入序。
///
/// 对象之外还有两个**真的会发生**的形态：数组（拷 `"0"`、`"1"` 这些下标键）和字符串
/// （按 UTF-16 码元逐个铺成下标键）。数字 / 布尔 / `null` 拷不到任何东西。
/// 孤立代理项没法写进 `serde_json`，那种码元直接跳过（只影响传字符串的退化路径）。
///
/// 对已有键只换值、不动位置 —— 与 `serde_json` `preserve_order` 下的 `Map::insert` 一致。
pub fn js_assign_into(target: &mut Map<String, Value>, extra: &Value) {
    match extra {
        Value::Object(entries) => {
            for (key, value) in entries {
                target.insert(key.clone(), value.clone());
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                target.insert(index.to_string(), value.clone());
            }
        }
        Value::String(text) => {
            for (index, unit) in text.encode_utf16().enumerate() {
                if let Some(ch) = char::from_u32(u32::from(unit)) {
                    target.insert(index.to_string(), Value::String(ch.to_string()));
                }
            }
        }
        _ => {}
    }
}

/// JS 的 `JSON.stringify(v)`（无缩进、无 replacer）。
///
/// 与 `serde_json::to_string` 的三处差别得自己补：
/// - **数字**：`JSON.stringify(1.0)` 是 `"1"`，serde 给 `"1.0"`；`NaN` / `Infinity`
///   在 JS 里是 `"null"`，serde 直接写不出来。
/// - **键序**：先按「数组下标」升序排（`"0"`、`"1"`、`"42"` 这类），剩下的保持插入序。
///   JS 引擎枚举属性时就是这个顺序，跟 `Object.assign` 的插入序无关 ——
///   `Object.assign({ name }, [7, 8])` 序列化出来是 `{"0":7,"1":8,"name":"Play"}`。
///   serde_json 的 `preserve_order` 只保留插入序，所以这里得自己排。
/// - 字符串转义两边规则相同（`\"` `\\` `\n` / 控制字符走 `\u00XX`），直接用 serde 的实现；
///   唯一的差别是落单代理项（JS 写成 `\ud800`），Rust 的 `String` 里不存在这种值。
pub fn js_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(number) => {
            let raw = number.as_f64().unwrap_or(f64::NAN);
            if raw.is_finite() {
                js_number_to_string(raw)
            } else {
                "null".to_string()
            }
        }
        Value::String(text) => quote_json_string(text),
        Value::Array(items) => {
            let body: Vec<String> = items.iter().map(js_stringify).collect();
            format!("[{}]", body.join(","))
        }
        Value::Object(map) => {
            // 数组下标键先、升序；其余保持插入序（`sort_by_key` 是稳定排序）。
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(key, _)| match array_index_key(key) {
                Some(index) => (0u8, index),
                None => (1u8, 0),
            });
            let body: Vec<String> = entries
                .into_iter()
                .map(|(key, item)| format!("{}:{}", quote_json_string(key), js_stringify(item)))
                .collect();
            format!("{{{}}}", body.join(","))
        }
    }
}

/// `"0"` / `"42"` 这类「数组下标」形式的键 → 数值；`"01"` / `"-1"` / `"1.5"` 一律返回
/// `None`（它们不是数组下标，按普通字符串键对待）。上限是 `2^32 - 2`。
fn array_index_key(key: &str) -> Option<u64> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    if !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index: u64 = key.parse().ok()?;
    if index > 4_294_967_294 {
        return None;
    }
    Some(index)
}

fn quote_json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// `Number.prototype.toString()` 的常用区间。
///
/// 整数直接给十进制（`1.0` → `"1"`）。`|x| >= 1e21` 与 `1e-7` 以下 JS 会改用指数
/// 记法，这里保持 Rust 的默认格式 —— 这个函数只在 uin / 缓存指纹这类整数字段上用，
/// 那些区间到不了。
pub(crate) fn js_number_to_string(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    if number == 0.0 {
        return "0".to_string();
    }
    if number.fract() == 0.0 && number.abs() < 1e21 {
        return format!("{number:.0}");
    }
    format!("{number}")
}

/// JS 的字符串转数字（`StringNumericLiteral`）。解析不出来给 `NaN`。
fn parse_js_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // 带符号的进制前缀在 JS 里是 NaN（`-0x10` 不合法），所以先看无符号前缀。
    if let Some(rest) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return match u64::from_str_radix(rest, 16) {
            Ok(value) => value as f64,
            Err(_) => f64::NAN,
        };
    }
    if let Some(rest) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        return match u64::from_str_radix(rest, 2) {
            Ok(value) => value as f64,
            Err(_) => f64::NAN,
        };
    }
    if let Some(rest) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        return match u64::from_str_radix(rest, 8) {
            Ok(value) => value as f64,
            Err(_) => f64::NAN,
        };
    }
    if !is_js_decimal_literal(trimmed) {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// `[+-]? ( digits [. digits?] | . digits ) ( [eE] [+-]? digits )?`
fn is_js_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        index += 1;
    }
    let integer_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let integer_digits = index - integer_start;
    let mut fraction_digits = 0;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let fraction_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        fraction_digits = index - fraction_start;
    }
    // `1.` 合法、`.5` 合法、`.` 不合法。
    if integer_digits == 0 && fraction_digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

/// JS 的空白字符集。注意它含 `U+FEFF`，且**不含** `U+0085`。
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n'
            | '\u{0B}'
            | '\u{0C}'
            | '\r'
            | ' '
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    ) || ('\u{2000}'..='\u{200A}').contains(&ch)
}

/// `text.replace(/\s+/g, ' ')`：把每段连续空白压成一个半角空格，**不 trim**。
///
/// 首尾若有空白会留下单个空格，调用方自己接 [`js_trim`]。汽水的 `normalizeText` 与
/// Spotify 的 `normalizeText` 都是先压、再 trim，共用这一份实现。
pub(crate) fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            in_run = true;
        } else {
            if in_run {
                out.push(' ');
                in_run = false;
            }
            out.push(ch);
        }
    }
    if in_run {
        out.push(' ');
    }
    out
}

/// JS 的 `String.prototype.trim()`。
///
/// **不能用 `str::trim()`**：Rust 按 Unicode `White_Space` 属性判空白，那个集合里有
/// `U+0085`（NEL），而 JS 的 `WhiteSpace` 生产式里没有它 —— `"\u{85}abc"` 在 JS 里
/// 原样保留 `NEL`，Rust 会削掉。反过来 `U+FEFF` 只在 JS 侧才算空白。两边的差集正好
/// 由 [`is_js_whitespace`] 表达。
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `Object.keys(v)` 的枚举顺序：先「数组下标」形式的键按数值升序，其余保持插入序。
///
/// 这个顺序是 JS 对象规范的一部分（`OrdinaryOwnPropertyKeys`），与插入先后无关：
/// `obj['b'] = 1; obj['10'] = 2` 枚举出来是 `['10', 'b']`。数组则是 `"0"`、`"1"`…
/// 标量与 `null` 没有自有属性，给空表。
pub(crate) fn js_object_keys(value: &Value) -> Vec<String> {
    match value {
        Value::Object(map) => {
            let mut indexed: Vec<(u64, &String)> = Vec::new();
            let mut plain: Vec<&String> = Vec::new();
            for key in map.keys() {
                match array_index_key(key) {
                    Some(index) => indexed.push((index, key)),
                    None => plain.push(key),
                }
            }
            indexed.sort_by_key(|(index, _)| *index);
            indexed
                .into_iter()
                .map(|(_, key)| key.clone())
                .chain(plain.into_iter().cloned())
                .collect()
        }
        Value::Array(items) => (0..items.len()).map(|index| index.to_string()).collect(),
        _ => Vec::new(),
    }
}

/// JS 的 `str.length`：UTF-16 码元数，不是字符数。
///
/// 原先在 [`crate::apple_music_lyrics`] 里私有，Apple Music 的搜索接口也要用同一套
/// 长度语义（`keywords.slice(0, 200)`），搬上来共用。
pub fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JS 的 `String.prototype.slice(0, max)`：按 **UTF-16 码元**截断。
///
/// 截断点落在代理对中间时 JS 会留一个孤立代理，而 Rust 的 `String` 存不下 ——
/// 这里往前退一格保留整个字符。实践中只用在 24 / 32 / 160 这类标签与 id 上限上，
/// 值都是中文与 ASCII，碰不到这条边界。
pub fn js_truncate(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if count + width > max {
            break;
        }
        out.push(ch);
        count += width;
    }
    out
}

/// JS 的 `Math.round`：向 +∞ 取半。
///
/// `f64::round` 是「远离零取整」，负半整数上会差 1（`Math.round(-0.5)` 是 `-0`，
/// `(-0.5f64).round()` 是 `-1`）。原先是 [`crate::apple_music_lyrics`] 的私有函数。
pub fn js_round(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// JS 的 `parseInt(text, 10)`：**前缀**解析，解析不出返回 `NaN`。
///
/// 与 [`js_number`] 的区别是本质的：`Number('12abc')` 是 `NaN`，而 `parseInt('12abc')`
/// 是 `12`；`Number('')` 是 `0`，`parseInt('')` 是 `NaN`。路由里到处是
/// `parseInt(raw || '0', 10) || 0`，这一层不能拿 `Number` 顶替。
///
/// 只实现了 `radix == 10`（目录里所有调用点都传 10），其它基数走 `debug_assert`
/// 后按十进制处理 —— 真需要时再补，别无声降级成"看起来对"的结果。
pub fn js_parse_int(text: &str, radix: u32) -> f64 {
    debug_assert_eq!(radix, 10, "js_parse_int 只实现了十进制");
    // `WhiteSpace` + `LineTerminator`：ASCII 那几个就够（查询串里不会有 U+00A0）。
    let trimmed = text.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1.0;
    if let Some(first) = chars.peek() {
        if *first == '-' {
            sign = -1.0;
            chars.next();
        } else if *first == '+' {
            chars.next();
        }
    }
    let mut digits = String::new();
    for ch in chars {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return f64::NAN;
    }
    // 逐位累加成 f64：JS 的 parseInt 也是 double，超长数字同样会丢精度。
    let mut value = 0.0_f64;
    for ch in digits.chars() {
        value = value * 10.0 + f64::from(ch as u8 - b'0');
    }
    sign * value
}

/// `firstPopulatedObject(list)`：第一个「是对象且有自有键」的候选，没有就给 `{}`。
///
/// 数组也算 `typeof 'object'`，但源码专门排除掉了 —— `Array.isArray(item)` 为真时跳过。
/// 网易云和 QQ 的资料归一化都用它挑 `vipInfo`，空对象不能把后面的真数据挡掉。
pub fn first_populated_object(candidates: &Value) -> Value {
    let list = candidates.as_array().cloned().unwrap_or_default();
    for item in list {
        if let Value::Object(map) = &item {
            if !map.is_empty() {
                return item;
            }
        }
    }
    Value::Object(Map::new())
}

/// 把 `f64` 放回 `Value`：整数值给整数（`1.0` → `1`），避免 JSON 里出现 `1.0`。
pub(crate) fn num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        return Value::from(value as i64);
    }
    Value::from(value)
}

// ---------- JSON 字段 / 文本 / 哈希的共享 helper ----------
//
// 这三类逻辑在 core 里原本各有十几份逐字复制的副本（平台映射、缓存、上报、
// cuefield 反馈等），语义完全一致；统一放这里，避免将来只修了其中一份。
// 语义不同的变体（如 `Map` 版 `field`、`&Value` 版 `text_or_empty`、按 key
// 取字段的 `qishui_auth::text_or_empty`）仍留在各自模块，不要盲目套用。

/// `value[key]`：只在 `value` 是 JSON 对象时取值，非对象/缺失返回 `None`。
pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// JS 的 `js_truthy(value) ? js_string(value) : ""`；`None` 视作缺失，返回空串。
///
/// 和 `&Value` 版（`Some(value)` 时等价）共用同一实现；注意和“只判 `null`”的
/// 变体不同：`0` / `""` / `false` 在这里按 JS falsy 归为空串。
pub(crate) fn text_or_empty(value: Option<&Value>) -> String {
    value
        .filter(|item| js_truthy(item))
        .map(js_string)
        .unwrap_or_default()
}

/// 小写十六进制 SHA-256；上报 journal key 与酷狗会员签名共用。
pub(crate) fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ---------- localeCompare ----------
//
// `a.localeCompare(b)` 是 ICU collation，**不是字节序**：中文按拼音、标点前置、
// 大小写只作次级权重。cuefield 反馈统计的 `byPair` 桶键是歌名（`晴天 -> 稻香`），
// 手写比较器必错，所以引 `icu_collator`。
//
// ## locale 跟着宿主走（与 JS 对齐）
//
// JS 的 `localeCompare` 不带参数时用**宿主默认 locale**。Rust 侧没有进程级 locale 的
// 可靠来源，所以按顺序取：环境变量 `MINERADIO_LOCALE` / `LC_ALL` / `LC_COLLATE` /
// `LANG`（去掉 `.UTF-8` 与 `@modifier`）→ Windows `GetUserDefaultLocaleName` →
// `zh-CN` 兜底。解析失败或 ICU 建不出 collator 时同样落回 `zh-CN`。
//
// 录制机是 zh-CN，fixture 里按 zh-CN 排的桶序保持不变；换到 en-US 机器上，两边
// 会一致地改成 en-US 的 collation（固定 zh-CN 会与 JS 在 en-US 下不一致）。

/// 读取宿主默认 locale（见上面的取值顺序）。
pub fn host_locale() -> String {
    for key in ["MINERADIO_LOCALE", "LC_ALL", "LC_COLLATE", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() && value != "C" && value != "POSIX" {
                return normalize_locale(value);
            }
        }
    }
    #[cfg(windows)]
    if let Some(locale) = windows_default_locale() {
        return locale;
    }
    "zh-CN".to_string()
}

/// `zh_CN.UTF-8@euro` → `zh-CN`；ICU 只认 BCP-47 形式。
fn normalize_locale(raw: &str) -> String {
    let base = raw.split(['.', '@']).next().unwrap_or(raw);
    base.replace('_', "-")
}

#[cfg(windows)]
fn windows_default_locale() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buffer = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return None;
    }
    let text = String::from_utf16(&buffer[..(length as usize - 1)]).ok()?;
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 按指定 locale 建 collator；locale 非法或 ICU 建不出来时落回 `zh-CN`。
fn collator_for(locale: &str) -> icu_collator::CollatorBorrowed<'static> {
    use icu_collator::options::CollatorOptions;
    use icu_collator::{CollatorBorrowed, CollatorPreferences};
    let build = |raw: &str| -> Option<CollatorBorrowed<'static>> {
        let parsed = raw.parse::<icu_locale_core::Locale>().ok()?;
        let prefs: CollatorPreferences = parsed.into();
        CollatorBorrowed::try_new(prefs, CollatorOptions::default()).ok()
    };
    build(locale)
        .or_else(|| build("zh-CN"))
        .expect("zh-CN collator 必须能建出来")
}

/// 在指定 locale 下比较（测试用；生产走 locale_compare）。
pub fn locale_compare_in(locale: &str, left: &str, right: &str) -> std::cmp::Ordering {
    collator_for(locale).compare(left, right)
}

/// 复刻 JS 不带参数的 `a.localeCompare(b)`：用宿主默认 locale 的 ICU collation。
///
/// 排序用：`Ordering::Less` 对应 JS 的负数返回值。**相等时返回 `Equal`** ——
/// JS 的 `localeCompare` 对 collation 等价的串（如全角/半角同形）也回 0，
/// 配合稳定排序（`sort_by`）保持插入序，与 `Array.prototype.sort` 一致。
pub fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    use std::sync::OnceLock;
    static COLLATOR: OnceLock<icu_collator::CollatorBorrowed<'static>> = OnceLock::new();
    let collator = COLLATOR.get_or_init(|| collator_for(&host_locale()));
    collator.compare(left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `localeCompare` 的 zh-CN 基准顺序 —— 与 V8 逐项一致（spike 验证过）。
    ///
    /// 这条测试是「码点序 vs collation」的分水岭：把 `locale_compare` 换回
    /// `str::cmp`，`北京 -> 上海` 就会排到 `A -> B` 后面去。
    #[test]
    fn locale_compare_follows_the_requested_locale() {
        // 同一个比较在 zh-CN 与 en-US 下的相对顺序不同 —— 固定 zh-CN 会与
        // en-US 机器上的 JS 不一致。
        assert_eq!(
            locale_compare_in("zh-CN", "北京 -> 上海", "A -> B"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            locale_compare_in("en-US", "北京 -> 上海", "A -> B"),
            std::cmp::Ordering::Greater
        );
        assert!(!host_locale().is_empty());
    }

    #[test]
    fn locale_compare_matches_v8_zh_cn() {
        let keys = [
            "晴天 -> 稻香",
            "七里香 -> 晴天",
            "A -> B",
            "abc -> def",
            "_x -> y",
            "Zebra -> Apple",
            "北京 -> 上海",
            "123 -> 456",
        ];
        let mut sorted: Vec<&str> = keys.to_vec();
        sorted.sort_by(|a, b| locale_compare_in("zh-CN", a, b));
        assert_eq!(
            sorted,
            [
                "_x -> y",
                "123 -> 456",
                "北京 -> 上海",
                "七里香 -> 晴天",
                "晴天 -> 稻香",
                "A -> B",
                "abc -> def",
                "Zebra -> Apple",
            ]
        );
    }

    /// collation 等价的串必须回 `Equal`（配合稳定排序保持插入序）。
    #[test]
    fn locale_compare_reports_equal_for_identical_text() {
        assert_eq!(locale_compare("晴天", "晴天"), std::cmp::Ordering::Equal);
        assert_eq!(locale_compare("", ""), std::cmp::Ordering::Equal);
    }

    /// ISO 时间串上 collation 与码点序等价 —— `failedSamples` 的排序不需要 ICU。
    #[test]
    fn locale_compare_agrees_with_byte_order_on_iso_timestamps() {
        let stamps = [
            "2026-12-04T10:00:00.000Z",
            "2026-12-04T09:00:00.000Z",
            "2026-12-03T23:59:59.999Z",
        ];
        let mut by_collation: Vec<&str> = stamps.to_vec();
        by_collation.sort_by(|a, b| locale_compare(a, b));
        let mut by_bytes: Vec<&str> = stamps.to_vec();
        by_bytes.sort_unstable();
        assert_eq!(by_collation, by_bytes);
    }

    /// `parseInt` 是前缀解析：这是它与 `Number()` 唯一不能互相顶替的地方。
    #[test]
    fn js_parse_int_reads_a_prefix_and_gives_nan_for_nothing() {
        assert_eq!(js_parse_int("12", 10), 12.0);
        assert_eq!(js_parse_int("12abc", 10), 12.0);
        assert_eq!(js_parse_int("  -34.9", 10), -34.0);
        assert_eq!(js_parse_int("+8", 10), 8.0);
        // `, 10` 的基数：十六进制前缀读到 `x` 就停。
        assert_eq!(js_parse_int("0x10", 10), 0.0);
        assert!(js_parse_int("", 10).is_nan());
        assert!(js_parse_int("abc", 10).is_nan());
        assert!(js_parse_int("-", 10).is_nan());
        assert!(js_parse_int("   ", 10).is_nan());
    }
}
