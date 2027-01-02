// 00a-shared-utils 的纯数学/颜色工具已迁到 ESM：public/js/core/util.js（期 3c，fx 收口）。
// classic 侧仍按裸名调用 clampRange / layoutNumber / normalizeHexColor 等，由
// js/legacy/bridge.js 在 classic 注入前挂回同名全局（语义与原来的顶层 function 声明一致）。
// Pure math / colour helpers moved to the ESM core/util.js module and bridged back to globals
// by js/legacy/bridge.js before classic scripts are injected.

// 音频淡入淡出的存储键与取值范围。它们原来在 00-core-stores.js 里，但
// 02-preferences 的 readAudioFadePreference() 要在 00-core 之前执行，就必须一起下沉。
// Fade storage key and clamp range, moved down so the preference reader can run before 00-core.
var AUDIO_FADE_STORE_KEY = 'mineradio-audio-fade-v1';
var AUDIO_FADE_MIN_MS = 0;
var AUDIO_FADE_MAX_MS = 3000;
