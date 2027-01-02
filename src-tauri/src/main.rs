// 发布版不要弹控制台窗口；debug 版保留，方便看服务器 URL 和错误。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Mineradio 的 Tauri 外壳（P1，已开始接 P3）。
//!
//! 四件事，做完就交给前端：
//! 1. 起本地服务（`mineradio-server`，绑 127.0.0.1 随机端口）
//! 2. 开一个**无边框 + 透明**的窗口指向 `http://127.0.0.1:<port>/index.html?startupAttempt=1`
//! 3. 在页面脚本跑起来之前注入 `window.desktopWindow`：生成脚本全是占位，
//!    手写补丁（`bridge/commands.js`）把已搬进 Rust 的少数方法接上
//! 4. 把彩蛋门文件路径塞进环境变量，服务端才会拦登录路由
//!
//! 刻意不做的：不内嵌 `public/`、不用 `devUrl`。前端仍然是"只认 HTTP"的那一份
//! 代码，逐字节没改。

mod bridge;
mod commands;
mod data_dir;
mod login_window;
mod lyric_cache;
mod nav_guard;
mod p3;
mod playlists;
mod qishui_assets;
mod qishui_auth_host;
mod qishui_qr;
mod spotify_login;
mod storage;
mod sysinfo;
mod util;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

use mineradio_log::{Fields, Logger, Scope};

/// 打包后 `public/` 与 exe 同级（或 resources/ 下）；开发时退回仓库目录。
fn locate_public_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("public"), dir.join("resources").join("public")] {
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("public")
}

/// Spotify 的凭据目录：data root（`.spotify-credentials.json` / `.spotify-token.json`）。
///
/// 旧版放在项目根（`public/` 的上一级）；data root 不可用时退回那里，保证还能用。
fn spotify_root(public_dir: &std::path::Path) -> PathBuf {
    storage::data_root().unwrap_or_else(|| {
        public_dir
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| public_dir.to_path_buf())
    })
}

/// 汽水扫码登录的会话卡（`.qishui-qr-login.json`）。
///
/// 文件在 data root 下（`<data>/.qishui-qr-login.json`），支持 `QISHUI_QR_CONFIG_FILE`
/// 覆盖；data root 不可用时退回旧位置 `<项目根>/.qishui-qr-login.json`（`public/` 的上一级）。
fn locate_qishui_config(public_dir: &std::path::Path) -> PathBuf {
    if let Ok(custom) = std::env::var("QISHUI_QR_CONFIG_FILE") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    if let Some(root) = storage::data_root() {
        return root.join(".qishui-qr-login.json");
    }
    public_dir
        .parent()
        .map(|root| root.join(".qishui-qr-login.json"))
        .unwrap_or_else(|| PathBuf::from(".qishui-qr-login.json"))
}

/// 汽水登录窗口独占的 WebView2 user data 目录。
///
/// 目录名必须是 `qishui-auth-v6`：`QishuiAuthHost::clear_storage` 会按这个名字做一层
/// 校验才肯递归删除（防止以后有人改路径时把整个 `userdata/` 交出去）。
/// 位置是 `<data>\webview\qishui-auth-v6`，随其它 WebView2 profile 一起留在安装目录内。
fn locate_qishui_profile() -> PathBuf {
    storage::data_root()
        .map(|root| data_dir::qishui_webview_dir(&root))
        .unwrap_or_else(|| {
            std::env::temp_dir()
                .join("mineradio")
                .join("qishui-auth-v6")
        })
}

/// 主窗口实际使用的 WebView2 环境（参数串 + user data 目录）。
///
/// 后来创建的窗口（官方登录窗口）**必须**整套复用：
///
/// - WebView2 要求同一个 user data folder 始终配同一套 browser args；
/// - 不同 data folder 会创建**第二个 environment**，而调试模式下两边都带
///   `--remote-debugging-port`，第二个会因端口占用起不来 —— 表现是窗口壳建出来了
///   （`build()` 返回 `Ok`），但里面没有 webview、CDP `/json/list` 里也找不到 target。
/// - 本机还额外依赖参数里的 `--no-sandbox`（Chromium 沙箱坏过），漏掉就卡在创建阶段。
pub(crate) struct WebviewEnv {
    pub args: Option<String>,
    /// 主窗口的 WebView2 user data 目录。
    pub data_dir: Option<PathBuf>,
    /// 登录窗口 profile 的父目录（每个 provider 再拼一层子目录）。
    pub login_base: Option<PathBuf>,
}

