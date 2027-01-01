#!/usr/bin/env node
// Release guard. Fail closed: missing token, pending CI, dirty tree, or missing
// assets all stop the command. `publish` additionally requires explicit user
// authorization via MINERADIO_RELEASE_AUTHORIZED=<version>.
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { REQUIRED_WORKFLOWS } from './lib/release-spec.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
// Release assets are local staging files: the workspace root keeps them in
// ../releases (gitignored), while a CI/offline download directory may put them
// in ./releases. Never assume only one layout.
const RELEASE_DIRS = [path.join(ROOT, 'releases'), path.join(ROOT, '..', 'releases')];
const REPO = 'ShaoZhige/Mineradio-paused';
const BRANCH = 'Tauri';
const argv = process.argv.slice(2);
const command = argv[0];
const has = (name) => argv.includes(`--${name}`) || argv.some((item) => item.startsWith(`--${name}=`));
const arg = (name, fallback) => {
  const prefix = `--${name}=`;
  const eq = argv.find((item) => item.startsWith(prefix));
  if (eq) return eq.slice(prefix.length);
  const i = argv.indexOf(`--${name}`);
  if (i < 0) return fallback;
  if (i + 1 >= argv.length || argv[i + 1].startsWith('--')) return fallback;
  return argv[i + 1];
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function run(cmd, args, opts = {}) {
  return execFileSync(cmd, args, { cwd: ROOT, encoding: 'utf8', ...opts }).trim();
}
const git = (...args) => run('git', args);
const pkg = JSON.parse(readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const VERSION = pkg.version;
const TAG = `v${VERSION}`;
const SHA = (arg('sha') || git('rev-parse', 'HEAD')).toLowerCase();

function usage() {
  console.error(
    [
      '用法:',
      '  node scripts/release-guard.mjs check-ci [--sha <sha>] [--branch Tauri] [--wait] [--timeout 1800]',
      '  node scripts/release-guard.mjs preflight [--sha <sha>] [--notes <file>] [--setup <exe>] [--install-dir <dir>]',
      '  node scripts/release-guard.mjs publish [--sha <sha>] [--notes <file>] [--setup <exe>] [--install-dir <dir>]',
      '  (publish 还需环境变量 MINERADIO_RELEASE_AUTHORIZED=<version>；只有用户明确说“发”才可设置)',
    ].join('\n'),
  );
}

function githubToken() {
  if (process.env.GH_TOKEN) return process.env.GH_TOKEN;
  try {
    const token = run('gh', ['auth', 'token']);
    if (token) return token;
  } catch {
    // Fall through to git credential helper.
  }
  try {
    const raw = execFileSync('git', ['credential', 'fill'], {
      cwd: ROOT,
      input: 'protocol=https\nhost=github.com\n\n',
      encoding: 'utf8',
    });
    const password = raw.split(/\r?\n/).find((line) => line.startsWith('password='));
    if (password?.slice('password='.length)) return password.slice('password='.length);
  } catch {
    // Reported below.
  }
  throw new Error('缺少 GitHub token（设置 GH_TOKEN、gh auth login，或配置 git credential）');
}

async function api(pathname, { token, allow404 = false } = {}) {
  const response = await fetch(`https://api.github.com/${pathname}`, {
    headers: {
      Authorization: `Bearer ${token || githubToken()}`,
      Accept: 'application/vnd.github+json',
      'User-Agent': 'mineradio-release-guard',
    },
  });
  if (allow404 && response.status === 404) return null;
  if (!response.ok) throw new Error(`GitHub API ${response.status} ${pathname}`);
  return response.json();
}

function requireSha(value) {
  if (!/^[0-9a-f]{40}$/i.test(value || '')) throw new Error(`无效 commit SHA: ${value}`);
  return value.toLowerCase();
}

function checkOrigin() {
  const origin = git('remote', 'get-url', 'origin').replace(/\.git$/, '');
  const wanted = REPO.toLowerCase();
  const normalized = origin
    .replace(/^git@github\.com:/i, 'github.com/')
    .replace(/^https?:\/\/(?:[^@/]+@)?github\.com\//i, 'github.com/')
    .toLowerCase();
  if (normalized !== `github.com/${wanted}`) {
    throw new Error(`origin 不是 ${REPO}: ${origin}`);
  }
}

async function checkCi({ wait = false, timeout = 1800, interval = 15 } = {}) {
  const sha = requireSha(SHA);
  const token = githubToken();
  const started = Date.now();
  let round = 0;
  for (;;) {
    const data = await api(
      `repos/${REPO}/actions/runs?head_sha=${sha}&branch=${encodeURIComponent(arg('branch', BRANCH))}&per_page=100`,
      { token },
    );
    const runs = (data.workflow_runs || []).filter(
      (run) => run.event === 'push' && String(run.head_sha || '').toLowerCase() === sha,
    );
    const byName = new Map();
    for (const run of runs) {
      const previous = byName.get(run.name);
      const stamp = String(run.created_at || run.run_started_at || '');
      if (!previous || stamp > String(previous.created_at || previous.run_started_at || '')) {
        byName.set(run.name, run);
      }
    }
    const latest = [...byName.values()];
    const missing = REQUIRED_WORKFLOWS.filter((name) => !byName.has(name));
    const bad = latest.filter((run) => run.status !== 'completed' || run.conclusion !== 'success');
    const pending = latest.some((run) => ['queued', 'in_progress', 'waiting', 'requested', 'pending'].includes(run.status));
    if (bad.length || missing.length) {
      const detail = [
        ...missing.map((name) => `缺少必需 workflow: ${name}`),
        ...bad.map((run) => `${run.name}#${run.id} ${run.status}/${run.conclusion ?? '-'} ${run.html_url}`),
      ].join('; ');
      const elapsed = Math.round((Date.now() - started) / 1000);
      if (wait && (pending || missing.length || runs.length === 0) && elapsed < timeout) {
        console.error(`[release-guard] CI 未就绪（${elapsed}s），等待中... ${detail}`);
        await sleep(interval * 1000);
        round += 1;
        if (round > 1000) throw new Error('等待轮次异常');
        continue;
      }
      throw new Error(`CI 未全绿，禁止发布: ${detail}`);
    }
    console.log(
      `[release-guard] CI OK ${sha.slice(0, 12)}: ${latest
        .map((run) => `${run.name}#${run.run_number}(${run.conclusion})`)
        .join(', ')}`,
    );
    return latest.map((run) => ({
      name: run.name,
      id: run.id,
      url: run.html_url,
      conclusion: run.conclusion,
    }));
  }
}

function defaultNotesPath() {
  const candidates = [
    path.join(RELEASE_DIRS[0], `release-body-${TAG}.md`),
    path.join(RELEASE_DIRS[1], `release-body-${TAG}.md`),
    path.join(RELEASE_DIRS[0], `更新日志-${TAG}.md`),
    path.join(RELEASE_DIRS[1], `更新日志-${TAG}.md`),
  ];
  return candidates.find((candidate) => existsSync(candidate)) || candidates[0];
}

function releasePath(name) {
  const candidates = RELEASE_DIRS.map((dir) => path.join(dir, name));
  return candidates.find((candidate) => existsSync(candidate)) || candidates[0];
}

function latestKeys(file) {
  const text = readFileSync(file, 'utf8');
  const out = {};
  for (const line of text.split(/\r?\n/)) {
    if (line.trimStart().startsWith('#') || !line.trim()) continue;
    const match = line.match(/^([A-Za-z0-9_-]+)\s*:\s*(.*?)\s*$/);
    if (match) out[match[1]] = match[2].replace(/^['"]|['"]$/g, '');
  }
  return out;
}

async function preflight(opts = {}) {
  const sha = requireSha(SHA);
  checkOrigin();
  const remoteHead = git('ls-remote', 'origin', `refs/heads/${BRANCH}`).split(/\s+/)[0];
  if (remoteHead !== sha) throw new Error(`origin/${BRANCH}=${remoteHead} 不是目标提交 ${sha}；请先 push 并等 CI`);
  if (git('status', '--porcelain')) throw new Error('工作树不干净');
  if (git('tag', '--list', TAG)) throw new Error(`本地已存在 tag ${TAG}`);
  if (git('ls-remote', '--tags', 'origin', `refs/tags/${TAG}`)) throw new Error(`远端已存在 tag ${TAG}`);

  const notes = path.resolve(ROOT, opts.notes || defaultNotesPath());
  if (!existsSync(notes) || readFileSync(notes, 'utf8').trim().length < 20) {
    throw new Error(`release 正文缺失或为空: ${notes}`);
  }
  const setup = opts.setup ? path.resolve(ROOT, opts.setup) : releasePath(`Mineradio-${VERSION}-Setup.exe`);
  const shaFile = releasePath(`Mineradio-${VERSION}-SHA256SUMS.txt`);
  const verifyArgs = ['scripts/verify-release.mjs', '--installer', setup, '--sha256', shaFile];
  if (opts.installDir) verifyArgs.push('--install-dir', path.resolve(opts.installDir));
  const verified = spawnSync(process.execPath, verifyArgs, { cwd: ROOT, stdio: 'inherit' });
  if (verified.status !== 0) throw new Error(`verify-release 失败 (exit ${verified.status})`);

  const localLatest = releasePath('latest.yml');
  if (!existsSync(localLatest)) throw new Error(`缺少 releases/latest.yml: ${localLatest}`);
  const a = latestKeys(path.join(ROOT, 'docs/update/latest.yml'));
  const b = latestKeys(localLatest);
  for (const key of ['version', 'releaseDate']) {
    if (a[key] !== b[key]) throw new Error(`releases/latest.yml 的 ${key} 与 docs/update/latest.yml 不一致`);
  }

  const token = githubToken();
  const existing = await api(`repos/${REPO}/releases/tags/${encodeURIComponent(TAG)}`, { token, allow404: true });
  if (existing) throw new Error(`远端已存在 ${TAG} 的 Release，禁止覆盖/重传`);
  console.log(`[release-guard] preflight OK ${TAG} @ ${sha.slice(0, 12)}`);
}

async function publish(opts = {}) {
  if (process.env.MINERADIO_RELEASE_AUTHORIZED !== VERSION) {
    throw new Error(
      `拒绝发布：未检测到用户授权。仅当用户明确说“发”后，才可设置 MINERADIO_RELEASE_AUTHORIZED=${VERSION} 并重跑。`,
    );
  }
  const ci = await checkCi();
  await preflight(opts);
  const sha = requireSha(SHA);
  const notes = path.resolve(ROOT, opts.notes || defaultNotesPath());
  const setup = opts.setup ? path.resolve(ROOT, opts.setup) : releasePath(`Mineradio-${VERSION}-Setup.exe`);
  const shaFile = releasePath(`Mineradio-${VERSION}-SHA256SUMS.txt`);
  const latest = releasePath('latest.yml');
  git('tag', '-a', TAG, '-m', `Mineradio ${TAG}`);
  git('push', 'origin', `refs/tags/${TAG}`);
  const token = githubToken();
  const env = { ...process.env, GH_TOKEN: token };
  const created = spawnSync(
    'gh',
    [
      'release', 'create', TAG, setup, shaFile, latest,
      '--repo', REPO, '--title', `Mineradio ${TAG}`, '--notes-file', notes, '--verify-tag',
    ],
    { cwd: ROOT, stdio: 'inherit', env },
  );
  if (created.status !== 0) throw new Error(`gh release create 失败 (exit ${created.status})`);

  const release = await api(`repos/${REPO}/releases/tags/${encodeURIComponent(TAG)}`, { token });
  const names = (release.assets || []).map((asset) => asset.name).sort();
  const wanted = [`Mineradio-${VERSION}-Setup.exe`, `Mineradio-${VERSION}-SHA256SUMS.txt`, 'latest.yml'].sort();
  if (JSON.stringify(names) !== JSON.stringify(wanted)) {
    throw new Error(`Release 资产集合异常: ${names.join(', ')}`);
  }
  const latestRelease = await api(`repos/${REPO}/releases/latest`, { token });
  if (latestRelease.tag_name !== TAG) throw new Error(`latest release 是 ${latestRelease.tag_name}，不是 ${TAG}`);
  console.log(
    `[release-guard] released ${TAG}: ${release.html_url} | CI: ${ci.map((item) => item.url).join(' ')}`,
  );
}

try {
  if (!command || ['-h', '--help', 'help'].includes(command)) {
    usage();
    process.exit(command ? 0 : 2);
  }
  if (command === 'check-ci') {
    await checkCi({
      wait: has('wait'),
      timeout: Number(arg('timeout', 1800)),
      interval: Number(arg('interval', 15)),
    });
  } else if (command === 'preflight') {
    await preflight({ notes: arg('notes'), setup: arg('setup'), installDir: arg('install-dir') });
  } else if (command === 'publish') {
    await publish({ notes: arg('notes'), setup: arg('setup'), installDir: arg('install-dir') });
  } else {
    usage();
    process.exit(2);
  }
} catch (error) {
  console.error(`[release-guard] FAIL ${error.message}`);
  process.exit(1);
}
