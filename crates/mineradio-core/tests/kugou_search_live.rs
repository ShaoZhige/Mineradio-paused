//! `/api/kugou/search` 的**真上游**探针（`#[ignore]`，本机手工跑）。
//!
//! 回放钉的是「与 JS 一致」，这条钉的是「真能搜到东西」——两者互为补充：
//! 上游改了形状（比如 `lists` 换个名字）回放照样绿，只有这里会红。
//!
//! ```
//! cargo test -p mineradio-core --test kugou_search_live -- --ignored --nocapture
//! ```

use mineradio_core::kugou_search::{handle_kugou_search, KugouSearchCache, KugouSearchIo};
use mineradio_http::{HttpClient, Request};
use serde_json::{json, Value};
use std::cell::RefCell;

struct LiveIo {
    client: HttpClient,
    seen: RefCell<Vec<String>>,
    bodies: RefCell<Vec<String>>,
}

impl KugouSearchIo for LiveIo {
    async fn get_text(
        &self,
        url: &str,
        headers: &[(&'static str, String)],
    ) -> Result<String, String> {
        self.seen.borrow_mut().push(url.to_string());
        let mut request = Request::get().timeout(std::time::Duration::from_millis(12_000));
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        match self.client.request_text(url, &request).await {
            Ok(text) => {
                self.bodies.borrow_mut().push(text.clone());
                Ok(text)
            }
            Err(error) => match error.status_code() {
                Some(status) => Err(format!("HTTP {status}")),
                None => Err(error.message()),
            },
        }
    }
}

#[tokio::test]
#[ignore = "真出网，本机手工跑"]
async fn live_search_returns_songs_for_a_guest() {
    // 用 `from_env()` 而不是 `new()`：这条探针的用途就是 A/B 不同 TLS 栈。
    //   MINERADIO_TLS_BACKEND=system  (默认)
    //   MINERADIO_TLS_BACKEND=rustls
    let io = LiveIo {
        client: HttpClient::from_env().expect("TLS 后端"),
        seen: RefCell::new(Vec::new()),
        bodies: RefCell::new(Vec::new()),
    };
    println!("[live] tls={}", io.client.tls().describe());
    // 最多试 3 次。上游**部分边缘节点会返回空结果**（`status:1` + `total:0`），
    // 同一台机器同一个后端也会时好时坏 —— 见 `docs/STATUS.md` §0.15 的复核表。
    // 所以单次空不代表实现错了，也不代表 TLS 栈选错了。
    //
    // 每次换一个新 `KugouSearchCache`：空结果会被缓存 2 分钟，复用会让重试变成
    // 「命中缓存 → 立刻又空」。
    let mut songs: Vec<Value> = Vec::new();
    for attempt in 1..=3u32 {
        io.seen.borrow_mut().clear();
        io.bodies.borrow_mut().clear();
        songs = handle_kugou_search(
            &io,
            &json!("七里香"),
            &json!(4),
            &json!(""),
            &json!(0),
            &KugouSearchCache::new(),
            0.0,
        )
        .await
        .expect("不该抛");
        println!("[live] attempt {attempt}: songs={}", songs.len());
        if !songs.is_empty() {
            break;
        }
        if attempt < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
        }
    }
    for url in io.seen.borrow().iter() {
        println!("[live] GET {url}");
    }
    for body in io.bodies.borrow().iter() {
        println!("[live] body len={}", body.len());
        println!("[live] body head={}", &body[..body.len().min(240)]);
    }
    println!("[live] songs={}", songs.len());
    if let Some(first) = songs.first() {
        println!(
            "[live] 首条 {} / {} hash={}",
            first["name"], first["artist"], first["hash"]
        );
    }
    // 🔴 2026-12-08 18:50 复核：**这条的红与 TLS 栈无关**。
    //
    // 12:40 时判定是「腾讯 KWS 按 TLS ClientHello 指纹挡」，用 `examples/tls_probe`
    // 控制变量后证伪：schannel 与 rustls 的命中率一样（都是 1/5 左右），固定到
    // `120.233.110.105` 才稳定拿到 480，其余三个解析地址 0/3。
    // 也就是说：**上游部分边缘节点/实例返回空结果**，客户端改什么都一样。
    // 详见 `docs/STATUS.md` §0.15 的复核表。连试 3 次全空才红。
    assert!(
        !songs.is_empty(),
        "三次都没搜到「七里香」。已知两种原因：(a) 上游边缘节点返回空（随机，重跑即可）；\
         (b) 编排层真的坏了（先看上面的 body head 与 URL）"
    );
}
