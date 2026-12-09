---
name: js-reference
description: 需要确认原版 JS 在某个输入下的确切行为（返回值结构、错误码、空值/cookie 边界）又不想读整份大文件时加载。给出本项目 server/ 的模块地图、按函数名切片原文的命令、用录制器当 oracle 的办法，以及高频语义坑。
---

# 模块地图（server/ ↔ crates/mineradio-core/src/）

| JS | Rust |
|---|---|
| `server/server.js`（~7200 行：路由块 + 网易云 + QQ + 通用编排 + 平台上报） | `api_routes.rs` + `handlers.rs::dispatch` + `netease_*.rs` / `qq_*.rs` / `listen_report.rs` |
| `server/kugou-api.js` | `kugou_credentials.rs` / `kugou_login.rs` / `kugou_mapping.rs` / `kugou_membership.rs` / `kugou_search.rs` |
| `server/qishui-api.js`（~3500 行） | `qishui_status.rs` / `qishui_auth.rs` / `qishui_media.rs` / `qishui_decrypt.rs` / `qishui_client_state.rs` |
| `server/apple-music-api.js` / `apple-music-lyrics.js` | `apple_music_api.rs` / `apple_music_lyrics.rs` |
| `server/spotify-*.js` | `spotify_mapping.rs` / `spotify_cdp_session.rs` / `spotify_cdp_bridge.rs` / `spotify_partner.rs` |
| `server/qq-vip-api.js` | `qq_vip.rs` |
| `server/dj-analyzer.js` / `dj-analyzer-host.js` / `dj-worker.js` | `dj_analyzer.rs` / `dj_pipeline.rs` / `dj_worker.rs` |
| `server/cookie-header.js` | `crates/mineradio-http/src/cookies.rs` |
| `scripts/record-*.js` | `crates/mineradio-core/tests/fixtures/*.json` + `tests/*_recorded.rs` |
| `docs/API-CONTRACT.json` | 路由契约快照（`record-api-routes.js` 生成） |

# 找行为三板斧

1. **定位**：`grep -n "function handleX\|const handleX\|async function handleX" server/xxx.js`，
   再只读那一段；大文件不要整读。
2. **按名切原文**：

   ```bash
   node -e 'const {extractSourceFunction}=require("./scripts/lib/extract-source-function");const fs=require("fs");console.log(extractSourceFunction(fs.readFileSync("server/xxx.js","utf8"),"handleX"))'
   ```

   比肉眼复制可靠（会正确跳过字符串/模板/正则/注释）。
3. **oracle**：跑对应 `scripts/record-*.js`。`--check` 是「fixture 与当前 JS 是否一致」的开关；
   要改行为就先 `--write` 重录，再跑 `node scripts/gate.js`。

# 高频语义坑

- **空值三态**：JS 的 `null`/`undefined`/`''` 在 Rust 里要显式建模，别用 `unwrap_or_default()` 抹平；
  `||` 会把 `0`/`''` 吃掉，`??` 不会。
- **cookie**：`normalizeCookieHeader` 会去掉 `Path`/`Domain`/`Expires` 等属性、保留原顺序并 trim；
  汽水登录判定看 `qishuiCookieHasLogin` 的 key 集合（`sessionid|sessionid_ss|sid_guard|sid_tt|uid_tt|uid_tt_ss`）。
- **错误**：`requestJson` 抛出的错误带 `statusCode`/`code`；平台 `status_code !== 0` 走
  `qishuiPcStatusError`，`err.code = 'QISHUI_PC_API_' + status_code`，`err.statusCode = status_code`。
- **数字边界**：毫秒 clamp（如 `0..12h`）、百分比阈值、`Math.ceil`，逐字抄，别"差不多"。
- **编码**：URL 参数用 `encodeURIComponent`；不要二次解码；`URLSearchParams` 对 `null`/`''` 常是跳过。
- **请求录制**：录的是桩收到的「参数对象」，不是加密后的 URL/body（AES + 随机 requestId 不可复现）。
