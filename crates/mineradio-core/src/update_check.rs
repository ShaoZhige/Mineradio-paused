//! `server/server.js` 的**更新检查**层：仓库配置、镜像线路、版本比较、
//! GitHub Release 正文清洗、清单归一、错误分类、`latest.yml` 解析。
//!
//! 这一层只有纯函数；真正发请求的部分（`fetchLatestUpdateInfo` /
//! `fetchTextFromCandidates` / `readUpdateManifest`）留给 axum 分发那一刀。
//!
//! ## 六个按 Rust 直觉会写错的地方
//!
//! 1. **`x || ''` 之后 `.trim()` 是 JS 的 trim**：`U+FEFF` 算空白、`U+0085` 不算，
//!    用 [`js_trim`]，不是 `str::trim`。
//! 2. **`str.length` / `slice(0, n)` 都是 UTF-16 码元**：标签截 24 字符、URL 上限
//!    2048 都按码元算，用 [`js_len`] 与 [`slice_utf16`]。
//! 3. **`parseInt(n, 10)` 不是 `str::parse`**：`parseInt('12abc')` 是 `12`、
//!    `parseInt('x')` 是 `NaN`，而 `compare_versions` 里 `NaN || 0` 归 0。
//! 4. **`new URL(raw).toString()` 会做一次归一化**：host 小写、默认端口去掉、
//!    `a/../b` 折成 `b`、非 ASCII 路径转百分号。用 `url` crate 的 `as_str()`，
//!    不要自己拼字符串。
//! 5. **`base.replace(/\/+$/, '/')` 只在有尾斜杠时压缩**：`https://m`（无尾斜杠）
//!    拼出来是 `https://mhttps://…`，看着像 bug，但线上就是这样，照抄。
//! 6. **`readUpdateConfig` / `readUpdateMirrors` 读 `process.env`**：Rust 侧没有
//!    全局环境，改成显式的 `env` 参数（`{MINERADIO_UPDATE_*: …}`），宿主传
//!    `std::env` 里那几个键即可。
//!
//! 录制见 `scripts/record-update-misc.js`（254 条），回放见
//! `tests/update_check_recorded.rs`。

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde_json::{Map, Value};
use url::Url;

use crate::js::{field, text_or_empty};
use crate::js::{is_js_whitespace, js_len, js_string, js_trim, js_truncate, js_truthy};

/// `a.b || a.c || …`
fn chain(source: &Value, keys: &[&str]) -> Option<Value> {
    keys.iter()
        .find_map(|key| field(source, key).filter(|item| js_truthy(item)))
        .cloned()
}

/// `env.NAME || env.OTHER || … || ''`
fn env_text(env: &Value, keys: &[&str]) -> String {
    text_or_empty(chain(env, keys).as_ref())
}

/// `parseInt(text, 10)`：跳过前导空白、读可选符号 + 连续十进制数字，其余部分忽略。
fn parse_int_prefix(text: &str) -> f64 {
    let trimmed = text.trim_start_matches(is_js_whitespace);
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1.0;
    if let Some(&first) = chars.peek() {
        if first == '-' {
            sign = -1.0;
            chars.next();
        } else if first == '+' {
            chars.next();
        }
    }
    let mut digits = String::new();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .parse::<f64>()
        .map(|value| value * sign)
        .unwrap_or(f64::NAN)
}

/// 正则以 `/i` 匹配时用的 ASCII 大小写折叠：先转小写再做字面判断。
fn has_scheme(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn repo_direct_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"^([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)$").expect("仓库直连正则"))
}

fn repo_github_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r"(?i)github\.com[:/]([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?(?:[#/?].*)?$",
        )
        .expect("仓库 URL 正则")
    })
}

/// `parseGitHubRepository(input)`：`{owner, repo}` 或 `null`。
pub fn parse_github_repository(input: &Value) -> Value {
    let raw = js_trim(&text_or_empty(Some(input))).to_string();
    if raw.is_empty() {
        return Value::Null;
    }
    let build = |owner: &str, repo: &str| {
        let mut out = Map::new();
        out.insert("owner".to_string(), Value::from(owner));
        out.insert("repo".to_string(), Value::from(strip_git_suffix(repo)));
        Value::Object(out)
    };
    if let Some(captures) = repo_direct_regex().captures(&raw) {
        return build(&captures[1], &captures[2]);
    }
    if let Some(captures) = repo_github_regex().captures(&raw) {
        return build(&captures[1], &captures[2]);
    }
    Value::Null
}

/// `repo.replace(/\.git$/i, '')`。
fn strip_git_suffix(repo: &str) -> String {
    let lower = repo.to_ascii_lowercase();
    if lower.ends_with(".git") {
        repo[..repo.len() - 4].to_string()
    } else {
        repo.to_string()
    }
}

/// `parseUpdateMirrorList(value)`。
pub fn parse_update_mirror_list(value: &Value) -> Value {
    if value.is_array() {
        return value.clone();
    }
    let text = text_or_empty(Some(value));
    Value::Array(
        text.split(['\n', ',', ';'])
            .map(Value::from)
            .collect::<Vec<_>>(),
    )
}

