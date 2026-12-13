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

## 3. 打包

- [ ] `3-build.bat`（或 `npm run build`）
- [ ] 产物：`target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe`
- [ ] 干净目录静默安装 `/S` 一次，确认 `public/`、`server/qishui-auth-v6`、`apple-music/windows` 资源齐全，`/api/app/version` 返回新版本
- [ ] 卸载一次，确认 `%APPDATA%\Mineradio` 不被误删

## 4. 发布

- [ ] `4-release.bat`（构建 → `git tag -a v<版本>` → 推送分支与 tag；装了 `gh` 时自动创建 GitHub Release）
- [ ] Release 附件只放 `Mineradio_<版本>_x64-setup.exe` 与 `latest.yml`
- [ ] `latest.yml` 只保留 `version` / `releaseDate`；**不要**加 `files` / `path` / `url`（应用内更新只提示并跳转下载，不能变成静默自动更新）
- [ ] Release 说明列出用户可见变更与已知问题

## 5. 发布后

- [ ] 用上一版客户端走一次「检查更新 → 打开 Release 页」
- [ ] 确认 CI（`.github/workflows/tauri.yml`）在 tag 上通过
