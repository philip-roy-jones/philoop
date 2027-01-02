'use strict';

const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const sizes = ['1000', '10000', '50000'];
const faderSizes = sizes.flatMap(n => [n, n, n]);
const filters = {
    confirm: 'confirmation::desktop_edit_confirmation',
    desktop: 'paced_desktop',
    deadlines: 'deadline_matrix',
    soak: 'editing_soak',
    lifecycle: 'project_latency::project_latency',
    edits1: 'tests::project_latency::edit_latency',
    edits2: 'tests::project_latency::edit_latency',
    edits3: 'tests::project_latency::edit_latency',
    engine: null,
    multistream: 'simultaneous_streams',
};
const largeFilters = { large: 'tests::project_latency::large_project_round_trip' };
const laneRuns = ['lanes1', 'lanes2', 'lanes3'];
const laneFilters = Object.fromEntries(laneRuns.map(k => [k, 'tests::project_latency::lane_latency']));
const confirmationRuns = ['confirmations1', 'confirmations2', 'confirmations3'];
const confirmationFilters = Object.fromEntries(confirmationRuns.map(k => [k, 'tests::project_latency::confirmation_tails']));
const confirmationKinds = ['move', 'picker', 'lane', 'pitch', 'tempo', 'fader'];
const confirmationFields = {
    preview_us: 'preview', playback_us: 'playback_ack', receipt_us: 'receipt', confirmed_us: 'edit_to_confirmed',
};
function selected(large, lanes, confirmations, device) {
    return { ...filters, ...(large ? largeFilters : {}), ...(lanes ? laneFilters : {}),
        ...(confirmations ? confirmationFilters : {}), ...(device ? { device: 'tests::device::desktop_playback' } : {}) };
}
const allFilters = selected(true, true, true, true);
const usage = [
    'node tools/benchmark.cjs --run PREFIX [--large] [--lanes] [--confirmations] [--device]',
    'node tools/benchmark.cjs --compare BEFORE AFTER [--large] [--lanes] [--confirmations] [--device] [--check] [--strict-audio] [--max-response-ms N] [--tolerance-percent 25] [--tolerance-ms 2]',
    'Run each revision separately on the same idle machine. Logs are saved in target/PREFIX_CASE.log.',
    'Use --large on both runs and the comparison to include a 50,000-note round trip and edit sequence.',
    'Use --lanes to include three 50,000-note runs of lane and picker edits through save and first unmute on reopen.',
    'Use --confirmations to time 360 edits during playback of a 50,000-note project, including receipt, playback acknowledgement, save and reopen.',
    'Use --device for four muted playback cases on a 48 kHz stereo device with clang++ and wasm-ld on PATH.',
    'Set PHILOOP_OUTPUT to the absolute path of the built philoop-output helper before running --device.',
    'Comparison writes target/AFTER-comparison.csv. Ratios are after divided by before.',
    'With --check, repeated timings must stay within the larger of the two tolerances',
    'at p50 (3+ samples) and p95 (20+ samples). New gaps, mismatches or dropped captures also fail.',
    'Late and over-budget block rates allow the larger of one percentage point or the relative tolerance.',
    '--max-response-ms adds an absolute ceiling to every edit preview and immediate Play to PCM sample,',
    'including single observations, first desktop Play and pitch changes. Confirmation is measured separately.',
    '--strict-audio adds a zero limit for every late or over-budget block and all audio errors, and enables --check.',
    'With --device, --strict-audio also requires first PCM including preroll within one 128-frame period.',
].join('\n');

function prefix(value) {
    assert(/^[a-z0-9][a-z0-9_-]{0,63}$/i.test(value || ''), 'Invalid benchmark prefix');
    return value;
}

function command(key, label, windows = process.platform === 'win32') {
    assert(Object.hasOwn(allFilters, key));
    const env = {};
    let line;
    if (key === 'engine') {
        line = 'cargo run --locked --release -p philoop-engine --example session_latency';
    } else if (key === 'multistream') {
        line = 'cargo test --locked --release -p philoop-engine --test playback simultaneous_streams -- --exact --ignored --nocapture --test-threads=1';
    } else if (key === 'device') {
        line = 'cargo test --locked --release -p philoop --bin philoop --features device-bench ' + allFilters[key] +
            ' -- --exact --test-threads=1 --ignored --nocapture';
    } else {
        line = 'cargo test --locked --release -p philoop --bin philoop ' + allFilters[key] +
            ' -- --test-threads=1 --ignored --nocapture';
    }
    const stem = 'target/' + prefix(label) + '_' + key;
    if (key === 'soak') env.PHILOOP_SOAK_SECONDS = '15';
    if (key === 'confirm') {
        env.PHILOOP_PAIRED_EDITS = '1';
        line += ' < ' + stem + '.in';
    }
    line += ' > ' + stem + '.log 2>&1';
    const argv = windows
        ? ['powershell.exe', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
            '-File', '.\\tools\\run.ps1', line]
        : ['sh', 'tools/run.sh', line];
    return { argv, env };
}

