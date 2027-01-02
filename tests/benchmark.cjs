'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { command, compare, confirmationSamples, deviceSamples, laneSamples, load, measurements, ms, summarize } = require('../tools/benchmark.cjs');

test('release runs use the worktree wrapper and fixed commands on both platforms', () => {
    const { argv, env } = command('confirm', 'baseline', true);
    assert.equal(argv[0], 'powershell.exe');
    assert.equal(argv.at(-2), '.\\tools\\run.ps1');
    assert.match(argv.at(-1), /confirmation::desktop_edit_confirmation .* < target\/baseline_confirm.in > target\/baseline_confirm.log 2>&1$/);
    assert.equal(env.PHILOOP_PAIRED_EDITS, '1');
    assert.match(command('large', 'test', false).argv.at(-1), /tests::project_latency::large_project_round_trip -- /);
    const soak = command('soak', 'run2', false);
    assert.deepEqual(soak.argv.slice(0, 2), ['sh', 'tools/run.sh']);
    assert.equal(soak.env.PHILOOP_SOAK_SECONDS, '15');
    assert.match(command('engine', 'x').argv.at(-1), /cargo run --locked --release -p philoop-engine --example session_latency /);
    assert.match(command('multistream', 'x').argv.at(-1), /--test playback simultaneous_streams -- --exact --ignored/);
    for (const bad of ['..', 'tmp/out', 'x && exit', 'bad%name', 'x\n']) {
        assert.throws(() => command('engine', bad));
    }
});

test('lane runs require a full sequence including the first unmute after reopening', () => {
    assert.match(command('lanes3', 'trial', false).argv.at(-1), /tests::project_latency::lane_latency -- /);
    const order = ['name', 'color', 'picker', 'undo', 'redo', 'mute', 'solo', 'unsolo', 'unmute', 'remute', 'reopened'];
    const log = order.map(key => 'lane=' + key + ' preview=150us edit_to_confirmed=23ms play_to_pcm=1.5ms');
    assert.deepEqual(laneSamples('test ... ' + log.join('\n')).at(-1), ['reopened', 0.15, 23, 1.5]);
    assert.throws(() => laneSamples(log.slice(0, -1).join('\n')));
});

test('confirmation runs check each edit, both acknowledgements and all reported percentiles', () => {
    for (const n of [1, 2, 3]) {
        const { argv, env } = command('confirmations' + n, 'trial', false);
        assert.match(argv.at(-1), /tests::project_latency::confirmation_tails -- /);
        assert(argv.at(-1).endsWith(' > target/trial_confirmations' + n + '.log 2>&1'));
        assert.deepEqual(env, {});
    }
    assert.throws(() => command('confirmations4', 'trial'));
    const kinds = ['move', 'picker', 'lane', 'pitch', 'tempo', 'fader'];
    const samples = Array.from({ length: 120 }, (_, i) => ({
        index: i + 1, kind: kinds[i % kinds.length], preview_us: i + 1,
        playback_us: 1500 + i, receipt_us: 1550, confirmed_us: 1600 + i,
    }));
    const summary = { n: 120, save_us: 600000, reopen_us: 800000 };
    for (const field of ['preview_us', 'playback_us', 'receipt_us', 'confirmed_us']) {
        const { p50, p95, p99, max } = summarize(samples.map(s => s[field]));
        summary[field] = { p50, p95, p99, max };
    }
    const log = (rows, stats) => 'test ... ' + rows.map(s => 'confirmation ' + JSON.stringify(s)).join('\n') +
        '\nconfirmation_summary ' + JSON.stringify(stats);
    assert.deepEqual(confirmationSamples(log(samples, summary)), { samples, summary });
    assert.throws(() => confirmationSamples(log(samples.slice(1), summary)), /120 confirmations/);
    for (const change of [{ index: 2 }, { kind: 'pitch' }, { preview_us: -1 }, { receipt_us: null },
        { playback_us: 0 }, { receipt_us: 1601 }, { confirmed_us: 1549 }]) {
        const first = { ...samples[0], ...change };
        assert.throws(() => confirmationSamples(log([first, ...samples.slice(1)], summary)), /confirmation/);
    }
    for (const change of [{ n: 119 }, { reopen_us: undefined }, { save_us: -1 },
        { confirmed_us: { ...summary.confirmed_us, p99: 1700 } }, { receipt_us: undefined }]) {
        assert.throws(() => confirmationSamples(log(samples, { ...summary, ...change })));
    }
    assert.throws(() => confirmationSamples(log(samples, summary) + '\nconfirmation_summary {}'));
});

