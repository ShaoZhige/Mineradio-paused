//! `/api/listen/report` 提交层的并发语义：
//! - 同一 session 的并发重复请求只向上游提交一次，后来者等先到者提交后返回 duplicate；
//! - 先到者失败（上游错误）或被取消时释放 pending 占位，下一次请求可以正常重试；
//! - 提交后的 journal 仍会落盘为 `{version, entries}`。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mineradio_core::listen_report::{
    handle_platform_listen_report, ListenJournal, ListenReportIo, QishuiReportRequest,
    QishuiRequestError,
};
use mineradio_core::netease_playlist_edit::EditResponse;
use mineradio_core::netease_request::{BuiltRequest, NeteaseConfig, RequestSeeds};
use serde_json::{json, Value};

fn fixed_seeds(now_ms: f64) -> RequestSeeds {
    RequestSeeds {
        now_ms,
        anonymous_token: "anon".to_string(),
        device_id: Some("dev".to_string()),
        wnmcid: "wnm".to_string(),
        ntes_nuid_hex: "ab".repeat(16),
        nmtid_hex: "cd".repeat(16),
        request_id_random: 0.25,
        weapi_secret_key: "secret".to_string(),
    }
}

struct FakeIo {
    login: Value,
    netease_calls: AtomicUsize,
    qishui_calls: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
    wait_for_release: AtomicBool,
    fail_first: AtomicBool,
}

impl FakeIo {
    fn new() -> Self {
        FakeIo {
            login: json!({"loggedIn": true, "hasCookie": true}),
            netease_calls: AtomicUsize::new(0),
            qishui_calls: AtomicUsize::new(0),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            wait_for_release: AtomicBool::new(false),
            fail_first: AtomicBool::new(false),
        }
    }
}

impl ListenReportIo for FakeIo {
    fn seeds(&self) -> RequestSeeds {
        fixed_seeds(1_700_000_000_000.0)
    }

    fn config(&self) -> NeteaseConfig {
        NeteaseConfig::default()
    }

    async fn netease_login(&self, _cookie: &str) -> Result<Value, String> {
        Ok(self.login.clone())
    }

    async fn netease(&self, _built: &BuiltRequest) -> Result<EditResponse, String> {
        let call = self.netease_calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.entered.notify_one();
        if self.wait_for_release.load(Ordering::SeqCst) {
            let _permit = self.release.acquire().await.expect("semaphore open");
        }
        if self.fail_first.load(Ordering::SeqCst) && call == 1 {
            return Err("upstream down".to_string());
        }
        Ok(EditResponse {
            status: 200,
            body: json!({"code": 200, "data": {}}),
        })
    }

    async fn qishui(&self, _request: &QishuiReportRequest) -> Result<Value, QishuiRequestError> {
        self.qishui_calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"status_code": 0}))
    }
}

fn eligible_body() -> Value {
    json!({
        "provider": "netease",
        "song": { "id": "12345", "type": "song" },
        "sessionId": "session-1234567890",
        "listenMs": 30000,
        "durationMs": 30000,
        "context": { "playlistId": "67890" },
    })
}

fn journal_path(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mineradio-listen-concurrency-{tag}-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    path
}

fn empty_journal(path: &std::path::Path) -> Arc<Mutex<ListenJournal>> {
    Arc::new(Mutex::new(ListenJournal::from_value(
        path,
        json!({"version": 1, "entries": {}}),
    )))
}

