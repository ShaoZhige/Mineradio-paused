//! `/api/update/latest` 的**出网编排**：三条更新线路的降级链。
//!
//! 纯逻辑（`readUpdateConfig` / `parseLatestYmlUpdateInfo` / `normalizeManifestUpdateInfo` /
//! `localUpdateFallback` / `classifyUpdateError` / `uniqueDownloadCandidates`）早在
//! [`crate::update_check`] 里搬完并有回放钉着。这里只补「拼 URL → 发请求 → 交给纯函数」
//! 这一层，也就是 JS 的 `fetchLatestUpdateInfo` / `fetchLatestYmlUpdateInfo` /
//! `fetchManifestUpdateInfo` / `readUpdateManifest` / `fetchTextFromCandidates`。
//!
//! ## 三条线路的优先级
//!
//! ```text
//! fetchLatestUpdateInfo()
//!   ├─ UPDATE_CONFIG.manifest 存在        → fetchManifestUpdateInfo   （URL 或本地文件）
//!   ├─ !configured || provider != 'github' → localUpdateFallback()     （不出网）
//!   └─ GitHub API /releases/latest
//!        ├─ 2xx → 解析 JSON → 应答
//!        └─ 非 2xx 或抛错 → fetchLatestYmlUpdateInfo(reason)
//!                             ├─ 成功 → parseLatestYmlUpdateInfo
//!                             └─ 失败 → localUpdateFallback(reason)
//! ```
//!
//! ## HTTP 用 trait 注入
//!
//! 编排要能被回放测试驱动（假客户端按 URL 返回预设响应），所以走
//! [`UpdateIo`] 而不是直接拿 `reqwest`。与 [`crate::dj_pipeline::AudioIo`] 同一套路子：
//! 不加 `Send` 约束，这几条函数本身就在单线程的 handler 里 await，硬加会在适配层炸。
//!
//! ## 超时
//!
//! | 线路 | 超时 |
//! |---|---|
//! | GitHub API | 8,500 ms（`setTimeout(() => controller.abort(), 8500)`） |
//! | latest.yml | 6,500 ms（`fetchTextFromCandidates(candidates, 6500)`） |
//! | manifest（URL） | 默认（JS 的 `fetch` 不带超时） |

use serde_json::{json, Map, Value};

use crate::update_check::{
    classify_update_error, local_update_fallback, normalize_manifest_update_info,
    parse_latest_yml_update_info, unique_download_candidates,
};

/// GitHub API 那条的超时（`8500` ms）。
pub const GITHUB_API_TIMEOUT_MS: u64 = 8_500;
/// latest.yml 那条的超时（`fetchTextFromCandidates(…, 6500)`）。
pub const LATEST_YML_TIMEOUT_MS: u64 = 6_500;
/// manifest 那条的超时 —— JS 用裸 `fetch`，不带超时；这里给一个兜底值免得挂死。
pub const MANIFEST_TIMEOUT_MS: u64 = 12_000;

/// 一次 HTTP 应答的形态（编排只关心这三样）。
#[derive(Debug, Clone, Default)]
pub struct UpdateResponse {
    /// HTTP 状态码。
    pub status: u16,
    /// 响应体文本（JSON 那条自己再 `serde_json::from_str`）。
    pub body: String,
    /// 传输层失败：超时 / DNS / 连接断开。`Some` 时 `status` 无意义。
    pub error: Option<String>,
}

impl UpdateResponse {
    /// `resp.ok` —— JS 的 `ok` 就是 `status in 200..300`。
    pub fn ok(&self) -> bool {
        self.error.is_none() && (200..300).contains(&self.status)
    }
}

/// 出网原语。录制回放测试用一个按 URL 脚本应答的假实现。
#[allow(async_fn_in_trait)]
pub trait UpdateIo {
    /// `fetch(url, { headers })`，带超时。
    async fn fetch(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u64,
    ) -> UpdateResponse;

    /// `fs.readFileSync(file, 'utf8')` —— manifest 可以指向本地文件。
    fn read_local_file(&self, path: &str) -> Result<String, String>;
}