function run(label, large, lanes, confirmations, device) {
    const cases = Object.keys(selected(large, lanes, confirmations, device));
    fs.mkdirSync(path.join(root, 'target'), { recursive: true });
    for (const key of cases) {
        const log = 'target/' + label + '_' + key + '.log';
        assert(!fs.existsSync(path.join(root, log)), 'Choose a fresh prefix to preserve ' + log);
    }
    for (const key of cases) {
        const { argv: [exe, ...args], env } = command(key, label);
        const log = 'target/' + label + '_' + key + '.log';
        const input = path.join(root, 'target', label + '_confirm.in');
        if (key === 'confirm') fs.writeFileSync(input, faderSizes.join('\n') + '\n', { flag: 'wx' });
        console.log('Running ' + key + ' → ' + log);
        try {
            const result = spawnSync(exe, args, {
                cwd: root, env: { ...process.env, ...env }, stdio: 'inherit', windowsHide: true,
            });
            if (result.error) throw result.error;
            assert(result.status === 0, 'Benchmark failed. See ' + log);
        } finally {
            if (key === 'confirm') fs.unlinkSync(input);
        }
    }
    console.log('Validated ' + load(label, large, lanes, confirmations, device).length + ' measurements.');
}

function ms(value) {
    const match = /^(\d+(?:\.\d+)?)(ns|us|µs|μs|ms|s)$/.exec(value.replace('Âµ', 'µ'));
    assert(match, 'Invalid duration ' + value);
    return Number(match[1]) * ({ ns: 1e-6, us: 0.001, µs: 0.001, μs: 0.001, ms: 1, s: 1000 })[match[2]];
}

function summarize(values) {
    assert(values.length > 0 && values.every(Number.isFinite), 'Expected finite samples');
    const sorted = [...values].sort((a, b) => a - b);
    const at = p => sorted[Math.ceil(p * sorted.length / 100) - 1];
    return { n: sorted.length, p50: at(50), p95: at(95), p99: at(99), max: at(100) };
}

function one(text, pattern) {
    const matches = [...text.matchAll(new RegExp(pattern, 'gm'))];
    assert(matches.length === 1, 'Expected one match for ' + pattern + ', got ' + matches.length);
    return matches[0];
}

function sections(text, header, expected) {
    const starts = [...text.matchAll(header)];
    assert.deepEqual(starts.map(m => m[1]), expected, 'Incomplete or unexpected workloads');
    return starts.map((m, i) => [m[1], text.slice(m.index, starts[i + 1]?.index)]);
}

