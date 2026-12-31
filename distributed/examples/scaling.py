"""Strong scaling through TCP with a fixed workload and a fresh cluster per run."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import csv
import json
import math
import os
from pathlib import Path
import sys
from statistics import median
from time import perf_counter
from service import connect, service, DEFAULT


def tenant(i, skew):
    if not skew:
        return i % 1200
    # 19 of 1,200 keys receive 54% of the entities, spread across batches.
    block, offset = divmod(i, 100)
    return ((block * 54 + offset) % 19 if offset < 54
            else 19 + (block * 46 + offset - 54) % 1181)


def prepare(args):
    batches = []
    for start in range(0, args.entities, args.batch):
        lines = []
        for i in range(start, min(start + args.batch, args.entities)):
            t = tenant(i, args.skew)
            lines.extend([f"Source({t},{i},{i})", f"Active({t},{i})",
                          f"Watch({t},{i},{i})", f"Enabled({t},{i})"])
        batches.append(json.dumps(lines, separators=(",", ":")).encode())
    return batches


def cpu_seconds(pid):
    # Linux CPU time for the coordinator process alone, excluding workers.
    if sys.platform != "linux":
        return None
    data = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(data[11]) + int(data[12])) / os.sysconf("SC_CLK_TCK")


def run(args, count, batches):
    nodes = (["--workers", str(count)] if not args.ssh else
             [s for name in args.ssh[:count] for s in ("--ssh", name)])
    options = ["--partitions", str(args.partitions)]
    if args.dedicate:
        options += ["--dedicate", json.dumps(list(range(19)))]
    with service(args.binary, *nodes, *options) as (port, token, _, proc), ExitStack() as stack:
        calls = [stack.enter_context(connect(port, token)) for _ in range(args.clients)]
        admin = calls[0]
        first = admin("Out(t,e) :- Source(t,e,s), Active(t,s), Watch(t,e,k), Enabled(t,k)")
        assert first["epoch"] == 1
        for call in calls:
            assert call("subscribe []")["ok"]

        def send(i):
            samples = []
            for data in batches[i::args.clients]:
                start = perf_counter()
                result = calls[i](data)
                elapsed = perf_counter() - start
                assert result["added"] == result["removed"] == [], result
                samples.append((result["epoch"], elapsed))
            return samples

        with ThreadPoolExecutor(max_workers=args.clients) as pool:
            before = cpu_seconds(proc.pid)
            start = perf_counter()
            samples = [s for group in pool.map(send, range(args.clients)) for s in group]
            elapsed = perf_counter() - start
            cpu = None if before is None else (cpu_seconds(proc.pid) - before) / elapsed
        assert sorted(s[0] for s in samples) == list(range(2, len(batches) + 2))
        assert admin("tables Out")["tables"][0]["count"] == args.entities
        status = admin("status")
        assert sum(status["worker_rows"]) == 5 * args.entities
        assert admin('subscribe ["Out"]')["ok"]
        sample = min(256, args.entities)
        delta = admin(json.dumps([f"-Active({tenant(i, args.skew)},{i})" for i in range(sample)]))
        assert len(delta["removed"]) == sample
        assert {(r["table"], *r["row"]) for r in delta["removed"]} == {
            ("Out", tenant(i, args.skew), i) for i in range(sample)}
        assert admin("tables Out")["tables"][0]["count"] == args.entities - sample
        times = sorted(s[1] * 1000 for s in samples)
        return dict(workers=count, clients=args.clients, partitions=args.partitions,
                    skew=args.skew, dedicated=args.dedicate, coordinator_cores=cpu,
                    entities=args.entities, batch=args.batch,
                    seconds=elapsed, facts_s=4 * args.entities / elapsed,
                    p95_ms=times[math.ceil(.95 * len(times)) - 1],
                    worker_rows=json.dumps(status["worker_rows"]))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", default=DEFAULT)
    p.add_argument("--ssh", action="append", metavar="HOST")
    p.add_argument("--counts", type=int, nargs="+", default=[1, 2, 4])
    p.add_argument("--clients", type=int, default=4)
    p.add_argument("--partitions", type=int, default=8)
    p.add_argument("--entities", type=int, default=32768)
    p.add_argument("--batch", type=int, default=1024, help="entities per transaction")
    p.add_argument("--trials", type=int, default=3)
    p.add_argument("--skew", action="store_true", help="concentrate 54% of input in 19 keys")
    p.add_argument("--dedicate", action="store_true", help="give the first 19 keys individual partitions")
    p.add_argument("--csv")
    args = p.parse_args()
    if (args.counts[0] != 1 or min(args.counts) < 1 or max(args.counts) > args.partitions
            or args.partitions > 256 or args.trials < 1 or args.batch < 1
            or not 1 <= args.clients <= 64 or args.entities < args.clients * args.batch
            or (args.ssh and len(args.ssh) < max(args.counts))):
        p.error("start with 1 worker, supply enough hosts, partitions and batches for all clients")
    batches = prepare(args)
    records = []
    for trial in range(args.trials):
        for count in (args.counts if trial % 2 == 0 else reversed(args.counts)):
            row = run(args, count, batches)
            row.update(trial=trial + 1, transport="ssh" if args.ssh else "local")
            records.append(row)
            print(f"Trial {trial+1} workers={count} {row['facts_s']:,.0f} facts/s", flush=True)
    if args.csv:
        with open(args.csv, "w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=records[0].keys(), lineterminator="\n")
            writer.writeheader()
            writer.writerows(records)
    print("workers   facts/s   speedup   efficiency   batch p95 ms")
    for count in args.counts:
        rows = [r for r in records if r["workers"] == count]
        rate = median(r["facts_s"] for r in rows)
        if count == 1:
            baseline = rate
        speedup = rate / baseline
        print(f"{count:7} {rate:9,.0f} {speedup:8.2f}x {speedup/count:11.1%}"
              f" {median(r['p95_ms'] for r in rows):14.1f}")


if __name__ == "__main__":
    main()