/// `readUpdateMirrors(local)`（`process.env` 换成 `env` 参数）。
pub fn read_update_mirrors(local: &Value, env: &Value) -> Value {
    let env_mirrors = env_text(
        env,
        &["MINERADIO_UPDATE_MIRRORS", "MINERADIO_UPDATE_MIRROR"],
    );
    let raw = if !env_mirrors.is_empty() {
        parse_update_mirror_list(&Value::String(env_mirrors))
    } else {
        let fallback = chain(local, &["mirrors", "downloadMirrors"])
            .unwrap_or_else(|| Value::Array(Vec::new()));
        parse_update_mirror_list(&fallback)
    };
    let mut seen = std::collections::HashSet::new();
    let mut mirrors = Vec::new();
    for item in raw.as_array().cloned().unwrap_or_default() {
        let url = js_trim(&text_or_empty(Some(&item))).to_string();
        if !has_scheme(&url) {
            continue;
        }
        let key = url.trim_end_matches('/').to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        mirrors.push(Value::from(url));
    }
    mirrors.truncate(6);
    Value::Array(mirrors)
}

/// `buildMirrorUrl(originalUrl, mirror)`。
pub fn build_mirror_url(original_url: &Value, mirror: &Value) -> String {
    let source = js_trim(&text_or_empty(Some(original_url))).to_string();
    let base = js_trim(&text_or_empty(Some(mirror))).to_string();
    if !has_scheme(&source) || !has_scheme(&base) {
        return String::new();
    }
    if base.contains("{encodedUrl}") {
        return base.replace("{encodedUrl}", &crate::js::encode_uri_component(&source));
    }
    if base.contains("{url}") {
        return base.replace("{url}", &source);
    }
    let trimmed = base.trim_end_matches('/');
    let rebuilt = if trimmed.len() == base.len() {
        // 没有尾斜杠：`replace(/\/+$/, '/')` 不匹配，原样返回。
        base.clone()
    } else {
        format!("{trimmed}/")
    };
    format!("{rebuilt}{source}")
}

/// `uniqueDownloadCandidates(urls, opts)`。`UPDATE_CONFIG` 的两个字段展开成参数。
pub fn unique_download_candidates(
    urls: &Value,
    use_mirrors: bool,
    mirrors: &Value,
    prefer_mirrors: bool,
) -> Value {
    let list = match urls {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    };
    let direct_urls: Vec<String> = list
        .iter()
        .map(|item| js_trim(&text_or_empty(Some(item))).to_string())
        .filter(|url| has_scheme(url))
        .collect();
    let direct_set: std::collections::HashSet<String> =
        direct_urls.iter().map(|url| url.to_lowercase()).collect();
    let mirror_list: Vec<String> = if use_mirrors {
        mirrors
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|item| text_or_empty(Some(item)))
            .collect()
    } else {
        Vec::new()
    };

    let mut mirrored = Vec::new();
    for source in &direct_urls {
        for (index, mirror) in mirror_list.iter().enumerate() {
            let url =
                build_mirror_url(&Value::from(source.as_str()), &Value::from(mirror.as_str()));
            if !url.is_empty() {
                let mut entry = Map::new();
                entry.insert("url".to_string(), Value::from(url));
                entry.insert(
                    "label".to_string(),
                    Value::from(format!("国内加速线路 {}", index + 1)),
                );
                entry.insert("mirrored".to_string(), Value::Bool(true));
                mirrored.push(Value::Object(entry));
            }
        }
    }

    let direct: Vec<Value> = direct_urls
        .iter()
        .map(|url| {
            let mut entry = Map::new();
            entry.insert("url".to_string(), Value::from(url.as_str()));
            entry.insert(
                "label".to_string(),
                Value::from(if direct_set.contains(&url.to_lowercase()) {
                    "GitHub 直连"
                } else {
                    "下载线路"
                }),
            );
            entry.insert("mirrored".to_string(), Value::Bool(false));
            Value::Object(entry)
        })
        .collect();

    let ordered: Vec<Value> = if prefer_mirrors {
        mirrored.into_iter().chain(direct).collect()
    } else {
        direct.into_iter().chain(mirrored).collect()
    };
    let mut seen = std::collections::HashSet::new();
    Value::Array(
        ordered
            .into_iter()
            .filter(|item| {
                let key = text_or_empty(field(item, "url")).to_lowercase();
                seen.insert(key)
            })
            .collect(),
    )
}

/// `normalizeVersion(value)`。
pub fn normalize_version(value: &Value) -> String {
    let raw = js_trim(&text_or_empty(Some(value))).to_string();
    let stripped = raw
        .strip_prefix('v')
        .or_else(|| raw.strip_prefix('V'))
        .map(|rest| rest.to_string())
        .unwrap_or(raw);
    let no_build = match stripped.find('+') {
        Some(index) => stripped[..index].to_string(),
        None => stripped,
    };
    match no_build.find('-') {
        Some(index) => no_build[..index].to_string(),
        None => no_build,
    }
}

/// `compareVersions(a, b)`：`1` / `0` / `-1`。
pub fn compare_versions(left: &Value, right: &Value) -> i64 {
    let parse = |value: &Value| -> Vec<f64> {
        normalize_version(value)
            .split('.')
            .map(|part| {
                let parsed = parse_int_prefix(part);
                if parsed.is_finite() && parsed != 0.0 {
                    parsed
                } else {
                    0.0
                }
            })
            .collect()
    };
    let aa = parse(left);
    let bb = parse(right);
    let len = aa.len().max(bb.len()).max(3);
    for index in 0..len {
        let a = aa.get(index).copied().unwrap_or(0.0);
        let b = bb.get(index).copied().unwrap_or(0.0);
        if a > b {
            return 1;
        }
        if a < b {
            return -1;
        }
    }
    0
}

