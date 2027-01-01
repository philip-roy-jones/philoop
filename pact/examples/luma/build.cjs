const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const target = path.resolve(__dirname, '../../../target');
const agent = process.env.PHILOOP_AGENT || path.join(target, 'release', 'philoop-agent');
const presets = [
  { id: 'felt', name: 'Soft Felt', params: { tone: 23, strike: 7, decay: 1830, release: 385, width: 78 } },
  { id: 'glass', name: 'Cut Glass', params: { tone: 82, strike: 86, decay: 2380, release: 860, width: 90, level: 61 } },
  { id: 'wood', name: 'Rosewood', params: { tone: 71, strike: 24, decay: 445, release: 100, width: 22, level: 78 } },
];

function build(out) {
  fs.mkdirSync(target, { recursive: true });
  const tmp = fs.mkdtempSync(path.join(target, 'luma-'));
  const wasm = path.join(tmp, 'luma.wasm');
  try {
    execFileSync('clang', [
      '--target=wasm32', '-std=c11', '-O3', '-Wall', '-Wextra', '-Werror',
      '-mbulk-memory', '-nostdlib', '-Wl,--no-entry', '-Wl,--strip-all',
      path.join(__dirname, 'luma.c'), '-o', wasm,
    ]);
    const cmd = { op: 'pact_pack', wasm_file: wasm, editor_dir: path.join(__dirname, 'ui'),
      pact_presets: presets, out: out && path.resolve(out) };
    const reply = JSON.parse(execFileSync(agent, {
      input: JSON.stringify(cmd) + '\n', encoding: 'utf8', maxBuffer: 4 * 1024 * 1024,
    }));
    if (!reply.ok || !reply.has_editor) throw Error(JSON.stringify(reply.error || 'Missing editor'));
    return reply.bundle;
  } finally {
    fs.rmSync(wasm, { force: true });
    fs.rmdirSync(tmp);
  }
}

if (require.main === module) {
  const out = process.argv[2] || path.join(target, 'Luma.pact');
  const plugin = build(out);
  console.log(plugin.manifest.name, plugin.manifest.version, path.resolve(out));
}
module.exports = { build };
