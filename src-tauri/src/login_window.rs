//! 官方登录窗口：在 Tauri 里复刻 Electron 的 `desktop/login-windows.js`。
//!
//! 三个平台（网易云 / QQ / 酷狗）的「官方扫码登录」本质上是同一件事：
//! 开一个真浏览器窗口加载他们的登录页，让用户在那个页面上完成登录，
//! 然后**读 cookie 存储**判断登录完成、把 Cookie 头交回去。页面本身不重要，
//! cookie 才是产物。
//!
//! 与 Electron 的两条差别，都必须照这里写：
//!
//! 1. **隔离靠 `data_directory`，不靠 session partition**。Electron 是
//!    `session.fromPartition('persist:...')`；Tauri / wry 没有 partition 概念，
//!    每个窗口给一个独立的 WebView2 user data 目录，cookie jar 自然分开。
//! 2. **`cookies()` 不能在主线程调**。Tauri 文档写得很清楚：Windows 上在同步命令
//!    或事件回调里读 cookie 会死锁（wry#583）。所以这个命令是 `async`，轮询跑在
//!    tokio 的 worker 上；`on_window_event` 那个回调只置一个标志位，绝不读 cookie。
//!
//! 关窗要拦一下：用户点 X 时先 `prevent_close()`，让轮询下一轮先把 cookie 读出来
//! 再销毁窗口。直接关掉就再也读不到了 —— 而"用户登录成功之后顺手点掉窗口"
//! 恰恰是最常见的一条收尾路径。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use mineradio_core::login_window::{
    build_cookie_header, has_login_cookie, CookieRecord, LoginProvider,
};

/// 1.2s 是 Electron 的轮询节奏；这里快一点，扫码成功后关窗更跟手。
const POLL_INTERVAL: Duration = Duration::from_millis(700);
/// 兜底超时。Electron 没有超时（靠用户关窗），但一个没人管的窗口不该活一整晚。
const LOGIN_WINDOW_TIMEOUT: Duration = Duration::from_secs(600);

fn cookie_records(cookies: Vec<tauri::webview::Cookie<'static>>) -> Vec<CookieRecord> {
    cookies
        .into_iter()
        .map(|cookie| CookieRecord {
            name: cookie.name().to_string(),
            value: cookie.value().to_string(),
            domain: cookie.domain().unwrap_or("").to_string(),
            path: cookie.path().unwrap_or("/").to_string(),
            secure: cookie.secure().unwrap_or(false),
            // cookie crate 里 `domain()` 为 None 就等于 host-only。
            host_only: cookie.domain().is_none(),
            // WebView2 自己会清掉过期 cookie，所以这里不解析 `expires()`
            // （那会多引一个 cookie 依赖，且 `Expiration` 没被 tauri 重导出）。
            expires_at: 0.0,
        })
        .collect()
}

/// 读一次 cookie 并拼成请求头。窗口还在的时候才可读。
fn read_cookie_header(window: &tauri::WebviewWindow, provider: LoginProvider) -> Option<String> {
    let cookies = window.cookies().ok()?;
    Some(build_cookie_header(
        provider,
        &cookie_records(cookies),
        now_seconds(),
    ))
}

