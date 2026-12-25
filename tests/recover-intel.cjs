'use strict';

const assert = require('node:assert/strict');
const { test } = require('node:test');
const { recover } = require('../tools/recover-intel.cjs');

function fixture() {
    const run = {
        event: 'pull_request', path: '.github/workflows/rust.yml', run_attempt: 1, conclusion: 'failure',
        head_sha: 'head', repository: { id: 1 }, head_repository: { id: 1 },
        pull_requests: [{ number: 9, base: { sha: 'base' } }]
    };
    const pr = { state: 'open', head: { sha: 'head' }, base: { sha: 'base' } };
    const intel = {
        name: 'intel (packages)', labels: ['macos-26-intel'], id: 3, conclusion: 'failure',
        steps: [{ conclusion: 'success' }, { conclusion: 'cancelled' }]
    };
    const jobs = [intel, { name: 'intel (unit)', conclusion: 'success' },
        { name: 'native (macos-26-intel)', labels: ['ubuntu-latest'], conclusion: 'failure' }];
    const annotations = [{ message: 'The hosted runner lost communication with the server.' }];
    const posts = [];
    const responses = {
        'actions/runs/7': run, 'pulls/9': pr, 'branches/main': { commit: { sha: 'head' } },
        'actions/runs/7/attempts/1/jobs?per_page=100': { jobs, total_count: jobs.length },
        'check-runs/3/annotations': annotations
    };
    async function check() {
        await recover(7, async (path, method) => {
            if (method === 'POST') return posts.push(path);
            assert.ok(path in responses, path);
            return responses[path];
        });
        return posts;
    }
    return { run, intel, pr, jobs, annotations, check };
}

test('a lost runner or job timeout requests only the failed jobs and their dependents', async () => {
    const expected = ['actions/runs/7/rerun-failed-jobs'];
    assert.deepEqual(await fixture().check(), expected);
    const push = fixture();
    Object.assign(push.run, { event: 'push', head_branch: 'main' });
    push.intel.conclusion = 'timed_out';
    assert.deepEqual(await push.check(), expected);
});

test('a retry cannot clear a failed step, another failed suite or an incomplete job list', async () => {
    for (const change of [
        f => f.intel.steps.push({ conclusion: 'failure' }),
        f => f.annotations.pop(),
        f => f.jobs[1] = { ...f.intel, name: 'windows (workspace)' },
        f => f.jobs[1] = { ...f.jobs[2] },
        f => f.jobs[2].conclusion = 'cancelled',
        f => f.jobs[2].labels = ['macos-26-intel'],
        f => f.intel.steps = null,
        f => f.jobs.pop(),
        f => f.intel.conclusion = 'cancelled',
        f => f.intel.labels = ['macos-26']
    ]) {
        const f = fixture();
        change(f);
        assert.deepEqual(await f.check(), []);
    }
});

function cancelledTimeout() {
    const f = fixture();
    f.run.conclusion = f.intel.conclusion = 'cancelled';
    f.intel.name = 'intel (unit)';
    f.jobs[1].name = 'intel (workspace)';
    f.intel.steps[1].conclusion = null;
    f.annotations[0] = {
        path: '.github', annotation_level: 'failure',
        message: 'The job has exceeded the maximum execution time of 40m0s'
    };
    return f;
}

test('target just the Intel job when GitHub reports the job timeout as cancellation', async () => {
    const expected = ['actions/jobs/3/rerun'];
    assert.deepEqual(await cancelledTimeout().check(), expected);
    const push = cancelledTimeout();
    Object.assign(push.run, { event: 'push', head_branch: 'main' });
    assert.deepEqual(await push.check(), expected);
});

test('a cancelled run requires one Intel timeout and no failed steps on a current head', async () => {
    for (const change of [
        f => f.annotations.pop(),
        f => f.annotations[0].message = 'The operation was canceled.',
        f => f.annotations[0].message = 'The hosted runner lost communication with the server.',
        f => f.annotations[0].path = 'tests/test.rs',
        f => f.annotations[0].annotation_level = 'warning',
        f => f.intel.steps[1].conclusion = 'failure',
        f => f.jobs[1].conclusion = 'cancelled',
        f => f.run.run_attempt++,
        f => f.pr.head.sha = 'new',
        f => f.run.event = 'workflow_dispatch'
    ]) {
        const f = cancelledTimeout();
        change(f);
        assert.deepEqual(await f.check(), []);
    }
});

test('never restart old, manually cancelled, foreign or previously retried runs', async () => {
    for (const change of [
        f => f.run.run_attempt++,
        f => f.run.conclusion = 'cancelled',
        f => f.run.head_repository.id++,
        f => f.run.path = '.github/workflows/policy.yml',
        f => f.pr.head.sha = 'new',
        f => f.pr.base.sha = 'new',
        f => f.pr.state = 'closed',
        f => Object.assign(f.run, { event: 'push', head_branch: 'main', head_sha: 'old' })
    ]) {
        const f = fixture();
        change(f);
        assert.deepEqual(await f.check(), []);
    }
});