function measurements(read, large = false, lanes = false, confirmations = false, device = false) {
    const logs = {};
    for (const [key, filter] of Object.entries(selected(large, lanes, confirmations, device))) {
        const text = read(key).replaceAll('\r', '');
        if (filter) {
            assert(text.includes(filter), 'Wrong test in ' + key);
            one(text, /^test result: ok\. 1 passed; 0 failed;/);
        }
        logs[key] = text;
    }
    const rows = [];
    function group(suite, workload) {
        return (metric, values, unit = 'ms') => {
            const stats = Array.isArray(values) ? summarize(values) : values;
            const { n, p50, p95, p99, max } = stats;
            assert(Number.isInteger(n) && n > 0 && [p50, p95, p99, max].every(Number.isFinite)
                && p50 <= p95 && p95 <= p99 && p99 <= max, 'Invalid ' + suite + '/' + metric);
            rows.push({ suite, workload, metric, unit, ...stats });
        };
    }
    function summary(add, text, names, counts) {
        const matches = [...text.matchAll(/^(.+?) ms (?:n=(\d+) median|p50)=([\d.]+) p95=([\d.]+) p99=([\d.]+) max=([\d.]+)$/gm)];
        assert.deepEqual(matches.map(m => m[1]), names, 'Missing percentile summaries');
        for (const [i, [, metric, n, median, p95, p99, max]] of matches.entries()) {
            add(metric, { n: Number(n || counts?.[i]), p50: +median, p95: +p95, p99: +p99, max: +max });
        }
    }
    function timing(add, counters) {
        const active = counters.active_blocks;
        const late = counters.missed_before + counters.missed_process + counters.missed_capture;
        assert(active > 0 && active <= counters.blocks && late <= active && counters.over_budget <= active,
            'Invalid active block counters');
        add('mean process', [counters.process_ns / active / 1e6]);
        add('late rate', [late * 100 / active], '%');
        add('over budget rate', [counters.over_budget * 100 / active], '%');
        for (const k of ['max_process_ns', 'max_wake_gap_ns', 'max_wake_late_ns']) {
            add(k.slice(0, -3), [counters[k] / 1e6]);
        }
        for (const k of ['blocks', 'active_blocks', 'missed_before', 'missed_process', 'missed_capture', 'over_budget']) {
            add(k, [counters[k]], 'blocks');
        }
    }
    function status(add, state) {
        assert.equal(state.failed, false);
        add('misses', [state.missed], 'blocks');
        add('gaps', [state.gaps], 'frames');
        add('capture_dropped', [state.capture_dropped], 'frames');
    }

    const confirmed = [...logs.confirm.matchAll(/^confirmed (\d+) ([\d.]+)$/gm)];
    assert.deepEqual(confirmed.map(m => m[1]), faderSizes, 'Expected three confirmations per size');
    for (const size of sizes) {
        group('confirm', size)('release to confirmed', confirmed.filter(m => m[1] === size).map(m => +m[2]));
    }

    const editFields = ['preview', 'edit_to_confirmed', 'play_to_pcm'];
    const kinds = ['marker', 'add', 'move', 'remove', 'undo', 'redo', 'mute', 'place', 'tempo', 'audio'];
    function editsIn(key) {
        const samples = [...logs[key].matchAll(/^edit=(\w+) preview=(\S+) edit_to_confirmed=(\S+) play_to_pcm=(\S+)$/gm)];
        assert.deepEqual(samples.map(m => m[1]), kinds, 'Unexpected edit sequence in ' + key);
        return samples;
    }
    const edits = ['edits1', 'edits2', 'edits3'].map(editsIn);
    kinds.forEach((kind, i) => editFields.forEach((name, j) =>
        group('edits', kind)(name, edits.map(run => ms(run[i][j + 2])))));

    if (lanes) {
        const runs = laneRuns.map(key => laneSamples(logs[key]));
        runs[0].forEach(([kind], i) => editFields.forEach((name, j) =>
            group('lanes', kind)(name, runs.map(run => run[i][j + 1]))));
    }
    if (confirmations) {
        const runs = confirmationRuns.map(key => confirmationSamples(logs[key]));
        const all = runs.flatMap(run => run.samples);
        for (const kind of ['all', ...confirmationKinds]) {
            const samples = kind === 'all' ? all : all.filter(s => s.kind === kind);
            const add = group('confirmations', kind);
            for (const [field, metric] of Object.entries(confirmationFields)) {
                add(metric, samples.map(s => s[field] / 1000));
            }
        }
        for (const metric of ['save', 'reopen']) {
            group('confirmations', '50000')(metric, runs.map(run => run.summary[metric + '_us'] / 1000));
        }
    }
    const projects = sections(logs.lifecycle, /extra_notes=(\d+) /g, ['0', '1000', '5000']);
    if (large) {
        projects.push(...sections(logs.large, /extra_notes=(\d+) /g, ['50000']));
        const sequence = editsIn('large');
        kinds.forEach((kind, i) => editFields.forEach((name, j) =>
            group('large edits', kind)(name, [ms(sequence[i][j + 2])])));
    }
    for (const [size, text] of projects) {
        const add = group('lifecycle', size);
        for (const name of ['open', 'save', 'close', 'reopen', 'reclose']) {
            add(name, [ms(one(text, new RegExp('\\b' + name + '=(\\S+)'))[1])]);
        }
        const pitch = [...text.matchAll(/^pitch=(\d+) preview=(\S+) edit_to_confirmed=(\S+) play_to_pcm=(\S+)$/gm)];
        assert.deepEqual(pitch.map(m => +m[1]), [61, 62, 61, 62, 61]);
        editFields.forEach((name, i) => add('pitch ' + name, pitch.map(m => ms(m[i + 2]))));
    }

    for (const [size, text] of sections(logs.desktop, /events=(\d+) author/g, sizes)) {
        const add = group('desktop', size);
        for (const label of ['author + verify + open', 'Play to PCM', 'first press to PCM', 'first motion to PCM', 'Blocked release to saved UI']) {
            add(label, [ms(one(text, new RegExp(label.replaceAll('+', '\\+') + ' (\\S+)'))[1])]);
        }
        summary(add, text, ['Play', 'next press', 'motion', 'Stop', 'release to confirmed edit', 'release to UI', 'control queue']);
        timing(add, JSON.parse(one(text, /^timing \d+ (.+)$/)[1]));
        status(add, JSON.parse(one(text, /^final (.+)$/)[1]));
    }

    const scenarios = [false, true].flatMap(load =>
        ['basic move=false', 'fixture move=false', 'fixture move=true'].map(s => 'song=' + s + ' load=' + load));
    for (const [id, text] of sections(logs.deadlines, /begin (song=\w+ move=\w+ load=\w+)/g, scenarios)) {
        const add = group('deadlines', id);
        summary(add, text, ['egui frame', 'capture round trip', 'control wait']);
        timing(add, JSON.parse(one(text, new RegExp('^timing ' + id + ' (.+)$'))[1]));
        const end = one(text, new RegExp('^' + id + ' lead=(\\d+) skipped_ui=(\\d+) mismatches_right=(\\d+) .* (\\{.+\\})$'));
        add('lead', [+end[1]], 'frames');
        add('skipped_ui', [+end[2]], 'frames');
        add('mismatches_right', [+end[3]], 'frames');
        status(add, JSON.parse(end[4]));
    }

    const soak = [...logs.soak.matchAll(/\bsoak (\{.+\})$/gm)].map(m => JSON.parse(m[1]));
    assert(soak.length >= 2 && soak[0].cycles === 0 && soak.at(-1).elapsed_ms >= 15000
        && soak.at(-1).cycles > 0, 'Incomplete 15 second soak');
    const memory = group('soak', 'editing');
    memory('cycle time', [soak.at(-1).elapsed_ms / soak.at(-1).cycles]);
    memory('cycles', [soak.at(-1).cycles], 'cycles');
    if (soak[0].rss_kib != null) {
        memory('RSS', soak.map(s => s.rss_kib), 'KiB');
        memory('RSS growth', [soak.at(-1).rss_kib - soak[0].rss_kib], 'KiB');
    }

    for (const [size, text] of sections(logs.engine, /^(\d+) future events,/gm, sizes)) {
        const add = group('engine', size);
        const starts = JSON.parse(one(text, /processing_ns\]=(\[.+\])$/)[1]);
        assert.equal(starts.length, 24);
        add('first block processing', starts.map(s => s[2] / 1e6));
        add('prepare', [+one(text, /^prepare ms ([\d.]+)$/)[1]]);
        summary(add, text, ['First Play', 'out-of-route move submit', 'trim submit', 'trim PCM', 'next PCM', 'stop PCM'],
            [starts.length, 100, 200, 100, 100, 100]);
        const counters = one(text, /^Timing \{ (.+) \}$/)[1];
        timing(add, Object.fromEntries([...counters.matchAll(/(\w+): (\d+)/g)].map(m => [m[1], +m[2]])));
        const [, missed, gaps, dropped] = one(text, /^active misses=(\d+) gaps=(\d+) dropped=(\d+) clock=\d+$/);
        status(add, { failed: false, missed: +missed, gaps: +gaps, capture_dropped: +dropped });
    }

    const multi = group('multistream', '86 streams');
    const [, prep, launch, state] = one(logs.multistream,
        /86 streams, fixture \+ prepare (\S+), launch (\S+), status Status \{ (.+) \}/);
    multi('fixture + prepare', [ms(prep)]);
    multi('launch', [ms(launch)]);
    const stat = key => +one(state, new RegExp('\\b' + key + ': (\\d+)'))[1];
    multi('max_process', [stat('max_process_ns') / 1e6]);
    status(multi, { failed: !state.includes('failed: false'), missed: stat('misses'),
        gaps: stat('gaps'), capture_dropped: stat('capture_dropped') });
    if (device) {
        for (const [i, s] of deviceSamples(logs.device).entries()) {
            const add = group('device', ['light', 'heavy', 'static gain', 'edit gain'][i]);
            for (const k of deviceTimings) add(k, [s[k + '_ns'] / 1e6]);
            for (const k of ['blocks', 'over_period', 'misses']) add(k, [s[k]], 'blocks');
            add('gap_frames', [s.gap_frames], 'frames');
            add('preroll_steps', [s.preroll_steps], 'steps');
        }
    }
    return rows;
}

