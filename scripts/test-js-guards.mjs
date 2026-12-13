// JS 纯逻辑守卫回归：手动换源时不得被「默认音源优化」抢回默认平台（issue #8）。
// Regression guards for the manual source switch: the preferred-source optimisation must not
// pull a manually switched track back to the default platform.
//
// 这组测试不启动浏览器：只从模块源码里切出目标函数，在 vm 沙盒里替换宿主依赖后直接调用。
// These tests do not start a browser: the target functions are sliced out of the module source
// and called in a vm sandbox with their host dependencies replaced by stubs.
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const FALLBACK_JS = path.join(root, 'public', 'js', 'modules', '05-playback', '11-provider-fallback.js');

function sliceFunction(source, name) {
  const pattern = new RegExp('^async function ' + name + '\\([^)]*\\) \\{[\\s\\S]*?^\\}', 'm');
  const match = source.match(pattern);
  if (!match) throw new Error('function not found: ' + name);
  return match[0];
}

function loadGuards() {
  const source = fs.readFileSync(FALLBACK_JS, 'utf8');
  const code = [sliceFunction(source, 'resolvePreferredSourceSong'), sliceFunction(source, 'tryAutoPlaybackFallback')].join('\n');
  const sandbox = { console };
  vm.createContext(sandbox);
  vm.runInContext(code, sandbox, { filename: '11-provider-fallback.guards.js' });
  return sandbox;
}

function stubHost(sandbox, preferred) {
  sandbox.preferredSourceProvider = () => preferred;
  sandbox.preferredSourceProviderReady = () => true;
  sandbox.preferredSourceLookupOrder = () => [preferred, 'qq', 'kugou'];
  sandbox.PREFERRED_SOURCE_BUDGET_MS = 4000;
  sandbox.normalizePlaybackProvider = (key) => (key || '').trim().toLowerCase();
  sandbox.songProviderKey = (song) => (song && (song.provider || song.source)) || '';
  sandbox.searchAlternatePlatformSongWithinBudget = async () => ({ provider: preferred, type: 'song' });
}

const song = { provider: 'qq', type: 'song', name: '测试歌曲' };

// 1) 普通播放：默认源优化仍要生效（否则守卫把功能整个关掉）。
{
  const mod = loadGuards();
  stubHost(mod, 'netease');
  const pulled = await mod.resolvePreferredSourceSong(song, {});
  assert.ok(pulled && pulled.provider === 'netease', '默认源优化在普通播放路径必须保留');
}

// 2) 手动换到 QQ：即使默认源是网易云，也不能被抢回（issue #8 的根因）。
{
  const mod = loadGuards();
  stubHost(mod, 'netease');
  const pulled = await mod.resolvePreferredSourceSong(song, { sourceSwitch: true });
  assert.equal(pulled, null, '手动换源必须跳过默认源优化');
}

// 3) 手动换源播放失败：不得静默换回其它平台。
{
  const mod = loadGuards();
  stubHost(mod, 'netease');
  const handled = await mod.tryAutoPlaybackFallback(song, { url: '' }, 0, 1, { sourceSwitch: true });
  assert.equal(handled, null, '手动换源失败不得静默自动换源');
}

console.log('js-guards: 3 assertions passed');