/// `cleanReleaseLine(line)`。
pub fn clean_release_line(line: &Value) -> String {
    let mut text = text_or_empty(Some(line));
    for (regex, replacement) in clean_release_regexes() {
        text = regex.replace_all(&text, *replacement).to_string();
    }
    js_trim(&text).to_string()
}

fn clean_release_regexes() -> &'static [(Regex, &'static str)] {
    static CELL: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    CELL.get_or_init(|| {
        vec![
            (Regex::new(r"^\s*#{1,6}\s*").unwrap(), ""),
            (Regex::new(r"^\s*[-*]\s+").unwrap(), ""),
            (Regex::new(r"^\s*\d+[.)]\s+").unwrap(), ""),
            (Regex::new(r"\*\*").unwrap(), ""),
            (Regex::new(r"`").unwrap(), ""),
        ]
    })
}

fn ws_class() -> &'static str {
    // JS `\s`：含 U+FEFF、不含 U+0085。
    r"[\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]"
}

fn boilerplate_regexes() -> &'static Vec<Regex> {
    static CELL: OnceLock<Vec<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        let mut specs: Vec<String> = vec![
            r"(?i)^(?:what'?s changed|changes|changelog|full changelog|更新日志|更新内容)$".to_string(),
            r"(?i)^Mineradio\s+v?\d+(?:\.\d+)*$".to_string(),
            r"(?i)https?://".to_string(),
            r"(?i)^(?:下载|下载地址|网盘|夸克盘|百度(?:云|网盘)|蓝奏(?:云|网盘)|安装包|完整安装包|补丁包|快速补丁)(?:[：:]|$)"
                .to_string(),
            r"(?i)^(?:完整安装包|安装包|补丁包|快速补丁|SHA-?256\s*校验文件|校验文件|校验和)\s*[：:]".to_string(),
            r"(?i)Mineradio-\d+(?:\.\d+)*[A-Za-z0-9.-]*-(?:Setup\.exe|SHA256SUMS\.txt)".to_string(),
            r"(?i)^[0-9a-f]{32,128}\s{1,}\S+".to_string(),
        ];
        specs.drain(..).map(|spec| Regex::new(&spec).expect("发布样板正则")).collect()
    })
}

/// `releaseNoteLineIsBoilerplate(text)`。
pub fn release_note_line_is_boilerplate(text: &Value) -> bool {
    let value = text_or_empty(Some(text));
    if value.is_empty() {
        return true;
    }
    boilerplate_regexes()
        .iter()
        .any(|regex| regex.is_match(&value))
}

fn download_heading_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(r"(?i)^#{1,6}\s*(?:下载|下载与校验|下载地址)\s*$").expect("下载小节正则")
    })
}

fn html_comment_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"(?i)<!--[\s\S]*?-->").expect("注释正则"))
}

/// `extractReleaseNotes(body)`。
pub fn extract_release_notes(body: &Value) -> Vec<String> {
    const LIMIT: usize = 30;
    const MAX_CHARS: usize = 320;
    let raw = text_or_empty(Some(body));
    let mut notes = Vec::new();
    for line in raw.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = js_trim(line).to_string();
        if trimmed.is_empty() {
            continue;
        }
        if download_heading_regex().is_match(&trimmed) {
            break;
        }
        if html_comment_regex().is_match(&trimmed) {
            continue;
        }
        let text = clean_release_line(&Value::from(trimmed.as_str()));
        if text.is_empty() {
            continue;
        }
        if release_note_line_is_boilerplate(&Value::from(text.as_str())) {
            continue;
        }
        if js_len(&text) > MAX_CHARS {
            continue;
        }
        notes.push(text);
        if notes.len() >= LIMIT {
            break;
        }
    }
    notes
}

/// `releaseNoteSummary(notes)`。
pub fn release_note_summary(notes: &Value) -> String {
    const SUMMARY_CHARS: usize = 96;
    let first = notes
        .as_array()
        .and_then(|list| list.iter().find(|item| js_truthy(item)))
        .map(js_string)
        .unwrap_or_default();
    if first.is_empty() {
        return String::new();
    }
    if js_len(&first) > SUMMARY_CHARS {
        format!("{}…", js_trim(&js_truncate(&first, SUMMARY_CHARS)))
    } else {
        first
    }
}

/// `safeExternalUpdateUrl(value)`。
pub fn safe_external_update_url(value: &Value) -> String {
    let raw = js_trim(&text_or_empty(Some(value))).to_string();
    if raw.is_empty() || js_len(&raw) > 2048 {
        return String::new();
    }
    match Url::parse(&raw) {
        Ok(parsed) => {
            if parsed.scheme() != "https" {
                return String::new();
            }
            parsed.as_str().to_string()
        }
        Err(_) => String::new(),
    }
}

