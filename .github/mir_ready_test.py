"""Exercise the scheduled MIR gate without waiting on a real publication."""

import subprocess
import unittest
from unittest.mock import patch

import mir_ready


def release(status="in_progress", sha="target"):
    return {"workflow_runs": [{"id": 1, "html_url": "run/1", "head_sha": sha, "status": status}]}


def publisher(conclusion=None):
    status = "completed" if conclusion else "in_progress"
    return {"jobs": [{"name": "Publish proven MIR", "status": status, "conclusion": conclusion}]}


@patch.dict("os.environ", GITHUB_REF="refs/heads/main", GITHUB_SHA="target")
class Gate(unittest.TestCase):
    def setUp(self):
        self.probe = self.enterContext(patch("mir_ready.subprocess.run"))
        self.api = self.enterContext(patch("mir_ready.actions"))
        self.sleep = self.enterContext(patch("mir_ready.time.sleep"))
        self.missing = subprocess.CompletedProcess([], 2, stderr="missing MIR (HTTP 404)")
        self.ready = subprocess.CompletedProcess([], 0, stderr="")
        self.probe.return_value = self.missing

    def test_public(self):
        self.probe.return_value = self.ready
        mir_ready.check("root")
        self.api.assert_not_called()

    def test_wait_then_recheck_before_release_finishes(self):
        self.probe.side_effect = [self.missing, self.ready]
        self.api.side_effect = [
            release("queued"), {"jobs": []},
            release("waiting"), publisher(),
            release(), publisher("success"),
        ]
        mir_ready.check("root")
        self.assertEqual(self.probe.call_count, 2)
        self.assertEqual(self.sleep.call_count, 2)

    def test_no_matching_run(self):
        self.api.return_value = release(sha="other")
        with self.assertRaisesRegex(SystemExit, "no Release run"):
            mir_ready.check("root")
        self.sleep.assert_not_called()

    def test_terminal_failures(self):
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result):
                self.api.side_effect = [release(), publisher(result)]
                with self.assertRaisesRegex(SystemExit, f"run/1.*{result}"):
                    mir_ready.check("root")
        self.sleep.assert_not_called()

    def test_finished_without_publisher(self):
        self.api.side_effect = [release("completed"), {"jobs": []}]
        with self.assertRaisesRegex(SystemExit, "run/1.*no active"):
            mir_ready.check("root")
        self.sleep.assert_not_called()

    def test_still_missing(self):
        self.api.side_effect = [release(), publisher("success")]
        with self.assertRaisesRegex(SystemExit, "Missing public MIR after.*run/1"):
            mir_ready.check("root")
        self.assertEqual(self.probe.call_count, 2)
        self.sleep.assert_not_called()

    def test_timeout(self):
        self.api.side_effect = [release(), publisher()]
        with patch("mir_ready.time.monotonic", side_effect=[0, 2099, 2100]):
            with self.assertRaisesRegex(SystemExit, "Timed out.*run/1"):
                mir_ready.check("root")
        self.sleep.assert_called_once_with(1)

    def test_probe_error(self):
        self.probe.return_value = subprocess.CompletedProcess([], 2, stderr="HTTP 503")
        with self.assertRaisesRegex(SystemExit, "snek upload --check failed"):
            mir_ready.check("root")
        self.api.assert_not_called()

    @patch.dict("os.environ", GITHUB_REF="refs/heads/feature")
    def test_dispatch_off_main(self):
        with self.assertRaisesRegex(SystemExit, "only from main"):
            mir_ready.check("root")
        self.api.assert_not_called()


if __name__ == "__main__":
    unittest.main()
