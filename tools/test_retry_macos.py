import unittest
from unittest.mock import Mock

from retry_macos import recover


RUN = dict(id=10, workflow_id=5, run_attempt=1, status='completed', event='push', head_branch='main')
JOB = dict(id=42, conclusion='cancelled', labels=['macos-15'], runner_name='', steps=[], run_attempt=1)
ERROR = dict(annotation_level='failure', message='The job was not acquired by Runner of type hosted even after multiple attempts')


class Recovery(unittest.TestCase):
    def setUp(self):
        self.responses = {
            'actions/runs/10': RUN,
            'actions/runs/10/jobs?per_page=100': {'jobs': [JOB]},
            'check-runs/42/annotations': [ERROR],
            'actions/workflows/5/runs?branch=main&event=push&per_page=1': {'workflow_runs': [RUN]},
        }
        self.post = Mock()

    def test_only_one_job_per_completed_run(self):
        self.responses['actions/runs/10/jobs?per_page=100']['jobs'] = [JOB, dict(JOB, id=43)]
        recover(RUN, self.responses.__getitem__, self.post)
        self.post.assert_called_once_with('actions/jobs/42/rerun')

    def test_not_a_first_unstarted_mac_job(self):
        for change in [dict(labels=['ubuntu-latest']), dict(conclusion='failure'), dict(steps=[{}]),
                       dict(runner_name='hosted'), dict(run_attempt=2)]:
            self.responses['actions/runs/10/jobs?per_page=100']['jobs'] = [dict(JOB, **change)]
            recover(RUN, self.responses.__getitem__, self.post)
        self.post.assert_not_called()

    def test_warning_or_normal_cancellation_is_not_enough(self):
        self.responses['check-runs/42/annotations'] = [
            dict(ERROR, message='Canceling since a higher priority waiting request exists'),
            dict(annotation_level='notice', message='Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.'),
        ]
        recover(RUN, self.responses.__getitem__, self.post)
        self.post.assert_not_called()

    def test_superseded_or_already_restarted(self):
        self.responses['actions/runs/10'] = dict(RUN, run_attempt=2)
        recover(RUN, self.responses.__getitem__, self.post)
        self.responses['actions/runs/10'] = RUN
        self.responses['actions/workflows/5/runs?branch=main&event=push&per_page=1']['workflow_runs'] = [dict(RUN, id=11)]
        recover(RUN, self.responses.__getitem__, self.post)
        self.post.assert_not_called()
