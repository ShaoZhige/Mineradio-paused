#!/usr/bin/env node
/**
 * `server/server.js` 的**更新检查 + beatmap 缓存 + 听歌上报**录制器。
 *
 * 三块分别对应三个 Rust 模块与三个 fixture：
 * - 更新：仓库解析、镜像线路、版本比较、release 正文清洗、清单归一、错误分类、latest.yml 解析
 * - beatmap：缓存 payload 压缩、缓存文件名（sha1）
 * - 听歌上报：provider 归一、歌曲 id 提取、资格校验、journal 键与条目裁剪
 *
 * 🔴 不 require `server.js`（顶层第 419 行读凭据会触发 safeStorage 主密钥覆盖），
 * 用 `scripts/lib/extract-source-function.js` 切片。切片函数引用的模块级常量
 * （`APP_VERSION` / `UPDATE_CONFIG` / `UPDATE_FALLBACK_NOTES` /
 * `LISTEN_SYNC_JOURNAL_LIMIT`）由 preamble 补齐，并挂 `__set*` 钩子让每个用例
 * 换一套配置。`readUpdateConfig` / `readUpdateMirrors` 读 `process.env`，
 * 录制时用 `withEnv()` 临时改环境变量，快照本身也进 args（Rust 侧当参数收）。
 *
 * 用法：`node scripts/record-update-misc.js --write` / `--check`。
 */
const path = require('path');
const fs = require('fs');

process.env.TZ = 'UTC';

const ROOT = path.join(__dirname, '..');
const { loadProbe } = require('./lib/extract-source-function');

const FIXTURE_DIR = path.join(ROOT, 'crates', 'mineradio-core', 'tests', 'fixtures');

const FIXED_NOW = 1700000000000;
Date.now = () => FIXED_NOW;

const NAMES = [
  'parseGitHubRepository',
  'readUpdateConfig',
  'parseUpdateMirrorList',
  'readUpdateMirrors',
  'buildMirrorUrl',
  'uniqueDownloadCandidates',
  'normalizeVersion',
  'compareVersions',
  'cleanReleaseLine',
  'releaseNoteLineIsBoilerplate',
  'extractReleaseNotes',
  'releaseNoteSummary',
  'safeExternalUpdateUrl',
  'normalizeUpdateDownloadPages',
  'extractReleaseDownloadPages',
  'normalizeManifestUpdateInfo',
  'localUpdateFallback',
  'classifyUpdateError',
  'yamlScalar',
  'parseLatestYmlUpdateInfo',
  'safeBeatMapCacheFile',
  'compactBeatMapCachePayload',
  'normalizeListenReportProvider',
  'listenReportSongId',
  'validateListenReport',
  'listenSyncAccountKey',
  'listenSyncJournalKey',
];

const SOURCE = path.join(ROOT, 'server', 'server.js');
const SOURCE_TEXT = fs.readFileSync(SOURCE, 'utf8');

/**
 * 从源码里抠出单行 `const NAME = ...;` 原文。
 *
 * `releaseNoteLineIsBoilerplate` / `extractReleaseNotes` 引用了一堆模块级正则常量，
 * 切片器只带函数体，常量得自己补。**从源码抠而不是抄一份**：抄一份等于给回放
 * 加了一份可能过期的副本，源文件改了回放照样绿，那就白测了。
 */
function extractConst(name) {
  const start = SOURCE_TEXT.indexOf(`const ${name} = `);
  if (start < 0) throw new Error(`找不到常量 ${name}`);
  const end = SOURCE_TEXT.indexOf('\n', start);
  if (end < 0) throw new Error(`常量 ${name} 没有换行结尾`);
  const text = SOURCE_TEXT.slice(start, end).trim();
  if (text.includes('\n')) throw new Error(`常量 ${name} 不是单行`);
  return text;
}

const RELEASE_CONSTS = [
  'RELEASE_NOTE_LIMIT',
  'RELEASE_NOTE_MAX_CHARS',
  'RELEASE_NOTE_SUMMARY_CHARS',
  'RELEASE_DOWNLOAD_HEADING',
  'RELEASE_BOILERPLATE_LABEL',
  'RELEASE_ASSET_NAME',
  'RELEASE_TITLE_LINE',
  'RELEASE_CHECKSUM_LINE',
].map(extractConst).join('\n');

