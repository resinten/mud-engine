"""Run after building both release binaries. No external Python dependencies."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile

DIST = Path(__file__).resolve().parent
ROOT = DIST.parent
EXT = ".exe" if os.name == "nt" else ""
CLUSTER = DIST / "target" / "release" / ("mud-cluster" + EXT)


def check_isolation():
    tree = subprocess.check_output(
        ["cargo", "tree", "--workspace", "--locked", "--prefix", "none"],
        cwd=ROOT, text=True,
    )
    assert "mud-cluster" not in tree, tree
    for source in [ROOT / "target" / "release" / ("mud" + EXT), CLUSTER]:
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(shutil.copy2(source, tmp))
            env = {k: os.environ[k] for k in ("SystemRoot", "TEMP", "TMP") if k in os.environ}
            result = subprocess.run(
                [binary], env=env, cwd=tmp, check=True, timeout=20,
                input='Player("tom")\nCanPlay(p) :- Player(p)\n?CanPlay(name)\n',
                capture_output=True, text=True,
            )
            replies = list(map(json.loads, result.stdout.splitlines()))
            assert len(replies) == 3 and replies[-1] == {"rows": [{"name": "tom"}]}, replies
            assert list(Path(tmp).iterdir()) == [binary]
        print(f"{source.name} ran alone with no arguments or configuration")


def check_worker_loss():
    with tempfile.TemporaryDirectory() as state:
        cmd = [CLUSTER, "--state", state]
        with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as proc:
            def call(line):
                proc.stdin.write(line + "\n")
                proc.stdin.flush()
                return json.loads(proc.stdout.readline())

            assert call('{"epoch":1,"changes":["A(0)","A(1)"]}')["epoch"] == 1
            assert call("checkpoint")["checkpoint"] == 1
            assert call("-A(0)")["epoch"] == 2
            children = subprocess.check_output(
                ["ps", "--ppid", str(proc.pid), "-o", "pid="], text=True,
            ).split()
            assert len(children) == 2
            os.kill(int(children[0]), signal.SIGKILL)
            request = '{"epoch":3,"changes":["A(0)","-A(1)"]}\n'
            out, err = proc.communicate(request, timeout=20)
            assert proc.returncode != 0 and not out, (out, err)
        restored = subprocess.run(
            cmd, input="status\n?A(x)\n" + request + request + "?A(x)\n",
            capture_output=True, text=True, timeout=20, check=True,
        )
        status, before, commit, retry, after = map(json.loads, restored.stdout.splitlines())
        assert status["epoch"] == 2 and before == {"rows": [{"x": 1}]}
        assert commit["epoch"] == 3 and retry == commit and after == {"rows": [{"x": 0}]}
        print("Worker loss stopped the coordinator and the batch retried cleanly")


if __name__ == "__main__":
    check_isolation()
    if sys.platform == "linux":
        check_worker_loss()
