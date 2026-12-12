# 发布检查清单

每次发版按顺序过一遍，全部打勾再打 tag / 上传 Release。

## 1. 版本号

- [ ] `package.json` 的 `version`
- [ ] `src-tauri/tauri.conf.json` 的 `version`（安装器与 `/api/app/version` 用它）
- 两处必须一致；`Cargo.toml` 的 crate 版本不参与对外展示。

## 2. 校验

- [ ] `node scripts/gate.js` 全绿（fmt / clippy / test / doc / build / notice）
- [ ] `npm run notice:check`（`NOTICE-RUST.txt` 与 `Cargo.lock` 一致；依赖变更后先 `npm run notice`）
- [ ] 手工冒烟：启动 → 搜索 → 播放 → 登录（网易云/QQ/汽水/酷狗）→ 歌单 → 整桌模式进出 → 退出

## 3. 打包

- [ ] `npm run build`
- [ ] 产物：`target\release\bundle\nsis\Mineradio_<版本>_x64-setup.exe`
- [ ] 在干净目录静默安装 `/S` 一次，确认 `public/`、`server/qishui-auth-v6`、`build/apple-music-native/windows` 资源齐全，`/api/app/version` 返回新版本
- [ ] 卸载一次，确认 `%APPDATA%\Mineradio` 不被误删

## 4. 发布

- [ ] `git tag -a v<版本> -m "v<版本>"` 并推送（附带 Electron 终版 tag 不变）
- [ ] Release 附件只放 `Mineradio_<版本>_x64-setup.exe` 与 `latest.yml`
- [ ] 更新 `docs/update/latest.yml` 的 `version` / `files` / `path`（应用内更新读取它）
- [ ] Release 说明列出用户可见变更与已知问题

## 5. 发布后

- [ ] 用上一版客户端走一次「检查更新 → 打开 Release 页」
- [ ] 确认 CI（`.github/workflows/tauri.yml`）在 tag 上通过