fn now_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 打开官方登录窗口，等到 cookie 里出现登录态为止。
///
/// 返回值形状对齐 `desktop/preload.js` 的四个 `open*MusicLogin`：
/// - 成功：`{ ok: true, cookie, reused? }`
/// - 用户取消：`{ ok: false, cancelled: true, error, message }`
/// - 失败：`{ ok: false, error }`
#[tauri::command]
pub async fn open_provider_login_window(app: AppHandle, provider: String) -> Result<Value, String> {
    let Some(provider) = LoginProvider::from_key(&provider) else {
        return Ok(json!({ "ok": false, "error": "UNSUPPORTED_LOGIN_PROVIDER" }));
    };

    // 每个平台一个进程内唯一的 label。重复点按钮时第二个窗口会建失败 ——
    // 那就说明第一个还开着，直接复用它的结果即可。
    let label = format!("login-window-{}", provider.key());
    if let Some(existing) = app.get_webview_window(&label) {
        if let Some(cookie) = read_cookie_header(&existing, provider) {
            if has_login_cookie(provider, &cookie) {
                return Ok(json!({ "ok": true, "cookie": cookie, "reused": true }));
            }
        }
        let _ = existing.set_focus();
        return Ok(json!({
            "ok": false,
            "error": "LOGIN_WINDOW_ALREADY_OPEN",
            "message": "登录窗口已经打开了，请在那个窗口里完成登录"
        }));
    }

    println!("[login-window] 准备打开 {} 窗口", provider.key());

    let url = WebviewUrl::External(
        provider
            .login_url()
            .parse()
            .map_err(|error| format!("登录地址解析失败：{error}"))?,
    );

    // 建窗必须回主线程做。
    //
    // 这个命令是 `async` 的（cookie 只能在 tokio 线程读），而 `WebviewWindowBuilder::build`
    // 在 Windows 上要把工作派发给主线程再等结果；直接在这个 async 上下文里调，会把
    // 主线程的调度和自己绑在一起 —— 实测就是 `build()` 永不返回、窗口永不出现，
    // 连 Err 都拿不到。用 `run_on_main_thread` 显式跳过去，再用 oneshot 把窗口句柄接回来。
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_for_build = app.clone();
    let label_for_build = label.clone();
    let title = provider.title();
    // 与主窗口**逐字相同**的 WebView2 环境：同一套 browser args + 同一个 user data
    // 目录。少任何一项都会创建第二个 environment —— 调试模式下两边都带
    // `--remote-debugging-port`，第二个因端口占用起不来，窗口壳建得出来但里面
    // 没有 webview（CDP 里也看不到 target）。
    //
    // 代价是三个平台的登录窗口共享 cookie jar。这没问题：读出来之后
    // [`build_cookie_header`] 会按域严格过滤，网易云的 `MUSIC_U` 不可能被当成
    // QQ 的登录凭据；反而顺手得到"系统里已登录就直接复用"的效果。
    let env = app.state::<crate::WebviewEnv>();
    let browser_args = env.args.clone();
    let login_base = env.login_base.clone();
    // 每个 provider 一份独立的 WebView2 user data 目录（= Electron 的 session partition）。
    // 共用一个 jar 会导致：QQ 登录窗口一打开就读到旧的 `qqmusic_key` 立刻关窗（用户看到的
    // “闪退”）、网易云扫码后还是上一个账号。目录按 provider 命名，登录态跨启动保留。
    //
    // 正常启动时 base 是 `<data>\webview\login`（安装目录内，不写 C 盘）；
    // 兜底再解析一次 data root（结果缓存，不会重复建目录），只有连 data root 都拿不到
    // （极端环境：既没有安装目录可写、也没有 %APPDATA%）时，才交给 WebView2 默认目录。
    let login_data_dir = {
        let base = login_base.clone().or_else(|| {
            crate::locate_user_data_dir().map(|root| crate::data_dir::login_webview_dir(&root))
        });
        base.map(|dir| dir.join(provider.data_dir_name()))
    };
    // 调试端口是给主窗口的；第二个 WebView2 environment 复用同一个
    // `--remote-debugging-port` 会直接创建失败（端口被占），所以登录窗口要把它摘掉。
    let browser_args = browser_args.map(|args| {
        args.split_whitespace()
            .filter(|part| !part.starts_with("--remote-debugging-port="))
            .collect::<Vec<_>>()
            .join(" ")
    });
    app.run_on_main_thread(move || {
        println!("[login-window] 主线程开始建窗");
        let mut builder = WebviewWindowBuilder::new(&app_for_build, &label_for_build, url)
            .title(title)
            .inner_size(940.0, 760.0)
            .min_inner_size(760.0, 560.0)
            .visible(false);
        if let Some(data_dir) = &login_data_dir {
            println!("[login-window] data dir = {}", data_dir.display());
            builder = builder.data_directory(data_dir.clone());
        }
        if let Some(args) = &browser_args {
            builder = builder.additional_browser_args(args);
        }
        let result = builder
            .build()
            .map_err(|error| format!("登录窗口打开失败：{error}"));
        println!(
            "[login-window] 建窗返回：{}",
            match &result {
                Ok(_) => "ok".to_string(),
                Err(error) => error.clone(),
            }
        );
        // 接收端可能已经走了（命令被取消），忽略发送失败。
        let _ = tx.send(result);
    })
    .map_err(|error| format!("派发建窗任务失败：{error}"))?;

    // 两层 ?：外层是 oneshot 的 RecvError，内层是 build() 自己的 Err。
    let window = rx.await.map_err(|_| "建窗任务被丢弃".to_string())??;

    // 用户点 X 之后不是立刻销毁，而是打标 —— cookie 只能在窗口活着的时候读。
    let close_requested = Arc::new(AtomicBool::new(false));
    {
        let flag = Arc::clone(&close_requested);
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                flag.store(true, Ordering::SeqCst);
            }
        });
    }

    let started = Instant::now();
    let mut tick: u32 = 0;
    loop {
        tick += 1;
        // 窗口没了（被外部 destroy / 进程要退出）—— 再读也没意义。
        let Some(current) = app.get_webview_window(&label) else {
            println!("[login-window] tick {tick}: 窗口句柄消失");
            return Ok(json!({
                "ok": false,
                "cancelled": true,
                "error": format!("LOGIN_WINDOW_CLOSED_{}", provider.key().to_uppercase()),
                "message": "登录窗口已关闭"
            }));
        };

        let cookies = current.cookies();
        if tick <= 3 || tick.is_multiple_of(10) {
            println!(
                "[login-window] tick {tick}: 窗口在，cookies={}，close_requested={}",
                match &cookies {
                    Ok(list) => format!("Ok({})", list.len()),
                    Err(error) => format!("Err({error})"),
                },
                close_requested.load(Ordering::SeqCst)
            );
        }
        if let Ok(list) = cookies {
            let header = build_cookie_header(provider, &cookie_records(list), now_seconds());
            if has_login_cookie(provider, &header) {
                let _ = current.destroy();
                return Ok(json!({ "ok": true, "cookie": header }));
            }
        }
        // 第一次轮询没读到登录态 = 需要用户操作：把窗口显示出来（建窗时是隐藏的，
        // 已登录的情况只会在内存里闪一下，用户无感）。
        if tick == 1 {
            let _ = current.show();
            let _ = current.set_focus();
        }

        if close_requested.load(Ordering::SeqCst) {
            let _ = current.destroy();
            return Ok(json!({
                "ok": false,
                "cancelled": true,
                "error": format!("LOGIN_WINDOW_CLOSED_{}", provider.key().to_uppercase()),
                "message": "登录窗口已关闭"
            }));
        }

        if started.elapsed() > LOGIN_WINDOW_TIMEOUT {
            let _ = current.destroy();
            return Ok(json!({
                "ok": false,
                "error": "LOGIN_WINDOW_TIMEOUT",
                "message": "登录窗口超时，请重试"
            }));
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
}
