# 移植工装（2026-12-09 加）

> 目的：把「读文件、跑闸门、看进度」这三件每次都重复的事压成一条命令，
> 让一次会话的 token 花在移植本身，而不是重复读同一份 200KB 的 JS。
>
> 新增的脚本都只读仓库、不改 Git 跟踪的文件（`gate-logs/` 与报告落在 `.workbuddy/`，已被 gitignore）。

## 1. 闸门：`node scripts/gate.js`

一步跑完 fmt / clippy / test / doc / js / quick / routes / status / build / parity，输出一行一步：

```
[gate] fmt     ok      1.0s
[gate] clippy  ok     12.4s
[gate] test    ok     41.3s  tests: 896, 896 passed, 0 failed
...
[gate] all 10 steps passed
```

- 失败时只打关键行（`error[E…]`、`FAIL`、`panicked`、`left/right`），完整日志在
  `.workbuddy/gate-logs/<step>.log`，需要时再 grep，不用整段回灌上下文。
- `node scripts/gate.js --only=test,clippy`、`--list`、`--no-parity`。
- `cargo` 统一走 `ztest/cargo.bat`（硬编码 MSVC 路径），直接 `cargo` 可能找不到 link.exe。
- `test` 步骤优先用 `cargo-nextest`（装了就用，没装自动退回 `cargo test`）；
  `doc` 步骤单独补跑 doctest（nextest 不跑 doctest）。

## 2. parity 数字：`node scripts/parity-status.js`

直接从源码算，别再手写：

- `total` = `crates/mineradio-core/src/api_routes.rs` 里 `/api/...` 去重路径数
- `claimed` = `crates/mineradio-server/src/handlers.rs` 的 `dispatch()` match 块里出现的 `/api/...`
- `pending` = total − claimed

默认校验 `docs/STATUS.md` §0 的三处数字（`125 条 /api`、`**67 条**`、`其余 58 条`），
漂移就退出 1 并告诉你哪一句该改成什么。`--json` 供其它脚本消费。

## 3. 端口进度：`jscpd --compare`

`jscpd`（Rust 引擎，npm 包自带二进制）的 `--compare A B` 做**函数级跨语言配对**：
把 A 侧每个函数和 B 侧每个函数做语义比对，输出「A 有多少函数在 B 里有对应」的覆盖率，
以及换了名字的配对列表。用来回答「这两个模块真的搬完了吗」，而不是「测试绿了吗」。

**必须用原生二进制**：`npx jscpd` 的包装器在 `--compare` 下不打印任何结果（exit 0、无输出）。

```bash
node_modules/jscpd-windows-x64-msvc/bin/jscpd.exe --compare server crates --ignore "**/target/**,**/node_modules/**,**/.workbuddy/**,**/fixtures/**,**/releases/**,**/vendor/**" --min-lines 5 --min-tokens 30 --reporters console --no-gitignore > .workbuddy/port-report/compare.txt
```

- 路径参数必须是**仓库相对路径**：原生 exe 不认 MSYS 的 `/tmp`，会报 `path does not exist`；
- 全量 server↔crates 约 6 分钟（函数级 embedding，CPU）；结果落 `.workbuddy/port-report/compare.txt`；
- 报告分三块：每侧总覆盖率、按文件覆盖率、`Paired under other names`（改名配对 + 相似度 0–1）；
- 模型缓存位置：`%LOCALAPPDATA%\jscpd\cache\models\nomic-ai--CodeRankEmbed\<rev>\`，
  需要 `model.safetensors`（546,938,168 B，sha256 `827529bc…`）+ `config.json` + tokenizer 全家
  + `1_Pooling__config.json`（扁平命名即可，不必建子目录）。本机已装好，无需再下载。
  HuggingFace 直连在本机不可达，这份模型是从 `hf-mirror.com` 8 路 range 拷进缓存的（约 3 分钟）；
  换机器时 `--semantic-download` 失败就照此手动补文件，用 sha256 校验（HF 的 ETag 是 xetHash，不是 sha256）。
- 语义阈值默认已校准（跨语言 0.4125 / 同语言 0.6375），别随手调低，否则误报爆炸。
- 2026-12-09 全量首跑（6162 个函数，25 分钟）：`server` 533/757 有 Rust 对应（70%），
  `crates` 576/1572（37%）；未配对集中在 qishui-api(65)、spotify-api(43)、kugou-api(30)、server.js(36)。
  报告存 `.workbuddy/port-report/compare.txt`（console 版）。

## 4. 端口进度摘要：`node scripts/port-status.js`

把 §3 的 JSON 报告变成一句话进度 + 未配对最多的文件 + 改名配对列表：

```bash
node scripts/port-status.js          # 用 .workbuddy/port-report/jscpd-compare.json；没有就现跑
node scripts/port-status.js --run    # 强制重跑（server ↔ crates/mineradio-core/src，约 10 分钟）
node scripts/port-status.js --json   # 机器可读
```

- 关注 `JS 侧未配对` 列表：那些函数就是还没搬的（或相似度不够、需要人工核对）；
- `--reporters json` 的报告里 `code.pairs` 带 `renamed`/`similarity`/`level`，`unmatched` 是逐函数列表；
- 注意 `tests` 段与 `code` 段是分开统计的（crates 的 1229 个测试函数不会算进 code 覆盖率）；
- 2026-12-09 首份摘要（server ↔ `crates/mineradio-core/src`，987 秒）：JS 498/757 有对应（65.8%），
  259 个未配对；未配对最多的是 qishui-api 68、spotify-api 54、server.js 47、kugou-api 32。
  `cookie-header.js` 的对应在 `crates/mineradio-http`（不在扫描范围），会显示 3 个未配对，属预期。

## 5. 其它已经装好/接好的

- `cargo-nextest` 0.9.152：`cmd /c ztest\cargo.bat nextest run --workspace`，896 条测试 5 秒跑完
  （cargo test 约 40 秒）。gate 已自动使用。
- 所有 `record-*.js` 录制器：默认 `--check` 对比 fixture，`--write` 重录；`npm run <name>:check`
  已接入 `ztest/run-all-checks.js`（67 项）。
- `scripts/static-parity.js`：静态资源 JS/Rust 对照（gate 里会自动先 `cargo build -p mineradio-server`）。

## 6. 本机环境已知限制

- E: 盘只剩 ~12GB（2026-12-09 删掉了仓库里 11G 的陈旧 `target/`，真正构建在 `E:\mr-target`）；
  安装类编译用 `CARGO_TARGET_DIR=D:/mr-target/...`。脚本找编译产物统一走 `scripts/lib/cargo-target.js`
  （环境变量 → `ztest/cargo.bat` 里的 `CARGO_TARGET_DIR` → 仓库 `target/`），`static-parity.js` 与
  `http-parity.js` 已改用它。
- GitHub Releases 不可达（sccache 预编译包下载不了，它没装；如果以后有镜像可补）。
- npm registry 可达。
- HuggingFace 直连不可达，用 `hf-mirror.com`。
- Defender 实时扫描会让冷编译慢 30%+；有管理员权限时可把 `E:\mr-target`、`node_modules` 加排除项。
