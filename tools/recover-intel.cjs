'use strict';

const { execFileSync } = require('node:child_process');

async function lost(job, api, cancelled) {
    if (!/^intel \((workspace|unit|packages)\)$/.test(job.name) ||
        !job.labels?.includes('macos-26-intel') || !Array.isArray(job.steps) ||
        job.steps.some(step => step.conclusion === 'failure')) return false;
    if (cancelled) {
        if (job.conclusion !== 'cancelled') return false;
        const annotations = await api(`check-runs/${job.id}/annotations`);
        return annotations.some(a => a.path === '.github' && a.annotation_level === 'failure' &&
            a.message === 'The job has exceeded the maximum execution time of 40m0s');
    }
    if (job.conclusion === 'timed_out') return true;
    if (job.conclusion !== 'failure') return false;
    const annotations = await api(`check-runs/${job.id}/annotations`);
    return annotations.some(({ message }) =>
        message.startsWith('The hosted runner lost communication with the server.') ||
        /^The job (?:running on runner .+ )?has exceeded the maximum execution time of /.test(message));
}

async function recover(id, api) {
    const path = `actions/runs/${id}`;
    const run = await api(path);
    if (run.path !== '.github/workflows/rust.yml' || run.run_attempt !== 1 ||
        !['failure', 'timed_out', 'cancelled'].includes(run.conclusion) ||
        run.head_repository?.id !== run.repository.id) return false;
    const { jobs, total_count } = await api(`${path}/attempts/1/jobs?per_page=100`);
    if (jobs.length !== total_count) return false;
    const aggregate = jobs.filter(job => job.name === 'native (macos-26-intel)');
    if (aggregate.length !== 1 || aggregate[0].conclusion !== 'failure' ||
        !aggregate[0].labels?.includes('ubuntu-latest')) return false;
    const failed = jobs.filter(job => job.conclusion !== 'success' && job !== aggregate[0]);
    const cancelled = run.conclusion === 'cancelled';
    if (!failed.length || (cancelled && failed.length !== 1)) return false;
    for (const job of failed) {
        if (!(await lost(job, api, cancelled))) return false;
    }

    if (run.event === 'pull_request' && run.pull_requests.length === 1) {
        const [original] = run.pull_requests;
        const pr = await api(`pulls/${original.number}`);
        if (pr.state !== 'open' || pr.head.sha !== run.head_sha || pr.base.sha !== original.base.sha) return false;
    } else if (run.event === 'push' && run.head_branch === 'main') {
        if ((await api('branches/main')).commit.sha !== run.head_sha) return false;
    } else {
        return false;
    }
    await api(cancelled ? `actions/jobs/${failed[0].id}/rerun` : `${path}/rerun-failed-jobs`, 'POST');
    return true;
}

if (require.main === module) {
    const { workflow_run } = JSON.parse(require('node:fs').readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
    recover(workflow_run.id, (path, method = 'GET') => {
        const url = `repos/${process.env.GITHUB_REPOSITORY}/${path}`;
        const output = execFileSync('gh', ['api', '--method', method, url], { encoding: 'utf8' });
        if (method === 'GET') return JSON.parse(output);
    }).then(retried => console.log(retried ? 'Requested one Intel rerun' : 'No eligible runner loss'));
}

module.exports = { recover };