const preamble = `
const crypto = require('crypto');
const path = require('path');
const fs = require('fs');
${RELEASE_CONSTS}
let APP_VERSION = '3.3.0';
let UPDATE_CONFIG = {
  provider: 'github',
  owner: 'ShaoZhige',
  repo: 'Mineradio-paused',
  configured: true,
  disabled: false,
  preview: true,
  preferMirrors: true,
  mirrors: [],
  manifest: '',
};
const UPDATE_FALLBACK_NOTES = [
  '本次下载入口已更换，请使用公告中的新网盘链接，并更新旧收藏。',
  '修复音乐接口的登录、账号识别与播放稳定性问题。',
];
const LISTEN_SYNC_JOURNAL_LIMIT = 600;
function ensureBeatMapCacheDir() { return '/probe/beatmaps'; }
Object.assign(module.exports, {
  __setAppVersion: (value) => { APP_VERSION = value; },
  __setUpdateConfig: (value) => { UPDATE_CONFIG = Object.assign({}, UPDATE_CONFIG, value); },
  __sha1: (text) => crypto.createHash('sha1').update(text).digest('hex'),
  __sha256: (text) => crypto.createHash('sha256').update(text).digest('hex'),
});
`;

const probe = loadProbe(SOURCE, NAMES, path.join(ROOT, 'ztest'), preamble);

const ENV_KEYS = [
  'MINERADIO_UPDATE_REPOSITORY',
  'GITHUB_REPOSITORY',
  'MINERADIO_UPDATE_OWNER',
  'MINERADIO_UPDATE_REPO',
  'MINERADIO_UPDATE_MANIFEST',
  'MINERADIO_UPDATE_MANIFEST_URL',
  'MINERADIO_UPDATE_MANIFEST_FILE',
  'MINERADIO_UPDATE_MIRRORS',
  'MINERADIO_UPDATE_MIRROR',
];

function withEnv(env, fn) {
  const saved = {};
  ENV_KEYS.forEach((key) => {
    saved[key] = process.env[key];
    delete process.env[key];
  });
  Object.entries(env || {}).forEach(([key, value]) => {
    process.env[key] = String(value);
  });
  try {
    return fn();
  } finally {
    ENV_KEYS.forEach((key) => {
      if (saved[key] === undefined) delete process.env[key];
      else process.env[key] = saved[key];
    });
  }
}

const updateCases = [];
const beatmapCases = [];
const listenCases = [];

function record(list, kind, note, args, invoke) {
  list.push({ kind, note, args, expected: invoke() });
}

// ================================================================ 仓库解析
[
  ['owner/repo', 'ShaoZhige/Mineradio-paused'],
  ['带 .git', 'ShaoZhige/Mineradio-paused.git'],
  ['https 形式', 'https://github.com/ShaoZhige/Mineradio-paused'],
  ['https 带 .git', 'https://github.com/ShaoZhige/Mineradio-paused.git'],
  ['git+ssh 形式', 'git+ssh://git@github.com/ShaoZhige/Mineradio-paused.git'],
  ['ssh 冒号形式', 'git@github.com:ShaoZhige/Mineradio-paused.git'],
  ['带 fragment', 'https://github.com/a/b#readme'],
  ['带 query', 'https://github.com/a/b?tab=1'],
  ['带路径尾巴', 'https://github.com/a/b/tree/main'],
  ['三段路径不匹配', 'a/b/c'],
  ['空串', ''],
  ['null', null],
  ['怪字符串', 'not a repo'],
  ['大写域名', 'https://GitHub.com/a/b'],
].forEach(([note, input]) => {
  record(updateCases, 'parse-repo', note, [input], () => probe.parseGitHubRepository(input));
});