const deviceTimings = ['first_pcm', 'first', 'preroll', 'max_preroll', 'p50', 'p99', 'max_after_first', 'max'];
function deviceSamples(text) {
    const samples = [...text.matchAll(/(\{.+\})$/gm)].map(m => JSON.parse(m[1]));
    assert.deepEqual(samples.map(s => [s.heavy, s.instances, s.gain_edits]),
        [[false, 24, 0], [true, 32, 0], [true, 33, 0], [true, 33, 12]], 'Unexpected device workloads');
    const preroll = ['preroll_steps', 'preroll_ns', 'max_preroll_ns', 'first_pcm_ns'];
    const legacy = samples.every(s => preroll.every(k => !Object.hasOwn(s, k)));
    const fields = ['blocks', 'played_frames', 'over_period', 'misses', 'gap_frames', 'preroll_steps',
        ...deviceTimings.map(k => k + '_ns')];
    for (const s of samples) {
        if (legacy) Object.assign(s, { preroll_steps: 0, preroll_ns: 0, max_preroll_ns: 0, first_pcm_ns: s.first_ns });
        assert(s.mode === 'device' && s.realtime === true && s.rate === 48000 && s.tracks === 8 &&
            fields.every(k => Number.isSafeInteger(s[k]) && s[k] >= 0) &&
            s.blocks >= 3000 && s.played_frames >= 384000 && s.over_period <= s.blocks &&
            s.first_pcm_ns > 0 && s.max_preroll_ns <= s.preroll_ns && s.preroll_ns <= s.first_pcm_ns &&
            s.p50_ns <= s.p99_ns && s.p99_ns <= s.max_ns && s.max_ns === Math.max(s.first_ns, s.max_after_first_ns),
            'Invalid device trace');
    }
    return samples;
}

