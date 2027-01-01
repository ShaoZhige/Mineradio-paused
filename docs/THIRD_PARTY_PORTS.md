# Third-party ports

## Cuefield AutoMix transition planner/runtime

- Upstream: `SLYysl/cuefield-mineradio`
- Reference revision: `c16f05a0bc731a49da7d42c135337fcac58f6dba`
- License: GNU GPL v3 (`GPL-3.0`)
- Port refresh date: 2026-08-01

Mineradio integrates the upstream cache-only transition planner, structure and
boundary evidence, recipe routing, preparation de-duplication, bounded bridge
and source-loop helpers, and advanced B-deck timeline actions. The runtime is
adapted to Mineradio's modular script loader, provider-aware beat-map cache,
existing AudioContext ownership transfer, finite source fallback, and the
already approved album-gapless crossmix path.

AutoMix remains opt-in and stops while disabled, paused, manually seeking, or
when album-gapless owns the next deck. Unsupported WebAudio actions degrade to
the volume-only/equal-power path instead of blocking normal queue advance. The
upstream optional remote-feedback service, monolithic Mineradio UI, private
audio URLs, account credentials, and raw local beat-map data are not included
or transmitted; ratings remain in the current user's local data directory.

## Mineradio-LX-Music desktop/home reference

- Upstream: `ww085213/Mineradio-LX-Music`
- Initial reference revision: `82826df814c32853d99697c0ee60f749a2fcad79`
- Homepage refresh revision: `812e2dc2e18bbc263e61dbd0206cb765e003d6e9`
- License: GNU GPL v3 (`GPL-3.0-only`)
- Port dates: 2026-07-18 (initial), 2026-07-19 (homepage refresh)

Mineradio's full desktop mode adapts the upstream idea of moving the existing
Electron main-window HWND between the Windows WorkerW desktop layer and an
interactive top-level window. The native attach/detach code in this project was
rewritten around the optimized edition's fail-closed WorkerW discovery, DPI
conversion, structured acknowledgements, serialized lifecycle, and cleanup
requirements.

The home dashboard adapts the upstream information hierarchy (continue,
library, daily recommendations, recent playback, today's listening, next up,
discovery, and radio entry points). Its data adapters use this project's current
multi-provider discovery, playlist, search, playback queue, and listen-history
state. Upstream LX-only server routes and the legacy standalone wallpaper
overlay were not copied.

The 2026-07-19 refresh additionally adapts the three-song "For You" strip,
stable cover-image swaps, in-place quick-card updates, daily-review hover
feedback, and compact-height scrolling/settings behavior. These features remain
implemented against Mineradio's existing provider, weather-radio, local-library,
queue, and playback modules rather than the upstream LX/local-only data model.

The combined application remains distributed under the repository's GNU GPL v3
license. Preserve this notice and the corresponding source when redistributing
modified builds.

## Qishui Passport Web QR authentication

- Upstream: `Wx2yZx/Mineradio-Qishui-QR-Login`
- Reference revision: `aaadaab7d011714f94fbe45b382ba8dcc7cf17b9`
- Declared license: `GPL-3.0-only`
- Port date: 2026-07-30

Mineradio ports only the official Passport Web QR authentication boundary:
an isolated hidden Electron security host, the Qishui web signing bootstrap,
QR creation and polling, account-session cookie persistence, and the official
second-verification UI when the service requests it. The upstream whole-project
installer was not run, and no application files were wholesale replaced.

The QR bridge feeds the authenticated cookie into Mineradio's existing
`server/qishui-api.js` provider. Search, playlists, likes, comments, entitlement checks,
and audio playback remain Mineradio implementations. Legacy token/manual-cookie
login controls and local SodaMusic cookie discovery are not exposed by the
current login UI.

The web security runtime resources under `server/qishui-auth-v6/` are retained
byte-for-byte for protocol compatibility and remain the property of their
respective rights holders. They are loaded only inside the isolated authentication
partition for the user's own official login session.

## LX Music custom source host (upstream PR #129)

- Upstream: `XxHuberrr/Mineradio-paused` PR #129, `lidonghaofirst:feat/lx-custom-source`
- Reference revision: `981768627aec574d5794a056587db71f26983318`
- Base revision: `6b130103f759e5dcd1e133700071c8216b8fa5a6`
- License: GNU GPL v3 (`GPL-3.0-only`)
- Port date: 2026-10-03