#[tokio::test]
async fn concurrent_duplicate_waits_then_returns_duplicate_without_second_submit() {
    let path = journal_path("dedupe");
    let io = Arc::new(FakeIo::new());
    io.wait_for_release.store(true, Ordering::SeqCst);
    let journal = empty_journal(&path);
    let body = eligible_body();
    let now = 1_700_000_000_000.0;

    let first_io = Arc::clone(&io);
    let first_journal = Arc::clone(&journal);
    let first_body = body.clone();
    let first = tokio::spawn(async move {
        handle_platform_listen_report(
            &*first_io,
            &first_journal,
            "MUSIC_U=netease-session",
            "",
            &first_body,
            now,
        )
        .await
    });
    io.entered.notified().await;

    let second_io = Arc::clone(&io);
    let second_journal = Arc::clone(&journal);
    let second_body = body.clone();
    let second = tokio::spawn(async move {
        handle_platform_listen_report(
            &*second_io,
            &second_journal,
            "MUSIC_U=netease-session",
            "",
            &second_body,
            now,
        )
        .await
    });

    // 给第二个请求充分时间跑到 pending 等待分支：它不能并发地再打一次上游。
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        io.netease_calls.load(Ordering::SeqCst),
        1,
        "同 session 的并发请求不能重复提交上游"
    );
    assert!(!second.is_finished(), "第二个请求应等待先到者提交");

    io.release.add_permits(1);
    let first_result = first.await.expect("加入任务").expect("先到者提交成功");
    let second_result = second.await.expect("加入任务").expect("后来者返回成功");

    assert_eq!(first_result["accepted"], json!(true));
    assert_eq!(first_result["platformSubmitted"], json!(true));
    assert!(first_result.get("duplicate").is_none());

    assert_eq!(second_result["accepted"], json!(true));
    assert_eq!(second_result["duplicate"], json!(true));
    assert_eq!(second_result["platformSubmitted"], json!(true));
    assert!(second_result.get("submittedAt").is_some());
    assert_eq!(io.netease_calls.load(Ordering::SeqCst), 1);

    let entries = {
        let guard = journal.lock().expect("journal 未毒化");
        guard.entries().as_object().map_or(0, |map| map.len())
    };
    assert_eq!(entries, 1);
    let persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("journal 已落盘"))
            .expect("journal 合法 JSON");
    assert_eq!(
        persisted["entries"].as_object().map_or(0, |map| map.len()),
        1
    );
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn failed_submission_releases_reservation_for_retry() {
    let path = journal_path("retry");
    let io = FakeIo::new();
    io.fail_first.store(true, Ordering::SeqCst);
    let journal = empty_journal(&path);
    let body = eligible_body();
    let now = 1_700_000_000_000.0;

    let first =
        handle_platform_listen_report(&io, &journal, "MUSIC_U=netease-session", "", &body, now)
            .await;
    assert!(first.is_err(), "第一次上游失败应返回错误");

    // 失败后 pending 必须已释放：下一次（顺序重试）会重新提交而不是永远等待。
    let second =
        handle_platform_listen_report(&io, &journal, "MUSIC_U=netease-session", "", &body, now)
            .await
            .expect("重试应成功");
    assert_eq!(second["platformSubmitted"], json!(true));
    assert!(second.get("duplicate").is_none());
    assert_eq!(io.netease_calls.load(Ordering::SeqCst), 2);
    let entries = {
        let guard = journal.lock().expect("journal 未毒化");
        guard.entries().as_object().map_or(0, |map| map.len())
    };
    assert_eq!(entries, 1);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn cancelled_submission_releases_reservation_for_next_request() {
    let path = journal_path("cancel");
    let io = Arc::new(FakeIo::new());
    io.wait_for_release.store(true, Ordering::SeqCst);
    let journal = empty_journal(&path);
    let body = eligible_body();
    let now = 1_700_000_000_000.0;

    let first_io = Arc::clone(&io);
    let first_journal = Arc::clone(&journal);
    let first_body = body.clone();
    let first = tokio::spawn(async move {
        handle_platform_listen_report(
            &*first_io,
            &first_journal,
            "MUSIC_U=netease-session",
            "",
            &first_body,
            now,
        )
        .await
    });
    io.entered.notified().await;
    first.abort();
    assert!(first.await.expect_err("任务应被取消").is_cancelled());

    // 被取消的第一个请求没有提交 journal；占位由 RAII guard 释放，后来者可以正常提交。
    io.release.add_permits(1);
    let second =
        handle_platform_listen_report(&*io, &journal, "MUSIC_U=netease-session", "", &body, now)
            .await
            .expect("取消后重试应成功");
    assert_eq!(second["accepted"], json!(true));
    assert_eq!(second["platformSubmitted"], json!(true));
    assert!(second.get("duplicate").is_none());
    assert_eq!(io.netease_calls.load(Ordering::SeqCst), 2);
    let entries = {
        let guard = journal.lock().expect("journal 未毒化");
        guard.entries().as_object().map_or(0, |map| map.len())
    };
    assert_eq!(entries, 1);
    let _ = std::fs::remove_file(&path);
}
