"""Compare the same server binary with and without disjoint dispatch."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import csv
import json
from statistics import median
from time import perf_counter

from service import connect, service, DEFAULT


def batches(profile, size, count):
    result = []
    for i in range(count):
        facts = []
        for e in range(i * size, (i + 1) * size):
            # Integer keys 0..3 hash to four distinct partitions and workers.
            t = {"disjoint": i % 4, "overlap": 0, "scatter": e % 4}[profile]
            facts.extend([f"Source({t},{e},{e})", f"Active({t},{e})",
                          f"Watch({t},{e},{e})", f"Enabled({t},{e})"])
        result.append(json.dumps(facts, separators=(",", ":")).encode())
    return result


def run(binary, enabled, payloads, size):
    options = ["--experimental-disjoint"] if enabled else []
    with service(binary, "--workers", "4", "--partitions", "4", *options) as (port, token, _, _), ExitStack() as stack:
        clients = [stack.enter_context(connect(port, token)) for _ in range(4)]
        admin = clients[0]
        assert admin("Out(t,e) :- Source(t,e,s), Active(t,s), Watch(t,e,k), Enabled(t,k)")["epoch"] == 1
        for call in clients:
            assert call("subscribe []")["ok"]

        def writer(i):
            replies = []
            for payload in payloads[i::4]:
                start = perf_counter()
                reply = clients[i](payload)
                elapsed = perf_counter() - start
                assert reply["added"] == reply["removed"] == []
                replies.append((reply["epoch"], elapsed))
            return replies

        with ThreadPoolExecutor(max_workers=4) as pool:
            start = perf_counter()
            results = [v for group in pool.map(writer, range(4)) for v in group]
            elapsed = perf_counter() - start

        assert sorted(x for x, _ in results) == list(range(2, len(payloads) + 2))
        status = admin("status")
        assert admin("tables Out")["tables"][0]["count"] == size * len(payloads)
        assert sum(status["worker_rows"]) == size * len(payloads) * 5
        latencies = sorted(t * 1000 for _, t in results)
        return dict(enabled=enabled, batches=len(results), entities_per_batch=size,
                    facts_s=size * len(results) * 4 / elapsed,
                    p95_ms=latencies[(95 * len(results) - 1) // 100],
                    parallel_transactions=status["parallel_transactions"],
                    parallel_groups=status["parallel_groups"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default=DEFAULT)
    parser.add_argument("--trials", type=int, default=5)
    parser.add_argument("--csv", default="disjoint.csv")
    args = parser.parse_args()
    with open(args.csv, "w", newline="") as f:
        writer = None
        for profile in ("disjoint", "overlap", "scatter"):
            inputs = batches(profile, 128, 256)
            records = []
            for trial in range(args.trials):
                for enabled in ((False, True) if trial % 2 == 0 else (True, False)):
                    record = run(args.binary, enabled, inputs, 128)
                    record.update(trial=trial + 1, profile=profile)
                    if not enabled or profile != "disjoint":
                        assert record["parallel_transactions"] == 0
                    if writer is None:
                        writer = csv.DictWriter(f, fieldnames=record.keys(), lineterminator="\n")
                        writer.writeheader()
                    writer.writerow(record)
                    f.flush()
                    records.append(record)
            for enabled in (False, True):
                rows = [r for r in records if r["enabled"] == enabled]
                print(profile, enabled, *(round(median(r[k] for r in rows), 2)
                      for k in ("facts_s", "p95_ms", "parallel_transactions")), flush=True)