Mineradio implements the public LX Music Desktop 2.0.0 custom-source host so `.js`
source scripts can resolve playback URLs for the supported platforms. The upstream
implementation ran them inside a dedicated, sandboxed Electron renderer. The port keeps
the upstream `CustomSourceStore` / `LxSourceRuntime` / `CustomSourceManager`
decomposition, the metadata limits, the quality-intersection rules, the request/response
validation, the `updateAlert` single-shot rule, and the redaction rules.

Adaptations to this project:

- `music-info.js` maps only `netease` and `qq`, because this project has five providers
  while the public LX contract only exposes `wy` and `tx` search sources.
- The Tauri port replaces the Electron renderer with an in-process QuickJS runtime on a
  dedicated native thread. It keeps the `lx` request/inited/updateAlert contract and the
  existing Rust validation and redaction paths, but does not provide a browser DOM,
  `fetch`/XHR, or arbitrary Node APIs; scripts that rely on those host globals may need
  adaptation. See [LX_CUSTOM_SOURCE.md](LX_CUSTOM_SOURCE.md).
- Resolution results carry `handled`, and `customSourcePolicy` respects it: platforms a
  script does not declare are handed back to the built-in resolver instead of failing.
  Upstream treated "script does not cover this platform" as ownership, which would have
  made Kugou, Qishui and Spotify tracks unplayable whenever a script was active.
- The host, the `/api/custom-source/resolve` route, the preload bridge and the renderer
  module were rewired against this project's modular `public/js/modules/**` loader and
  its existing provider fallback, album-gapless and quality-cap machinery.
- The custom-source result is excluded from the platform runtime quality cap and from the
  platform downgrade notice, and the QQ compatibility-quality retry no longer runs while a
  script owns the track.
- UI copy goes through this project's seven i18n dictionaries (all locales under
  `public/locales/`) instead of hardcoded strings, and failure codes stay machine-readable on the backend.
- The upstream change that quit the application on main-window close was not taken: this
  project already implements tray-resident close behavior through its own `closeBehavior`
  and `window-all-closed` paths.

No third-party source script ships with this project. Imported scripts live under the
user's `<data>\custom-sources\` directory (安装目录 `data\`，不可写时回退 `%APPDATA%\Mineradio`),
and are excluded from Git and the installer.

## Highway Drive and Niu Lai Dream visual presets

- Upstream: `XxHuberrr/Mineradio-paused` pull request #434, author `CyberFork` / Cyberforker
- Merged-in revision: not merged upstream; taken from the PR head as-is
- License: GNU GPL v3 (`GPL-3.0`), same as the project this repository forks
- Planetary textures: Solar System Scope / INOVE, CC BY 4.0, resampled to 1024 px;
  attribution ships as `public/assets/highway-planets/LICENSE.txt`
- Port date: 2026-10-27

Both presets are self-contained IIFE modules living at `public/` root next to the existing
`sonic-*-preset.js` files, registered through `index-loader.js`, and driven from the main
render loop. They draw their own bounded Three.js scenery instead of extending the shader
preset series, so they do not take part in the `9..12` authored-particle branches.

Only the visual half of PR #434 was taken. That PR also threads a third-party music API
provider through the login, search, playback, quality and backend layers; none of it is
included here.

Preset indices follow this repository's own numbering, which already reaches 12: the
upstream PR assumed the series stopped at 8 and used 9 and 10, which would have silently
reinterpreted existing saved presets. Highway Drive is 13 and Niu Lai Dream is 14.

## Edifier Halo PixelBar lyric and lighting sync

- Upstream: `XxHuberrr/Mineradio-paused` pull request #433, author not stated in the PR body
- Merged-in revision: not merged upstream; taken from the PR head, then reworked for this tree
- License: GNU GPL v3 (`GPL-3.0`), same as the project this repository forks
- Port date: 2026-10-27

Device: EDIFIER / 花再 Halo PixelBar over USB HID, `VID 0x2D99` / `PID 0xA106`,
control interface `usagePage 0xFF14` / `usage 1`, fixed 64-byte reports.

Packet layouts were not published by the vendor. Three community projects were used as the
reference: `HaloLyricSync` and `HaloPixelToolBox` for the `2E AA EC E8` text frame and the
`0xEF` scene model, `Seraph310/halo-pixelbar-mcp` (`PROTOCOL_NOTES`) for the `2E AA ED`
command frame, and `traceless929/PixelBar` for the spectrum and clock styles. Because no
simulator exists, every frame is pinned as a byte vector in
`tests/halo-pixelbar-protocol.test.js` — that test is the wire specification.