/// 编排需要的配置快照（`UPDATE_CONFIG` 的那几个字段）。
#[derive(Debug, Clone, Default)]
pub struct UpdateEnv {
    /// `UPDATE_CONFIG.manifest`：非空时**优先**，直接走 manifest 线路。
    pub manifest: String,
    /// `UPDATE_CONFIG.configured`。
    pub configured: bool,
    /// `UPDATE_CONFIG.provider`（只有 `github` 才走 API）。
    pub provider: String,
    /// `UPDATE_CONFIG.owner` / `repo`（API 与 latest.yml 的 URL 都要）。
    pub owner: String,
    pub repo: String,
    /// `UPDATE_CONFIG.preferMirrors` 与 `mirrors`（latest.yml 的候选线路）。
    pub prefer_mirrors: bool,
    pub mirrors: Value,
    /// `APP_VERSION`。
    pub app_version: String,
    /// `UPDATE_FALLBACK_NOTES`。
    pub fallback_notes: Value,
}

impl UpdateEnv {
    /// 从 [`crate::update_check::read_update_config`] 的结果装配。
    ///
    /// `config` 是 `read_update_config(pkg, env)` 的返回值；`app_version` 与
    /// `fallback_notes` 由调用方给（前者来自 `app_info` 的版本折叠，后者是常量）。
    pub fn from_config(config: &Value, app_version: &str, fallback_notes: Value) -> Self {
        let text = |key: &str| -> String {
            config
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        UpdateEnv {
            manifest: text("manifest"),
            configured: config
                .get("configured")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            provider: text("provider"),
            owner: text("owner"),
            repo: text("repo"),
            prefer_mirrors: config
                .get("preferMirrors")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mirrors: config
                .get("mirrors")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
            app_version: app_version.to_string(),
            fallback_notes,
        }
    }
}

/// `uniqueDownloadCandidates` 产出的候选（只取编排用得到的两项）。
#[derive(Debug, Clone)]
pub struct DownloadCandidate {
    pub url: String,
    /// 「GitHub 直连」/「国内加速线路 1」/「下载线路」—— 全线路失败时进聚合文本。
    pub label: String,
}

/// 一条出网线路的失败。
#[derive(Debug, Clone)]
pub struct LineFailure {
    /// 候选线路的标签（`candidate.label`）。
    pub label: String,
    /// `classifyUpdateError(err).reason`。
    pub reason: String,
}

// ---------------------------------------------------------------------------
// 各条线路
// ---------------------------------------------------------------------------

/// `readUpdateManifest(ref)`：URL 走网络、`file:` 与裸路径走本地文件。
async fn read_update_manifest<I: UpdateIo>(
    io: &I,
    reference: &str,
    user_agent: &str,
) -> Result<Value, String> {
    let value = reference.trim();
    if value.is_empty() {
        return Err("UPDATE_MANIFEST_MISSING".to_string());
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let response = io
            .fetch(
                value,
                &[("User-Agent".to_string(), user_agent.to_string())],
                MANIFEST_TIMEOUT_MS,
            )
            .await;
        // 传输层抛错与「非 2xx」在这里**不区分** —— JS 的 `readUpdateManifest` 是
        // `await fetch(…)`（抛错就冒泡）+ `if (!resp.ok) throw new Error('Update manifest ' + status)`，
        // 两条都变成 `err.message`，而 `fetchManifestUpdateInfo` 的 catch 只看 `err.message`。
        if let Some(error) = &response.error {
            return Err(error.clone());
        }
        if !response.ok() {
            return Err(format!("Update manifest {}", response.status));
        }
        return serde_json::from_str(&response.body)
            .map_err(|error| format!("Update manifest {error}"));
    }
    // `file:` 前缀剥掉后当路径；否则 `path.resolve(value)` —— 相对路径按当前目录解析。
    let path = if lower.starts_with("file:") {
        strip_file_url(value)
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(value).to_string_lossy().into_owned())
            .unwrap_or_else(|_| value.to_string())
    };
    let text = io.read_local_file(&path)?;
    serde_json::from_str(&text).map_err(|error| format!("Update manifest {error}"))
}

/// `file:///E:/x.json` → `E:/x.json`；`file:E:/x.json` → `E:/x.json`。
///
/// 只处理 Node 的 `fileURLToPath` 在 Windows 上最常见的两种形态，不做完整 URL 解码
/// （manifest 路径里不该有百分号转义；有的话 JS 那份也会解，但这里认了偏差更省事）。
fn strip_file_url(value: &str) -> String {
    let rest = value
        .strip_prefix("file:///")
        .or_else(|| value.strip_prefix("file://"))
        .or_else(|| value.strip_prefix("file:"))
        .unwrap_or(value);
    // `file:///E:/x` 剥完是 `E:/x`；`file:///home/x` 剥完是 `home/x`，要补回前导斜杠。
    if rest.starts_with('/') || rest.chars().nth(1) == Some(':') {
        rest.to_string()
    } else if value.starts_with("file:///") {
        format!("/{rest}")
    } else {
        rest.to_string()
    }
}