function laneSamples(text) {
    const samples = [...text.matchAll(/\blane=(\w+) preview=(\S+) edit_to_confirmed=(\S+) play_to_pcm=(\S+)$/gm)];
    assert.deepEqual(samples.map(m => m[1]),
        ['name', 'color', 'picker', 'undo', 'redo', 'mute', 'solo', 'unsolo', 'unmute', 'remute', 'reopened'],
        'Unexpected lane edit sequence');
    return samples.map(([, kind, ...times]) => [kind, ...times.map(ms)]);
}

function confirmationSamples(text) {
    const samples = [...text.matchAll(/\bconfirmation (.+)$/gm)].map(m => JSON.parse(m[1]));
    assert.equal(samples.length, 120, 'Expected 120 confirmations');
    const duration = value => Number.isSafeInteger(value) && value >= 0;
    for (const [i, sample] of samples.entries()) {
        assert.equal(sample.index, i + 1, 'Unexpected confirmation index');
        assert.equal(sample.kind, confirmationKinds[i % confirmationKinds.length], 'Unexpected confirmation kind');
        const { preview_us, playback_us, receipt_us, confirmed_us } = sample;
        assert(Object.keys(confirmationFields).every(k => duration(sample[k])) &&
            preview_us <= Math.min(playback_us, receipt_us) && Math.max(playback_us, receipt_us) <= confirmed_us,
            'Invalid confirmation timings at edit ' + sample.index);
    }
    const summary = JSON.parse(one(text, /^confirmation_summary (.+)$/)[1]);
    assert.equal(summary.n, samples.length, 'Incorrect confirmation count');
    assert(duration(summary.save_us) && duration(summary.reopen_us), 'Missing save or reopen timing');
    for (const field of Object.keys(confirmationFields)) {
        const { p50, p95, p99, max } = summarize(samples.map(s => s[field]));
        assert.deepEqual(summary[field], { p50, p95, p99, max }, 'Incorrect summary for ' + field);
    }
    return { samples, summary };
}

function load(label, large = false, lanes = false, confirmations = false, device = false) {
    return measurements(key => {
        const file = path.join(root, 'target', prefix(label) + '_' + key + '.log');
        const data = fs.readFileSync(file);
        return data.toString(data[0] === 0xff && data[1] === 0xfe ? 'utf16le' : 'utf8').replace(/^\uFEFF/, '');
    }, large, lanes, confirmations, device);
}