/// wry 给 WebView2 的默认浏览器参数（去掉 mini menu 与 SmartScreen 拦截）。
///
/// 照抄 `wry-0.57.3/src/webview2/mod.rs` —— 一旦我们调用 `additional_browser_args`
/// 就会**整体替换**这串默认值，漏掉它右键菜单和 SmartScreen 弹窗会重新冒出来。
pub(crate) const WEBVIEW2_DEFAULT_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// 开发期调试通道：设了 `MINERADIO_WEBVIEW2_DEBUG_PORT=9333` 才返回 (端口, 专属 data dir)。
///
/// 为什么必须走 builder 而不是环境变量：wry 总是在 `CoreWebView2EnvironmentOptions`
/// 里显式设置 `AdditionalBrowserArguments`，于是从 shell 传的
/// `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` 会被顶掉（实测 9333 端口根本不监听）。
///
/// 为什么要单独一份 data directory：WebView2 要求「同一个 user data folder 必须配同一套
/// browser args」，否则环境创建直接失败。调试模式的参数和正常启动不同，所以必须分家 ——
/// 那份目录在 `%TEMP%` 下，删掉即还原。
fn webview_debug_settings() -> Option<(String, PathBuf)> {
    let port = std::env::var("MINERADIO_WEBVIEW2_DEBUG_PORT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let data_dir = std::env::temp_dir().join("mineradio-webview-debug");
    Some((port, data_dir))
}

/// 额外浏览器参数（`MINERADIO_WEBVIEW2_ARGS`），例如 `--no-sandbox`。
///
/// 存在的理由：2026-12-06 本机 WebView2 的 Chromium 沙箱初始化失败，
/// `msedgewebview2.exe` 的 browser 进程一启动就 `int3`（Crashpad
/// `SubCode=0x80000003`），窗口出现但页面永不加载。加 `--no-sandbox` 能立刻绕过。
///
/// 串起来之前必须保留 [`WEBVIEW2_DEFAULT_ARGS`]：`additional_browser_args` 是**整体替换**
/// 而不是追加，漏掉默认串会让 mini menu 与 SmartScreen 拦截自己回来。
pub(crate) fn webview_extra_args() -> Option<String> {
    std::env::var("MINERADIO_WEBVIEW2_ARGS")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 启动期 QA 隔离（P6 双壳并行 QA）。环境变量与 Electron `desktop/main.js` 同名同义。
///
/// 三个开关都只在显式设置时生效，未设置时下面的默认值让正常启动路径**完全不变**：
///
/// - `MINERADIO_STARTUP_QA_USER_DATA`：主窗口 WebView2 的 `data_directory`，同时登记到
///   [`WebviewEnv`]，让官方登录窗口沿用同一套目录（`login_window.rs` 会再拼 provider 子目录）。
///   相对路径按 Electron 的规则忽略（那里同样要求 `path.isAbsolute`）。
/// - `MINERADIO_STARTUP_QA_HIDDEN=1`：建窗时 `.visible(false)`，不抢桌面焦点/不挡用户。
/// - `MINERADIO_STARTUP_QA_EXIT_MS`：兜底自毁。QA 脚本崩了也不会留下隐藏进程；上限 120s，
///   避免手滑传入超大值让进程活一整天。
struct StartupQa {
    user_data: Option<PathBuf>,
    hidden: bool,
    exit_ms: Option<u64>,
}

fn startup_qa_settings() -> StartupQa {
    let user_data = std::env::var("MINERADIO_STARTUP_QA_USER_DATA")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let hidden = std::env::var("MINERADIO_STARTUP_QA_HIDDEN")
        .map(|value| value.trim() == "1")
        .unwrap_or(false);
    let exit_ms = std::env::var("MINERADIO_STARTUP_QA_EXIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(|ms| ms.min(120_000));
    StartupQa {
        user_data,
        hidden,
        exit_ms,
    }
}

/// 进程级 app logger。`setup` 之前就要能用（例如桌面模式进入时的抓痕），
/// 所以放在 static 里而不是 managed state。
static APP_LOGGER: std::sync::OnceLock<Option<Arc<Logger>>> = std::sync::OnceLock::new();

/// 往 `<data>\app.log` 写一条 JSON 事件（和 Electron 版同一份格式）。
pub(crate) fn log_app(event: &str, fields: Fields) {
    if let Some(Some(logger)) = APP_LOGGER.get() {
        logger.info(event, fields);
    }
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");

    // QA 兜底：先于服务与窗口挂定时器，这样即使启动卡死也能自己收尸（不依赖 QA 脚本的 kill）。
    let startup_qa = startup_qa_settings();
    if let Some(ms) = startup_qa.exit_ms {
        println!("[mineradio] startup QA：兜底退出定时器 {ms}ms");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            println!("[mineradio] startup QA：兜底退出到期，直接结束进程");
            std::process::exit(0);
        });
    }

    // 数据目录先于日志就位：`app.log` 本身要写进 data root，首次启动还要先把
    // 旧 `%APPDATA%\Mineradio` 的数据搬进安装目录下的 `data/`。
    let data = data_dir::bootstrap();
    match &data.root {
        Some(root) => println!(
            "[mineradio] 数据目录 {}（迁移={}）",
            root.display(),
            data.migrated
        ),
        None => eprintln!("[mineradio] 找不到可用的数据目录，本次运行不落盘"),
    }
    let logger = data
        .root
        .clone()
        .map(|dir| Arc::new(Logger::for_scope(Scope::App, dir)));
    let _ = APP_LOGGER.set(logger.clone());
    for warning in &data.warnings {
        eprintln!("[mineradio] 数据目录：{warning}");
        if let Some(logger) = &logger {
            logger.warn(
                "data-dir-warning",
                Fields::new().str("message", warning.clone()),
            );
        }
    }
    if data.migrated {
        log_app(
            "data-dir-migrated",
            Fields::new().str(
                "root",
                data.root
                    .as_ref()
                    .map(|root| root.display().to_string())
                    .unwrap_or_default(),
            ),
        );
    }
    // 监听上报账本也放 data root 下：服务端默认是「public 父目录/data」，装了 NSIS 后
    // 那个父目录是安装目录，账本就得落到安装目录而不是 data 里。
    if let Some(root) = &data.root {
        std::env::set_var(
            "MINERADIO_LISTEN_SYNC_FILE",
            root.join("listen-sync-journal.json"),
        );
    }

    // 登录彩蛋门：服务端在**启动时**读一次这个环境变量，为空就恒放行
    // （见 `mineradio-server` 的 `gate_file_from_env`）。必须在起服务之前设好，
    // 运行中改环境变量不会生效 —— 与 JS 版把路径放在模块级 `const` 里同一个道理。
    //
    // 指向的是 `login-easter-egg.dev.json`，**不是**正式版那个 `login-easter-egg.json`：
    // 都放在 data root，但生产版的 `initialize()` 会按状态文件决定要不要
    // 清空全部登录凭据 —— 让开发版写坏那份状态等于删用户凭据，绝不能共用。
    if let Some(dir) = storage::data_root() {
        let gate_file = dir.join(mineradio_core::login_easter_egg::LOGIN_EASTER_EGG_DEV_STATE_FILE);
        std::env::set_var(
            mineradio_core::api_routes::LOGIN_EASTER_EGG_GATE_ENV,
            &gate_file,
        );
        // 轻量初始化：只补状态文件，**不碰任何凭据文件**（理由见 commands.rs 的同名函数）。
        commands::initialize_easter_egg_state();
    }

    // 安装后目录没有 package.json 时 `/api/app/version` 会掉到 "2.2.0" 兜底（见 build.rs）；
    // 版本号的单一来源是 tauri.conf.json，启动服务前注入，和 Electron 的 package.version 同义。
    std::env::set_var("MINERADIO_VERSION", env!("MINERADIO_APP_VERSION"));

    let public_dir = locate_public_dir();
    // 汽水扫码的后端要 `AppHandle`，而那是 `setup` 里才有的 —— 所以先带着空槽起服务，
    // 等 `setup` 再把实现填进去。见 `mineradio_server::qishui_qr_slot` 的注释。
    let qishui_slot = mineradio_server::qishui_qr_slot();
    let server = match runtime.block_on(mineradio_server::start_with_qishui_qr(
        public_dir.clone(),
        logger.clone(),
        Arc::clone(&qishui_slot),
    )) {
        Ok(server) => server,
        Err(err) => {
            if let Some(logger) = &logger {
                logger.error(
                    "server-start-failed",
                    Fields::new().str("message", err.to_string()),
                );
            }
            eprintln!(
                "[mineradio] 本地服务启动失败：{err}（public = {}）",
                public_dir.display()
            );
            panic!("本地服务启动失败：{err}");
        }
    };

    // 主页面地址带 `index.html`：这是页面本身路径，导航白名单 `allow_local_page(port, "/index.html")`
    // 只放行这一页。注意 capability 的 remote.urls 不能写成带路径的模式（IPC 用的是 Origin 头，
    // 解析出来 pathname 恒为 `/`），那边按 origin 放行，见 `capabilities/main.json`。
    let url = format!("{}/index.html?startupAttempt=1", server.url());
    let shim = bridge::shim_for(
        server.addr.port(),
        &sysinfo::system_release(),
        &server.token,
    );
    // 会话 token 给覆盖层窗口的 shim 生成用（它们拿不到 ServerHandle）；
    // 回环媒体服务（files.rs 47840+）的 CORS 只回显主页面源。两处越早写入越好。
    bridge::store_session_token(&server.token);
    crate::p3::files::set_main_page_port(server.addr.port());
    println!(
        "[mineradio] 本地服务 {url}（systemRelease={}）",
        sysinfo::system_release()
    );

    let mut server = Some(server);
    let webview_debug = webview_debug_settings();
    let webview_extra = webview_extra_args();
    if let Some((port, dir)) = &webview_debug {
        println!(
            "[mineradio] WebView2 调试端口 {port}（data dir = {}）",
            dir.display()
        );
    }
    if let Some(extra) = &webview_extra {
        println!("[mineradio] WebView2 额外参数：{extra}");
    }
    // setup 闭包是 move 的，先留一份 data root 的克隆。
    let data_root = data.root.clone();
    // 只在确实要加东西时才碰 `additional_browser_args` —— 一旦调用就是整体替换默认串。
    let browser_args = if webview_debug.is_some() || webview_extra.is_some() {
        let mut args = String::from(WEBVIEW2_DEFAULT_ARGS);
        if let Some(extra) = &webview_extra {
            args.push(' ');
            args.push_str(extra);
        }
        if let Some((port, _)) = &webview_debug {
            args.push_str(&format!(" --remote-debugging-port={port}"));
        }
        Some(args)
    } else {
        None
    };

    tauri::Builder::default()
        // 壁纸引擎预览图/媒体文件的本地协议（渲染端
        // `07-fx/03-wallpaper-engine-library.js` 的 `mineradio-wallpaper://...` URL）。
        // 处理逻辑全在 `p3::wpe`，这里只做转发；见 `wpe.rs` 里 `mediaResponse` 对照说明。
        .register_uri_scheme_protocol("mineradio-wallpaper", |_ctx, request| {
            p3::wpe::wallpaper_protocol_response(&request)
        })
        .setup(move |app| {
            let parsed: tauri::Url = url
                .parse()
                .unwrap_or_else(|err| panic!("本地服务 URL 非法（{url}）：{err}"));
            // 二改版 desktop/main.js `isTrustedMainWindowMediaPermission` 的 WebView2 等价：
            // 主窗口只对本机本地服务的 origin 放行摄像头（手势识别用），麦克风与其他权限
            // 一律返回 Default，继续走 WebView2 自己的权限流程（不在这里自动授予）。
            let main_port = parsed.port();
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
                .title("Mineradio")
                .inner_size(1280.0, 800.0)
                .min_inner_size(960.0, 600.0)
                // QA 隐藏窗：只改可见性，不碰正常启动（未设环境变量时恒为 true）。
                .visible(!startup_qa.hidden)
                // 与 Electron 版逐项对齐（desktop/main.js 的 createWindowOnce）：
                // `frame: false` + `transparent: true` + `backgroundColor: '#00000000'`。
                // 窗口圆角是前端画的（`#desktop-window-shell` 的 clip-path），窗口本身
                // 必须透明，否则四角露出的是 WebView2 的默认白底 —— 就是那个"白色窗口"。
                .decorations(false)
                .transparent(true)
                // 阴影**必须关**：Tauri 2 在 Windows 上给无边框窗口开 shadow 会画一条
                // 1px 白边（见 WindowBuilder::shadow 的平台说明），叠加透明窗口就是
                // 用户截图里那圈白框。阴影本来也和前端自己画的内描边重复。
                .shadow(false)
                // 导航白名单：主窗只能停在本地服务的 index.html，外链走 open_external_url。
                .on_navigation(nav_guard::allow_local_page(
                    main_port.unwrap_or(80),
                    "/index.html",
                ))
                .initialization_script(&shim)
                .on_permission_request(move |webview, kind| {
                    if kind != tauri::webview::PermissionKind::Camera {
                        return tauri::webview::PermissionResponse::Default;
                    }
                    let allowed = matches!(
                        webview.url(),
                        Ok(page)
                            if page.scheme() == "http"
                                && matches!(page.host_str(), Some("127.0.0.1") | Some("localhost"))
                                && page.port() == main_port
                    );
                    if allowed {
                        tauri::webview::PermissionResponse::Allow
                    } else {
                        tauri::webview::PermissionResponse::Default
                    }
                });
            if let Some(args) = &browser_args {
                builder = builder.additional_browser_args(args);
            }
            // WebView2 的 user data folder：QA 隔离目录优先于调试模式目录，最后才落到
            // 安装目录 data root 下的固定目录 `<data>\webview\main`（正常启动路径）。
            // QA/调试目录都是「和正常启动不同的 args 配一个专属目录」；同时设置时以 QA 为准，
            // 这样 QA 结束后整个目录可以整份删掉，不污染用户的 WebView2 配置。
            let isolated_data_dir = startup_qa
                .user_data
                .clone()
                .or_else(|| webview_debug.as_ref().map(|(_, dir)| dir.clone()));
            let effective_data_dir = isolated_data_dir.clone().or_else(|| {
                data_root
                    .clone()
                    .map(|root| data_dir::main_webview_dir(&root))
            });
            // 登录窗口的 profile 根：隔离目录整份隔离；正常启动在 `<data>\webview\login`，
            // 各 provider 再拼一层子目录（cookie jar 天然分开）。
            let login_base = isolated_data_dir.or_else(|| {
                data_root
                    .clone()
                    .map(|root| data_dir::login_webview_dir(&root))
            });
            if let Some(data_dir) = &effective_data_dir {
                if !data_dir.is_dir() {
                    if let Err(error) = std::fs::create_dir_all(data_dir) {
                        println!(
                            "[mineradio] startup QA：创建 data dir 失败（{}）：{error}",
                            data_dir.display()
                        );
                    }
                }
            }
            // 登录窗口要复用整套环境，所以在这里登记一份。
            app.manage(WebviewEnv {
                args: browser_args.clone(),
                data_dir: effective_data_dir.clone(),
                login_base,
            });
            if let Some(data_dir) = &effective_data_dir {
                // 调试模式的额外参数和正常启动不同，必须分家：WebView2 要求同一个
                // user data folder 始终配同一套 browser args。
                builder = builder.data_directory(data_dir.clone());
            }
            // 汽水扫码：把窗口宿主装起来塞进服务端的槽。这里只是构造（不建 WebView2），
            // 真正的窗口要等用户点"扫码登录"才起 —— 没登录过的人永远不付这份开销。
            let login = qishui_qr::build(
                app.handle().clone(),
                locate_qishui_config(&public_dir),
                locate_qishui_profile(),
            );
            if qishui_slot
                .set(Arc::new(qishui_qr::QishuiQrHandler::new(login)))
                .is_err()
            {
                println!("[mineradio] setup：汽水扫码后端槽已被填过，跳过");
            }
            // Spotify 的浏览器授权：把登录宿主交给 managed state。这里只构造
            // （一个出网客户端 + 两把锁），不起监听 —— 端口要等用户真的点登录才绑。
            match spotify_login::SpotifyLogin::new(spotify_root(&public_dir)) {
                Ok(login) => {
                    let _ = app.manage(login);
                }
                Err(error) => println!("[mineradio] setup：Spotify 登录宿主初始化失败：{error}"),
            }
            println!("[mineradio] setup：开始创建窗口");
            let window = builder.build()?;
            println!("[mineradio] setup：窗口就绪（label={}）", window.label());
            // P4-1：把主窗口的 HWND 交给 P3 状态，并立刻按「圆角 + 无 DWM 边框」设一次。
            // 失败只记一行日志：Windows 10 没有 DWM 圆角属性，前端 CSS 圆角照常工作。
            if let Ok(hwnd) = window.hwnd() {
                let raw = hwnd.0 as isize;
                p3::window::set_main_hwnd(raw);
                // 根治「失焦时系统重画原生标题栏 / 1px 边框」：在消息入口吞掉
                // WM_NCACTIVATE / WM_NCPAINT / UAH 绘制请求，覆盖所有失焦来源
                // （点桌面、Alt+Tab、右键桌面、弹窗、锁屏……），不再按焦点事件重剥。
                let hooked = mineradio_native::dwm::install_frameless_proc(raw);
                println!("[mineradio] setup：无边框消息钩子已安装={hooked}");
                let applied = mineradio_native::dwm::apply_borderless_look(raw, true);
                println!("[mineradio] setup：DWM 圆角/边框已应用={applied}");
                // P3-3：任务栏缩略图按钮（ITaskbarList3 + 子类截获 THBN_CLICKED）。
                // 媒体键默认交给 WebView2 的 Media Session / SMTC，这里不注册原生媒体热键。
                let media_keys_ready = p3::media_keys::init(app.handle(), raw);
                println!("[mineradio] setup：任务栏缩略图按钮已初始化={media_keys_ready}");
                // 透明整桌模式下 DWM 会把残留的标题栏样式画成「Mineradio」灰条，
                // 这里在启动时直接剥掉标题栏相关样式位（窗口按钮是前端自绘的）。
                let stripped = mineradio_native::dwm::strip_caption(raw);
                println!("[mineradio] setup：标题栏样式已移除={stripped}");
                // 焦点/激活变化交给上面的消息钩子拦截，不再在这里重剥
                // （重剥带 SWP_FRAMECHANGED + RedrawWindow，会让整窗闪一下）。
                // 窗口事件只在 resize / 全屏切换时处理几何与圆角联动。
                window.on_window_event(|event| {
                    if !matches!(event, tauri::WindowEvent::Resized(_)) {
                        return;
                    }
                    let tag = "resized";
                    let Some(raw) = p3::window::main_hwnd() else {
                        return;
                    };
                    let applied = mineradio_native::dwm::strip_caption(raw);
                    // 最大化/全屏/退出全屏会改窗口尺寸：壁纸合成层的圆角要跟着归零/恢复。
                    p3::wpe::refresh_host_corner_radius();
                    log_app(
                        "desktop-mode-strip",
                        Fields::new()
                            .num("hwnd", raw as i64)
                            .bool("applied", applied)
                            .str("when", tag),
                    );
                    // DWM 的 frame 重画是异步的：只有真剥过才补一刀，补刀前再确认一次。
                    if applied {
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(150));
                            if mineradio_native::dwm::caption_strip_needed(raw) {
                                let again = mineradio_native::dwm::strip_caption(raw);
                                log_app(
                                    "desktop-mode-strip",
                                    Fields::new()
                                        .num("hwnd", raw as i64)
                                        .bool("applied", again)
                                        .str("when", "delayed"),
                                );
                            }
                        });
                    }
                });
            } else {
                println!("[mineradio] setup：拿不到主窗口 HWND，跳过 DWM 圆角");
            }
            // P2-2 桌面悬浮窗：主窗销毁时一并关掉悬浮窗（对齐二改版 mainWindow 'closed' →
            // closeMusicWidgetWindow）。否则主窗没了、悬浮窗还挂着，进程也不会退出。
            let widget_app = app.handle().clone();
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    p3::music_widget::close_on_main_window_closed(&widget_app);
                }
            });
            // P3-2 WPE 燃烧过渡：主窗销毁时一并撤销覆盖窗口并清空过渡状态，避免残留透明置顶窗。
            let burn_app = app.handle().clone();
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    p3::wpe_burn::on_main_window_destroyed(&burn_app);
                }
            });
            // 启动清扫：上次崩溃/被强杀时遗留的 WE 场景窗口。放后台线程，别拖慢启动。
            std::thread::spawn(p3::wpe::sweep_stale_scenes);
            // P0-2：主窗口遮挡采样（1.2s 节拍，WindowFromPoint 网格）。同样放后台线程。
            p3::occlusion::start();
            // 托盘/全局热键/单实例宿主线程：必须在主窗口建好之后起。
            p3::misc::init(app.handle());
            // 自定义音源：接上服务端解析器，并异步激活上次选中的音源（幂等）。
            p3::custom_source::init_on_startup(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::window::window_minimize,
            commands::window::window_toggle_fullscreen,
            commands::window::window_close,
            commands::window::window_get_state,
            commands::easter_egg::login_easter_egg_status,
            commands::easter_egg::login_easter_egg_unlock,
            commands::easter_egg::login_easter_egg_reset,
            commands::playlists::builtin_playlists_list,
            commands::playlists::builtin_playlist_page,
            commands::playlists::builtin_playlist_create,
            commands::playlists::builtin_playlist_rename,
            commands::playlists::builtin_playlist_delete,
            commands::playlists::builtin_playlist_add_track,
            commands::playlists::builtin_playlist_add_tracks,
            commands::playlists::builtin_playlist_remove_track,
            commands::playlists::builtin_playlist_reorder_track,
            commands::app::get_close_behavior,
            commands::app::set_close_behavior,
            commands::app::set_locale,
            commands::app::installer_language,
            commands::app::open_update_page,
            commands::app::restart_app,
            commands::lyrics::lyric_cache_read,
            commands::lyrics::lyric_cache_write,
            login_window::open_provider_login_window,
            spotify_login::spotify_open_login,
            spotify_login::spotify_verify_setup,
            spotify_login::spotify_clear_login,
            spotify_login::open_external_url,
            p3::window::desktop_lyrics_move_by,
            p3::window::desktop_lyrics_set_lock_state,
            p3::window::desktop_lyrics_set_hot_bounds,
            p3::window::desktop_lyrics_set_pointer_capture,
            p3::window::update_desktop_lyrics,
            p3::window::set_desktop_lyrics_enabled,
            p3::window::desktop_bridge_state,
            p3::window::request_desktop_keyboard_focus,
            p3::window::update_desktop_pointer_route,
            p3::window::set_desktop_controller_zone,
            p3::window::set_desktop_software_locked,
            p3::window::restore_window,
            p3::window::set_window_corner_radius,
            p3::window::exit_fullscreen_windowed,
            p3::window::toggle_maximize,
            p3::files::save_current_fx_autosave_sync,
            p3::files::save_current_fx_autosave,
            p3::files::read_current_fx_autosave,
            p3::files::read_current_fx_autosave_sync,
            p3::files::stop_local_music_library_watching,
            p3::files::start_local_music_library_watching,
            p3::files::remove_local_music_tracks,
            p3::files::import_local_music_files,
            p3::local_playlists::import_local_playlist_files,
            p3::local_playlists::export_local_queue_as_m3u,
            p3::files::resolve_local_music_track,
            p3::files::read_local_music_lyric,
            p3::files::list_local_music_library,
            p3::files::import_playlist_file,
            p3::files::export_playlist_file,
            p3::files::choose_cache_directory,
            p3::files::import_json_file,
            p3::files::export_json_file,
            p3::files::export_login_cookie,
            p3::files::clear_qishui_music_login,
            p3::files::clear_kugou_music_login,
            p3::files::clear_qq_music_login,
            p3::files::clear_netease_music_login,
            p3::files::p3_files_ensure_loopback,
            p3::system::get_cache_settings,
            p3::system::set_cache_settings,
            p3::system::get_memory_snapshot,
            p3::system::get_app_memory_metrics,
            p3::system::trim_app_memory,
            p3::system::purge_system_memory,
            p3::system::configure_memory_reduct,
            p3::system::get_gpu_diagnostics,
            p3::system::log_event,
            p3::system::copy_text,
            p3::system::read_text,
            p3::system::get_windows_game_mode_status,
            p3::system::enable_windows_game_mode,
            p3::system::disable_windows_game_mode,
            p3::halo::halo_sync_get_config,
            p3::halo::halo_sync_set_config,
            p3::halo::halo_sync_set_enabled,
            p3::halo::halo_sync_list_devices,
            p3::halo::halo_sync_connect,
            p3::halo::halo_sync_lyric,
            p3::halo::halo_sync_audio_frame,
            p3::halo::halo_sync_volume,
            p3::halo::halo_sync_play_state,
            p3::halo::halo_sync_song,
            p3::halo::halo_sync_cover_color,
            p3::halo::halo_sync_scene,
            p3::halo::halo_sync_spectrum,
            p3::halo::halo_sync_clock_style,
            p3::halo::halo_sync_manual_hold,
            p3::custom_source::custom_source_list,
            p3::custom_source::custom_source_snapshot,
            p3::custom_source::custom_source_import,
            p3::custom_source::custom_source_replace,
            p3::custom_source::custom_source_activate,
            p3::custom_source::custom_source_deactivate,
            p3::custom_source::custom_source_remove,
            p3::custom_source::custom_source_set_update_alert,
            p3::custom_source::custom_source_expand_drop_paths,
            p3::misc::p3_misc_configure_global_hotkeys,
            p3::misc::p3_misc_apple_music_request,
            p3::misc::p3_misc_apple_music_detect,
            p3::misc::p3_misc_set_desktop_icons_visible,
            p3::misc::p3_misc_update_icon_shields,
            p3::misc::p3_misc_gesture_camera_request_permission,
            p3::misc::p3_misc_tray_sync,
            p3::misc::p3_misc_tray_destroy,
            p3::misc::p3_misc_status,
            p3::wpe::wpe_list,
            p3::wpe::wpe_project_details,
            p3::wpe::wpe_open_project_details,
            p3::wpe::wpe_choose_directory,
            p3::wpe::wpe_choose_project_file,
            p3::wpe::wpe_remove_directory,
            p3::wpe::wpe_runtime_status,
            p3::wpe::wpe_warmup,
            p3::wpe::wpe_start_scene,
            p3::wpe::wpe_capture_result,
            p3::wpe::wpe_prepare_glass_capture,
            p3::wpe::wpe_activate_dwm_surface,
            p3::wpe::wpe_hide_dwm_surface,
            p3::wpe::wpe_glass_surface,
            p3::wpe::wpe_visual_settings,
            p3::wpe::wpe_set_audio_muted,
            p3::wpe::wpe_pointer_activity,
            p3::wpe::wpe_stop_scene,
            p3::wpe::wpe_host_bounds,
            p3::wpe::wallpaper_mode_set,
            p3::wpe::wallpaper_mode_update,
            p3::wpe::wallpaper_mode_status,
            p3::desktop::desktop_mode_set,
            p3::desktop::desktop_mode_update,
            p3::desktop::desktop_mode_status,
            p3::desktop::desktop_mode_set_icons_visible,
            p3::desktop::desktop_mode_update_icon_shields,
            p3::music_widget::toggle_music_widget,
            p3::music_widget::update_music_widget,
            p3::music_widget::close_music_widget,
            p3::music_widget::music_widget_poll_events,
            p3::music_widget::music_widget_control,
            p3::music_widget::music_widget_seek,
            p3::music_widget::music_widget_start_dragging,
            p3::music_widget::music_widget_set_pinned,
            // P3-2 WPE「燃烧殆尽」过渡（独立覆盖层窗口 wpe-burn）。
            p3::wpe_burn::wpe_burn_prepare,
            p3::wpe_burn::wpe_burn_reveal,
            p3::wpe_burn::wpe_burn_cancel,
            p3::wpe_burn::wpe_burn_status,
            p3::wpe_burn::wpe_burn_snapshot,
            p3::wpe_burn::wpe_burn_overlay_ready,
            p3::wpe_burn::wpe_burn_overlay_finished,
            // P3-3 系统媒体键（SMTC 开关记录）+ 任务栏缩略图按钮。
            p3::media_keys::p3_media_keys_configure,
            p3::media_keys::p3_media_keys_set_thumbar_playing,
            p3::media_keys::p3_media_keys_status,
        ])
        .build(tauri::generate_context!())
        .expect("构建 Tauri 应用失败")
        .run(move |_app, event| {
            if let RunEvent::Exit = event {
                // 进程退出时先拆 WPE 的 DWM 缩略图合成层（注销缩略图 + DestroyWindow），
                // 再放掉本地服务。合成层窗口属于我们的线程，不拆的话进程退出时可能留下
                // 一个没有缩略图的透明 surface（DWM 随进程回收，但顺序上先拆更干净）。
                p3::wpe::shutdown_surface();
                // P3-3：移除任务栏缩略图按钮的窗口子类并释放 4 个 HICON。
                p3::media_keys::shutdown();
                // 这里**不能** `runtime.block_on(handle.shutdown())`。
                //
                // 实测（20:12）：走 WM_CLOSE 后 WebView2 子进程全部退出、窗口没了，但宿主进程
                // 卡住不退，且本地服务仍在 LISTEN —— 说明阻塞在了 Exit 分支里等一个永远不会
                // 完成的优雅关停。进程退出时操作系统本来就会释放端口，为此冒"退不出去"的风险
                // 不值得：句柄直接 drop，socket 随进程消失。
                drop(server.take());
            }
        });
}