/// `fetchManifestUpdateInfo(ref)`：读 manifest → 归一化；**任何错误都降级成 fallback**。
async fn fetch_manifest_update_info<I: UpdateIo>(
    io: &I,
    env: &UpdateEnv,
    reference: &str,
) -> Value {
    let user_agent = format!("Mineradio/{}", env.app_version);
    match read_update_manifest(io, reference, &user_agent).await {
        Ok(data) => normalize_manifest_update_info(&data, &env.app_version, &env.fallback_notes),
        Err(error) => local_update_fallback(
            &Value::String(if error.is_empty() {
                "Update manifest failed".to_string()
            } else {
                error
            }),
            true,
            false,
            &env.app_version,
            &env.fallback_notes,
        ),
    }
}

/// `fetchTextFromCandidates(candidates, timeoutMs)`：按序试线路，全失败抛聚合错误。
async fn fetch_text_from_candidates<I: UpdateIo>(
    io: &I,
    candidates: &[DownloadCandidate],
    user_agent: &str,
    timeout_ms: u64,
) -> Result<(String, usize), LineFailure> {
    let mut failures: Vec<LineFailure> = Vec::new();
    if candidates.is_empty() {
        return Err(LineFailure {
            label: String::new(),
            reason: "All update lines failed".to_string(),
        });
    }
    for (index, candidate) in candidates.iter().enumerate() {
        let response = io
            .fetch(
                &candidate.url,
                &[("User-Agent".to_string(), user_agent.to_string())],
                timeout_ms,
            )
            .await;
        if response.ok() {
            return Ok((response.body, index));
        }
        // `throw updateError('HTTP_' + resp.status, 'HTTP ' + resp.status)`
        let raw_error = if let Some(error) = &response.error {
            json!({ "message": error })
        } else {
            json!({
                "code": format!("HTTP_{}", response.status),
                "message": format!("HTTP {}", response.status),
            })
        };
        let classified = classify_update_error(&raw_error);
        let reason = classified
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // 候选标签：`uniqueDownloadCandidates` 给的 `label`（「GitHub 直连」/
        // 「国内加速线路 1」）。它会进全线路失败时的聚合文本，所以要照抄。
        failures.push(LineFailure {
            label: candidate.label.clone(),
            reason,
        });
    }
    let detail = failures
        .iter()
        .map(|failure| format!("{}: {}", failure.label, failure.reason))
        .collect::<Vec<_>>()
        .join("；");
    Err(LineFailure {
        label: String::new(),
        reason: if detail.is_empty() {
            "All update lines failed".to_string()
        } else {
            detail
        },
    })
}

/// `fetchLatestYmlUpdateInfo(reason)`：`releases/latest/download/latest.yml` + 镜像候选。
async fn fetch_latest_yml_update_info<I: UpdateIo>(
    io: &I,
    env: &UpdateEnv,
    reason: &Value,
) -> Result<Value, LineFailure> {
    if !env.configured || env.provider != "github" {
        return Err(LineFailure {
            label: String::new(),
            reason: "UPDATE_REPOSITORY_NOT_CONFIGURED".to_string(),
        });
    }
    let latest_yml_url = format!(
        "https://github.com/{}/{}/releases/latest/download/latest.yml",
        percent_encode(&env.owner),
        percent_encode(&env.repo)
    );
    // `uniqueDownloadCandidates(latestYmlUrl)`：带镜像时展开成多条候选。
    let candidates_value = unique_download_candidates(
        &Value::String(latest_yml_url),
        true,
        &env.mirrors,
        env.prefer_mirrors,
    );
    let candidates: Vec<DownloadCandidate> = match &candidates_value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let url = item.get("url").and_then(Value::as_str)?.to_string();
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Some(DownloadCandidate { url, label })
            })
            .collect(),
        _ => Vec::new(),
    };
    let user_agent = format!("Mineradio/{}", env.app_version);
    let (text, _) =
        fetch_text_from_candidates(io, &candidates, &user_agent, LATEST_YML_TIMEOUT_MS).await?;
    Ok(parse_latest_yml_update_info(
        &Value::String(text),
        &env.app_version,
        &env.owner,
        &env.repo,
        reason,
    ))
}

/// `encodeURIComponent` 的等价物（owner / repo 只会有 ASCII，但保持一致）。
fn percent_encode(text: &str) -> String {
    crate::js::encode_uri_component(text)
}

