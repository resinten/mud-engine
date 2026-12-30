"""Compare the same query as text, a prepared handle and a parameter batch."""
import argparse
import json
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def compare(engine, keys, join, repeats):
    def pattern(t, x):
        body = f"Watch({t},{x},tag)"
        if join:
            body += f', Policy({t},tag,action), Enabled({t},tag,"yes")'
        return body

    query = pattern("t", "x")
    # Exclude interpolation and escaping from the text timings.
    texts = [pattern(json.dumps(t), x) for t, x in keys]
    plan = engine.prepare(query, ["t", "x"])
    columns = plan.columns
    expected = [[tuple(row[c] for c in columns) for row in engine.query(text)]
                for text in texts]
    assert all(len(group) == (0 if x < 0 else 2) for (_, x), group in zip(keys, expected))

    def prepare():
        for _ in range(len(keys)):
            engine.prepare(query, ["t", "x"])

    cases = {
        "prepare": prepare,
        "text": lambda: [engine.query(text) for text in texts],
        "single": lambda: [plan.query(*key) for key in keys],
        "batch": lambda: plan.query_many(keys),
    }
    samples = {name: [] for name in cases}
    names = list(cases)
    for i in range(repeats + 1):
        shift = i % len(names)
        for name in names[shift:] + names[:shift]:
            start = perf_counter_ns()
            groups = cases[name]()
            elapsed = perf_counter_ns() - start
            if i:
                samples[name].append(elapsed / 1000 / len(keys))
            if name == "text":
                groups = [[tuple(row[c] for c in columns) for row in group] for group in groups]
            if name != "prepare":
                assert groups == expected
            del groups
    label = "join" if join else "lookup"
    print(label, *(f"{name}={median(values):.3f}" for name, values in samples.items()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", type=int, default=1024)
    parser.add_argument("--repeats", type=int, default=12)
    args = parser.parse_args()
    if min(args.batch, args.repeats) < 1:
        parser.error("batch size and repeat count must be positive")
    e = Engine()
    e.subscribe([])
    for table in ["Watch", "Policy", "Enabled"]:
        e.create_index(table, [0, 1])
    tenants = [f"tenant-{i}" for i in range(32)]
    e.apply_facts(("Watch", t, x, k) for t in tenants for x in range(256) for k in range(2))
    e.apply_facts(("Policy", t, k, f"action-{k}") for t in tenants for k in range(2))
    e.apply_facts(("Enabled", t, k, "yes") for t in tenants for k in range(2))
    keys = [(tenants[i % 32], (i * 29 + i // 32) % 256 if i % 4 else -1)
            for i in range(args.batch)]
    print(f"{__version__} batch={args.batch} median of {args.repeats}, microseconds per input")
    for join in [False, True]:
        compare(e, keys, join, args.repeats)
