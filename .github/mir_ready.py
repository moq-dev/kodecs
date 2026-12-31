"""Keep scheduled builds from fetching missing MIR while Release publishes it."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "just"))
import rattle


def public(root):
    # HEAD only. A pre-publication GET could leave a cached 404 after upload.
    result = subprocess.run(["snek", "upload", "--check"], cwd=root, stderr=subprocess.PIPE, text=True)
    sys.stderr.write(result.stderr)
    if result.returncode == 0:
        return True
    if "(HTTP 404)" not in result.stderr:
        sys.exit(f"snek upload --check failed ({result.returncode})")
    return False


def actions(path):
    repo = os.environ["GITHUB_REPOSITORY"]
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/actions/{path}"]))


def wait_for_publication(sha):
    # Release allows five minutes for Detect Rattle and thirty for Publish proven MIR.
    deadline = time.monotonic() + 35 * 60
    active = {"queued", "waiting", "in_progress"}
    while True:
        runs = actions(f"workflows/release.yml/runs?branch=main&event=push&head_sha={sha}&per_page=20")
        matching = [run for run in runs["workflow_runs"] if run["head_sha"] == sha]
        if not matching:
            sys.exit(f"Missing public MIR and no Release run for {sha}")
        run = next((run for run in matching if run["status"] in active), matching[0])
        url = run["html_url"]
        jobs = actions(f"runs/{run['id']}/jobs?per_page=100")
        mir = next((job for job in jobs["jobs"] if job["name"] == "Publish proven MIR"), None)
        # The job may have finished during the first probe, or not exist yet during Detect.
        if mir and mir["status"] == "completed":
            if mir["conclusion"] != "success":
                sys.exit(f"{url} Publish proven MIR concluded {mir['conclusion']}")
            return url
        if run["status"] not in active:
            sys.exit(f"{url} has no active MIR publisher for {sha} ({run['status']})")
        print(f"Waiting for Publish proven MIR in {url}", flush=True)
        # Two requests per poll, at most 140 during the wait (1,000/hour per repository).
        time.sleep(min(30, max(0, deadline - time.monotonic())))
        if time.monotonic() >= deadline:
            sys.exit(f"Timed out waiting for {url} to publish MIR for {sha}")


def check(root):
    if public(root):
        return
    if os.environ["GITHUB_REF"] != "refs/heads/main":
        sys.exit("Missing public MIR. Release publishes only from main.")
    url = wait_for_publication(os.environ["GITHUB_SHA"])
    print(f"Checking public MIR after publication in {url}", flush=True)
    if not public(root):
        sys.exit(f"Missing public MIR after Publish proven MIR succeeded in {url}")


if __name__ == "__main__":
    with ExitStack() as cleanup:
        check(rattle.workspace(*rattle.discover(), cleanup))