// ---------------------------------------------------------------------------
// 主编排
// ---------------------------------------------------------------------------

/// `fetchLatestUpdateInfo()`：三条线路的降级链。
///
/// 返回值就是 `/api/update/latest` 的应答体 —— JS 这条路径**不抛错**（每个出口都是
/// 一个应答对象），所以这里也是 `Value` 而不是 `Result`。
pub async fn fetch_latest_update_info<I: UpdateIo>(io: &I, env: &UpdateEnv) -> Value {
    // 1) manifest 优先
    if !env.manifest.is_empty() {
        return fetch_manifest_update_info(io, env, &env.manifest).await;
    }
    // 2) 没配置 / 不是 github → 直接在本地兜底，不出网
    if !env.configured || env.provider != "github" {
        return local_update_fallback(
            &Value::String(String::new()),
            false,
            false,
            &env.app_version,
            &env.fallback_notes,
        );
    }
    // 3) GitHub API
    let api_url = format!(
        "https://api.github.com/repos/{}/{}/releases/latest",
        percent_encode(&env.owner),
        percent_encode(&env.repo)
    );
    let response = io
        .fetch(
            &api_url,
            &[
                (
                    "User-Agent".to_string(),
                    format!("Mineradio/{}", env.app_version),
                ),
                (
                    "Accept".to_string(),
                    "application/vnd.github+json".to_string(),
                ),
            ],
            GITHUB_API_TIMEOUT_MS,
        )
        .await;

    // 🔴 两条失败路径**必须分开**，这是最容易搬错的一处。
    //
    // 在 JS 里它们是**不同语法位置**：
    //
    // | 情形 | JS 代码位置 | `reason` | yml 也失败时最终 `reason` |
    // |---|---|---|---|
    // | 传输层抛错（DNS / 超时） | 函数体最外层的 `catch (err)` | `err.message` | **yml 的聚合文本**（`fallbackErr.message \|\| reason`） |
    // | 非 2xx | `if (!resp.ok)` 里的 `catch (_)` | `'GitHub Releases ' + status` | **`GitHub Releases <status>`**（下划线参数：不看 yml 的错误） |
    //
    // `UpdateResponse` 把传输层错表达成 `error: Some(..)` 且 `ok()` 为 false，
    // 所以**不能只靠 `!ok()` 判定** —— 会把这个区别抹平。先看 `error`。
    if let Some(transport_error) = &response.error {
        // catch 分支：`const reason = err && err.message || 'Update check failed'`
        let reason = Value::String(if transport_error.is_empty() {
            "Update check failed".to_string()
        } else {
            transport_error.clone()
        });
        return match fetch_latest_yml_update_info(io, env, &reason).await {
            Ok(value) => value,
            Err(fallback_err) => {
                // `localUpdateFallback((fallbackErr && fallbackErr.message) || reason, …)`
                // —— 优先 yml 的聚合文本，为空才回落 `reason`。
                let text = if fallback_err.reason.is_empty() {
                    reason.clone()
                } else {
                    Value::String(fallback_err.reason.clone())
                };
                local_update_fallback(&text, true, false, &env.app_version, &env.fallback_notes)
            }
        };
    }
    if !response.ok() {
        // 非 2xx 分支：`catch (_) { localUpdateFallback('GitHub Releases ' + resp.status) }`
        // —— 下划线在不看 yml 的错误，直接用状态码文本。
        let reason = Value::String(format!("GitHub Releases {}", response.status));
        return match fetch_latest_yml_update_info(io, env, &reason).await {
            Ok(value) => value,
            Err(_) => {
                local_update_fallback(&reason, true, false, &env.app_version, &env.fallback_notes)
            }
        };
    }

    // 4) 解析 JSON → 组装应答
    let data: Value = match serde_json::from_str(&response.body) {
        Ok(value) => value,
        Err(error) => {
            // `await resp.json()` 抛错 → 走 catch → `const reason = err && err.message || 'Update check failed'`。
            // 注意**不加前缀**：JS 里 `err.message` 就是 V8 的 SyntaxError 原文；
            // 「Update check failed」只在 message 为空时才用（`||` 的右侧）。
            let text = error.to_string();
            let reason = Value::String(if text.is_empty() {
                "Update check failed".to_string()
            } else {
                text
            });
            return match fetch_latest_yml_update_info(io, env, &reason).await {
                Ok(value) => value,
                Err(fallback_err) => {
                    // 这里是 **catch 分支**（`resp.json()` 抛错），JS 是
                    // `localUpdateFallback((fallbackErr && fallbackErr.message) || reason, …)`
                    // —— 优先用 yml 线路的聚合文本，为空才回落 `reason`。
                    // 与非 2xx 分支的策略**相反**，见上面那张表。
                    let text = if fallback_err.reason.is_empty() {
                        reason.clone()
                    } else {
                        Value::String(fallback_err.reason.clone())
                    };
                    local_update_fallback(&text, true, false, &env.app_version, &env.fallback_notes)
                }
            };
        }
    };
    build_github_release_body(&data, env)
}

