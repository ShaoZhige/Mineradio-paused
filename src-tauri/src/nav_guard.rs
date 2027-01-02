//! 各窗口的导航白名单：本地页面窗口只能停在本地服务上属于自己的那一页。
//!
//! 这些窗口的页面都是本地服务（`http://127.0.0.1:<port>`）发的，页面里所有外链都应走
//! `open_external_url` 交给系统浏览器。没有这一层时，页面里任何一处 `location.href = ...`
//! 或未拦截的跳转都会把整页换成一个外部页面 —— 而窗口级 ACL 是按 IPC 请求的 `Origin` 头
//! （只有 `scheme://host:port`，不含路径）判定的，同端口的任何页面都会继承该窗口的
//! capability。所以必须按「端口 + 路径」精确放行，把窗口锁死在自己那一页。
//!
//! 刻意不适用于登录窗（`login-window-*` / `qishui-auth`）：那些窗口本来就是加载第三方
//! 登录页，会在多个第三方域之间跳转；它们也没有被任何 capability 授权，拿不到 IPC。

use tauri::Url;

/// 只允许「同一端口的 `page_path`」以及初始的 `about:blank`。
///
/// `page_path` 带前导 `/`（例如 `/index.html`）。查询串与片段不参与比较
/// （`?startupAttempt=1`、`?state=...` 是各页面自己的启动参数）。
pub(crate) fn allow_local_page(
    port: u16,
    page_path: &'static str,
) -> impl Fn(&Url) -> bool + Send + 'static {
    move |url| {
        if url.as_str() == "about:blank" {
            return true;
        }
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port() == Some(port)
            && url.path() == page_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("测试 URL 必须合法")
    }

    #[test]
    fn allows_only_own_page_on_same_port() {
        let allow = allow_local_page(5000, "/index.html");
        assert!(allow(&url("http://127.0.0.1:5000/index.html")));
        assert!(allow(&url(
            "http://127.0.0.1:5000/index.html?startupAttempt=1"
        )));
        assert!(allow(&url("http://127.0.0.1:5000/index.html#hash")));
        assert!(allow(&url("about:blank")));

        // 端口不同、路径不同、主机不同、协议不同都拒绝。
        assert!(!allow(&url("http://127.0.0.1:5001/index.html")));
        assert!(!allow(&url("http://127.0.0.1:5000/")));
        assert!(!allow(&url("http://127.0.0.1:5000/desktop-lyrics.html")));
        assert!(!allow(&url(
            "http://127.0.0.1:5000/index.html/../other.html"
        )));
        assert!(!allow(&url("http://localhost:5000/index.html")));
        assert!(!allow(&url("https://example.com/index.html")));
        assert!(!allow(&url(
            "http://127.0.0.1.evil.example:5000/index.html"
        )));
    }

    #[test]
    fn overlay_pages_are_not_interchangeable() {
        let lyrics = allow_local_page(5000, "/desktop-lyrics.html");
        assert!(lyrics(&url(
            "http://127.0.0.1:5000/desktop-lyrics.html?state=%7B%7D"
        )));
        assert!(!lyrics(&url("http://127.0.0.1:5000/index.html")));
        assert!(!lyrics(&url("http://127.0.0.1:5000/music-widget.html")));
    }

    /// 四个窗口各自的 capability 文件：windows 只列自己的窗口，权限按窗口最小化。
    const CAPABILITIES: [(&str, &str, &str); 4] = [
        (
            "main",
            include_str!("../capabilities/main.json"),
            "index.html",
        ),
        (
            "desktop-lyrics",
            include_str!("../capabilities/desktop-lyrics.json"),
            "desktop-lyrics.html",
        ),
        (
            "music-widget",
            include_str!("../capabilities/music-widget.json"),
            "music-widget.html",
        ),
        (
            "wpe-burn",
            include_str!("../capabilities/wpe-burn.json"),
            "wpe-burn.html",
        ),
    ];

    #[test]
    fn capabilities_match_ipc_origin() {
        // Tauri 校验 remote 权限时，URL 取自 IPC 请求的 `Origin` 头，而不是页面完整地址。
        // 浏览器的 Origin 头只含 `scheme://host:port`，解析成 URL 后 pathname 恒为 `/`。
        // 所以 remote.urls 只能写 origin 级模式（`http://127.0.0.1:*/`），写成带路径的
        // `/index.html` 之类会让该窗口的**所有** invoke 被 ACL 拒绝（表现为后台托盘、
        // 完整桌面模式等全部桌面桥调用失败）。页面隔离由 windows + 最小权限 + 导航白名单
        //（上面的 `allow_local_page`）负责，不是 remote.urls。
        for (identifier, text, _own_page) in CAPABILITIES {
            let cap: serde_json::Value =
                serde_json::from_str(text).expect("capability 不是合法 JSON");
            assert_eq!(
                cap["identifier"], identifier,
                "identifier 不符：{identifier}"
            );
            let windows: Vec<&str> = cap["windows"]
                .as_array()
                .expect("windows 必须是数组")
                .iter()
                .map(|w| w.as_str().expect("window label 必须是字符串"))
                .collect();
            assert_eq!(
                windows,
                vec![identifier],
                "capability 只能绑定自己的窗口：{identifier}"
            );

            let patterns: Vec<String> = cap["remote"]["urls"]
                .as_array()
                .expect("remote.urls 必须是数组")
                .iter()
                .map(|u| u.as_str().expect("remote url 必须是字符串").to_string())
                .collect();
            assert!(!patterns.is_empty(), "{identifier} 缺 remote.urls");
            // 真实 IPC 形态：Origin 头解析出来的 URL（pathname 为 `/`）。
            let ipc_origin = url("http://127.0.0.1:54321/");
            let mut matches_origin = false;
            for pattern in &patterns {
                let compiled = pattern
                    .parse::<tauri::utils::acl::RemoteUrlPattern>()
                    .unwrap_or_else(|e| {
                        panic!("{identifier} 的 remote pattern 非法：{pattern}（{e}）")
                    });
                if compiled.test(&ipc_origin) {
                    matches_origin = true;
                }
            }
            assert!(
                matches_origin,
                "{identifier} 的 remote.urls {:?} 匹配不到 IPC Origin {}；\
                 写成带路径的模式会让这个窗口的所有 invoke 被 ACL 拒绝",
                patterns, ipc_origin
            );

            for pattern in &patterns {
                let compiled = pattern
                    .parse::<tauri::utils::acl::RemoteUrlPattern>()
                    .expect("remote pattern 必须合法");
                // 端口每次启动随机，必须放行 127.0.0.1 的任意端口，但只放行 127.0.0.1。
                assert!(
                    compiled.test(&url("http://127.0.0.1:1/")),
                    "{identifier} 的 {pattern} 必须匹配任意本地服务端口"
                );
                assert!(
                    !compiled.test(&url("http://localhost:54321/")),
                    "{identifier} 的 {pattern} 不应匹配 localhost"
                );
                assert!(
                    !compiled.test(&url("http://127.0.0.1.evil.example:54321/")),
                    "{identifier} 的 {pattern} 不应匹配仿冒主机"
                );
                assert!(
                    !compiled.test(&url("https://127.0.0.1:54321/")),
                    "{identifier} 的 {pattern} 不应匹配 https"
                );
                assert!(
                    !compiled.test(&url("https://example.com/")),
                    "{identifier} 的 {pattern} 不应匹配外部站点"
                );
            }
        }
    }

    #[test]
    fn overlay_capabilities_stay_minimal() {
        let permissions_of = |text: &str| -> Vec<String> {
            let cap: serde_json::Value =
                serde_json::from_str(text).expect("capability 不是合法 JSON");
            let mut list: Vec<String> = cap["permissions"]
                .as_array()
                .expect("permissions 必须是数组")
                .iter()
                .map(|p| p.as_str().expect("permission 必须是字符串").to_string())
                .collect();
            list.sort();
            list
        };

        // 覆盖层只拿到页面实际会 invoke 的命令 + core:default，多一条都不行。
        assert_eq!(
            permissions_of(CAPABILITIES[1].1),
            vec![
                "allow-desktop-lyrics-move-by",
                "allow-desktop-lyrics-set-hot-bounds",
                "allow-desktop-lyrics-set-lock-state",
                "allow-desktop-lyrics-set-pointer-capture",
                "allow-set-desktop-lyrics-enabled",
                "core:default",
            ]
        );
        assert_eq!(
            permissions_of(CAPABILITIES[2].1),
            vec![
                "allow-close-music-widget",
                "allow-music-widget-control",
                "allow-music-widget-seek",
                "allow-music-widget-set-pinned",
                "allow-music-widget-start-dragging",
                "core:default",
            ]
        );
        assert_eq!(
            permissions_of(CAPABILITIES[3].1),
            vec![
                "allow-wpe-burn-overlay-finished",
                "allow-wpe-burn-overlay-ready",
                "allow-wpe-burn-snapshot",
                "core:default",
            ]
        );

        // 主窗不能顺带拿到覆盖层专属命令，但主窗自己要用的必须还在。
        let main = permissions_of(CAPABILITIES[0].1);
        for forbidden in [
            "allow-desktop-lyrics-move-by",
            "allow-desktop-lyrics-set-lock-state",
            "allow-desktop-lyrics-set-hot-bounds",
            "allow-desktop-lyrics-set-pointer-capture",
            "allow-music-widget-seek",
            "allow-music-widget-control",
            "allow-music-widget-start-dragging",
            "allow-music-widget-set-pinned",
            "allow-wpe-burn-snapshot",
            "allow-wpe-burn-overlay-ready",
            "allow-wpe-burn-overlay-finished",
        ] {
            assert!(
                !main.contains(&forbidden.to_string()),
                "主窗不应持有 {forbidden}"
            );
        }
        for required in [
            "allow-wpe-burn-prepare",
            "allow-toggle-music-widget",
            "allow-update-music-widget",
            "allow-music-widget-poll-events",
            "allow-update-desktop-lyrics",
            "allow-set-desktop-lyrics-enabled",
            "allow-open-external-url",
        ] {
            assert!(main.contains(&required.to_string()), "主窗缺少 {required}");
        }
    }
}
