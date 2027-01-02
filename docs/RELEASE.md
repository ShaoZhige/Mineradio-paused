# 发布、安装包与验证

> 面向：维护构建与发布流程的人。所有命令均在仓库根目录执行（Windows / PowerShell）。
> 相关文件：`scripts/check-versions.mjs`、`scripts/verify-release.mjs`、`scripts/test-release-tools.mjs`、
> `scripts/stage-companion.mjs`、`scripts/gen-sbom.mjs`、`scripts/release-guard.mjs`、
> `scripts/lib/release-spec.mjs`、`.github/workflows/tauri.yml`、`src-tauri/windows/installer.nsi`。

## 1. 版本号落点

版本号唯一来源是 `package.json` 的 `version`，发版前必须同步到下列位置（`node scripts/check-versions.mjs` 会逐项断言）：

| 位置 | 检查内容 |
|---|---|
| `package.json` | 版本号本体，格式 `X.Y.Z` |
| `src-tauri/tauri.conf.json` | `version` 与 `package.json` 一致 |
| `package-lock.json` | 顶层 `version` 与 `packages[""].version` 两处一致 |
| `docs/update/latest.yml` | `version` 一致；`releaseDate` 为 ISO 时间；**只允许** `version`/`releaseDate` |
| `CHANGELOG.md` | 存在独占一行的 `## vX.Y.Z` 标题 |
| `README.md` | `当前版本 **X.Y.Z**` 标记与 `Mineradio-X.Y.Z-Setup.exe` 字样 |
| `../releases/`（仓库上一级，可选） | 当 `Mineradio-X.Y.Z-Setup.exe` 已在暂存目录时，校验同名 `SHA256SUMS.txt`（无 BOM、CRLF、哈希一致）与 `latest.yml` 的 `version`；校验 hash 不校验其 `releaseDate` |

`docs/update/latest.yml` 是「只提示、用户自行前往网盘/GitHub 下载」的 notify-only 清单；**禁止**加入
`files` / `path` / `url` / `sha512` 等 electron-updater 字段；仓库也不引入 `tauri-plugin-updater`、
`tauri-plugin-process` 及相关 npm 包（`verify-release.mjs` 会扫描 `package.json`、`package-lock.json`、
`Cargo.toml`、`Cargo.lock` 拦截）。

## 2. 本地校验（发版前）

```powershell
node scripts\check-versions.mjs
node scripts\test-js-guards.mjs
node scripts\frontend-guard.mjs             # 模块清单/顶层全局重名/内联事件/7 语言包
node scripts\test-frontend-guard.mjs        # 上面的夹具正反例
node scripts\check-command-manifest.mjs     # Tauri 命令三方清单一致 + WPE 22 命令
node scripts\lint-panic-budget.mjs          # unwrap/expect/unsafe 基线只降不升
node scripts\test-release-tools.mjs        # verify-release 夹具：stage/安装目录/安装包 正反例
node scripts\gen-notice-rust.mjs --check
node scripts\stage-companion.mjs           # 需先构建 companion（见 §3）
node scripts\verify-release.mjs --stage
node scripts\gen-sbom.mjs                  # 输出 sbom/rust.cdx.json、sbom/npm.cdx.json
git diff --check
```

Rust 侧在 CI 中由 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、
分段 `cargo test ... --locked` 与 `cargo deny check` 覆盖；本地等价命令见 `docs/ARCHITECTURE.md` 的构建与校验节。

## 3. 构建与产物

```powershell
# 1) Apple Music 伴生组件（.NET Framework 4.8，需要 MSBuild 或 dotnet build；产物不进 git）
powershell -ExecutionPolicy Bypass -File build\apple-music-native\windows\buildCompanion.ps1
node scripts\stage-companion.mjs
node scripts\verify-release.mjs --stage

# 2) 安装包（NSIS）
npm run build      # 等价于 tauri build --bundles nsis

# 3) 产物自检（安装目录 = CI 静默安装后的实际目录）
node scripts\verify-release.mjs --installer target\release\bundle\nsis\Mineradio_<ver>_x64-setup.exe `
  --install-dir <安装目录> `
  --companion-exe build\apple-music-native\stage\MineradioAppleMusicCompanion.exe `
  --emit-sha256 <输出>\Mineradio-<ver>-SHA256SUMS.txt