What was changed from the PR when porting:

- `node-hid` is a normal production dependency. `build.npmRebuild` is set to `false`, unlike
  the PR which also pinned `electronDist` and dropped `toolsets.winCodeSign` — those two were
  not taken. The rebuild has to be off because `@electron/rebuild` (via `node-abi`) cannot
  resolve an ABI for Electron 45 and aborts the whole build; rebuilding is unnecessary anyway,
  since node-hid ships N-API v4 prebuilds that load unchanged under Electron.
- The HID writer is a separate plain-Node child process (`desktop/halo-hid-server.js`),
  unpacked out of `app.asar` together with `node-hid` and `pkg-prebuilds` (the loader
  node-hid uses to find its binary); the main process only frames and forwards. Writing from
  inside the Electron process was measured to fail with `0x3E5`. A packaging mistake here is
  silent at build time and fatal at runtime, so `tests/halo-pixelbar-protocol.test.js` asserts
  the asar-unpacked path resolution and the packed tree is checked by running the child out of
  `dist/win-unpacked`.
- HID initialisation is lazy. Constructing the module only reads `halo-sync.json`; the child
  process is spawned on the first `connect()`, and startup auto-connect additionally
  requires a `lastDeviceSeen` flag written after a real device was found. Users without the
  speaker never pay for a resident process.
- Every IPC channel checks `isTrustedMainWindowIpc` before touching hardware state.
- The panel copy is wired through the four-language dictionary instead of hardcoded
  Chinese, and the popover sits in the titlebar rather than inside the DIY console, whose
  workspace rebuild would delete an injected panel.

## Folia lyric stage styles (「流光」 / 「商籁」)

- Upstream: `chthollyphile/folia-major`
- Reference snapshot: `main`, package.json `0.7.27` (studied 2026-11-11); upstream
  head was `77d52a3168ab2608174d2e5ad6d51b7bc8befd11` when this notice was written
- Declared license: **`AGPL-3.0`**
- Port dates: 2026-11-11 (流光 / classic), 2026-11-13 (商籁 / sonnet)

Folia renders its lyric stage with PixiJS and WebGL. Mineradio reproduces two of its
styles as self-contained classic scripts drawn with DOM text plus one Canvas2D layer,
so they survive the zero-build `index-loader.js` pipeline and stay cheap on low-end
machines:

- `public/js/modules/02-visual/16-folia-classic-lyrics.js` — 「流光」: per-word layout,
  randomised per-line camera poses, the sung word blooming and drifting after it passes.
- `public/js/modules/02-visual/18-folia-sonnet-lyrics.js` — 「商籁」: measured
  measure→pack layout, four-tier type roles, word-segment camera pivot, hard cuts
  between shots.

What is derived from upstream: the visual language, the camera model (the pivot follows
the sung word segment, every frame is a pure `f(now)` sample with no spring or lerp, so
seeking is deterministic), and the timing constants (tracking factor, breathing amplitude
and its post-reveal delay, softmax sigma over word segments).

What is not taken: no upstream source file, shader, font or binary asset is copied,
PixiJS/WebGL is not used, and the AGPL source tree is kept out of this repository
(`folia源代码/` is ignored) and is not redistributed with Mineradio.

Licensing: the two files above are offered under **AGPL-3.0**. Mineradio as a whole
remains GPL-3.0; GPL-3.0 section 13 permits linking or combining a GPL-3.0 work with an
AGPL-3.0 work, with the AGPL section 13 network-source obligation applying to the
combination. The full AGPL-3.0 text ships as `docs/licenses/AGPL-3.0.txt` and is included
in the packaged app.

## Tauri native layer (reimplemented, no upstream source)

- Upstream reference: the Electron build of this same project (`desktop/main.js` + its
  preload/native helpers), plus the public Windows APIs it drives
- License: same as Mineradio (GPL-3.0); the Electron sources are this project's own
- Port period: 2026-12-12 (P4 波次)

The Tauri rewrite replaces the Electron native helpers with an independent Rust
implementation in `src-tauri/src/**` and `crates/mineradio-native`. Nothing is copied
from third-party repositories: the Windows surfaces are written against documented
Win32/DWM/SetupAPI/WinRT APIs and against the behaviour of this project's own
Electron build, observed locally:

