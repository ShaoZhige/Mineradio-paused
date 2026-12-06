//! `/api/podcast/detail` 与 `/api/podcast/programs`：网易云电台详情与节目列表。
//!
//! 两条都只打一趟上游（weapi），映射靠 [`crate::podcast_mapping`]（已搬完）。
//! 容易抄错的地方：
//!
//! 1. **`rid` 的取法**是 `searchParams.get('id') || searchParams.get('rid')` ——
//!    `?id=` 空串会继续看 `rid`，不是报错。
//! 2. **programs 的 limit 范围是 10~60**（默认 30），与 `podcast/hot` 的 6~30 不同；
//!    两个 clamp 不能互相借用。
//! 3. **`asc` 固定传 `false`**（路由写死了，不是从 query 读）。
//! 4. **detail 的 radio 兜底链**是 `body.data || body.djRadio || body.radio || body` ——
//!    最后那个 `|| body` 不是笔误。
//! 5. **programs 的 `radio` 兜底**在 `raw[0].radio` 不存在时是 `{ id: rid, rid }`（两个键同值）。
//!
//! 回放：`scripts/record-podcast-detail.js` →
//! `podcast-detail-cases.jsonl` / `podcast-programs-cases.jsonl`。

use serde_json::{json, Map, Value};

use crate::js::js_truthy;
use crate::podcast_hot::PodcastResponse;
use crate::podcast_mapping::{map_podcast_program, map_podcast_radio};

/// `dj_detail({ id })` 打的上游路径。
pub const DJ_DETAIL_URI: &str = "/api/djradio/v2/get";
/// `dj_program({ radioId, limit, offset, asc })` 打的上游路径。
pub const DJ_PROGRAM_URI: &str = "/api/dj/program/byradio";

/// programs 的 limit 区间（与 hot 的 6~30 不同）。
pub const PROGRAM_LIMIT_MIN: i64 = 10;
pub const PROGRAM_LIMIT_MAX: i64 = 60;
pub const PROGRAM_LIMIT_DEFAULT: i64 = 30;

/// 出网原语：两条上游各一个方法。
#[allow(async_fn_in_trait)]
pub trait PodcastDetailIo {
    async fn dj_detail(&self, rid: &Value, cookie: &Value) -> Result<PodcastResponse, String>;
    /// `asc` 在这一层是字面量 `false`（路由写死）。
    async fn dj_program(
        &self,
        rid: &Value,
        limit: i64,
        offset: i64,
        asc: bool,
        cookie: &Value,
    ) -> Result<PodcastResponse, String>;
}

/// `searchParams.get('id') || searchParams.get('rid')`，两者都空就 `None`。
pub fn podcast_radio_id(query: &Map<String, Value>) -> Option<String> {
    for key in ["id", "rid"] {
        if let Some(Value::String(text)) = query.get(key) {
            if !text.is_empty() {
                return Some(text.clone());
            }
        }
    }
    None
}

/// `Math.max(10, Math.min(60, parseInt(limit || '30', 10) || 30))`
pub fn clamp_program_limit(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    let value = if parsed == 0.0 || parsed.is_nan() {
        PROGRAM_LIMIT_DEFAULT as f64
    } else {
        parsed
    };
    value.clamp(PROGRAM_LIMIT_MIN as f64, PROGRAM_LIMIT_MAX as f64) as i64
}

/// `Math.max(0, parseInt(offset || '0', 10) || 0)`
pub fn clamp_program_offset(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    if parsed.is_nan() || parsed == 0.0 {
        0
    } else {
        parsed.max(0.0) as i64
    }
}

/// `/api/podcast/detail` 的应答：`{ podcast }`。
pub fn build_podcast_detail_body(response: &PodcastResponse) -> Value {
    let body = if js_truthy(&response.body) {
        response.body.clone()
    } else {
        json!({})
    };
    // `body.data || body.djRadio || body.radio || body`
    let radio = first_truthy_object(&body, &["data", "djRadio", "radio"]).unwrap_or(body.clone());
    json!({ "podcast": map_podcast_radio(&radio) })
}

/// `/api/podcast/programs` 的应答：`{ radio, programs, more, total }`。
pub fn build_podcast_programs_body(response: &PodcastResponse, rid: &str) -> Value {
    let body = if js_truthy(&response.body) {
        response.body.clone()
    } else {
        json!({})
    };

    // `body.programs || (body.data && (body.data.list || body.data.programs)) || []`
    let raw = programs_array(&body);

    // `raw[0] && raw[0].radio ? mapPodcastRadio(raw[0].radio) : { id: rid, rid }`
    let radio = raw
        .first()
        .and_then(|first| first.as_object())
        .and_then(|map| map.get("radio"))
        .filter(|value| js_truthy(value))
        .map(map_podcast_radio)
        .unwrap_or_else(|| json!({ "id": rid, "rid": rid }));

    // `(Array.isArray(raw) ? raw : []).map(...).filter(p => p.id && p.name)`
    let programs: Vec<Value> = raw
        .iter()
        .map(|item| map_podcast_program(item, &radio))
        .filter(|item| js_truthy(&item["id"]) && js_truthy(&item["name"]))
        .collect();

    // `total: body.count || programs.length`
    let count = body.get("count").filter(|value| js_truthy(value));
    let total = count.cloned().unwrap_or_else(|| json!(programs.len()));

    json!({
        "radio": radio,
        "programs": programs,
        "more": js_truthy(body.get("more").unwrap_or(&Value::Null)),
        "total": total,
    })
}

