# 发布拆除清单（脚手架 ≠ 产品）

> 目标：最终交付的是**面向用户的产品**，不是迁移工地。
> 录制器、回放 fixture、parity/gate 脚本、`.workbuddy/`、Electron 旧 `server/` 都是
> **开发期脚手架**，发布前必须能整块删掉，且删掉后产品照常跑。

## 0. 硬边界（从现在起每一刀都遵守）

1. **`crates/*/src` 不许引用脚手架**：不得 `include_str!`/`include_bytes!` 录制的
   fixture、不得读 `scripts/`、不得依赖 `.workbuddy/`。当前已核过：
   src 下没有一处 `include_str!`（fixture 只在 `tests/` 里用）。
2. 录制器只写 `tests/fixtures/*.jsonl`；回放测试只读 `env!("CARGO_MANIFEST_DIR")/tests/fixtures`。
3. 运行时数据只有用户目录（`data/`、cookie 文件、日志），不得落进仓库。
4. 新增开发脚本一律放 `scripts/`，并在 `package.json` 用 `*:record` / `*:check` / `gate`
   这类**一眼可辨的 dev 前缀**命名，方便发布前一键摘除。

## 1. 发布前要删/要隔离的东西

| 类别 | 位置 | 处理 |
|---|---|---|
| 录制器 | `scripts/record-*.js` | 删 |
| 回放 fixture | `crates/*/tests/fixtures/*.jsonl` | 删（连同依赖它的 `*_recorded.rs`；保留纯单测） |
| 迁移工具 | `scripts/gate.js`、`parity-status.js`、`port-status.js`、`record-api-routes.js`、`static-parity.js`、`http-parity.js`、`cargo-target.js` | 删 |
| 迁移文档 | `docs/REWRITE-PLAN.md`、`docs/STATUS.md`、`docs/RECORDERS.md`、`docs/GATE.md`、`docs/TOOLING.md`、`docs/HANDOFF-*.md` | 不进安装包；仓库可留档或迁到 `docs/archive/` |
| 工作区残留 | `.workbuddy/`、`gate-logs/` | 删（本就在 gitignore） |
| 旧运行时 | `server/`（Electron 时代 JS）、`desktop/` 旧入口 | 最后一个功能刀切完后删 |
| devDependencies | `jscpd` 等迁移期工具 | `npm prune --omit=dev` 后再打包 |
| CI dev 步骤 | 各 `*:check` 录制/parity 步骤 | 发版分支只留 build + 测试 |

## 2. 发布产物只该包含

- `cargo build --release -p mineradio-server`（core/http/log/server 四个 crate）
- Tauri 桌面壳 + 前端静态资源（`public/` 中实际用到的部分）
- 用户数据目录约定（`data/`、cookie、日志）

验证方式：在**干净克隆**里删掉上表所有脚手架后跑 `cargo test --workspace`（纯单测）+ `cargo build --release`，
再手工冒烟「搜索 → 播放 → 登录 → 歌单」四条主链路。

## 3. 收尾动作

- [ ] 全量 parity 达标（125/125）后，删 `api_routes.rs` 的 501 登记与 `scripts/parity-status.js`
- [ ] 删 `server/` 旧 JS 前跑一遍 `docs/RECORDERS.md` 里的「真上游冒烟」清单
- [ ] 发版前确认二进制不含 fixture 字符串：`grep -c "kugou-social-cases" target/release/mineradio-server` 应为 0