/// `normalizeUpdateDownloadPages(values, fallbackLabel)`。
pub fn normalize_update_download_pages(values: &Value, fallback_label: &Value) -> Value {
    let source: Vec<Value> = match values {
        Value::Array(items) => items.clone(),
        other if js_truthy(other) => vec![other.clone()],
        _ => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut pages = Vec::new();
    for (index, value) in source.iter().enumerate() {
        let item = if matches!(value, Value::Object(_)) {
            value.clone()
        } else {
            let mut map = Map::new();
            map.insert("url".to_string(), value.clone());
            Value::Object(map)
        };
        let url = safe_external_update_url(
            &chain(&item, &["url", "href", "downloadPageUrl", "externalUrl"])
                .unwrap_or(Value::Null),
        );
        if url.is_empty() || seen.contains(&url) {
            continue;
        }
        // `item.label || item.name || fallbackLabel || 下载线路 N`
        let raw_label = chain(&item, &["label", "name"])
            .or_else(|| {
                if js_truthy(fallback_label) {
                    Some(fallback_label.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| Value::from(format!("下载线路 {}", index + 1)));
        let cleaned = clean_release_line(&Value::from(js_string(&raw_label)))
            .chars()
            .filter(|ch| *ch != '<' && *ch != '>' && *ch != '|')
            .collect::<String>();
        let label = {
            let sliced = js_trim(&js_truncate(&cleaned, 24)).to_string();
            if sliced.is_empty() {
                format!("下载线路 {}", index + 1)
            } else {
                sliced
            }
        };
        // `[<>\s|]` 里的 `\s` 也是 JS 的字符集。
        let password = chain(&item, &["password"])
            .map(|item| {
                js_string(&item)
                    .chars()
                    .filter(|ch| *ch != '<' && *ch != '>' && *ch != '|' && !is_js_whitespace(*ch))
                    .collect::<String>()
            })
            .map(|text| js_truncate(&text, 24))
            .unwrap_or_default();
        seen.insert(url.clone());
        let mut page = Map::new();
        page.insert("label".to_string(), Value::from(label));
        page.insert("url".to_string(), Value::from(url));
        if !password.is_empty() {
            page.insert("password".to_string(), Value::from(password));
        }
        pages.push(Value::Object(page));
    }
    pages.truncate(6);
    Value::Array(pages)
}

fn download_page_hidden_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r"<!--\s*mineradio-download-page\s*:\s*(?:([^|<>\r\n]{1,32})\s*\|\s*)?(https://[^\s<>]+)\s*-->",
        )
        .expect("隐藏下载页正则")
    })
}

fn download_page_visible_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        let spec = format!(
            r"(?im)^[{}]*[-*]?[{}]*(夸克盘|百度(?:云|网盘)|蓝奏(?:云|网盘)|网盘|下载(?:地址|页面|链接)?)[{}]*[:：][{}]*(?:\[[^\]]*\]\()?(https://[^{}<>)\]]+)",
            ws_class(),
            ws_class(),
            ws_class(),
            ws_class(),
            ws_class()
        );
        Regex::new(&spec).expect("可见下载页正则")
    })
}

fn download_password_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(r"<!--\s*mineradio-download-password\s*:\s*([^|<>\r\n]{1,24})\s*\|\s*([^\s<>\r\n]{1,24})\s*-->")
            .expect("密码标记正则")
    })
}

fn legacy_password_regex() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        let spec = format!(
            r"密码[{}]*[:：]?[{}]*([A-Za-z0-9]{{2,24}})",
            ws_class(),
            ws_class()
        );
        Regex::new(&spec).expect("旧版密码正则")
    })
}

/// `extractReleaseDownloadPages(body)`。
pub fn extract_release_download_pages(body: &Value) -> Value {
    let raw = text_or_empty(Some(body));
    let mut pages: Vec<(String, String)> = Vec::new();
    for captures in download_page_hidden_regex().captures_iter(&raw) {
        let label = captures
            .get(1)
            .map(|item| js_trim(item.as_str()).to_string())
            .unwrap_or_default();
        let url = captures
            .get(2)
            .map(|item| item.as_str().to_string())
            .unwrap_or_default();
        pages.push((label, url));
    }
    if pages.is_empty() {
        for captures in download_page_visible_regex().captures_iter(&raw) {
            let label = captures
                .get(1)
                .map(|item| item.as_str().to_string())
                .unwrap_or_default();
            let url = captures
                .get(2)
                .map(|item| item.as_str().to_string())
                .unwrap_or_default();
            pages.push((label, url));
        }
    }
    for captures in download_password_regex().captures_iter(&raw) {
        let label = captures
            .get(1)
            .map(|item| js_trim(item.as_str()).to_lowercase())
            .unwrap_or_default();
        let password = captures
            .get(2)
            .map(|item| js_trim(item.as_str()).to_string())
            .unwrap_or_default();
        if password.is_empty() {
            continue;
        }
        for page in pages.iter_mut() {
            let page_label = page.0.to_lowercase();
            if page_label.is_empty() {
                continue;
            }
            if page_label == label || page_label.contains(&label) || label.contains(&page_label) {
                page.1 = format!("{}\u{1}{}", page.1, password);
            }
        }
    }
    if pages
        .iter()
        .any(|page| page.0.contains("蓝奏") && !page.1.contains('\u{1}'))
    {
        if let Some(captures) = legacy_password_regex().captures(&raw) {
            let password = captures
                .get(1)
                .map(|item| item.as_str().to_string())
                .unwrap_or_default();
            for page in pages.iter_mut() {
                if page.0.contains("蓝奏") && !page.1.contains('\u{1}') {
                    page.1 = format!("{}\u{1}{}", page.1, password);
                }
            }
        }
    }
    let normalized: Vec<Value> = pages
        .into_iter()
        .map(|(label, packed)| {
            let (url, password) = match packed.split_once('\u{1}') {
                Some((url, password)) => (url.to_string(), password.to_string()),
                None => (packed, String::new()),
            };
            let mut map = Map::new();
            map.insert("label".to_string(), Value::from(label));
            map.insert("url".to_string(), Value::from(url));
            if !password.is_empty() {
                map.insert("password".to_string(), Value::from(password));
            }
            Value::Object(map)
        })
        .collect();
    // 原函数这里没传 fallbackLabel，label 兜底走 `下载线路 N`。
    normalize_update_download_pages(&Value::Array(normalized), &Value::Null)
}

