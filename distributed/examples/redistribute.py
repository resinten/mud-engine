"""Measure the same partitioned world on different worker pools, then move it."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from stream import batch, session


def memory(pid, local):
    if sys.platform != "linux":
        return

    def mib(process):
        for line in Path(f"/proc/{process}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return round(int(line.split()[1]) / 1024, 1)

    print("Coordinator RSS (MiB)", mib(pid))
    if local:
        children = subprocess.check_output(
            ["ps", "--ppid", str(pid), "-o", "pid="], text=True,
        ).split()
        print("Worker RSS (MiB)", [mib(child) for child in children])


def run(args, state):
    def command(count):
        nodes = (["--workers", str(count)] if not args.ssh else
                 [arg for host in args.ssh[:count] for arg in ("--ssh", host)])
        return [args.binary, "--state", state, "--durability", "checkpoint",
                "--checkpoint-interval", "0", "--partitions", str(args.partitions), *nodes]

    with session(command(1)) as call:
        call("subscribe []")
        epoch = 1
        call(batch(epoch, ["Out(t,e) :- Source(t,e,s), Active(t,s), Watch(t,e,k), Enabled(t,k)"]))
        for offset in range(0, args.entities, 1024):
            changes = []
            for e in range(offset, min(offset + 1024, args.entities)):
                t = e % 4096
                changes.extend([f"Source({t},{e},{e})", f"Active({t},{e})",
                                f"Watch({t},{e},{e})", f"Enabled({t},{e})"])
            epoch += 1
            call(batch(epoch, changes))
        assert call("checkpoint")["checkpoint"] == epoch
        expected = call("tables")

    # Fresh restores make allocator history comparable across pool sizes.
    for count in (1, args.workers):
        with session(command(count)) as call:
            status = call("status")
            assert sum(status["worker_rows"]) == 5 * args.entities
            assert call("tables") == expected
            print("Rows per worker", status["worker_rows"])
            memory(call.pid, not args.ssh)
            if count == 1:
                continue
            call("halt")
            moved = call("rebalance")
            print("Moved partitions", moved["moved"])
            assert call("tables") == expected
            assert call("?Out(0,0)") == {"rows": [{}]}
            print("Rebalanced rows", call("status")["worker_rows"])
            call("resume")
            call('subscribe ["Out"]')
            sample = min(1024, args.entities)
            delta = call(batch(epoch + 1, [f"-Active({e},{e})" for e in range(sample)]))
            assert len(delta["removed"]) == sample
            assert {tuple(r["row"]) for r in delta["removed"]} == {(e, e) for e in range(sample)}
            assert call("tables Out")["tables"][0]["count"] == args.entities - sample
            print(f"Verified {sample} retractions after redistribution")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    default = Path(__file__).resolve().parents[1] / "target" / "release"
    parser.add_argument("--binary", default=default / ("mud-cluster.exe" if os.name == "nt" else "mud-cluster"))
    parser.add_argument("--entities", type=int, default=200000)
    parser.add_argument("--partitions", type=int, default=32)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--workers", type=int, default=4)
    group.add_argument("--ssh", action="append", metavar="HOST")
    args = parser.parse_args()
    if args.ssh:
        args.workers = len(args.ssh)
    if args.entities < 1 or not 2 <= args.workers <= args.partitions <= 256:
        parser.error("use a positive entity count and 2 <= workers <= partitions <= 256")
    with tempfile.TemporaryDirectory() as directory:
        run(args, directory)