- DWM live thumbnail and wallpaper host: `DwmRegisterThumbnail`/`DwmUpdateThumbnailProperties`
  (`crates/mineradio-native/src/dwm.rs`, `src-tauri/src/p3/wpe.rs`);
- DWM rounded corners / borderless full-screen look (`crates/mineradio-native/src/dwm.rs`);
- Halo PixelBar HID transport via SetupAPI + `WriteFile` (`crates/mineradio-native/src/hid.rs`);
- Game-mode registry registration (`src-tauri/src/p3/system.rs`);
- Full-desktop mode: Explorer `SHELLDLL_DefView`/`SysListView32` reparenting, colour-key
  layering and icon-shape shielding (`src-tauri/src/native/desktop_mode.rs`);
- NSIS installer pages/flow reimplemented from this project's `build/installer.nsh`
  (`src-tauri/windows/installer.nsi`).

No third-party source file, shader or binary asset from those projects is embedded.

## Mineradio 二改版 / community fork feature reference (Electron 2.1.3)

- Upstream: `yyhnr114514/Mineradio` (community fork of Mineradio 2.1.x, Electron)
- Reference date: 2026-12-19
- License: GNU GPL v3 (`GPL-3.0`, same project family)

Mineradio 4.2.0 ported the user-facing feature set of that community fork — listen
statistics, playback history with resume, queue summary/sort/M3U export, 10-band EQ
with loudness normalization, sleep timer, desktop music widget, Wallpaper Engine
rotation with a burn-out transition, local library browser, media keys / taskbar
thumbar controls, extended hotkeys and archive import/export. The Tauri/Rust
implementation was written independently for this repository and does not copy the
fork's source; only the interaction patterns and feature scope follow it. The
fork's online-playlist management is intentionally not included. Module map:
`docs/ARCHITECTURE.md` §「4.2.0 移植自二改版的功能」.

## Bundled lyric fonts (redistributed font binaries)

Mineradio ships its own copy of the fonts used by the lyric renderers, so lyric
rendering does not depend on what is installed on the user's Windows machine.
The faces are declared in `public/css/fonts.css`; the only place that builds
lyric font stacks is `lyricFontStackForKey()` in
`public/js/modules/02-visual/05-lyrics-fonts-texture.js`, and the family names in
both files must stay identical (the JS stack order is also the preload order).
Full font coverage is kept — no subsetting — so rare Hanzi that show up in
lyrics still render. `font-display: swap` keeps startup non-blocking; the JS
layer calls `document.fonts.load()` for the active stack and re-measures lyrics
when a face finishes loading. `public/index.html` used to pull Cinzel
Decorative/Inter/Noto Sans SC from `fonts.googleapis.com`; that render-blocking
remote stylesheet was removed (it is unreachable on some networks), and every
face it provided is now bundled locally.

All binaries below except HarmonyOS Sans SC were converted from the upstream
TTF (or the fontsource WOFF2, for the small Latin faces) with `fontTools` +
Brotli. The conversion changes no glyph, cmap, hinting or layout table.

HarmonyOS Sans SC is shipped as the **unmodified official TTF**: its licence
allows redistributing "unmodified copies ... with any software", so the files
are copied byte-for-byte from the official font ZIP instead of being converted.

OFL 1.1 explicitly counts a format conversion as a *Modified Version*, and three
upstream faces reserve their font names: `Cinzel` (Cinzel Decorative),
`Smiley` / `得意黑` (Smiley Sans) and `UnifrakturCook`. Their bundled name tables
were therefore renamed to **`MR Antique Display`**, **`MR Playful Sans`** and
**`MR Fraktur`** before redistribution (name table only — glyphs, cmap and
layout tables are untouched). `public/css/fonts.css`, the lyric stacks in
`05-lyrics-fonts-texture.js`, the console decoration stack and the UI labels use
the new names. The original licence texts ship verbatim next to the binaries as
`public/fonts/LICENSE-<font>.txt`; keep them when redistributing.