/// `readUpdateConfig(pkg)`（`process.env` 换成 `env` 参数）。
pub fn read_update_config(pkg: &Value, env: &Value) -> Value {
    let local = field(pkg, "mineradio")
        .and_then(|item| field(item, "update"))
        .filter(|item| js_truthy(item))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let disabled = matches!(field(&local, "disabled"), Some(Value::Bool(true)))
        || text_or_empty(field(&local, "provider")) == "none";
    let mut out = Map::new();
    if disabled {
        out.insert(
            "provider".to_string(),
            chain(&local, &["provider"]).unwrap_or_else(|| Value::from("none")),
        );
        out.insert("owner".to_string(), Value::from(""));
        out.insert("repo".to_string(), Value::from(""));
        out.insert("configured".to_string(), Value::Bool(false));
        out.insert("disabled".to_string(), Value::Bool(true));
        out.insert("preview".to_string(), Value::Bool(false));
        out.insert("preferMirrors".to_string(), Value::Bool(false));
        out.insert("mirrors".to_string(), Value::Array(Vec::new()));
        out.insert("manifest".to_string(), Value::from(""));
        return Value::Object(out);
    }
    let repo_hint = chain(env, &["MINERADIO_UPDATE_REPOSITORY", "GITHUB_REPOSITORY"])
        .or_else(|| chain(&local, &["repository", "github"]))
        .or_else(|| {
            field(pkg, "repository").and_then(|repo| match repo {
                Value::Object(_) => field(repo, "url").filter(|item| js_truthy(item)).cloned(),
                other if js_truthy(other) => Some(other.clone()),
                _ => None,
            })
        })
        .unwrap_or(Value::Null);
    let parsed = parse_github_repository(&repo_hint);
    let owner = chain(env, &["MINERADIO_UPDATE_OWNER"])
        .or_else(|| chain(&local, &["owner"]))
        .map(|item| js_string(&item))
        .or_else(|| field(&parsed, "owner").map(js_string))
        .unwrap_or_default();
    let repo = chain(env, &["MINERADIO_UPDATE_REPO"])
        .or_else(|| chain(&local, &["repo"]))
        .map(|item| js_string(&item))
        .or_else(|| field(&parsed, "repo").map(js_string))
        .unwrap_or_default();

    out.insert(
        "provider".to_string(),
        chain(&local, &["provider"]).unwrap_or_else(|| Value::from("github")),
    );
    out.insert("owner".to_string(), Value::from(owner.clone()));
    out.insert("repo".to_string(), Value::from(repo.clone()));
    out.insert(
        "configured".to_string(),
        Value::Bool(!owner.is_empty() && !repo.is_empty()),
    );
    out.insert("disabled".to_string(), Value::Bool(false));
    out.insert(
        "preview".to_string(),
        Value::Bool(!matches!(
            field(&local, "preview"),
            Some(Value::Bool(false))
        )),
    );
    out.insert(
        "preferMirrors".to_string(),
        Value::Bool(!matches!(
            field(&local, "preferMirrors"),
            Some(Value::Bool(false))
        )),
    );
    out.insert("mirrors".to_string(), read_update_mirrors(&local, env));
    out.insert(
        "manifest".to_string(),
        Value::from(env_text(
            env,
            &[
                "MINERADIO_UPDATE_MANIFEST",
                "MINERADIO_UPDATE_MANIFEST_URL",
                "MINERADIO_UPDATE_MANIFEST_FILE",
            ],
        )),
    );
    Value::Object(out)
}

fn manifest_pages(values: &Value) -> Value {
    normalize_update_download_pages(values, &Value::from("网盘下载"))
}

