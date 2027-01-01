#!/usr/bin/env node
// 生成 CycloneDX 1.5 JSON 格式的 SBOM（Rust + npm）。
// 用法：node scripts/gen-sbom.mjs [--out-dir <dir>]（默认输出到仓库根目录的 sbom/）
//
// 不依赖额外工具链：Rust 组件来自 `cargo metadata --locked`，npm 组件来自 package-lock.json。
// 只做清单（name / version / license / purl），不参与自动更新，也不上传到任何服务。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const prefix = `--${name}=`;
  const eq = argv.find((item) => item.startsWith(prefix));
  if (eq) return eq.slice(prefix.length);
  const i = argv.indexOf(`--${name}`);
  if (i < 0) return fallback;
  return i + 1 < argv.length && !argv[i + 1].startsWith('--') ? argv[i + 1] : fallback;
};

const outDir = path.resolve(ROOT, arg('out-dir', 'sbom'));
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const version = pkg.version;

function makeComponent(type, name, compVersion, { license, purl } = {}) {
  const component = { type, name, version: compVersion };
  if (license) component.licenses = [{ expression: license }];
  if (purl) {
    component.purl = purl;
    component['bom-ref'] = purl;
  } else {
    component['bom-ref'] = `${type}:${name}@${compVersion}`;
  }
  return component;
}

function baseDocument(components) {
  return {
    bomFormat: 'CycloneDX',
    specVersion: '1.5',
    version: 1,
    metadata: {
      tools: [{ vendor: 'mineradio', name: 'gen-sbom.mjs', version: '1' }],
      component: {
        type: 'application',
        name: pkg.name,
        version,
        'bom-ref': `pkg:npm/${encodeNpmName(pkg.name)}@${version}`,
      },
    },
    components,
  };
}

function encodeNpmName(name) {
  return name.replace(/^@/, '%40');
}

function writeDocument(file, components) {
  const doc = baseDocument(components);
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(path.join(outDir, file), `${JSON.stringify(doc, null, 2)}\n`, 'utf8');
  return components.length;
}

// Rust：cargo metadata 的 packages 是 lockfile 解析出的完整依赖图（含 6 个 workspace crate）。
const metadataRaw = execFileSync('cargo', ['metadata', '--format-version', '1', '--locked'], {
  cwd: ROOT,
  encoding: 'utf8',
  maxBuffer: 256 * 1024 * 1024,
});
const metadata = JSON.parse(metadataRaw);
const rustByRef = new Map();
for (const item of metadata.packages) {
  const purl = `pkg:cargo/${item.name}@${item.version}`;
  if (rustByRef.has(purl)) continue;
  rustByRef.set(purl, makeComponent('library', item.name, item.version, { license: item.license, purl }));
}
const rustComponents = [...rustByRef.values()].sort(
  (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
);

// npm：package-lock.json 的 packages 表里除根项目外的全部已解析包。
const lock = JSON.parse(fs.readFileSync(path.join(ROOT, 'package-lock.json'), 'utf8'));
const npmByRef = new Map();
for (const [key, entry] of Object.entries(lock.packages || {})) {
  if (!key || key === '' || !entry || !entry.version) continue;
  const index = key.lastIndexOf('node_modules/');
  const name = index >= 0 ? key.slice(index + 'node_modules/'.length) : key;
  if (!name || name.startsWith('node_modules/')) continue;
  const purl = `pkg:npm/${encodeNpmName(name)}@${entry.version}`;
  if (npmByRef.has(purl)) continue;
  npmByRef.set(purl, makeComponent('library', name, entry.version, { purl }));
}
const npmComponents = [...npmByRef.values()].sort(
  (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
);

const rustCount = writeDocument('rust.cdx.json', rustComponents);
const npmCount = writeDocument('npm.cdx.json', npmComponents);
console.log(`[sbom] ${version}: rust=${rustCount} components, npm=${npmCount} components -> ${path.relative(ROOT, outDir)}/`);
