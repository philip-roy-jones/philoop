const { spawn } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const assert = require('node:assert/strict');

function pluckedBass() {
  const rate = 48000, frames = 7920;
  const wav = Buffer.alloc(44 + frames * 2);
  wav.write('RIFF');
  wav.writeUInt32LE(wav.length - 8, 4);
  wav.write('WAVEfmt ', 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(rate, 24);
  wav.writeUInt32LE(rate * 2, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write('data', 36);
  wav.writeUInt32LE(frames * 2, 40);
  for (let i = 0; i < frames; i++) {
    const t = i / rate;
    const phase = 2 * Math.PI * (261.625565 * t + .055 * (1 - Math.exp(-420 * t)));
    const body = Math.sin(phase) + .49 * Math.sin(2 * phase) * Math.exp(-12 * t);
    const pick = .24 * Math.sin(3 * phase) + .17 * Math.sin(5.004 * phase);
    const envelope = (1 - Math.exp(-960 * t)) * Math.exp(-22 * t) * Math.min(1, (frames - i) / 840);
    const sample = Math.tanh(.97 * (body + Math.exp(-57 * t) * pick));
    wav.writeInt16LE(Math.round(29500 * envelope * sample), 44 + i * 2);
  }
  return wav;
}

const keys = {}, bass = {};
function notes(part, bar, step, length, velocity, pitches) {
  pitches.forEach((pitch, i) => {
    part['n' + Object.keys(part).length] = {
      tick: (bar * 16 + step) * 240, duration: length * 240,
      pitch, velocity: velocity - (pitches.length - 1 - i) * 6,
    };
  });
}

const bars = [
  { chord: [53, 60, 64, 69], reply: [72, 69, 64], low: [38, 45, 50, 36] },
  { chord: [53, 57, 62, 65], reply: [69, 72, 74], low: [34, 41, 46, 33] },
  { chord: [53, 58, 62, 69], reply: [74, 72, 70], low: [31, 38, 43, 32] },
  { chord: [55, 59, 62, 64], reply: [67, 65, 64], low: [33, 40, 45, 37] },
];
bars.forEach(({ chord, reply, low }, bar) => {
  notes(keys, bar, 0, 4, 93, chord);
  notes(keys, bar, 5, 1.5, 79, [reply[0]]);
  notes(keys, bar, 7, 2.5, 86, [chord[1], reply[1]]);
  notes(keys, bar, 10, 2, 72, bar === 3 ? [55, 61, 65] : chord.slice(0, 3));
  notes(keys, bar, 13, 2, 86, [reply[2]]);
  if (bar === 1) notes(keys, bar, 15, .75, 63, [72]);
  [0, 5, 8, 13].forEach((step, i) => {
    notes(bass, bar, step, [4, 2, 3, 2][i], [108, 84, 98, 73][i], [low[i]]);
  });
});

async function demo(bundle, dir) {
  const agent = process.env.PHILOOP_AGENT || path.resolve(__dirname, '../../../target/release/philoop-agent');
  const proc = spawn(agent, [], { stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = readline.createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
  let token;
  async function send(op, fields = {}) {
    proc.stdin.write(JSON.stringify({ op, token, ...fields }) + '\n');
    const reply = JSON.parse((await lines.next()).value);
    if (reply.error || reply.stopped) throw Error(op + ' ' + JSON.stringify(reply.error || reply.stopped));
    token = reply.token ?? token;
    return reply;
  }
  try {
    assert.ok(fs.existsSync(bundle), 'Supply a Luma.pact file');
    fs.mkdirSync(dir);
    const song = path.join(dir, 'Firefly.phlp');
    await send('new', { path: song, bpm: 108 });
    const source = fs.mkdtempSync(path.join(os.tmpdir(), 'luma-'));
    const file = path.join(source, 'Pocket Bass.wav');
    try {
      fs.writeFileSync(file, pluckedBass(), { flag: 'wx' });
      await send('add_track', { kind: 'instrument', id: 'sampler', file });
    } finally {
      fs.rmSync(file, { force: true });
      fs.rmdirSync(source);
    }
    await send('track', { track: 'sampler', name: 'Pocket Bass', color: '#66d4bc', gain: .44 });
    await send('add_track', { kind: 'instrument', pact_file: bundle, id: 'luma' });
    await send('track', { track: 'luma', color: '#ffb169' });
    await send('add_clip', { track: 'luma', tick: 0, length: 15360, name: 'Firefly', id: 'firefly' });
    await send('clip', { clip: 'firefly', color: '#ffb169' });
    await send('notes', { clip: 'firefly', set: keys });
    await send('notes', { clip: 'firefly', instrument: 'sampler', set: bass });
    const { score, frames } = await send('inspect');
    const { placements, patterns } = score.playlist;
    assert.deepEqual(Object.keys(placements), ['firefly']);
    const pattern = patterns[placements.firefly.pattern];
    assert.equal(Object.keys(pattern.events).length, Object.keys(keys).length);
    assert.equal(Object.keys(pattern.parts.sampler).length, Object.keys(bass).length);
    console.log(song, frames, 'frames, one clip,', Object.keys(keys).length, 'keys,', Object.keys(bass).length, 'bass notes');
  } finally {
    proc.stdin.end();
  }
}

if (process.argv.length !== 4) throw Error('Supply Luma.pact and an unused demo folder');
demo(path.resolve(process.argv[2]), path.resolve(process.argv[3])).catch(e => {
  console.error(e);
  process.exitCode = 1;
});