test('muted device runs require all four cases and a complete preroll trace or the legacy format', () => {
    assert.match(command('device', 'trial').argv.at(-1), /--features device-bench tests::device::desktop_playback -- --exact /);
    const legacy = [24, 32, 33, 33].map((instances, i) => ({
        mode: 'device', rate: 48000, realtime: true, tracks: 8, instances, heavy: i > 0, gain_edits: i === 3 ? 12 : 0,
        blocks: 3015, played_frames: 384000, over_period: 0, misses: 0, gap_frames: 0,
        first_ns: 100000, max_after_first_ns: 200000, max_ns: 200000, p50_ns: 60000, p99_ns: 150000,
    }));
    const log = rows => 'test tests::device::desktop_playback ... ' + rows.map(s => JSON.stringify(s)).join('\n');
    assert.equal(deviceSamples(log(legacy))[1].first_pcm_ns, legacy[1].first_ns);
    assert.throws(() => deviceSamples(log(legacy.slice(1))));
    const rows = legacy.map(s => ({ ...s, preroll_steps: 9, preroll_ns: 2500000, max_preroll_ns: 300000, first_pcm_ns: 2666667 }));
    assert.deepEqual(deviceSamples(log(rows)), rows);
    assert.throws(() => deviceSamples(log([legacy[0], ...rows.slice(1)])));
    assert.throws(() => deviceSamples(log(rows.map(s => ({ ...s, first_pcm_ns: undefined })))));
    const pcm = ns => [{ suite: 'device', workload: 'heavy', metric: 'first_pcm', unit: 'ms', ...summarize([ns / 1e6]) }];
    const late = pcm(deviceSamples(log(rows))[1].first_pcm_ns);
    assert.deepEqual(compare(late, pcm(2666666), 25, 2, true).failures, []);
    assert.match(compare(late, late, 25, 2, true).failures[0], /first PCM exceeds one period/);
});

test('Rust durations normalize to milliseconds and quantiles use nearest rank', () => {
    assert.deepEqual(['1s', '2.2ms', '200µs', '300μs', '700ns'].map(ms), [1000, 2.2, 0.2, 0.3, 0.0007]);
    assert.throws(() => ms('10'));
    assert.deepEqual(summarize([6, 4, 2, 1]), { n: 4, p50: 2, p95: 6, p99: 6, max: 6 });
});

test('comparison checks repeated timings and audio defects, and refuses mismatched cases', () => {
    const row = (value, n = 3, metric = 'preview', unit = 'ms') =>
        ({ suite: 'edits', workload: 'move', metric, unit, ...summarize(Array(n).fill(value)) });
    const a = [row(4), row(1, 1), row(0, 1, 'gaps', 'frames')];
    const b = [row(5), row(80, 1), row(1, 1, 'gaps', 'frames')];
    const report = compare(a, b);
    assert.deepEqual(report.failures, ['edits / move / gaps / frames audio errors']);
    assert.match(report.text, /move,preview,ms,3,3,4,5,1.25/);
    assert.doesNotMatch(report.text, /NaN|Infinity/);
    assert.equal(compare(a, b, 10, 0).failures.length, 2);
    const tail = { ...row(1, 25), p95: 5, p99: 6, max: 7 };
    assert.match(compare([row(1, 25)], [tail]).failures[0], /p95$/);
    const rate = percent => [row(percent, 1, 'late rate', '%')];
    assert.deepEqual(compare(rate(0), rate(0.2)).failures, []);
    assert.deepEqual(compare(rate(10), rate(12)).failures, []);
    assert.match(compare(rate(10), rate(13)).failures[0], /deadline rate$/);
    assert.throws(() => compare(a, b.slice(1)));
    assert.throws(() => compare(a, [...b].reverse()));
});