// ================================================================ readUpdateConfig
const configInputs = [
  ['无 pkg', null, {}],
  ['空 pkg', {}, {}],
  ['mineradio.update 全空', { mineradio: { update: {} } }, {}],
  ['disabled: true', { mineradio: { update: { disabled: true } } }, {}],
  ['provider: none', { mineradio: { update: { provider: 'none' } } }, {}],
  ['repository 字段', { mineradio: { update: { repository: 'a/b' } } }, {}],
  ['github 字段', { mineradio: { update: { github: 'c/d' } } }, {}],
  ['pkg.repository.url', { repository: { url: 'https://github.com/e/f.git' } }, {}],
  ['pkg.repository 字符串', { repository: 'g/h' }, {}],
  ['owner/repo 分写', { mineradio: { update: { owner: 'i', repo: 'j' } } }, {}],
  ['preview: false', { mineradio: { update: { owner: 'a', repo: 'b', preview: false } } }, {}],
  ['preferMirrors: false', { mineradio: { update: { owner: 'a', repo: 'b', preferMirrors: false } } }, {}],
  ['mirrors 数组', { mineradio: { update: { owner: 'a', repo: 'b', mirrors: ['https://m1/', 'http://m2/'] } } }, {}],
  ['downloadMirrors 兜底', { mineradio: { update: { owner: 'a', repo: 'b', downloadMirrors: 'https://m3/' } } }, {}],
  ['env 仓库优先', { mineradio: { update: { owner: 'a', repo: 'b' } } }, { MINERADIO_UPDATE_REPOSITORY: 'x/y' }],
  ['GITHUB_REPOSITORY 兜底', {}, { GITHUB_REPOSITORY: 'z/w' }],
  ['env owner 覆盖', { mineradio: { update: { owner: 'a', repo: 'b' } } }, { MINERADIO_UPDATE_OWNER: 'envOwner' }],
  ['env mirror 覆盖', { mineradio: { update: { owner: 'a', repo: 'b', mirrors: ['https://pkg/'] } } }, { MINERADIO_UPDATE_MIRRORS: 'https://env/' }],
  ['env manifest', { mineradio: { update: { owner: 'a', repo: 'b' } } }, { MINERADIO_UPDATE_MANIFEST: 'https://x/m.json' }],
  ['manifest file 兜底', {}, { MINERADIO_UPDATE_MANIFEST_FILE: '/tmp/m.json' }],
];

configInputs.forEach(([note, pkg, env]) => {
  const result = withEnv(env, () => probe.readUpdateConfig(pkg));
  record(updateCases, 'read-update-config', note, [pkg, env], () => result);
});

// ================================================================ mirrors
[
  ['数组', ['https://a/', 'https://b/']],
  ['字符串换行', 'https://a/\nhttps://b/'],
  ['逗号分号', 'https://a/,https://b/;https://c/'],
  ['对象', { a: 1 }],
  ['null', null],
  ['数字', 5],
].forEach(([note, input]) => {
  record(updateCases, 'parse-mirror-list', note, [input], () => probe.parseUpdateMirrorList(input));
});

const mirrorScenarios = [
  ['空配置', {}, {}],
  ['过滤非 http', { mirrors: ['ftp://x/', 'https://ok/', 'not-a-url'] }, {}],
  ['去重并去尾斜杠', { mirrors: ['https://A/', 'https://a', 'https://a//'] }, {}],
  ['超过 6 条截断', { mirrors: Array.from({ length: 9 }, (_, i) => `https://m${i}/`) }, {}],
  ['env 覆盖', { mirrors: ['https://pkg/'] }, { MINERADIO_UPDATE_MIRRORS: 'https://env/' }],
  ['env 单数键', {}, { MINERADIO_UPDATE_MIRROR: 'https://single/' }],
];

mirrorScenarios.forEach(([note, local, env]) => {
  const result = withEnv(env, () => probe.readUpdateMirrors(local));
  record(updateCases, 'read-mirrors', note, [local, env], () => result);
});

[
  ['占位符 encodedUrl', 'https://github.com/a/b.exe', 'https://m/{encodedUrl}'],
  ['占位符 url', 'https://github.com/a b/c.exe', 'https://m/{url}'],
  ['无占位符拼接', 'https://github.com/a/c.exe', 'https://m/'],
  ['无占位符补斜杠', 'https://github.com/a/c.exe', 'https://m'],
  ['多尾斜杠压成一个', 'https://github.com/a/c.exe', 'https://m///'],
  ['原串非法', 'ftp://x/', 'https://m/'],
  ['镜像非法', 'https://github.com/a', 'ftp://m/'],
  ['空', '', ''],
].forEach(([note, source, mirror]) => {
  record(updateCases, 'build-mirror-url', note, [source, mirror], () => probe.buildMirrorUrl(source, mirror));
});

const candidateScenarios = [
  ['无镜像', ['https://github.com/a/b.exe'], [], true, true],
  ['两条线路', ['https://github.com/a/b.exe'], ['https://m1/', 'https://m2/'], true, true],
  ['优先直连', ['https://github.com/a/b.exe'], ['https://m1/'], true, false],
  ['关闭镜像', ['https://github.com/a/b.exe'], ['https://m1/'], false, true],
  ['过滤非法 url', ['ftp://x', 'https://ok/x'], [], true, true],
  ['去重', ['https://a/x', 'https://A/x'], [], true, true],
  ['数组包单个', ['https://a/x'], [], true, true],
  ['空数组', [], ['https://m/'], true, true],
];

