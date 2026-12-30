"""Compare release wheels with identical inputs, checkpoints and transactions."""
import argparse
import hashlib
import json
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def world(threads):
    e = Engine(threads=threads)
    e.subscribe(["Out", "Reach"])
    for table in ("Watch", "Owner", "Ready", "Enabled", "Hit", "Out"):
        e.create_index(table, [0, 1])
    return e


def populate(e):
    e.apply(["Hit(t,x) :- Watch(t,x,v), Enabled(t,v)",
             "Out(t,x) :- Hit(t,x), Ready(t,x), Owner(t,x)",
             "Reach(x,y) :- Edge(x,y)", "Reach(x,z) :- Reach(x,y), Edge(y,z)"])
    facts = []
    for i in range(16):
        t = f"tenant-{i}"
        facts.extend(("Enabled", t, v) for v in range(256))
        for x in range(1024):
            facts.extend([("Owner", t, x), ("Ready", t, x)])
            facts.extend(("Watch", t, x, x % 64 + 64 * j) for j in range(4))
    assert len(facts) == 102400
    start = perf_counter_ns()
    changes = e.apply_facts(add=facts)
    elapsed = perf_counter_ns() - start
    assert len(changes["added"]) == 16384 and not changes["removed"]
    return elapsed


def replay(e, rounds):
    keys = [(f"tenant-{t}", x) for t in range(16) for x in range(64)]
    owners = [("Owner", t, x) for t, x in keys]
    watches = [("Watch", t, x, x) for t, x in keys]
    replacements = [("Watch", t, x, x + 1) for t, x in keys]
    batches = {
        "visible": [((), owners), (owners, ())],
        "redundant": [((), watches), (watches, ())],
        "replace": [(replacements, watches), (watches, replacements)],
    }
    digest = hashlib.sha256()

    def check(obj):
        digest.update(json.dumps(obj, sort_keys=True, separators=(",", ":")).encode())

    times = {}
    for name, pair in batches.items():
        samples = []
        for _ in range(rounds + 1):
            start = perf_counter_ns()
            removed, added = [e.apply_facts(add=a, remove=r) for a, r in pair]
            samples.append(perf_counter_ns() - start)
            assert len(removed["removed"]) == (1024 if name == "visible" else 0)
            assert removed["removed"] == added["added"]
            assert not removed["added"] and not added["removed"]
            check([removed, added])
        times[name] = median(samples[1:])
        times[name + "_samples"] = samples[1:]
    # Compare the common single-row API separately from the optional bulk API.
    for name in ["contains", "contains_many"]:
        if not hasattr(e, name):
            continue
        samples = []
        for _ in range(rounds + 1):
            start = perf_counter_ns()
            if name == "contains":
                result = [e.contains("Out", t, x) for t, x in keys]
            else:
                result = e.contains_many("Out", keys)
            samples.append(perf_counter_ns() - start)
            assert result == [True] * len(keys)
        times[name] = median(samples[1:])
    # A single changed predicate has one interested rule among 256.
    dispatch = Engine(threads=e.threads)
    dispatch.subscribe([])
    dispatch.apply([f"View{i}(x) :- Input{i}(x)" for i in range(256)])
    inputs = [("Input17", x) for x in range(1024)]
    samples = []
    for _ in range(rounds + 1):
        start = perf_counter_ns()
        dispatch.apply_facts(add=inputs)
        dispatch.apply_facts(remove=inputs)
        samples.append(perf_counter_ns() - start)
        assert dispatch.tables("View17")[0]["count"] == 0
    times["dispatch"] = median(samples[1:])
    times["dispatch_samples"] = samples[1:]
    # Keep correctness checks out of timing and include recursive retractions.
    edges = [("Edge", i, (i + 1) % 24) for i in range(24)]
    for add, remove, expected in [(edges, [], 576), ([], edges[:1], 276),
                                  (edges[:1], [], 576), ([], edges, 0)]:
        check(e.apply_facts(add=add, remove=remove))
        assert e.tables("Reach")[0]["count"] == expected
        check(e.query("Reach(x,y)"))
    check(e.tables())
    check(e.rules())
    for table in e.tables():
        args = ",".join(f"x{i}" for i in range(table["arity"]))
        check(e.query(f"{table['name']}({args})"))
    return times, digest.hexdigest()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint", type=Path)
    parser.add_argument("--create", action="store_true")
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--threads", type=int, default=1)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("rounds must be positive")
    engine = world(args.threads)
    ingest = populate(engine)
    if args.create:
        if args.checkpoint.exists():
            parser.error("choose a new path to create the baseline checkpoint")
        engine.save(args.checkpoint)
    else:
        del engine
        engine = world(args.threads)
        start = perf_counter_ns()
        engine.load(args.checkpoint)
        restore = perf_counter_ns() - start
        timings, digest = replay(engine, args.rounds)
        print(json.dumps(dict(version=__version__, digest=digest,
                              ingest=ingest, restore=restore, **timings)))