test('strict audio checks catch a single missed deadline even when the baseline was worse', () => {
    for (const metric of ['misses', 'missed_before', 'missed_process', 'missed_capture', 'over_budget',
        'over_period', 'gaps', 'gap_frames', 'capture_dropped', 'mismatches_right']) {
        const count = value => [{ suite: 'deadlines', workload: 'fixture', metric,
            unit: 'blocks', ...summarize([value]) }];
        assert.deepEqual(compare(count(2), count(1)).failures, []);
        assert.equal(compare(count(2), count(1), 25, 2, true).failures.length, 1);
        assert.deepEqual(compare(count(2), count(0), 25, 2, true).failures, []);
    }
});

test('absolute response budgets catch individual stalls even with a slower baseline', () => {
    const stats = (metric, values) => [{ suite: 'large edits', workload: 'tempo', metric,
        unit: 'ms', ...summarize(values) }];
    for (const metric of ['preview', 'play_to_pcm', 'pitch preview', 'pitch play_to_pcm', 'Play to PCM']) {
        const before = stats(metric, [60]);
        const after = stats(metric, [2, 3, 17]);
        assert.deepEqual(compare(before, after).failures, []);
        assert.match(compare(before, after, 25, 2, false, 16.67).failures[0], /response above/);
        assert.deepEqual(compare(before, after, 25, 2, false, 17).failures, []);
    }
    const save = stats('edit_to_confirmed', [35]);
    assert.deepEqual(compare(save, save, 25, 2, false, 16.67).failures, []);
});

test('incomplete and failed logs cannot become a comparison', () => {
    assert.throws(() => measurements(() => 'confirmation::desktop_edit_confirmation\ntest result: FAILED'));
    assert.throws(() => measurements(key => {
        const filter = command(key, 'test').argv.at(-1);
        return filter + '\ntest result: ok. 1 passed; 0 failed;\nconfirmed 1000 4.005\n';
    }), /three confirmations per size/);
});

const prefix = process.env.PHILOOP_BENCHMARK_PREFIX;
test('saved benchmark logs contain all cases, distributions and no self-regressions', { skip: !prefix }, () => {
    const large = process.env.PHILOOP_BENCHMARK_LARGE === '1';
    const confirmations = process.env.PHILOOP_BENCHMARK_CONFIRMATIONS === '1';
    const device = process.env.PHILOOP_BENCHMARK_DEVICE === '1';
    const data = load(prefix, large, false, confirmations, device);
    const get = (suite, workload, metric) =>
        data.find(r => r.suite === suite && r.workload === workload && r.metric === metric);
    assert.equal(get('confirm', '50000', 'release to confirmed').n, 3);
    assert.equal(get('lifecycle', '5000', 'pitch preview').n, 5);
    if (large) {
        assert.equal(get('lifecycle', '50000', 'reopen').n, 1);
        assert.equal(get('lifecycle', '50000', 'pitch play_to_pcm').n, 5);
        assert.equal(get('large edits', 'tempo', 'preview').n, 1);
        assert.equal(data.filter(r => r.suite === 'large edits').length, 30);
    }
    if (confirmations) {
        const kinds = ['move', 'picker', 'lane', 'pitch', 'tempo', 'fader'];
        for (const metric of ['preview', 'playback_ack', 'receipt', 'edit_to_confirmed']) {
            assert.equal(get('confirmations', 'all', metric).n, 360);
            for (const kind of kinds) assert.equal(get('confirmations', kind, metric).n, 60);
        }
        for (const metric of ['save', 'reopen']) assert.equal(get('confirmations', '50000', metric).n, 3);
    }
    if (device) assert.equal(data.filter(r => r.suite === 'device' && r.metric === 'first_pcm').length, 4);
    assert.equal(get('edits', 'tempo', 'play_to_pcm').n, 3);
    assert.equal(get('engine', '10000', 'First Play').n, 24);
    assert.equal(data.filter(r => r.suite === 'deadlines' && r.metric === 'egui frame').length, 6);
    const { text, failures } = compare(data, data);
    assert.deepEqual(failures, []);
    assert.equal(text.trim().split('\n').length, data.length + 1);
});
