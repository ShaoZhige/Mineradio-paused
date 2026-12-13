# 发布检查清单

每次发版按顺序过一遍，全部打勾再打 tag / 上传 Release。

## 1. 版本号

- [ ] `package.json` 的 `version`
- [ ] `src-tauri/tauri.conf.json` 的 `version`（安装器与 `/api/app/version` 用它）
- [ ] `docs/update/latest.yml` 的 `version` / `releaseDate`
- [ ] `CHANGELOG.md` 有 `## v<版本>` 段落（Release 说明从它抽取）
- [ ] `node scripts/check-versions.mjs` 通过（gate 的 version 步也会跑）

## 2. 校验

- [ ] `1-check.bat` 或 `node scripts/gate.js` 全绿（fmt / clippy / test / doc / build / version / notice）
- [ ] `npm run notice:check`（`NOTICE-RUST.txt` 与 `Cargo.lock` 一致；依赖变更后先 `npm run notice`）
- [ ] 手工冒烟：启动 → 搜索 → 播放 → 登录（网易云 / QQ / 汽水 / 酷狗）→ 歌单 → 整桌模式进出 → 退出
- [ ] 数据目录冒烟：启动后 `<安装目录>\data\` 生成，`.cookie`/`user-prefs.json`/`app.log`/`webview\main` 都在里面，`%APPDATA%\Mineradio` 与 `%LOCALAPPDATA%\com.shaozhige.mineradio.dev` 不再新增写入；重启一次配置仍在

## 3. 打包

- [ ] `3-build.bat`（或 `npm run build`）
- [ ] 产物：`target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe`
- [ ] 干净目录静默安装 `/S` 一次，确认 `public/`、`server/qishui-auth-v6`、`apple-music/windows` 资源齐全，`/api/app/version` 返回新版本
- [ ] **升级安装**：在已有安装（`data\` 里有登录态）上再跑一次安装包，确认 `data\` 原样保留、登录态与配置不丢（安装器不得删除/覆盖 `data\`）
- [ ] **卸载不删数据**（默认）：卸载确认页复选框保持不勾选，卸载后安装目录里只剩 `data\`，`%APPDATA%\Mineradio` 不被误删；再装回同一位置能读回原有登录/配置
- [ ] **卸载删数据**（勾选）：重新安装后勾选「删除应用程序数据」卸载，确认 `data\` 连同登录/配置/WebView2 缓存一起删除，安装目录被清空

## 4. 发布

- [ ] `4-release.bat`（构建 → `git tag -a v<版本>` → 推送分支与 tag；装了 `gh` 时自动创建 GitHub Release）
- [ ] Release 附件只放 `Mineradio_<版本>_x64-setup.exe` 与 `latest.yml`
- [ ] `latest.yml` 只保留 `version` / `releaseDate`；**不要**加 `files` / `path` / `url`（应用内更新只提示并跳转下载，不能变成静默自动更新）
- [ ] Release 说明列出用户可见变更与已知问题

## 5. 发布后

- [ ] 用上一版客户端走一次「检查更新 → 打开 Release 页」
- [ ] 确认 CI（`.github/workflows/tauri.yml`）在 tag 上通过