candidateScenarios.forEach(([note, urls, mirrors, useMirrors, preferMirrors]) => {
  // `uniqueDownloadCandidates` 读的是模块级 `UPDATE_CONFIG`，每个用例换一套再跑。
  record(updateCases, 'unique-download-candidates', note, [urls, useMirrors, mirrors, preferMirrors], () => {
    probe.__setUpdateConfig({ mirrors, preferMirrors });
    return probe.uniqueDownloadCandidates(urls, { useMirrors });
  });
});

// ================================================================ 版本
[
  'v1.2.3', '1.2.3', '1.2', '1', '', null, 'v3.3.0-beta.1', '1.2.3+build.5',
  '  2.0.0  ', 'V4.5.6', '  v  1.0 ', '1.2.3-rc.1', 'abc',
].forEach((input) => {
  record(updateCases, 'normalize-version', String(input), [input], () => probe.normalizeVersion(input));
});

[
  ['相等', '1.2.3', '1.2.3'],
  ['大版本', '2.0.0', '1.9.9'],
  ['小版本', '1.2.3', '1.2.4'],
  ['补零', '1.2', '1.2.0'],
  ['v 前缀', 'v2.0.0', '1.0.0'],
  ['预发布', '3.3.0', '3.3.0-beta.1'],
  ['一位数', '1', '1.0.0'],
  ['空 vs 有值', '', '1.0.0'],
  ['null vs 有值', null, '0.0.0'],
  ['非法段', '1.x.3', '1.0.3'],
  ['四段', '1.2.3.4', '1.2.3'],
].forEach(([note, left, right]) => {
  record(updateCases, 'compare-versions', note, [left, right], () => probe.compareVersions(left, right));
});

// ================================================================ release 正文
[
  ['## 标题', '## 新增'],
  ['- 列表', '- 修了个 bug'],
  ['* 列表', '* 星号条目'],
  ['1. 编号', '1. 第一条'],
  ['2) 编号', '2) 第二条'],
  ['加粗', '**粗体条目**'],
  ['反引号', '`code` 条目'],
  ['混合', '### **- 1. `x` 混在一起**'],
  ['空', ''],
  ['null', null],
  ['只有空白', '   '],
].forEach(([note, input]) => {
  record(updateCases, 'clean-release-line', note, [input], () => probe.cleanReleaseLine(input));
});

[
  ['普通条目', '修复了播放崩溃'],
  ['what\'s changed', "What's Changed"],
  ['更新日志', '更新日志'],
  ['版本标题行', 'Mineradio v3.3.0'],
  ['含 url', '见 https://example.com/x'],
  ['下载标签行', '下载：https://x'],
  ['下载裸行', '下载'],
  ['网盘行', '网盘：https://x'],
  ['夸克盘', '夸克盘：https://x'],
  ['百度网盘', '百度网盘：https://x'],
  ['蓝奏云', '蓝奏云：https://x'],
  ['完整安装包', '完整安装包：Mineradio-3.3.0-Setup.exe'],
  ['安装包前缀但不是引导行', '安装包体积从 107MB 降到 97MB'],
  ['SHA-256 校验文件', 'SHA-256 校验文件：SHA256SUMS.txt'],
  ['校验和', '校验和：abc'],
  ['资源名', 'Mineradio-3.3.0-Setup.exe'],
  ['SHA256SUMS 资源', 'Mineradio-3.3.0-SHA256SUMS.txt'],
  ['校验和行', 'a'.repeat(64) + '  Mineradio-3.3.0-Setup.exe'],
  ['短十六进制不算', 'abc123 文件名'],
  ['空', ''],
  ['null', null],
].forEach(([note, input]) => {
  record(updateCases, 'release-line-boilerplate', note, [input], () => probe.releaseNoteLineIsBoilerplate(input));
});

const releaseBodies = [
  ['标准正文', `## 更新内容\n\n- 新增 A\n- 修复 B\n\n## 下载\n\n- 完整安装包：Mineradio-3.3.0-Setup.exe`],
  ['下载小节后有普通行（必须截断）', `- 甲\n\n## 下载\n\n- 完整安装包：x\n- 这条在下载小节之后但不是样板`],
  ['下载小节标题带层级', `- 甲\n\n### 下载地址\n\n- 乙`],
  ['无下载小节', '- 新增 A\n- 修复 B'],
  ['含 html 注释', '- 新增 A\n<!-- 隐藏注释 -->\n- 修复 B'],
  ['超长行被丢', `- ${'长'.repeat(400)}`],
  ['恰好 320 字', `- ${'字'.repeat(318)}`],
  ['超 30 条截断', Array.from({ length: 40 }, (_, i) => `- 第 ${i} 条`).join('\n')],
  ['CRLF', '- 新增 A\r\n- 修复 B'],
  ['全空行', '\n\n\n'],
  ['空', ''],
  ['null', null],
  ['标题与列表混排', '## v3.3.0\n\n### 新增\n\n- 甲\n- 乙'],
];

