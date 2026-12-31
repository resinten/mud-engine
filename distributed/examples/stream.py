"""Exercise a multi-join stream, checkpoint and retry against a disposable cluster."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile
from time import perf_counter


@contextmanager
def session(command):
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, encoding="utf-8") as process:
        def call(line):
            process.stdin.write(line + "\n")
            process.stdin.flush()
            result = process.stdout.readline()
            if not result:
                raise RuntimeError("cluster stopped before acknowledging the request")
            reply = json.loads(result)
            if "error" in reply:
                raise RuntimeError(reply["error"])
            return reply

        call.pid = process.pid
        yield call
        process.stdin.close()
        if process.wait():
            raise RuntimeError("cluster exited unsuccessfully")


def batch(epoch, changes):
    return json.dumps({"epoch": epoch, "changes": changes}, separators=(",", ":"))


def run(command, entities):
    with session(command) as call:
        call("subscribe []")
        epoch = 1
        call(batch(epoch, [
            "Out(t,e) :- Source(t,e,s), Active(t,s), Watch(t,e,k), Enabled(t,k)",
        ]))
        start = perf_counter()
        for offset in range(0, entities, 1024):
            changes = []
            for e in range(offset, min(entities, offset + 1024)):
                t = e % 256
                changes.extend([
                    f"Source({t},{e},{e})", f"Active({t},{e})",
                    f"Watch({t},{e},{e})", f"Enabled({t},{e})",
                ])
            epoch += 1
            reply = call(batch(epoch, changes))
            assert reply == {"epoch": epoch, "added": [], "removed": []}
        elapsed = perf_counter() - start
        assert call("tables Out")["tables"][0]["count"] == entities
        print(f"{4*entities:,} input facts, {entities:,} derived rows in {elapsed:.3f}s")
        print("Rows on each worker", [s["rows"] for s in call("status")["shards"]])
        start = perf_counter()
        call("checkpoint")
        print(f"Checkpoint in {perf_counter() - start:.3f}s")
        call('subscribe ["Out"]')
        count = min(entities, 1024)
        request = batch(epoch + 1, [f"-Active({e % 256},{e})" for e in range(count)])
        delta = call(request)
        assert not delta["added"] and len(delta["removed"]) == count
        assert {tuple(r["row"]) for r in delta["removed"]} == {(e % 256, e) for e in range(count)}
    start = perf_counter()
    with session(command) as call:
        assert call("status")["epoch"] == epoch + 1
        print(f"Restart and replay in {perf_counter() - start:.3f}s")
        assert call(request) == delta
        assert call("tables Out")["tables"][0]["count"] == entities - count
        assert call("?Out(0,0)") == {"rows": []}
        print(f"Verified {count:,} retractions and the retry response")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "release"
    parser.add_argument("--binary", default=default / ("mud-cluster.exe" if os.name == "nt" else "mud-cluster"))
    parser.add_argument("--entities", type=int, default=25600)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--workers", type=int, default=4)
    group.add_argument("--ssh", action="append", metavar="HOST")
    args = parser.parse_args()
    if args.entities < 1:
        parser.error("--entities must be positive")
    placement = (["--workers", str(args.workers)] if not args.ssh else
                 [arg for host in args.ssh for arg in ("--ssh", host)])
    with tempfile.TemporaryDirectory() as state:
        run([args.binary, "--state", state, *placement], args.entities)
