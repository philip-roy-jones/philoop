const assert = require('node:assert/strict');
const test = require('node:test');
const { build } = require('./build.cjs');

const plugin = build();
const core = new WebAssembly.Module(Buffer.from(plugin.wasm_b64, 'base64'));

function synth(rate = 48000) {
  const { exports: dsp } = new WebAssembly.Instance(core, {
    pact_math: { sin_f32: Math.sin, exp2_f32: x => 2 ** x },
  });
  assert.equal(dsp.pact_init(rate, 4096, 0, 2), 0);
  const ptr = dsp.pact_io_base();
  dsp.memory.grow(1);
  const buffer = dsp.memory.buffer;
  function play(frames, events = [], block = 256) {
    const left = new Float32Array(frames), right = new Float32Array(frames);
    let index = 0;
    for (let start = 0; start < frames; start += block) {
      const n = Math.min(block, frames - start);
      let count = 0;
      while (index < events.length && events[index][0] < start + n) {
        const [frame, kind, key, id, value = 0] = events[index++];
        const view = new DataView(buffer, ptr + count++ * 24, 24);
        view.setUint32(0, frame - start, true);
        view.setUint32(4, kind, true);
        view.setUint32(8, key, true);
        view.setInt32(12, id, true);
        view.setFloat64(16, value, true);
      }
      const audio = ptr + count * 24;
      assert.equal(dsp.pact_process(0, audio, n, ptr, count), 0);
      left.set(new Float32Array(buffer, audio, n), start);
      right.set(new Float32Array(buffer, audio + 4 * n, n), start);
    }
    return { left, right };
  }
  return { dsp, play };
}

const peak = samples => samples.reduce((p, x) => Math.max(p, Math.abs(x)), 0);

test('chord, bend, automation and note release are independent of block boundaries', () => {
  const { dsp, play } = synth();
  const events = [[57, 1, 60, 1, .8], [57, 1, 64, 2, .6], [128, 1, 67, 3, .7],
    [511, 4, 0, 0, 20], [999, 6, 0, 0, .6], [1536, 2, 60, 1],
    [1800, 3, 64, 2], [2501, 2, 67, 3]];
  const a = play(20000, events, 128);
  assert.equal(peak(a.left.subarray(0, 57)), 0);
  assert.ok(peak(a.left) > .1 && peak(a.left) < 1);
  assert.ok(peak(a.left.subarray(18500)) < .0001);
  assert.notDeepEqual(a.left, a.right);
  assert.equal(dsp.pact_get_param(0), 20);
  dsp.pact_set_param(0, 58);
  dsp.pact_reset();
  assert.deepEqual(play(20000, events, 371), a);
});

test('separate note IDs on the same key can release independently', () => {
  const { play } = synth();
  const a = play(5200, [[0, 1, 69, 21, .8], [400, 1, 69, 22, .6],
    [960, 3, 69, 21], [3200, 3, 69, 22]]);
  assert.ok(peak(a.left.subarray(2400, 3200)) > .05);
  assert.equal(peak(a.left.subarray(4900)), 0);
});

test('real controls have the declared defaults, limits and audible results', () => {
  for (const p of plugin.manifest.params) {
    const { dsp, play } = synth(44100);
    assert.equal(dsp.pact_get_param(p.id), p.default);
    const render = value => {
      dsp.pact_set_param(p.id, value);
      dsp.pact_reset();
      return play(18000, [[0, 1, 69, 1, 1], [9600, 2, 69, 1]]);
    };
    const a = render(p.min - 1);
    assert.equal(dsp.pact_get_param(p.id), p.min);
    const b = render(p.max + 1);
    assert.equal(dsp.pact_get_param(p.id), p.max);
    assert.ok(peak(a.left.map((x, i) => x - b.left[i])) > .001, p.key);
    if (p.key === 'width') assert.deepEqual(a.left, a.right);
    if (p.key === 'level') assert.equal(peak(a.left), 0);
  }
});