releaseBodies.forEach(([note, body]) => {
  record(updateCases, 'extract-release-notes', note, [body], () => probe.extractReleaseNotes(body));
  record(updateCases, 'release-note-summary', note, [body], () => (
    probe.releaseNoteSummary(probe.extractReleaseNotes(body))
  ));
});

[
  ['短句', ['修了个 bug']],
  ['空表', []],
  ['首项空串', ['', 'x']],
  ['超 96 字', ['字'.repeat(120)]],
  ['恰好 96 字', ['字'.repeat(96)]],
  ['97 字', ['字'.repeat(97)]],
  ['全空', ['', '']],
  ['null', null],
].forEach(([note, notes]) => {
  record(updateCases, 'release-note-summary-only', note, [notes], () => probe.releaseNoteSummary(notes));
});

// ================================================================ URL 与下载页
[
  ['https', 'https://example.com/a'],
  ['http 被拒', 'http://example.com/a'],
  ['ftp 被拒', 'ftp://example.com/a'],
  ['host 大写归一', 'HTTPS://Example.COM/A'],
  ['带空格 trim', '  https://example.com/a  '],
  ['带 query', 'https://example.com/a?b=1#c'],
  ['超 2048', 'https://x/' + 'a'.repeat(2048)],
  ['非法', 'not a url'],
  ['空', ''],
  ['null', null],
  ['javascript 伪协议', 'javascript:alert(1)'],
  ['相对路径', '/a/b'],
  ['端口', 'https://example.com:443/a'],
  ['非默认端口', 'https://example.com:8443/a'],
  ['dot 段', 'https://example.com/a/../b'],
  ['中文路径', 'https://example.com/中文'],
].forEach(([note, input]) => {
  record(updateCases, 'safe-external-url', note, [input], () => probe.safeExternalUpdateUrl(input));
});

const pageInputs = [
  ['对象数组', [{ label: '线路 A', url: 'https://a/x' }, { label: '线路 B', url: 'https://b/x' }], '网盘下载'],
  ['字符串数组', ['https://a/x', 'https://b/x'], '网盘下载'],
  ['单个字符串', 'https://a/x', '网盘下载'],
  ['href 字段', [{ href: 'https://a/x' }], '网盘下载'],
  ['downloadPageUrl 字段', [{ downloadPageUrl: 'https://a/x' }], null],
  ['externalUrl 字段', [{ externalUrl: 'https://a/x' }], null],
  ['无 label 用兜底', [{ url: 'https://a/x' }], '兜底名'],
  ['label 含尖括号', [{ url: 'https://a/x', label: '<a|b>' }], null],
  ['label 超 24 截断', [{ url: 'https://a/x', label: '长'.repeat(40) }], null],
  ['带密码', [{ url: 'https://a/x', label: '蓝奏云', password: '9izq' }], null],
  ['密码含空白', [{ url: 'https://a/x', password: ' a b ' }], null],
  ['密码超 24', [{ url: 'https://a/x', password: 'p'.repeat(30) }], null],
  ['重复 url 去重', [{ url: 'https://a/x' }, { url: 'https://a/x' }], null],
  ['非 https 被丢', [{ url: 'http://a/x' }, { url: 'https://ok/x' }], null],
  ['超过 6 条截断', Array.from({ length: 9 }, (_, i) => ({ url: `https://a/${i}` })), null],
  ['空数组', [], null],
  ['null', null, null],
];

pageInputs.forEach(([note, values, fallback]) => {
  record(updateCases, 'normalize-download-pages', note, [values, fallback], () => (
    probe.normalizeUpdateDownloadPages(values, fallback)
  ));
});

const downloadBodies = [
  ['隐藏标记带 label', '<!-- mineradio-download-page: 蓝奏云 | https://a/x -->'],
  ['隐藏标记无 label', '<!--mineradio-download-page:https://a/x-->'],
  ['两个隐藏标记', '<!-- mineradio-download-page: A | https://a/x -->\n<!-- mineradio-download-page: B | https://b/y -->'],
  ['可见标记', '- 夸克盘：https://a/x\n- 百度网盘：https://b/y'],
  ['可见标记带 md 链接', '- 网盘：[点我](https://a/x)'],
  ['密码标记匹配', '<!-- mineradio-download-page: 蓝奏云 | https://a/x -->\n<!-- mineradio-download-password: 蓝奏云 | 9izq -->'],
  ['密码标记不匹配', '<!-- mineradio-download-page: 夸克盘 | https://a/x -->\n<!-- mineradio-download-password: 蓝奏云 | 9izq -->'],
  ['密码标记包含关系', '<!-- mineradio-download-page: 蓝奏云盘 | https://a/x -->\n<!-- mineradio-download-password: 蓝奏 | 9izq -->'],
  ['旧版密码兜底', '- 蓝奏云：https://a/x\n密码：9izq'],
  ['旧版密码无冒号', '- 蓝奏云：https://a/x\n密码 9izq'],
  ['无蓝奏不猜密码', '- 夸克盘：https://a/x\n密码：9izq'],
  ['空', ''],
  ['null', null],
];

