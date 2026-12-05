//! `/api/podcast/hot`（网易云热门电台）的编排。
//!
//! `dj_hot({ limit, offset })` 打 `/api/djradio/hot/v1`（`weapi`）。字段映射在
//! [`crate::podcast_mapping::map_podcast_radio`] 里早搬完并有回放，这里只补
//! 「四层 raw 回退 + 映射 + `filter(p => p.id)` + `more`」。
//!
//! ## `raw` 的四层回退
//!
//! `body.djRadios || body.djradios || body.radios || body.data || []` ——
//! 上游在不同版本里用过四种键名，顺序是契约（`djRadios` 优先）。

use serde_json::{Map, Value};

use crate::js::js_truthy;
use crate::podcast_mapping::map_podcast_radio;

/// `dj_hot` 走的 URI。
pub const DJ_HOT_URI: &str = "/api/djradio/hot/v1";

pub const PODCAST_LIMIT_MIN: i64 = 6;
pub const PODCAST_LIMIT_MAX: i64 = 30;
pub const PODCAST_LIMIT_DEFAULT: i64 = 18;

/// 一次上游应答。
#[derive(Debug, Clone, Default)]
pub struct PodcastResponse {
    pub body: Value,
    pub error: Option<String>,
}

/// 出网原语。
#[allow(async_fn_in_trait)]
pub trait PodcastIo {
    /// `dj_hot({ limit, offset, cookie, timestamp })`。
    async fn dj_hot(
        &self,
        limit: i64,
        offset: i64,
        cookie: &Value,
    ) -> Result<PodcastResponse, String>;
}

/// `Math.max(6, Math.min(30, parseInt(limit || '18', 10) || 18))`
pub fn clamp_podcast_limit(raw: &str) -> i64 {
    let trimmed = raw.trim();
    let parsed = if trimmed.is_empty() {
        f64::NAN
    } else {
        crate::netease_search::node_parse_int_public(trimmed)
    };
    let value = if parsed == 0.0 || parsed.is_nan() {
        PODCAST_LIMIT_DEFAULT as f64
    } else {
        parsed
    };
    value.clamp(PODCAST_LIMIT_MIN as f64, PODCAST_LIMIT_MAX as f64) as i64
}

/// `Math.max(0, parseInt(offset || '0', 10) || 0)`
pub fn clamp_podcast_offset(raw: &str) -> i64 {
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

/// 把 `dj_hot` 的应答折成 `/api/podcast/hot` 的应答。
pub fn build_podcast_hot_body(response: &PodcastResponse) -> Value {
    let body = if js_truthy(&response.body) {
        response.body.clone()
    } else {
        Value::Object(Map::new())
    };
    // `body.djRadios || body.djradios || body.radios || body.data || []`
    const RAW_KEYS: [&str; 4] = ["djRadios", "djradios", "radios", "data"];
    let raw = RAW_KEYS
        .iter()
        .find_map(|key| {
            let value = body.get(*key).cloned().unwrap_or(Value::Null);
            if js_truthy(&value) {
                Some(value)
            } else {
                None
            }
        })
        .unwrap_or_else(|| Value::Array(Vec::new()));

    // `(Array.isArray(raw) ? raw : []).map(mapPodcastRadio).filter(p => p.id)`
    let items: Vec<Value> = raw.as_array().cloned().unwrap_or_default();
    let podcasts: Vec<Value> = items
        .iter()
        .map(map_podcast_radio)
        .filter(|podcast| js_truthy(&podcast.get("id").cloned().unwrap_or(Value::Null)))
        .collect();

    let mut out = Map::new();
    out.insert("podcasts".to_string(), Value::Array(podcasts));
    // `more: !!body.hasMore`
    out.insert(
        "more".to_string(),
        Value::Bool(js_truthy(
            &body.get("hasMore").cloned().unwrap_or(Value::Null),
        )),
    );
    Value::Object(out)
}

/// `/api/podcast/hot` 的编排。
pub async fn podcast_hot<I: PodcastIo>(io: &I, limit: i64, offset: i64, cookie: &Value) -> Value {
    match io.dj_hot(limit, offset, cookie).await {
        Ok(response) => build_podcast_hot_body(&response),
        Err(_) => {
            // JS 抛错 → 路由 catch 成 500 + `{ error, podcasts: [] }`。
            let mut out = Map::new();
            out.insert("podcasts".to_string(), Value::Array(Vec::new()));
            Value::Object(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limit_and_offset_are_clamped() {
        assert_eq!(clamp_podcast_limit("18"), 18);
        assert_eq!(clamp_podcast_limit("0"), 18, "0 → 默认");
        assert_eq!(clamp_podcast_limit("abc"), 18);
        assert_eq!(clamp_podcast_limit("999"), 30, "上限 30");
        assert_eq!(clamp_podcast_limit("1"), 6, "下限 6");
        assert_eq!(clamp_podcast_limit(""), 18);
        assert_eq!(clamp_podcast_limit("22abc"), 22, "parseInt 截断");

        assert_eq!(clamp_podcast_offset("0"), 0);
        assert_eq!(clamp_podcast_offset("-5"), 0);
        assert_eq!(clamp_podcast_offset("abc"), 0);
        assert_eq!(clamp_podcast_offset("40"), 40);
    }

    #[test]
    fn raw_falls_back_through_four_keys() {
        for key in ["djRadios", "djradios", "radios", "data"] {
            let mut body = Map::new();
            body.insert(key.to_string(), json!([{ "id": 1, "name": "频段" }]));
            let value = build_podcast_hot_body(&PodcastResponse {
                body: Value::Object(body),
                error: None,
            });
            assert_eq!(
                value["podcasts"].as_array().expect("数组").len(),
                1,
                "{key} 应当被识别"
            );
        }
    }

    #[test]
    fn dj_radios_wins_over_later_keys() {
        let value = build_podcast_hot_body(&PodcastResponse {
            body: json!({
                "djRadios": [{ "id": 1, "name": "第一个" }],
                "radios": [{ "id": 2 }, { "id": 3 }],
            }),
            error: None,
        });
        let podcasts = value["podcasts"].as_array().expect("数组");
        assert_eq!(podcasts.len(), 1, "djRadios 优先");
        assert_eq!(podcasts[0]["id"], 1);
    }

    #[test]
    fn non_array_raw_yields_empty_list() {
        let value = build_podcast_hot_body(&PodcastResponse {
            body: json!({ "djRadios": "nope" }),
            error: None,
        });
        assert_eq!(value["podcasts"], json!([]));
    }

    #[test]
    fn podcasts_without_id_are_filtered() {
        let value = build_podcast_hot_body(&PodcastResponse {
            body: json!({
                "djRadios": [
                    { "id": 1, "name": "有 id" },
                    { "name": "没 id" },
                    { "rid": 9, "name": "用 rid 也算" },
                ]
            }),
            error: None,
        });
        let podcasts = value["podcasts"].as_array().expect("数组");
        assert_eq!(podcasts.len(), 2, "缺 id 的被过滤");
    }

    #[test]
    fn more_uses_js_truthiness() {
        for (raw, expected) in [
            (json!(true), true),
            (json!(false), false),
            (json!(1), true),
            (json!(0), false),
            (json!(""), false),
            (Value::Null, false),
        ] {
            let value = build_podcast_hot_body(&PodcastResponse {
                body: json!({ "hasMore": raw }),
                error: None,
            });
            assert_eq!(value["more"], json!(expected), "hasMore = {raw}");
        }
    }
}
