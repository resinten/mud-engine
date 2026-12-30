"""Interleave equivalent worlds and compare synchronous propagation at commit."""
import argparse
from random import Random
from statistics import median
from time import perf_counter_ns, process_time_ns

from resinten_mud import Engine, __version__


def world(threads, rows, rules, output):
    e = Engine(threads=threads)
    e.subscribe([])
    # Bound setup memory. Every entity belongs to exactly one policy group.
    for start in range(0, rows, 8192):
        e.apply_facts(add=(("Catalog", x, x % rules)
                           for x in range(start, min(start + 8192, rows))))
    e.apply_facts(add=[("Policy", k, k) for k in range(rules)])
    e.create_index("Policy", [0, 1])
    e.apply([f"Out(x,{k}) :- Active(x), Catalog(x,g), Policy(g,{k})"
             for k in range(rules)])
    if output:
        e.subscribe(["Out"])
    return e


def measure(e, facts, add, args):
    if args.api == "commit":
        e.execute("begin")
        prefix = "" if add else "-"
        for _, x in facts:
            e.execute(f"{prefix}Active({x})")
        cpu = process_time_ns()
        start = perf_counter_ns()
        delta = e.execute("commit")
    else:
        cpu = process_time_ns()
        start = perf_counter_ns()
        delta = e.apply_facts(add=facts) if add else e.apply_facts(remove=facts)
    elapsed = (perf_counter_ns() - start) / 1e6
    cpu = (process_time_ns() - cpu) / 1e6
    expected = len(facts) if add else 0
    assert e.tables("Out")[0]["count"] == expected
    assert len(delta["added" if add else "removed"]) == (len(facts) if args.output else 0)
    assert not delta["removed" if add else "added"]
    return elapsed, cpu


def run(args, rows, rules):
    engines = [world(t, rows, rules, args.output) for t in args.threads]
    for batch in args.batches:
        if batch > rows:
            continue
        times = {t: [] for t in args.threads}
        rng = Random(42)
        for i in range(args.repeats + 1):
            facts = [("Active", x) for x in rng.sample(range(rows), batch)]
            # Rotate who goes first and use identical inputs for all engines.
            for e in engines[i % len(engines):] + engines[:i % len(engines)]:
                add, add_cpu = measure(e, facts, True, args)
                remove, remove_cpu = measure(e, facts, False, args)
                if i:
                    times[e.threads].append((add, remove, add_cpu + remove_cpu))
        baseline = median(a + b for a, b, _ in times[1])
        for t, samples in times.items():
            add, remove, cpu = map(median, zip(*samples))
            total = median(a + b for a, b, _ in samples)
            print(f"{rows:9} {rules:6} {batch:7} {t:7} {add:10.3f} {remove:10.3f}"
                  f" {total:10.3f} {baseline / total:7.2f}x {cpu:10.3f}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name, default in [("threads", [1, 2]), ("rows", [10000, 100000]),
                          ("rules", [1, 64]), ("batches", [32, 1024, 8192])]:
        parser.add_argument("--" + name, type=int, nargs="+", default=default)
    parser.add_argument("--repeats", type=int, default=7)
    parser.add_argument("--api", choices=["commit", "facts"], default="commit")
    parser.add_argument("--output", action="store_true", help="include Out results in timings")
    args = parser.parse_args()
    if min(args.threads + args.rows + args.rules + args.batches + [args.repeats]) < 1:
        parser.error("all values must be positive")
    if 1 not in args.threads or len(set(args.threads)) != len(args.threads):
        parser.error("use distinct thread counts including 1")
    if min(args.batches) > min(args.rows):
        parser.error("each dataset must fit at least one batch size")
    print(f"resinten-mud {__version__}, {args.api}, output={args.output}, "
          f"median ms over {args.repeats} repetitions")
    print("     rows  rules   batch threads        add     remove       pair  speedup     CPU ms")
    for rows in args.rows:
        for rules in args.rules:
            run(args, rows, rules)
