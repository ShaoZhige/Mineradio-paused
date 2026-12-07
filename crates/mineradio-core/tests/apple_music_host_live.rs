//! 真宿主端到端：验证「Rust 侧拼出来的页内表达式能被 WebView2 宿主真的执行」。
//!
//! 默认 `#[ignore]`：CI 里既没有宿主 exe 也没有 WebView2，这条只能在本机跑。
//!
//! ```text
//! WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--no-sandbox \
//!   cargo test -p mineradio-core --test apple_music_host_live -- --ignored --nocapture
//! ```
//!
//! 用**临时 profile**（不碰 `%APPDATA%\Mineradio\apple-music-companion`，那是用户的登录态）。
//! 临时 profile 没登录过 Apple Music，所以期望是 `auth-required` —— 这个答案本身就说明
//! 请求走完了「宿主 → 页面 → MusicKit → 上游」整条链：页面没起来会是 `not-ready` 超时，
//! 表达式写错会是 `request-failed`。

use std::path::{Path, PathBuf};

use mineradio_core::apple_music_api::Op;
use mineradio_core::apple_music_host::{Companion, HostPaths};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_path_buf()
}

#[tokio::test]
#[ignore = "需要本机的 WebView2 宿主与 network，CI 不跑"]
async fn live_companion_answers_search_from_the_real_page() {
    let profile = std::env::temp_dir().join(format!("mineradio-am-live-{}", std::process::id()));
    let paths = HostPaths {
        executable: repo_root().join(
            "build/apple-music-native/windows/bin/Release/net48/MineradioAppleMusicCompanion.exe",
        ),
        profile: profile.clone(),
    };
    assert!(
        paths.executable_ready(),
        "先编宿主：build/apple-music-native/windows/buildCompanion.ps1"
    );

    let companion = Companion::new(paths);
    assert!(companion.executable_ready());
    // 排障用：每两秒打一次宿主状态（诊断码 + 文档代数/URL），超时的时候能看出卡在哪。
    let watcher = companion.clone();
    let watching = tokio::spawn(async move {
        for _ in 0..45 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            println!(
                "[watch] document={:?} diagnostic={:?}",
                watcher.document(),
                watcher.last_diagnostic()
            );
        }
    });
    // 先探一条最短的求值：能区分「行根本没到宿主」与「表达式/页面自己的问题」。
    let probe = companion
        .evaluate("1+1", std::time::Duration::from_secs(15))
        .await;
    println!("[watch] probe evaluate(1+1) -> {probe:?}");
    let answer = companion
        .request_with_budget(
            Op::Search,
            serde_json::json!({ "query": "周杰伦", "limit": 3, "offset": 0 }),
            Some(90_000),
        )
        .await
        .expect("requester 不该抛");
    watching.abort();
    println!(
        "[watch] 结束时 document={:?} diagnostic={:?}",
        companion.document(),
        companion.last_diagnostic()
    );
    companion.shutdown();
    let _ = std::fs::remove_dir_all(&profile);

    let answer = answer.expect("宿主必须在 90s 内答一次");
    println!("live search -> {answer}");
    assert_eq!(
        answer.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    // 没登录的 profile：`auth-required` 是"页面正常、只是没账号"。
    assert_eq!(
        answer.get("error").and_then(serde_json::Value::as_str),
        Some("auth-required")
    );
}
