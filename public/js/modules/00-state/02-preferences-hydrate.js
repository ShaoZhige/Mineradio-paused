// 偏好水合泵（classic 侧仅剩这一行职责；原 02-preferences-ui-modes.js 已拆到 ESM）。
//
// 把 localStorage 里的偏好读进 store/preferences.js（features/shell/preferences-persistence.js
// 的 hydratePreferencesFromStorage()，由 legacy/bridge.js 挂回同名全局）。
//
// 位置刻意保留在原 02-preferences-ui-modes.js 之后、00-core-stores.js 之后：
//   1. 00d-user-prefs-mirror.js 已经跑完 —— 它先把磁盘镜像（%APPDATA%\Mineradio\user-prefs.json）
//      回填进 localStorage，在这里读才拿得到被重建过 WebView2 数据目录的用户偏好；
//   2. 00-core-stores.js 已声明 DIY_MODE_STORE_KEY / CLOSE_BEHAVIOR_STORE_KEY 等存储键常量，
//      hydratePreferencesFromStorage() 调用时经 window 读它们。
hydratePreferencesFromStorage();