```

- 安装包位置：`target\release\bundle\nsis\Mineradio_<ver>_x64-setup.exe`。
- companion 只允许 5 个文件进 `apple-music/windows/`：`MineradioAppleMusicCompanion.exe`、`.exe.config`、
  `Microsoft.Web.WebView2.Core.dll`、`Microsoft.Web.WebView2.WinForms.dll`、`WebView2Loader.dll`
  （清单单一来源：`scripts/lib/release-spec.mjs`；`tauri.conf.json` 逐文件映射，不再整目录映射）。
- `Mineradio-<ver>-SHA256SUMS.txt` 格式：大写 SHA-256 + 两个空格 + 文件名，CRLF，无 BOM。

## 4. CI 工作流

| 工作流 | 触发 | 内容 |
|---|---|---|
| `Tauri Windows`（`tauri.yml`） | push/PR `Tauri`、手动 | `build` job：版本/JS/前端/夹具守卫 → fmt/clippy → Rust tests（含 `mineradio-native`）→ 构建 → 裸 exe 冒烟 → NOTICE 校验 → companion 构建/stage/verify → NSIS → 静默安装 + 安装后冒烟 + 卸载检查 → SBOM → provenance attestation（非 PR）→ 上传 artifact；`dependency-audit` job：`cargo deny check` |
| `CodeQL` | push/PR、周定时 | JavaScript 静态分析 |
| `Actions Security` | 改 `workflows/**` / `scripts/**` | zizmor 安全扫描（SARIF）；actionlint 目前是 advisory |
| `Dependency Review` | PR | 依赖变更审查（high 级阻断） |

- 工具链已固定：`windows-2022` 镜像、`.nvmrc`（Node `22.23.4`）、Rust `1.100.0`；第三方 Actions 均按 commit SHA 固定，actionlint 镜像按 tag+OCI digest 固定。
- 依赖更新：Dependabot 覆盖 `npm`、`github-actions`、`cargo` 三个生态，每周一提交分组 PR。
- 镜像退役（如 `windows-2022`）时迁移到新镜像，先确认 MSBuild / .NET Framework 4.8 targeting pack 可用，再更新 `tauri.yml` 与本节。
- `dependency-audit` 的 advisories 依赖 RustSec 网络库；首次在新提交上跑红时应查看具体公告，修复或评估后在 `deny.toml` 里带理由 ignore。

## 5. 产物校验

- **SBOM**：`tauri.yml` 在 `build` job 生成 `sbom/rust.cdx.json` 与 `sbom/npm.cdx.json`（CycloneDX 1.5），
  以 artifact `sbom` 上传；`sbom/` 已 gitignore，不入库。
- **Provenance**：非 `pull_request` 事件下 `actions/attest-build-provenance` 对 `target/release/bundle/nsis/*.exe`
  签发构建溯源；本机用 `gh` 验证：

  ```powershell
  gh attestation verify releases\Mineradio-4.3.0-Setup.exe --repo ShaoZhige/Mineradio-paused
  ```

- **签名**：当前安装包**未做代码签名**（`Get-AuthenticodeSignature` 为 `NotSigned`），Windows 首次运行会提示
  未知发布者，下载页与 `README.md` 已有说明。`verify-release.mjs` 已支持
  `--require-signature none|any|thumbprint:<sha1>`，接入证书后把 CI 校验收紧即可。
  注意：`TAURI_SIGNING_PRIVATE_KEY` 一类 updater 签名密钥不得用于代码签名（本项目禁用自动更新）。

## 6. 发布步骤

1. 确认目标提交（`origin/Tauri` 最新 HEAD）上 `Tauri Windows`、`CodeQL` 等 CI 全部通过。
2. 同步版本号与 CHANGELOG（见 §1），跑 §2 本地校验。
3. 本地构建并自检（§3），把安装包、`Mineradio-<ver>-SHA256SUMS.txt`、`docs/update/latest.yml` 副本与
   更新日志放入暂存目录（仓库上一级 `releases/` 或仓库内 `releases/`，均被 `.gitignore` 忽略）。
4. 用发布守卫做预检与发布（fail-closed：CI 未绿、工作树不干净、tag/资产缺失或未获显式授权都会中止）：

   ```powershell
   node scripts\release-guard.mjs check-ci --sha <目标提交>
   node scripts\release-guard.mjs preflight --sha <目标提交>
   # 正式发布（仅在明确决定发布该版本后执行）
   $env:MINERADIO_RELEASE_AUTHORIZED = '<版本号>'
   node scripts\release-guard.mjs publish --sha <目标提交>
   ```

   `check-ci` 可加 `--wait`（默认超时 1800 秒）等待运行中的工作流；`preflight`/`publish` 可加
   `--setup <exe>`、`--install-dir <dir>`、`--notes <file>`。`--notes` 省略时按顺序找
   `releases/release-body-v<ver>.md`、`../releases/release-body-v<ver>.md`、两处目录下的
   `更新日志-v<ver>.md`；`preflight` 还会校验暂存目录的 `latest.yml` 与 `docs/update/latest.yml` 的
   `version`/`releaseDate` 一致。`publish` 会打 tag、推送 tag、用 `gh release create` 上传安装包、
   校验文件与 `latest.yml`，并核对 Release 资产集合；需要 `GH_TOKEN` 或已登录的 `gh`。
5. 发布后在 Release 页面核对资产：`Mineradio-<ver>-Setup.exe`、`Mineradio-<ver>-SHA256SUMS.txt`、
   `latest.yml`（内容与 `docs/update/latest.yml` 一致）。

## 7. 安装器 / 卸载器参数（按 `installer.nsi` 实现核对）

| 参数 | 适用 | 行为 | 注意 |
|---|---|---|---|
| `/S` | 安装 | 静默安装，默认当前用户、`<安装目录>\Mineradio` | 退出码非 0 即失败 |
| `/D=<父目录>` | 安装 | 指定父目录，实际落点 `<父目录>\Mineradio\` | 必须是**最后一个**参数且**不加引号**；路径避免空格 |
| `/P` | 安装 | 显示进度但不等交互 | CI 不使用 |
| `/NS` | 安装 | 不创建快捷方式 | — |
| `/UPDATE` | 安装/卸载 | 更新模式：不动快捷方式/注册表/Run，不删数据 | 升级脚本不要带 `/DELETEAPPDATA` |
| `/LANG=<lcid>`、`/APP_LANG=<lang>` | 安装 | 指定安装器语言 / 应用首启语言（`zh_cn`、`zh_tw`、`zh_hk`、`en_us`、`es_es`、`ja_jp`、`ru_ru`） | 静默安装不传语言时不写标记 |
| `/CREATEDESKTOPSHORTCUT=0` | 安装 | 不创建桌面快捷方式 | — |
| `/R`（可配 `/ARGS=`） | 安装 | 静默/被动安装完成后启动应用 | 仅静默/被动模式生效 |
| `/S` | 卸载 | 静默卸载，**默认保留用户数据** | 卸载器可能自复制到 `%TEMP%` 后运行，需轮询安装目录消失（≤60s） |
| `/DELETEAPPDATA` | 卸载 | 删除用户数据：`<安装目录>\data`、`%APPDATA%\Mineradio`、`%APPDATA%\<BUNDLEID>`、`%LOCALAPPDATA%\<BUNDLEID>` | 仅用于 CI/临时目录测试；真实数据先备份 |
| `/P`、`/UPDATE` | 卸载 | 被动模式 / 更新模式 | — |

**用户数据与卸载边界**：数据根优先 `<安装目录>\data`，安装目录不可写时回退 `%APPDATA%\Mineradio`。
勾选「删除应用程序数据」时两者都会被删（回退根与旧 Electron userData 是同一目录，属于本应用专用目录）；
不同安装位置共享同一回退根，不按安装实例隔离——「删除数据」即删除本应用的全部用户数据（含回退根）。
未勾选或 `/UPDATE` 时不会删除任何用户数据。

## 8. 已知状况

- 安装包未签名，首次运行有 SmartScreen 提示；SHA-256、GitHub provenance attestation 与 SBOM 已可验证构建来源，但不消除系统警告。
- `docs/update/latest.yml` 只用于应用内「发现新版本」提示，不下载、不安装，没有自动更新。
- 版本备份/回滚：旧版本安装包与 SHA256SUMS 保留在发布页与本机暂存目录，无内置回滚机制。