/// 按 JS 的 `||` 链取第一个真值对象。
fn first_truthy_object(body: &Value, keys: &[&str]) -> Option<Value> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            if js_truthy(value) {
                return Some(value.clone());
            }
        }
    }
    None
}

/// `body.programs || (body.data && (body.data.list || body.data.programs)) || []`
///
/// 只回数组：JS 里 `raw` 可能是非数组，但后面 `Array.isArray(raw) ? raw : []`
/// 会把它当空数组，`raw[0]` 对非数组也恒是 `undefined` —— 所以收起非数组不影响行为。
fn programs_array(body: &Value) -> Vec<Value> {
    let candidates = [
        body.get("programs"),
        body.get("data").and_then(|data| data.get("list")),
        body.get("data").and_then(|data| data.get("programs")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if js_truthy(candidate) {
            return candidate.as_array().cloned().unwrap_or_default();
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(pairs: &[(&str, &str)]) -> Map<String, Value> {
        let mut out = Map::new();
        for (key, value) in pairs {
            out.insert((*key).to_string(), Value::String((*value).to_string()));
        }
        out
    }

    #[test]
    fn radio_id_falls_back_when_id_is_empty() {
        assert_eq!(
            podcast_radio_id(&query(&[("id", "1")])),
            Some("1".to_string())
        );
        // `?id=` 空串 → 继续看 rid。
        assert_eq!(
            podcast_radio_id(&query(&[("id", ""), ("rid", "2")])),
            Some("2".to_string())
        );
        assert_eq!(
            podcast_radio_id(&query(&[("rid", "2")])),
            Some("2".to_string())
        );
        assert_eq!(podcast_radio_id(&query(&[("id", "")])), None);
        assert_eq!(podcast_radio_id(&query(&[])), None);
    }

    #[test]
    fn program_limit_range_differs_from_hot() {
        // 默认 30；范围 10~60（hot 是 6~30）。
        assert_eq!(clamp_program_limit(""), 30);
        assert_eq!(clamp_program_limit("abc"), 30);
        assert_eq!(clamp_program_limit("0"), 30);
        assert_eq!(clamp_program_limit("1"), 10);
        assert_eq!(clamp_program_limit("100"), 60);
        assert_eq!(clamp_program_limit("45"), 45);
    }

    #[test]
    fn program_offset_is_floored_at_zero() {
        assert_eq!(clamp_program_offset(""), 0);
        assert_eq!(clamp_program_offset("abc"), 0);
        assert_eq!(clamp_program_offset("-5"), 0);
        assert_eq!(clamp_program_offset("12"), 12);
    }

    #[test]
    fn detail_radio_falls_back_through_four_keys() {
        let io_body = |body: Value| PodcastResponse { body, error: None };
        // `data` 优先。
        let value = build_podcast_detail_body(&io_body(json!({
            "data": { "id": 1, "name": "A" },
            "radio": { "id": 2, "name": "B" },
        })));
        assert_eq!(value["podcast"]["id"], json!(1));

        // data 是空对象 → falsy? 不，空对象真值 → 仍然用 data。这里换 null 测回落。
        let value = build_podcast_detail_body(&io_body(json!({
            "data": null,
            "djRadio": { "id": 3, "name": "C" },
        })));
        assert_eq!(value["podcast"]["id"], json!(3));

        // 全无 → 用 body 本身。
        let value = build_podcast_detail_body(&io_body(json!({ "id": 9, "name": "Z" })));
        assert_eq!(value["podcast"]["id"], json!(9));
    }

    #[test]
    fn programs_radio_fallback_is_id_and_rid() {
        let value = build_podcast_programs_body(
            &PodcastResponse {
                body: json!({ "programs": [] }),
                error: None,
            },
            "777",
        );
        assert_eq!(value["radio"]["id"], json!("777"));
        assert_eq!(value["radio"]["rid"], json!("777"));
        assert_eq!(value["programs"], json!([]));
        // `body.count` 缺键 → 用 programs.length。
        assert_eq!(value["total"], json!(0));
        assert_eq!(value["more"], json!(false));
    }

    #[test]
    fn programs_total_prefers_count_when_truthy() {
        let value = build_podcast_programs_body(
            &PodcastResponse {
                body: json!({ "programs": [], "count": 42, "more": 1 }),
                error: None,
            },
            "1",
        );
        assert_eq!(value["total"], json!(42));
        assert_eq!(value["more"], json!(true));
    }
}