/// GitHub `/releases/latest` → 应答体（`fetchLatestUpdateInfo` 成功后那一段）。
fn build_github_release_body(data: &Value, env: &UpdateEnv) -> Value {
    use crate::update_check::{
        compare_versions, extract_release_download_pages, extract_release_notes, normalize_version,
        release_note_summary, safe_external_update_url,
    };

    let text = |key: &str| -> String {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    // `normalizeVersion(data.tag_name || data.name || APP_VERSION) || APP_VERSION`
    let tag = {
        let raw = data.get("tag_name");
        match raw {
            Some(value) if crate::js::js_truthy(value) => value.clone(),
            _ => {
                let name = data.get("name");
                match name {
                    Some(value) if crate::js::js_truthy(value) => value.clone(),
                    _ => Value::String(env.app_version.clone()),
                }
            }
        }
    };
    let normalized = normalize_version(&tag);
    let latest_version = if normalized.is_empty() {
        env.app_version.clone()
    } else {
        normalized
    };

    let html_url = safe_external_update_url(&data.get("html_url").cloned().unwrap_or(Value::Null));
    let body = data.get("body").cloned().unwrap_or(Value::Null);
    let download_pages = extract_release_download_pages(&body);
    let external_url = download_pages
        .as_array()
        .and_then(|pages| pages.first())
        .and_then(|page| page.get("url"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let download_page_url = if external_url.is_empty() {
        html_url.clone()
    } else {
        external_url.clone()
    };
    let notes = extract_release_notes(&body);
    let notes_value = if notes.is_empty() {
        env.fallback_notes.clone()
    } else {
        Value::Array(
            notes
                .iter()
                .map(|line| Value::String(line.clone()))
                .collect(),
        )
    };
    let summary = {
        let text = release_note_summary(&notes_value);
        if text.is_empty() {
            "发现新版本，建议更新。".to_string()
        } else {
            text
        }
    };

    let mut release = Map::new();
    release.insert("tagName".to_string(), {
        let tag_name = text("tag_name");
        if tag_name.is_empty() {
            Value::String(format!("v{latest_version}"))
        } else {
            Value::String(tag_name)
        }
    });
    release.insert("name".to_string(), {
        let name = text("name");
        if name.is_empty() {
            Value::String(format!("Mineradio v{latest_version}"))
        } else {
            Value::String(name)
        }
    });
    release.insert("version".to_string(), Value::String(latest_version.clone()));
    release.insert(
        "publishedAt".to_string(),
        Value::String(text("published_at")),
    );
    release.insert("htmlUrl".to_string(), Value::String(html_url));
    release.insert(
        "externalUrl".to_string(),
        Value::String(external_url.clone()),
    );
    release.insert(
        "downloadPageUrl".to_string(),
        Value::String(download_page_url),
    );
    release.insert("downloadPages".to_string(), download_pages);
    release.insert("downloadUrl".to_string(), Value::String(external_url));
    release.insert("asset".to_string(), Value::Null);
    release.insert("patch".to_string(), Value::Null);
    release.insert("patchAvailable".to_string(), Value::Bool(false));
    release.insert("summary".to_string(), Value::String(summary));
    release.insert("notes".to_string(), notes_value);

    let mut out = Map::new();
    out.insert("configured".to_string(), Value::Bool(true));
    out.insert("preview".to_string(), Value::Bool(false));
    out.insert(
        "updateAvailable".to_string(),
        Value::Bool(
            compare_versions(
                &Value::String(latest_version.clone()),
                &Value::String(env.app_version.clone()),
            ) > 0,
        ),
    );
    out.insert(
        "currentVersion".to_string(),
        Value::String(env.app_version.clone()),
    );
    out.insert("latestVersion".to_string(), Value::String(latest_version));
    out.insert("release".to_string(), Value::Object(release));
    Value::Object(out)
}
