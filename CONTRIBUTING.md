# CONTRIBUTING.md

感谢参与 Mineradio 开发。本文只列**必须遵守**的工程规则；架构见
[docs/ARCHITECTURE.md](ARCHITECTURE.md)，发布流程见 [docs/RELEASE.md](RELEASE.md)。

## 快速开始

```text
npm install          # 仅 devDependencies（@tauri-apps/cli）
npm run tauri dev    # 开发运行（改 public/** 后刷新窗口即可，无打包器）
cargo test --workspace --locked   # 全部 Rust 测试（含 mineradio-native）
```

工具链版本固定：Rust 见 `rust-toolchain` 相关配置（当前 1.100.0），Node 见 `.nvmrc`。
不要使用浮动 `stable`/`latest`。

## 变更前必读的四条红线

1. **冻结契约不可改**。`#[tauri::command]` 名与参数/返回 JSON（`npm run contract:manifest`
   锁三方一致）、`/api/*` 的 path/method/状态码/响应 JSON（`crates/mineradio-server/src/tests.rs`
   锁定）、`public/js/index-loader.js` 的模块顺序约定（`npm run frontend:guard` 锁清单），
   这三处改动意味着破坏旧版兼容，需要先在 issue 里说明理由。
2. **自动更新是禁区**。不引入 `tauri-plugin-updater`、`createUpdaterArtifacts`、
   `latest.json` 或等价物；软件内部更新检查保持现状。`scripts/check-versions.mjs`
   会拒绝这类依赖混入。
3. **panic 预算只降不升**。生产代码（测试区除外）新增 `.unwrap()` / `.expect()` /
   `unsafe` 会被 `npm run panic:budget` 拦住；新代码用 `?` / `match` / 降级分支。
   确需放宽某个文件，先在 issue 里讨论，而不是改基线。
4. **CI 全绿才允许发布**。发布动作（tag / Release）由维护者执行，且必须满足
   `docs/RELEASE.md` 的门禁；贡献者 PR 不需要也不应该碰版本号与 CHANGELOG。

## 提交粒度

- 一次提交 = 一个可独立回滚、单独构建/过测试的单元；机械搬移与行为修改分开提交。
- 标题用 Conventional Commits（`feat` / `fix` / `refactor` / `test` / `chore`），
  一句话说清「做了什么」。

## 前端约定（public/）

- 零构建：改 `public/**` 后刷新窗口即可，不引入打包器/TS 编译步骤。
- 新模块登记进 `public/js/index-loader.js` 的 `modulePaths`（顺序规则见该文件头部注释）；
  `npm run frontend:guard` 会在 CI 拦漏登记、跨文件顶层重名与语言包不一致。
- 7 份语言包（`public/locales/`）key 集合、占位符必须一致，新 key 用 snake_case。
- ESM 双轨已开轨：`js/main.js` 是唯一 ESM 入口，已迁移的 ESM 模块在 `main.js` 静态
  import，模块顶层禁止读 DOM / legacy 全局（方案 02 的 R-ORDER/R-BRIDGE/R-ACCESSOR）。

## Rust 约定

- 生产代码禁止 `.unwrap()` / `.expect()`（测试除外）；锁毒化恢复、错误码与降级分支
  的写法见 `docs/ARCHITECTURE.md`。
- 新增 `#[tauri::command]` 必须同时登记 `build.rs` 与对应窗口的
  `src-tauri/capabilities/<window>.json`（缺一处运行期 `not allowed`），
  `npm run contract:manifest` 会在 CI 拦漏。
- `cargo fmt` / `cargo clippy --workspace --all-targets -- -D warnings` 必须过。