downloadBodies.forEach(([note, body]) => {
  record(updateCases, 'extract-download-pages', note, [body], () => probe.extractReleaseDownloadPages(body));
});

// ================================================================ 清单归一
const manifestInputs = [
  ['标准', {
    latestVersion: '3.4.0',
    release: {
      tagName: 'v3.4.0',
      name: 'Mineradio v3.4.0',
      publishedAt: '2026-01-01T00:00:00Z',
      htmlUrl: 'https://github.com/a/b/releases/tag/v3.4.0',
      body: '- 新增 A\n- 修复 B',
      downloadPages: [{ label: '网盘', url: 'https://pan/x' }],
    },
  }],
  ['无 release', { latestVersion: '3.4.0' }],
  ['空', {}],
  ['null', null],
  ['data.version 兜底', { version: 'v3.5.0' }],
  ['release.version 兜底', { release: { version: '3.6.0' } }],
  ['notes 数组优先', { latestVersion: '3.4.0', release: { notes: ['甲', '乙', ""] } }],
  ['notes 全是样板', { latestVersion: '3.4.0', release: { notes: ['下载：https://x'] } }],
  ['updateAvailable 显式 false', { latestVersion: '9.9.9', updateAvailable: false }],
  ['updateAvailable 显式 true', { latestVersion: '1.0.0', updateAvailable: true }],
  ['legacy downloadPageUrl', { latestVersion: '3.4.0', release: { downloadPageUrl: 'https://pan/legacy' } }],
  ['无显式页但有 htmlUrl', { latestVersion: '3.4.0', release: { htmlUrl: 'https://github.com/a/b' } }],
  ['summary 自带', { latestVersion: '3.4.0', release: { summary: '自定义摘要' } }],
];

manifestInputs.forEach(([note, data]) => {
  record(updateCases, 'normalize-manifest', note, [data], () => probe.normalizeManifestUpdateInfo(data));
});

[
  ['默认', null, undefined],
  ['configured', '出错了', { configured: true }],
  ['configured false', '出错了', { configured: false }],
  ['空 reason', '', {}],
].forEach(([note, reason, opts]) => {
  record(updateCases, 'local-update-fallback', note, [reason, opts || {}], () => (
    probe.localUpdateFallback(reason, opts)
  ));
});

// ================================================================ 错误分类
const errorInputs = [
  ['hash', { code: 'UPDATE_HASH_MISMATCH', message: 'digest mismatch' }],
  ['size', { message: 'content length mismatch' }],
  ['timeout', { code: 'ETIMEDOUT' }],
  ['abort', { message: 'AbortError: aborted' }],
  ['dns', { code: 'ENOTFOUND' }],
  ['eai_again', { message: 'EAI_AGAIN' }],
  ['fetch failed', { message: 'fetch failed' }],
  ['econnreset', { code: 'ECONNRESET' }],
  ['network', { message: 'network error' }],
  ['HTTP_403', { message: 'HTTP 403' }],
  ['HTTP 404', { message: 'HTTP 404' }],
  ['HTTP 500', { message: 'HTTP 500' }],
  ['HTTP 503', { message: 'HTTP 503' }],
  ['HTTP 302', { message: 'HTTP 302' }],
  ['裸 418', { message: 'got 418 from server' }],
  ['未知', { message: 'something odd happened' }],
  ['空对象', {}],
  ['仅 code', { code: 'WEIRD_CODE' }],
  ['字符串 err', 'plain string'],
  ['null', null],
  ['hash 优先于 size', { code: 'CHECKSUM', message: 'content length' }],
];

errorInputs.forEach(([note, input]) => {
  record(updateCases, 'classify-update-error', note, [input], () => probe.classifyUpdateError(input));
});