/// `normalizeManifestUpdateInfo(data)`。
pub fn normalize_manifest_update_info(
    data: &Value,
    app_version: &str,
    fallback_notes: &Value,
) -> Value {
    let release = field(data, "release")
        .filter(|item| js_truthy(item))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let latest_candidate = chain(data, &["latestVersion", "version"])
        .or_else(|| chain(&release, &["version", "tagName", "tag_name", "name"]))
        .unwrap_or_else(|| Value::from(app_version));
    let normalized = normalize_version(&latest_candidate);
    let latest_version = if normalized.is_empty() {
        app_version.to_string()
    } else {
        normalized
    };
    let html_url = safe_external_update_url(
        &chain(&release, &["htmlUrl", "html_url"])
            .or_else(|| chain(data, &["htmlUrl"]))
            .unwrap_or(Value::Null),
    );
    let legacy_external_url = safe_external_update_url(
        &chain(&release, &["downloadPageUrl", "externalUrl", "downloadUrl"])
            .or_else(|| chain(data, &["downloadPageUrl", "externalUrl", "downloadUrl"]))
            .unwrap_or(Value::Null),
    );
    let explicit_pages = field(&release, "downloadPages")
        .filter(|item| item.is_array())
        .cloned()
        .or_else(|| {
            field(data, "downloadPages")
                .filter(|item| item.is_array())
                .cloned()
        });
    let explicit = explicit_pages
        .clone()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let mut download_pages = manifest_pages(&explicit);
    if explicit_pages.is_none() && !legacy_external_url.is_empty() {
        if let Value::Array(items) = &mut download_pages {
            let mut page = Map::new();
            page.insert("label".to_string(), Value::from("网盘下载"));
            page.insert("url".to_string(), Value::from(legacy_external_url.clone()));
            items.insert(0, Value::Object(page));
        }
    }
    let external_url = download_pages
        .as_array()
        .and_then(|list| list.first())
        .and_then(|item| field(item, "url"))
        .map(js_string)
        .unwrap_or_default();
    let download_page_url = if external_url.is_empty() {
        html_url.clone()
    } else {
        external_url.clone()
    };
    let body = chain(&release, &["body"]).or_else(|| chain(data, &["body"]));
    let notes: Vec<String> = match field(&release, "notes").and_then(|item| item.as_array()) {
        Some(list) if !list.is_empty() => list
            .iter()
            .take(30)
            .map(clean_release_line)
            .filter(|text| {
                !text.is_empty() && !release_note_line_is_boilerplate(&Value::from(text.as_str()))
            })
            .collect(),
        _ => {
            let extracted = extract_release_notes(&body.clone().unwrap_or(Value::Null));
            if extracted.is_empty() {
                fallback_notes
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .map(js_string)
                    .collect()
            } else {
                extracted
            }
        }
    };
    let summary = chain(&release, &["summary"])
        .or_else(|| chain(data, &["summary"]))
        .map(|item| js_string(&item))
        .or_else(|| {
            let computed = release_note_summary(&Value::Array(
                notes
                    .iter()
                    .map(|item| Value::from(item.as_str()))
                    .collect(),
            ));
            if computed.is_empty() {
                None
            } else {
                Some(computed)
            }
        })
        .unwrap_or_else(|| "发现新版本，建议更新。".to_string());

    let mut release_out = Map::new();
    release_out.insert(
        "tagName".to_string(),
        chain(&release, &["tagName", "tag_name"])
            .or_else(|| chain(data, &["tagName"]))
            .unwrap_or_else(|| Value::from(format!("v{latest_version}"))),
    );
    release_out.insert(
        "name".to_string(),
        chain(&release, &["name"])
            .or_else(|| chain(data, &["name"]))
            .unwrap_or_else(|| Value::from(format!("Mineradio v{latest_version}"))),
    );
    release_out.insert("version".to_string(), Value::from(latest_version.clone()));
    release_out.insert(
        "publishedAt".to_string(),
        chain(&release, &["publishedAt", "published_at"])
            .or_else(|| chain(data, &["publishedAt"]))
            .unwrap_or_else(|| Value::from("")),
    );
    release_out.insert("htmlUrl".to_string(), Value::from(html_url));
    release_out.insert("externalUrl".to_string(), Value::from(external_url.clone()));
    release_out.insert(
        "downloadPageUrl".to_string(),
        Value::from(download_page_url),
    );
    release_out.insert("downloadPages".to_string(), download_pages);
    release_out.insert("downloadUrl".to_string(), Value::from(external_url));
    release_out.insert("asset".to_string(), Value::Null);
    release_out.insert("patch".to_string(), Value::Null);
    release_out.insert("patchAvailable".to_string(), Value::Bool(false));
    release_out.insert("summary".to_string(), Value::from(summary));
    release_out.insert(
        "notes".to_string(),
        Value::Array(
            notes
                .iter()
                .map(|item| Value::from(item.as_str()))
                .collect(),
        ),
    );

    let update_available = match field(data, "updateAvailable") {
        Some(value) if !value.is_null() => js_truthy(value),
        _ => {
            compare_versions(
                &Value::from(latest_version.as_str()),
                &Value::from(app_version),
            ) > 0
        }
    };

    let mut out = Map::new();
    out.insert("configured".to_string(), Value::Bool(true));
    out.insert("preview".to_string(), Value::Bool(false));
    out.insert("updateAvailable".to_string(), Value::Bool(update_available));
    out.insert("currentVersion".to_string(), Value::from(app_version));
    out.insert("latestVersion".to_string(), Value::from(latest_version));
    out.insert("release".to_string(), Value::Object(release_out));
    out.insert("source".to_string(), Value::from("manifest"));
    Value::Object(out)
}