function compare(before, after, percent = 25, milliseconds = 2, strictAudio = false, responseMs = Infinity) {
    const fields = ['p50', 'p95', 'p99', 'max'];
    const minimum = { p50: 3, p95: 20 };
    const csv = [['suite', 'workload', 'metric', 'unit', 'before_n', 'after_n',
        ...fields.flatMap(f => ['before_' + f, 'after_' + f, f + '_ratio']), 'regression']];
    const failures = [];
    assert(before.length && before.length === after.length, 'Different benchmark sets');
    for (const [i, a] of before.entries()) {
        const b = after[i];
        const id = r => [r.suite, r.workload, r.metric, r.unit];
        assert.deepEqual(id(a), id(b), 'Different benchmark cases');
        const row = [...id(a), a.n, b.n];
        const reasons = [];
        for (const field of fields) {
            const x = a[field], y = b[field];
            row.push(+x.toFixed(6), +y.toFixed(6), x > 0 ? +(y / x).toFixed(5) : '');
            if (a.unit === 'ms' && field in minimum && Math.min(a.n, b.n) >= minimum[field] &&
                y - x > Math.max(milliseconds, x * percent / 100)) reasons.push(field);
        }
        if (a.unit === '%' && b.max - a.max > Math.max(1, a.max * percent / 100)) {
            reasons.push('deadline rate');
        }
        if (b.unit === 'ms' && /^((pitch )?(preview|play_to_pcm)|Play to PCM)$/.test(b.metric) && b.max > responseMs) {
            reasons.push('response above ' + responseMs + ' ms');
        }
        if (strictAudio && b.suite === 'device' && b.metric === 'first_pcm' && b.max > 128 / 48) {
            reasons.push('first PCM exceeds one period');
        }
        if (strictAudio && ['misses', 'missed_before', 'missed_process', 'missed_capture', 'over_budget', 'over_period'].includes(a.metric) && b.max > 0) {
            reasons.push('deadline violation');
        }
        if (['gaps', 'gap_frames', 'capture_dropped', 'mismatches_right'].includes(a.metric) && b.max > (strictAudio ? 0 : a.max)) {
            reasons.push('audio errors');
        }
        if (reasons.length) failures.push(id(a).join(' / ') + ' ' + reasons.join(' '));
        csv.push([...row, reasons.join(' ')]);
    }
    return { text: csv.map(row => row.join(',')).join('\n') + '\n', failures };
}

function main(argv) {
    if (!argv.length || argv.includes('--help')) return console.log(usage);
    const [mode, before, after, ...args] = argv;
    if (mode === '--run') {
        assert(before && argv.slice(2).every(arg => ['--large', '--lanes', '--confirmations', '--device'].includes(arg)), usage);
        return run(prefix(before), argv.includes('--large'), argv.includes('--lanes'), argv.includes('--confirmations'), argv.includes('--device'));
    }
    assert(mode === '--compare' && before && after, usage);
    const { values } = require('node:util').parseArgs({ args, options: {
        check: { type: 'boolean' },
        large: { type: 'boolean' },
        lanes: { type: 'boolean' },
        confirmations: { type: 'boolean' },
        device: { type: 'boolean' },
        'strict-audio': { type: 'boolean' },
        'max-response-ms': { type: 'string' },
        'tolerance-ms': { type: 'string', default: '2' },
        'tolerance-percent': { type: 'string', default: '25' },
    }});
    const tolerances = ['tolerance-percent', 'tolerance-ms'].map(k => {
        const value = Number(values[k]);
        assert(values[k].trim() && Number.isFinite(value) && value >= 0, 'Invalid --' + k);
        return value;
    });
    const strictAudio = values['strict-audio'];
    const responseMs = values['max-response-ms'] === undefined ? undefined : Number(values['max-response-ms']);
    assert(responseMs === undefined || Number.isFinite(responseMs) && responseMs > 0, 'Invalid --max-response-ms');
    const read = label => load(label, values.large, values.lanes, values.confirmations, values.device);
    const result = compare(read(before), read(after), ...tolerances, strictAudio, responseMs);
    const out = 'target/' + after + '-comparison.csv';
    fs.writeFileSync(path.join(root, out), result.text);
    console.log(out + ' · ' + result.failures.length + ' measurements outside tolerance');
    if ((values.check || strictAudio || responseMs !== undefined) && result.failures.length) {
        console.error(result.failures.join('\n'));
        process.exitCode = 1;
    }
}

module.exports = { compare, command, confirmationSamples, deviceSamples, laneSamples, measurements, load, ms, summarize };
if (require.main === module) {
    try {
        main(process.argv.slice(2));
    } catch (error) {
        console.error(error.message);
        process.exitCode = 1;
    }
}