// ================================================================ yaml / latest.yml
const yamlInputs = [
  ['简单', 'version: 3.3.0\nreleaseDate: 2026-01-01', 'version'],
  ['带引号', 'version: "3.3.0"', 'version'],
  ['单引号', "version: '3.3.0'", 'version'],
  ['缩进', '  version: 3.3.0', 'version'],
  ['键不存在', 'other: 1', 'version'],
  ['空', '', 'version'],
  ['null', null, 'version'],
  ['键含正则元字符', 'a.b: 1', 'a.b'],
  ['重复键取第一个', 'version: 1\nversion: 2', 'version'],
  ['键含点且文本用别的字符', 'axb: 1', 'a.b'],
  ['键含括号', 'a(b): 1', 'a(b)'],
  ['值带尾随空格', 'version: 3.3.0   ', 'version'],
];

yamlInputs.forEach(([note, text, key]) => {
  record(updateCases, 'yaml-scalar', note, [text, key], () => probe.yamlScalar(text, key));
});

[
  ['新版本', 'version: 3.4.0\nreleaseDate: 2026-01-01T00:00:00Z'],
  ['同版本', 'version: 3.3.0'],
  ['旧版本', 'version: 3.2.0'],
  ['无 version', 'releaseDate: 2026-01-01'],
  ['空', ''],
  ['null', null],
].forEach(([note, text]) => {
  record(updateCases, 'parse-latest-yml', note, [text, 'GitHub 500'], () => (
    probe.parseLatestYmlUpdateInfo(text, 'GitHub 500')
  ));
});

// ================================================================ beatmap
const beatmapKeys = [
  ['普通', 'netease:123456'],
  ['含斜杠与冒号', 'qq:/a/b:c'],
  ['含中文', '网易云:晴天'],
  ['大写字母保留', 'Netease:ABC'],
  ['点划下划线混合', 'a.b-c_D.1'],
  ['含空格', 'a b c'],
  ['超长 241', 'k'.repeat(241)],
  ['恰好 240', 'k'.repeat(240)],
  ['全是符号', '!!!@@@###'],
  ['单个点', '.'],
  ['前导下划线', '___x___'],
  ['空', ''],
  ['空白', '   '],
  ['null', null],
];

beatmapKeys.forEach(([note, key]) => {
  record(beatmapCases, 'beatmap-file-name', note, [key], () => {
    const file = probe.safeBeatMapCacheFile(key);
    return file ? path.basename(file) : null;
  });
});

const beatmapBodies = [
  ['完整', { key: 'k1', map: { notes: [] }, provider: 'netease', title: '晴天', artist: '周杰伦', mode: 'mr' }],
  ['缺 key', { map: { notes: [] } }],
  ['缺 map', { key: 'k2' }],
  ['map 非对象', { key: 'k3', map: 'x' }],
  ['超长字段截断', { key: 'k4', map: {}, provider: 'p'.repeat(40), title: 't'.repeat(200), artist: 'a'.repeat(200), mode: 'm'.repeat(40) }],
  ['有 map 但缺 mode', { key: 'k5', map: {} }],
  ['map 是数组', { key: 'k6', map: [] }],
  ['空', {}],
  ['null', null],
];

beatmapBodies.forEach(([note, body]) => {
  record(beatmapCases, 'compact-beatmap-payload', note, [body], () => probe.compactBeatMapCachePayload(body));
});

// ================================================================ 听歌上报
[
  'netease', 'cloud', 'song', 'qq', 'kugou', 'qishui', 'spotify',
  'NETEASE', '  qq  ', 'unknown', '', null, 5,
].forEach((input) => {
  record(listenCases, 'normalize-provider', String(input), [input], () => probe.normalizeListenReportProvider(input));
});

const reportSongs = [
  ['netease', { id: 123 }],
  ['netease', { providerSongId: 'p1' }],
  ['netease', {}, null],
  ['qq', { qqId: 'q1', mid: 'm1' }],
  ['qq', { mid: 'm1' }],
  ['qq', { mediaMid: 'mm' }],
  ['qq', { id: 9 }],
  ['kugou', { hash: 'h1' }],
  ['kugou', { mixSongId: 'x' }],
  ['kugou', { providerSongId: 'y' }],
  ['qishui', { trackId: 't1' }],
  ['spotify', { spotifyId: 'spotify:track:abc' }],
  ['spotify', { id: 'spotify:track:def' }],
  ['spotify', { id: 'plain' }],
  ['netease', 'not an object'],
  ['netease', null],
];

reportSongs.forEach(([provider, song]) => {
  record(listenCases, 'report-song-id', `${provider}`, [provider, song], () => (
    probe.listenReportSongId(provider, song)
  ));
});

