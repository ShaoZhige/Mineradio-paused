// JS 纯逻辑守卫回归：手动换源时不得被「默认音源优化」抢回默认平台（issue #8）。
// Regression guards for the manual source switch: the preferred-source optimisation must not
// pull a manually switched track back to the default platform.
//
// 这组测试不启动浏览器：直接 import ESM 模块 features/playback/provider-fallback.js，宿主依赖
// 经 globalThis.window 打桩（模块内统一经 win.* 取 classic 全局）；断言与原「正则切片 + vm」版
// 一一对应（方案 02 §7：迁移后改 import 直接断言，保留 3 条断言语义）。
// These tests do not start a browser: the target functions are imported directly from the ESM
// module and their host dependencies are stubbed on globalThis.window.
import assert from 'node:assert/strict';

const FALLBACK_URL = new URL('../public/js/features/playback/provider-fallback.js', import.meta.url).href;

globalThis.window = globalThis;

function stubHost(preferred) {
  globalThis.preferredSourceProvider = () => preferred;
  globalThis.preferredSourceProviderReady = () => true;
  globalThis.sourceFallbackProviderReady = () => true;
  globalThis.accountProviderOrder = () => ['netease', 'qq', 'kugou'];
  globalThis.providerRegistryKeysWith = () => ['qq', 'kugou'];
  globalThis.providerRegistryHasCapability = () => true;
  globalThis.platformStatus = () => ({ loggedIn: true, playbackKeyReady: true });
  globalThis.normalizePlaybackProvider = (key) => (key || '').trim().toLowerCase();
  globalThis.songProviderKey = (song) => (song && (song.provider || song.source)) || '';
  globalThis.providerRegistrySearchUrl = (provider, query) => `stub://${provider}/${encodeURIComponent(query)}`;
  globalThis.apiJson = async () => ({ songs: [{ name: '测试歌曲', artist: '歌手A', provider: preferred, type: 'song' }] });
  globalThis.cloneSong = (song) => Object.assign({}, song);
  globalThis.sourceCandidateRejectReason = () => '';
}

const mod = await import(FALLBACK_URL);
const song = { provider: 'qq', type: 'song', name: '测试歌曲', artist: '歌手A' };

// 1) 普通播放：默认源优化仍要生效（否则守卫把功能整个关掉）。
{
  stubHost('netease');
  const pulled = await mod.resolvePreferredSourceSong(song, {});
  assert.ok(pulled && pulled.provider === 'netease', '默认源优化在普通播放路径必须保留');
}

// 2) 手动换到 QQ：即使默认源是网易云，也不能被抢回（issue #8 的根因）。
{
  stubHost('netease');
  const pulled = await mod.resolvePreferredSourceSong(song, { sourceSwitch: true });
  assert.equal(pulled, null, '手动换源必须跳过默认源优化');
}

// 3) 手动换源播放失败：不得静默换回其它平台。
{
  stubHost('netease');
  const handled = await mod.tryAutoPlaybackFallback(song, { url: '' }, 0, 1, { sourceSwitch: true });
  assert.equal(handled, null, '手动换源失败不得静默自动换源');
}

console.log('js-guards: 3 assertions passed');
