---
name: parity-cut
description: 推进「server.js → Rust」移植时，每搬一个 /api 模块（本项目叫「一刀」）加载。给出从读 JS、写录制器、核心实现、回放测试、server 接线到闸门与文档同步的完整工序，以及这个仓库特有的坑。也用于估算一刀要花多少 token。
---

# 一刀的工序（按顺序，别跳）

0. **先看进度与口径**：`node scripts/parity-status.js`（67/125 这种数字由它算，别信手写的）。
1. **选路由**：在 `crates/mineradio-core/src/api_routes.rs` 找条目；确认它还是 501 桩
   （`crates/mineradio-server/src/handlers.rs` 的 `dispatch()` 里没有这个字符串）。
2. **读 JS 行为**（读原文，不读转述）：
   - 入口是 `server/server.js` 的路由块；具体模块分布在 `server/*.js`（kugou-api / qishui-api /
     spotify-* / apple-music-* / qq-vip-api / dj-*），网易云与 QQ 的编排都在 `server/server.js` 本体。
   - 先 `grep -n` 定位，再 `sed -n 'a,bp'` 精确区间；**不要整文件 cat**（单个 server 文件 200KB+，
     一次就是几万 token）。
   - 返回值、错误码、空值边界以 JS 原文为准。
3. **写录制器** `scripts/record-<module>.js`：
   - 用 `scripts/lib/extract-source-function.js` 的 `extractSourceFunction()` 抠函数原文；
     **绝不能 `require('../server/server.js')`**——它顶层会 `refreshConfiguredCookieStores()`，
     在 Windows 开发版上会重建主密钥、把已登录凭据全部作废（真踩过）。
   - 冻结 `Date.now`/base URL/fetch，桩掉外部依赖，录「请求参数 + 返回 JSON + 错误分支」。
   - 产出 `crates/mineradio-core/tests/fixtures/<module>-recording.json`（冻结值）。
     默认 `--check` 对比、`--write` 落盘（照抄本仓库其它 recorder 的约定）。
   - 录制器是行为 oracle：JS 改了而 fixture 没重录，`*:check` 会红。
4. **核心实现** `crates/mineradio-core/src/<module>.rs`：
   - 复用既有件：`response_json`、`http::HttpError`、`netease_playlist_edit::{api_status,
     answer_of, normalize_api_code, normalize_api_message}` 等，先 grep 再抄形状。
   - 先写纯函数 + 回放测试 `crates/mineradio-core/tests/<module>_recorded.rs`，让 `cargo test -p mineradio-core`
     绿了再进 server。
5. **接线 server** `crates/mineradio-server/src/handlers.rs`：
   - `dispatch()` 加 match 臂；方法不对的 405 body 要与其它路由一致
     （`{"accepted":false,"error":"METHOD_NOT_ALLOWED"}`）。
   - AppState 需要新依赖时：`lib.rs` 的 `AppState` 加字段 + `start_inner` 加参数，**所有测试包装器
     （start_with_*）都要同步加**，否则编译红一片。
   - 端到端契约测试写进 `crates/mineradio-server/src/lib.rs` 的 `mod tests`；改了方法守卫行为时，
     `crates/mineradio-server/src/api.rs` 里的 `resolve_*` 单测也要跟着改。
6. **闸门**：`node scripts/gate.js`（fmt/clippy/test/js/quick/routes/status/parity 一步跑完；
   失败只打关键行，完整日志在 `.workbuddy/gate-logs/<step>.log`）。
7. **同步文档**：`docs/STATUS.md` §0 的数字（`node scripts/parity-status.js` 会校验）、§3 清单勾选；
   `docs/REWRITE-PLAN.md` 加「第 N 刀」；`docs/HANDOFF-DEEPSEEK-*.md` 更新交接；
   `.workbuddy/memory/YYYY-MM-DD.md` 追加一节。
8. **提交**：用户明确说「提交/推送」才 commit；默认只报「本地改动未提交」。

# 硬坑（都在本项目踩过）

- `server.js` 不能 require（见第 3 步）；一律 `extractSourceFunction`。
- `Date.now`、随机 requestId、AES 加密后的 URL/body 不可复用，fixture 只录「加密前 data /
  解密后消化」。
- JS `||` 与 `??` 对 `0`/`''`/`null` 的边界不同；`decodeURIComponent` 只解码一次；
  URL 参数拼接对 `null`/`''` 常常是「跳过」而不是「传空」。
- 错误三元组要对齐：`err.code`（常见前缀 `QISHUI_PC_API_<code>`）、`err.statusCode`、`err.message`；
  平台 `status_code !== 0` 时别当 HTTP 错误处理。
- 输出 JSON 逐键对齐 fixture，客户端不认的字段一个都别加。
- fixture 位置变了先 `grep -n include_str! crates -r`，否则回放测试直接编译失败。
- recorder 写盘后必须再跑一次 `--check`，漂移当场暴露。
- 64 位大整数（网易云 id）全程当字符串/大整数处理，别过 `f64`。
- cargo 统一 `cmd /c ztest\cargo.bat ...`（bat 里硬编码了 MSVC 路径并清 PATH）；
  `cargo clippy --workspace` 会因 desktop 的 `generate_context` 失败，只跑 `-p mineradio-core -p mineradio-server`。
- 一次只搬一刀，别顺手改别的模块。