const reportBodies = [
  ['正常', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 40000, durationMs: 200000 }],
  ['短歌 80% 门槛', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 24000, durationMs: 20000 }],
  ['短歌未达 80%', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 15000, durationMs: 20000 }],
  ['长歌 50% 门槛', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 20000, durationMs: 100000 }],
  ['长歌封顶 30s', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 30000, durationMs: 600000 }],
  ['无 duration 用 30s', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 30000 }],
  ['sessionId 太短', { provider: 'netease', song: { id: 1 }, sessionId: 'short', listenMs: 40000 }],
  ['歌曲是 local', { provider: 'netease', song: { id: 1, type: 'local' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['歌曲是 podcast', { provider: 'netease', song: { id: 1, type: 'podcast' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['来源是 podcast', { provider: 'netease', song: { id: 1, source: 'podcast' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['试听片段', { provider: 'netease', song: { id: 1, trial: true }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['provider 从 song 取', { song: { id: 1, provider: 'qq' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['provider 从 source 取', { song: { id: 1, source: 'kugou' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['provider 从 sourceKey 取', { song: { id: 1, sourceKey: 'qishui' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['provider 从 type 取', { song: { id: 1, type: 'spotify' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['provider 从 resolvedPlaybackProvider 取', { song: { id: 1, resolvedPlaybackProvider: 'qq' }, sessionId: 'session-1234567', listenMs: 40000 }],
  ['listenMs 小于 5s', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 3000 }],
  ['listenMs 无', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567' }],
  ['listenMs 超上限', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 999999999 }],
  ['listenMs 被 duration 夹住', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 500000, durationMs: 200000 }],
  ['listenMs 负数', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: -100 }],
  ['listenMs 小数', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 40000.7 }],
  ['listenMs 字符串', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: '40000' }],
  ['listenMs 非数字', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 'abc' }],
  ['song 非对象', { provider: 'netease', song: 'x', sessionId: 'session-1234567', listenMs: 40000 }],
  ['context 保留', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 40000, context: { a: 1 } }],
  ['context 非对象', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 40000, context: 'x' }],
  ['sessionId 超 160', { provider: 'netease', song: { id: 1 }, sessionId: 's'.repeat(200), listenMs: 40000 }],
  ['sessionId 恰好 8 字符', { provider: 'netease', song: { id: 1 }, sessionId: '12345678', listenMs: 40000 }],
  ['duration 恰好 30000', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 24000, durationMs: 30000 }],
  ['duration 30001 走长歌档', { provider: 'netease', song: { id: 1 }, sessionId: 'session-1234567', listenMs: 16000, durationMs: 30001 }],
  ['空 body', {}],
  ['null', null],
];

reportBodies.forEach(([note, body]) => {
  record(listenCases, 'validate-report', note, [body], () => probe.validateListenReport(body));
});

[
  ['netease', 'cookie-abc'],
  ['qq', 'uin=1;key=2'],
  ['空凭据', ''],
  ['null 凭据', null],
  ['emoji 凭据', '🍎'],
].forEach(([provider, credential]) => {
  record(listenCases, 'journal-account-key', `${provider}`, [provider, credential], () => (
    probe.listenSyncAccountKey(provider, credential)
  ));
  record(listenCases, 'journal-key', `${provider}`, [provider, credential, 'session-1'], () => (
    probe.listenSyncJournalKey(provider, credential, 'session-1')
  ));
});

// ================================================================ 落盘
function writeFixture(name, list) {
  const file = path.join(FIXTURE_DIR, name);
  const lines = list.map((item) => JSON.stringify(item));
  if (process.argv.includes('--check')) {
    const existing = (() => {
      try {
        return fs.readFileSync(file, 'utf8');
      } catch (error) {
        return '';
      }
    })().split('\n').filter(Boolean);
    if (existing.length !== lines.length) {
      console.error(`${name} 条数不一致：现有 ${existing.length}，应为 ${lines.length}`);
      process.exit(1);
    }
    for (let index = 0; index < lines.length; index += 1) {
      if (existing[index] !== lines[index]) {
        console.error(`${name} 第 ${index + 1} 条不一致：\n  现有 ${existing[index]}\n  应为 ${lines[index]}`);
        process.exit(1);
      }
    }
    console.log(`${name} 一致（${lines.length} 条）`);
    return;
  }
  fs.writeFileSync(file, `${lines.join('\n')}\n`, 'utf8');
  console.log(`${name} 已写入（${lines.length} 条）`);
}

writeFixture('update-check-cases.jsonl', updateCases);
writeFixture('beatmap-cache-cases.jsonl', beatmapCases);
writeFixture('listen-report-cases.jsonl', listenCases);
