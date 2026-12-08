//! TLS 栈的手工诊断器：换后端 / 钉 IP / 加头，把「上游为什么回空」摊开看。
//!
//! ```text
//! cargo run -p mineradio-http --example tls_probe -- --url "https://…" --backend rustls
//! cargo run -p mineradio-http --example tls_probe -- --url "https://…" --resolve host:1.2.3.4
//! ```
//!
//! 为什么要有它：2026-12-08 酷狗搜索出现「同一串字节，Node 拿到 `total: 480`，
//! Rust 拿到 `total: 0`」的静默失败。要证明问题出在 TLS 握手而不是「碰巧解析到了
//! 另一个边缘节点」，必须能**分别**控制后端与目标 IP —— `HttpClient` 封装得太好，
//! 反而看不到 `remote_addr`。这里用同一份 [`TlsConfig::apply_to`]，只多一个
//! `resolve` 覆盖，所以「探针能用、服务不能用」不可能发生。
//!
//! 输出刻意是给人读的多行文本（不是 JSON）：这工具只在排查时用，不参与对拍。

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use mineradio_http::{TlsBackend, TlsConfig};

#[tokio::main]
async fn main() {
    let mut url: Option<String> = None;
    let mut backend = TlsBackend::System;
    let mut resolves: Vec<(String, SocketAddr)> = Vec::new();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut timeout = Duration::from_secs(12);

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--backend" => {
                let raw = args.next().unwrap_or_default();
                match TlsBackend::parse(&raw) {
                    Some(parsed) => backend = parsed,
                    None => fail(&format!("--backend {raw:?} 不认识（system / rustls）")),
                }
            }
            "--resolve" => {
                // 用 `=` 而不是 `:` 分隔 host 与地址 —— 地址本身可能带端口或 IPv6。
                let raw = args.next().unwrap_or_default();
                let Some((host, addr)) = raw.split_once('=') else {
                    fail("--resolve 的写法是 host=ip[:port]（IPv6 用 host=[::1]:443）");
                };
                match parse_socket(addr) {
                    Some(addr) => resolves.push((host.to_string(), addr)),
                    None => fail(&format!("--resolve 的地址解析失败：{raw}")),
                }
            }
            "--header" => {
                let raw = args.next().unwrap_or_default();
                match raw.split_once(':') {
                    Some((name, value)) => {
                        headers.push((name.trim().to_string(), value.trim().to_string()))
                    }
                    None => fail("--header 的写法是 Name: value"),
                }
            }
            "--timeout-ms" => {
                let raw = args.next().unwrap_or_default();
                match raw.parse::<u64>() {
                    Ok(millis) => timeout = Duration::from_millis(millis),
                    Err(_) => fail(&format!("--timeout-ms {raw:?} 不是数字")),
                }
            }
            other => fail(&format!("不认识的参数 {other:?}")),
        }
    }

    let Some(url) = url else {
        fail("缺少 --url");
    };

    let tls = TlsConfig::system().with_backend(backend);
    let mut builder = reqwest::Client::builder()
        .read_timeout(timeout)
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    for (host, addr) in &resolves {
        builder = builder.resolve(host, *addr);
        println!("[probe] resolve {host} -> {addr}");
    }
    let builder = match tls.apply_to(builder) {
        Ok(builder) => builder,
        Err(err) => fail(&err.message()),
    };
    let client = match builder.build() {
        Ok(client) => client,
        Err(err) => fail(&format!("建 client 失败：{err}")),
    };

    println!("[probe] tls={}", tls.describe());
    let mut request = client.get(&url);
    for (name, value) in &headers {
        request = request.header(name, value);
    }

    let started = Instant::now();
    let response = match request.send().await {
        Ok(response) => response,
        Err(err) => fail(&format!("请求失败：{err}")),
    };
    let elapsed = started.elapsed();
    let status = response.status();
    // `remote_addr` 只在连接仍然存活时有值；这里在读完 body 之前取。
    let remote = response.remote_addr();
    println!(
        "[probe] status={} elapsed={}ms",
        status.as_u16(),
        elapsed.as_millis()
    );
    println!("[probe] remote={remote:?}");

    let body = match response.bytes().await {
        Ok(body) => body,
        Err(err) => fail(&format!("读 body 失败：{err}")),
    };
    let text = String::from_utf8_lossy(&body);
    println!("[probe] body len={}", body.len());
    if let Some(total) = find_json_number(&text, "total") {
        println!("[probe] body.total={total}");
    }
    let head: String = text.chars().take(600).collect();
    println!("[probe] body head=\n{head}");
}

fn parse_socket(raw: &str) -> Option<SocketAddr> {
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Some(addr);
    }
    // 允许只给 IP：默认 443。
    let ip = raw.parse::<std::net::IpAddr>().ok()?;
    Some(SocketAddr::new(ip, 443))
}

/// 从不确定形状的 JSON 文本里抠一个数字字段（只为打印，不做语法解析）。
fn find_json_number(text: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')? + 1;
    let digits: String = rest[colon..]
        .trim_start()
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '-')
        .collect();
    digits.parse().ok()
}

fn fail(message: &str) -> ! {
    eprintln!("[probe] {message}");
    std::process::exit(2);
}