| Family (CSS name) | Files in `public/fonts/` | License | Upstream / source | Size |
|---|---|---|---|---|
| HarmonyOS Sans SC | `HarmonyOS-Sans-SC-Regular.ttf`, `HarmonyOS-Sans-SC-Bold.ttf` | Huawei HarmonyOS Sans font license (unmodified copies may be bundled with software; the font itself may not be sold) | official ZIP via npm `harmonyos-sans@1.0.0`, unmodified | 16.42 MB |
| Noto Sans SC | `NotoSansSC-Regular.woff2`, `NotoSansSC-Bold.woff2` | SIL OFL 1.1 | Google Fonts, fetched via npm `@expo-google-fonts/noto-sans-sc@0.4.4` | 8.09 MB |
| Noto Serif SC | `NotoSerifSC-Regular.woff2` | SIL OFL 1.1 | Google Fonts, fetched via npm `@expo-google-fonts/noto-serif-sc@0.4.4` | 5.46 MB |
| LXGW WenKai | `LXGWWenKai-Regular.woff2` | SIL OFL 1.1 | <https://github.com/lxgw/LxgwWenKai>, fetched via npm `@fontsource/lxgw-wenkai@5.3.1` | 7.90 MB |
| MR Playful Sans (renamed fork of Smiley Sans) | `SmileySans-Oblique.woff2` | SIL OFL 1.1 (reserved name, modified version renamed) | <https://github.com/atelier-anchor/smiley-sans>, fetched via npm `@fontsource/smiley-sans@5.2.2` | 1.10 MB |
| Inter | `Inter-Regular.woff2`, `Inter-Bold.woff2` | SIL OFL 1.1 | Google Fonts, fetched via npm `@expo-google-fonts/inter@0.4.3` | 0.22 MB |
| JetBrains Mono | `JetBrainsMono-Regular.woff2`, `JetBrainsMono-Bold.woff2` | SIL OFL 1.1 | Google Fonts, fetched via npm `@expo-google-fonts/jetbrains-mono@0.4.1` | 0.08 MB |
| MR Antique Display (renamed fork of Cinzel Decorative) | `CinzelDecorative-Regular.woff2`, `-Bold`, `-Black` | SIL OFL 1.1 (reserved name, modified version renamed) | Google Fonts, fetched via npm `@fontsource/cinzel-decorative@5.3.1` | 0.04 MB |
| MR Fraktur (renamed fork of UnifrakturCook) | `UnifrakturCook-Bold.woff2` | SIL OFL 1.1 (reserved name, modified version renamed) | Google Fonts, fetched via npm `@fontsource/unifrakturcook@5.3.1` | 0.02 MB |

Total bundled payload: **40.50 MB / 40,498,722 bytes** of which
**40,430,324 bytes** are the font binaries and 68,398 bytes are the license
texts. That is the expected installer growth from this change (WOFF2 is already
compressed; NSIS LZMA can still shrink the two HarmonyOS TTFs).

License files shipped next to the binaries: `LICENSE-HarmonyOS-Sans.txt`,
`LICENSE-NotoSansSC.txt`, `LICENSE-NotoSerifSC.txt`, `LICENSE-LXGWWenKai.txt`,
`LICENSE-SmileySans.txt`, `LICENSE-Inter.txt`, `LICENSE-JetBrainsMono.txt`,
`LICENSE-CinzelDecorative.txt`, `LICENSE-UnifrakturCook.txt`.

Notes on coverage choices:

- HarmonyOS Sans SC and Noto Sans SC ship Regular + Bold; Noto Serif SC ships
  Regular only. The serif stacks request weights 500–900, so the renderer
  synthesises bold from that single face — a family listed earlier in the stack
  still wins over the system-serif fallbacks even when its weight is synthetic.
  Dropping the serif Bold saved 5.6 MB and keeps the bundle under the 35 MB
  budget.
- HarmonyOS Sans SC upstream ships Thin/Light/Regular/Medium/Bold/Black; the
  bundle keeps Regular + Bold (the "at least Regular + a bold tier"
  requirement) and drops Medium for size. `round` prefers HarmonyOS Sans SC,
  `display` prefers MR Playful Sans, `mono` prefers JetBrains Mono, `humanist`
  prefers Inter.
- `SmileySans-Oblique.woff2` (family MR Playful Sans) is an oblique-designed
  display face, but canvas
  `ctx.font` never requests italic, so `@font-face` registers it with
  `font-style: normal` (otherwise it would never be selected).
- Lyric weights are 100–900 and the UI can request 900; the bundled faces are
  400/700 and heavier weights are synthesised by the renderer.

`public/desktop-lyrics.html` is a separate standalone document with its own
inline stylesheet; it needs its own `<link rel="stylesheet" href="css/fonts.css">`
(relative to the document) to resolve the same families. That file is outside
the scope of this change and is tracked as a follow-up.