/// `localUpdateFallback(reason, opts)`。
pub fn local_update_fallback(
    reason: &Value,
    configured: bool,
    preview: bool,
    app_version: &str,
    fallback_notes: &Value,
) -> Value {
    let mut release = Map::new();
    release.insert(
        "tagName".to_string(),
        Value::from(format!("v{app_version}")),
    );
    release.insert(
        "name".to_string(),
        Value::from(format!("Mineradio v{app_version}")),
    );
    release.insert("version".to_string(), Value::from(app_version));
    release.insert("htmlUrl".to_string(), Value::from(""));
    release.insert("externalUrl".to_string(), Value::from(""));
    release.insert("downloadPageUrl".to_string(), Value::from(""));
    release.insert("downloadPages".to_string(), Value::Array(Vec::new()));
    release.insert("downloadUrl".to_string(), Value::from(""));
    release.insert("asset".to_string(), Value::Null);
    release.insert("patch".to_string(), Value::Null);
    release.insert("patchAvailable".to_string(), Value::Bool(false));
    release.insert(
        "summary".to_string(),
        Value::from("当前版本，更新检测已就绪。"),
    );
    release.insert("notes".to_string(), fallback_notes.clone());

    let mut out = Map::new();
    out.insert("configured".to_string(), Value::Bool(configured));
    out.insert("preview".to_string(), Value::Bool(preview));
    out.insert("updateAvailable".to_string(), Value::Bool(false));
    out.insert("currentVersion".to_string(), Value::from(app_version));
    out.insert("latestVersion".to_string(), Value::from(app_version));
    out.insert("release".to_string(), Value::Object(release));
    out.insert(
        "reason".to_string(),
        Value::String(text_or_empty(Some(reason))),
    );
    Value::Object(out)
}

/// `classifyUpdateError(err)`。
pub fn classify_update_error(err: &Value) -> Value {
    let code_raw = if js_truthy(err) {
        field(err, "code").cloned()
    } else {
        None
    };
    let code = text_or_empty(code_raw.as_ref());
    let message_raw = if js_truthy(err) {
        field(err, "message")
            .filter(|item| js_truthy(item))
            .cloned()
            .or_else(|| Some(err.clone()))
    } else {
        None
    };
    let message = text_or_empty(message_raw.as_ref());
    let detail = if !message.is_empty() {
        message.clone()
    } else if !code.is_empty() {
        code.clone()
    } else {
        "未知错误".to_string()
    };
    let haystack = format!("{code} {message}");
    let build = |fallback_code: &str, reason: &str| {
        let mut out = Map::new();
        out.insert(
            "code".to_string(),
            Value::from(if code.is_empty() {
                fallback_code
            } else {
                &code
            }),
        );
        out.insert("reason".to_string(), Value::from(reason));
        out.insert("detail".to_string(), Value::from(detail.clone()));
        Value::Object(out)
    };
    let patterns = classify_patterns();
    if patterns.hash.is_match(&haystack) {
        return build(
            "UPDATE_HASH_MISMATCH",
            "文件校验失败，可能是线路缓存异常，已拦截该安装包。",
        );
    }
    if patterns.size.is_match(&haystack) {
        return build(
            "UPDATE_SIZE_MISMATCH",
            "下载文件大小不一致，可能是网络中断或线路缓存不完整。",
        );
    }
    if patterns.timeout.is_match(&haystack) {
        return build("UPDATE_TIMEOUT", "连接超时，当前网络到更新线路不稳定。");
    }
    if patterns.dns.is_match(&haystack) {
        return build(
            "UPDATE_DNS_FAILED",
            "域名解析失败，可能是当前网络无法连接该更新线路。",
        );
    }
    if patterns.network.is_match(&haystack) {
        return build(
            "UPDATE_NETWORK_FAILED",
            "网络连接被中断，已尝试切换更新线路。",
        );
    }
    if let Some(status) = extract_http_status(&message) {
        if status == 403 {
            return build("UPDATE_HTTP_403", "更新线路返回 403，可能被限流或拦截。");
        }
        if status == 404 {
            return build(
                "UPDATE_HTTP_404",
                "更新文件不存在，可能 release 资源还没有同步完成。",
            );
        }
        if status >= 500 {
            return build("UPDATE_HTTP_5XX", "更新线路服务器异常，请稍后重试。");
        }
        return build(
            &format!("UPDATE_HTTP_{status}"),
            &format!("更新线路返回 HTTP {status}。"),
        );
    }
    build("UPDATE_FAILED", &format!("更新失败：{detail}"))
}

/// `classifyUpdateError` 的五条错误特征正则。模式是常量，只编译一次；
/// 每次调用只需对 `"{code} {message}"` 做匹配。
struct ClassifyPatterns {
    hash: Regex,
    size: Regex,
    timeout: Regex,
    dns: Regex,
    network: Regex,
}

fn classify_patterns() -> &'static ClassifyPatterns {
    static CELL: OnceLock<ClassifyPatterns> = OnceLock::new();
    CELL.get_or_init(|| ClassifyPatterns {
        hash: Regex::new(r"(?i)HASH|DIGEST|CHECKSUM").expect("更新错误分类正则（hash）"),
        size: Regex::new(r"(?i)SIZE_MISMATCH|content length").expect("更新错误分类正则（size）"),
        timeout: Regex::new(r"(?i)AbortError|TIMEOUT|ETIMEDOUT|timeout")
            .expect("更新错误分类正则（timeout）"),
        dns: Regex::new(r"(?i)ENOTFOUND|EAI_AGAIN|DNS|fetch failed|getaddrinfo")
            .expect("更新错误分类正则（dns）"),
        network: Regex::new(r"(?i)ECONNRESET|ECONNREFUSED|socket|network")
            .expect("更新错误分类正则（network）"),
    })
}

