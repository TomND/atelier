"""Restart a macOS job GitHub could not assign to a runner."""
import json
import os
import subprocess
from urllib.parse import urlencode


def recover(run, get, post):
    path = f"actions/runs/{run['id']}"
    for job in get(f'{path}/jobs?per_page=100')['jobs']:
        if (job['conclusion'] != 'cancelled' or job['run_attempt'] != 1
                or job['runner_name'] or job['steps']
                or not any(label.startswith('macos-') for label in job['labels'])):
            continue
        annotations = get(f"check-runs/{job['id']}/annotations")
        if not any(a['annotation_level'] == 'failure' and a['message'].startswith('The job was not acquired by Runner')
                   for a in annotations):
            continue

        # An old run must not cancel a newer one in the same concurrency group.
        latest = get(path)
        if latest['status'] != 'completed' or latest['run_attempt'] != run['run_attempt']:
            return
        query = urlencode(dict(branch=run['head_branch'], event=run['event'], per_page=1))
        runs = get(f"actions/workflows/{run['workflow_id']}/runs?{query}")['workflow_runs']
        if not runs or runs[0]['id'] != run['id']:
            return
        # GitHub accepts one job at a time. The next completion can pick up
        # another unstarted job still on its first attempt.
        print(f"Restarting job {job['id']} in run {run['id']}")
        post(f"actions/jobs/{job['id']}/rerun")
        return


if __name__ == '__main__':
    with open(os.environ['GITHUB_EVENT_PATH'], encoding='utf-8') as event:
        run = json.load(event)['workflow_run']
    api = ['gh', 'api', '--method']
    repo = f"repos/{os.environ['GITHUB_REPOSITORY']}/"
    recover(run, lambda path: json.loads(subprocess.check_output(api + ['GET', repo + path])),
            lambda path: subprocess.run(api + ['POST', repo + path], check=True))
