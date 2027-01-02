# SECURITY.md

## 报告漏洞

**不要在公开 issue / 讨论区里描述可被利用的细节。**

- 通过 GitHub Security Advisories（仓库 Security 标签页 → Report a vulnerability）
  私密报告，或在 issue 里只写现象、细节走私密渠道补充。
- 报告请附：版本号（安装包文件名或「关于」页）、触发路径、可复现步骤。
- 修复节奏：确认后按严重程度排序进后续版本的修复批次；涉及已发布版本的会在
  Release 说明中标注。

## 安全模型（本地边界）

Mineradio 是单机桌面应用，安全边界围绕「本机回环服务 + WebView」设计：

1. **本地服务**（`127.0.0.1:<随机端口>`）由 Rust 托管，静态页面与 `/api/*` 都从它出：
   - Host 必须是本机回环；`Origin` 存在时必须是本服务自己的源；
     `Sec-Fetch-Site: cross-site` 一律拒绝；
   - `/internal/*` 要 `x-mineradio-token`（启动期 OS 随机源生成，仅主进程知道）；
   - `/api/*` 的写方法（POST/PUT/DELETE）要 `x-mineradio-session`（同一个 token，
     由 Rust 注入给自家页面），读路径靠上面三层挡外面；
   - HTML 响应带 CSP（`Content-Security-Policy`，违规上报 `/internal/csp-report`）。
2. **窗口能力**：每个窗口一份 Tauri capability（`src-tauri/capabilities/`），
   覆盖层窗口只有各自的最小命令集；登录窗不授任何 IPC 能力；
   页面导航白名单只放行本服务的对应页面。
3. **外链**：`open_external_url` 只接受 http/https（`validate_external_url`），
   拒绝 `file:` / `javascript:` / UNC 等。
4. **自定义音源**（洛雪脚本）运行在 Rust 侧 QuickJS 沙箱（内存/栈/超时受限），
   网络经 `mineradio-http` 适配器，不在页面里执行。

详见 [docs/ARCHITECTURE.md](ARCHITECTURE.md) 的安全边界一节。

## 支持范围

- 仅支持**最新发布版本**（安装包见 README 下载页）；旧版本请先升级再复现。
- 不在支持范围：用户自行修改安装目录/资源文件后的问题、非官方下载渠道的安装包
  （请用 SHA256SUMS 校验）。

## 已知取舍

- CSP 的 `script-src`/`style-src` 仍含 `'unsafe-inline'`（存量约 300 个内联
  `onclick` 与覆盖层内联脚本，迁移计划见改造方案前端分册）；它挡不住内联注入，
  但仍挡住外部脚本源、任意 `connect-src`、`object-src`、被内嵌与表单外发。
- 本地服务端口动态分配，`remote.urls` 无法静态精确到端口；会话 token 是主防线，
  capability 是纵深防御。