/// `message.match(/\bHTTP[_\s-]?(\d{3})\b/i) || message.match(/\b(\d{3})\b/)`。
fn extract_http_status(message: &str) -> Option<i64> {
    static WITH_PREFIX: OnceLock<Regex> = OnceLock::new();
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    let with_prefix = WITH_PREFIX
        .get_or_init(|| Regex::new(r"(?i)\bHTTP[_\s-]?(\d{3})\b").expect("HTTP 状态正则"));
    let digits = with_prefix.captures(message).or_else(|| {
        DIGITS
            .get_or_init(|| Regex::new(r"\b(\d{3})\b").expect("三位状态码正则"))
            .captures(message)
    });
    digits?.get(1)?.as_str().parse::<i64>().ok()
}

/// `yamlScalar(text, key)`。
pub fn yaml_scalar(text: &Value, key: &Value) -> String {
    let raw = text_or_empty(Some(text));
    let key_text = js_string(key);
    let Some(regex) = yaml_scalar_regex(&key_text) else {
        return String::new();
    };
    let Some(captures) = regex.captures(&raw) else {
        return String::new();
    };
    let value = captures.get(1).map(|item| item.as_str()).unwrap_or("");
    js_trim(value)
        .trim_matches(|ch| ch == '\'' || ch == '"')
        .to_string()
}

/// `yamlScalar` 的键是调用方给的（`version` / `releaseDate` 是固定键，其它键只出现在
/// 特殊清单与录制用例里），所以按「转义后的键」缓存已编译正则，避免每次解析都编译。
/// 上限防止长期运行中被任意键撑大；超出后仍然照常编译，只是不再缓存。
fn yaml_scalar_regex(key: &str) -> Option<Arc<Regex>> {
    const CACHE_LIMIT: usize = 128;
    static CACHE: OnceLock<std::sync::Mutex<HashMap<String, Arc<Regex>>>> = OnceLock::new();
    let escaped = regex_escape(key);
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut cache = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(regex) = cache.get(&escaped) {
        return Some(Arc::clone(regex));
    }
    let pattern = format!(
        r"(?m)^{ws}*{escaped}{ws}*:{ws}*(.+?){ws}*$",
        ws = ws_class(),
        escaped = escaped
    );
    let regex = Arc::new(Regex::new(&pattern).ok()?);
    if cache.len() < CACHE_LIMIT {
        cache.insert(escaped, Arc::clone(&regex));
    }
    Some(regex)
}

fn regex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ".*+?^${}()|[]\\".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// `parseLatestYmlUpdateInfo(text, reason)`。
pub fn parse_latest_yml_update_info(
    text: &Value,
    app_version: &str,
    owner: &str,
    repo: &str,
    reason: &Value,
) -> Value {
    let raw_version = yaml_scalar(text, &Value::from("version"));
    let normalized = normalize_version(&Value::from(raw_version.as_str()));
    let latest_version = if normalized.is_empty() {
        app_version.to_string()
    } else {
        normalized
    };
    let release_date = yaml_scalar(text, &Value::from("releaseDate"));
    let html_url = format!("https://github.com/{owner}/{repo}/releases/tag/v{latest_version}");

    let mut release = Map::new();
    release.insert(
        "tagName".to_string(),
        Value::from(format!("v{latest_version}")),
    );
    release.insert(
        "name".to_string(),
        Value::from(format!("Mineradio v{latest_version}")),
    );
    release.insert("version".to_string(), Value::from(latest_version.clone()));
    release.insert("publishedAt".to_string(), Value::from(release_date));
    release.insert("htmlUrl".to_string(), Value::from(html_url.clone()));
    release.insert("externalUrl".to_string(), Value::from(""));
    release.insert("downloadPageUrl".to_string(), Value::from(html_url));
    release.insert("downloadPages".to_string(), Value::Array(Vec::new()));
    release.insert("downloadUrl".to_string(), Value::from(""));
    release.insert("asset".to_string(), Value::Null);
    release.insert("patch".to_string(), Value::Null);
    release.insert("patchAvailable".to_string(), Value::Bool(false));
    release.insert(
        "summary".to_string(),
        Value::from("发现新版本，请前往发布页面获取安装包。"),
    );
    release.insert(
        "notes".to_string(),
        Value::Array(vec![
            Value::from("更新入口已改为浏览器外部下载"),
            Value::from("Mineradio 不再在本地下载或应用补丁"),
        ]),
    );

    let mut out = Map::new();
    out.insert("configured".to_string(), Value::Bool(true));
    out.insert("preview".to_string(), Value::Bool(false));
    out.insert(
        "updateAvailable".to_string(),
        Value::Bool(
            compare_versions(
                &Value::from(latest_version.as_str()),
                &Value::from(app_version),
            ) > 0,
        ),
    );
    out.insert("currentVersion".to_string(), Value::from(app_version));
    out.insert("latestVersion".to_string(), Value::from(latest_version));
    out.insert("release".to_string(), Value::Object(release));
    out.insert("source".to_string(), Value::from("latest-yml"));
    out.insert(
        "reason".to_string(),
        Value::String(text_or_empty(Some(reason))),
    );
    Value::Object(out)
}
