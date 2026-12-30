"""Run with each installed wheel. Timings include Python result conversion."""
import argparse
from random import Random
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def measure(operation, repeats, iterations=1):
    samples = []
    for _ in range(repeats):
        start = perf_counter_ns()
        for _ in range(iterations):
            operation()
        samples.append((perf_counter_ns() - start) / iterations / 1000)
    return median(samples)


def run(args, native=False, indexed=False, filtered=False):
    e = Engine()
    if indexed:
        e.create_index("Watch", [0, 1, 2])
        e.create_index("Out", [1, 2])
    if filtered:
        e.subscribe(["Out"])

    e.apply(['Matched(t,x,tag) :- EntSource(t,x), Watch(t,x,"active",tag)',
             'Out(tag,t,x) :- Matched(t,x,tag), Allowed(t,tag)'])
    tenants = [f"tenant-{n}" for n in range(args.size)]
    entities = [f"entity-{n}" for n in range(args.size)]
    pairs = [(t, x) for t in tenants for x in entities]
    selected = Random(42).sample(pairs, args.batch)
    # Setup is untimed. Use the same fixed, quote-free identifiers in both APIs.
    e.apply([f'Watch("{t}","{x}","active","read")' for t, x in pairs]
            + [f'Allowed("{t}","read")' for t in tenants])

    def update(add):
        if native:
            facts = [("EntSource", t, x) for t, x in selected]
            return e.apply_facts(add=facts) if add else e.apply_facts(remove=facts)
        prefix = "" if add else "-"
        return e.apply([f'{prefix}EntSource("{t}","{x}")' for t, x in selected])

    expected = args.batch * (1 if filtered else 3)
    assert len(update(True)["added"]) == expected
    t, x = selected[0]
    query = f'Out(tag,"{t}","{x}")'
    ground = f'Out("read","{t}","{x}")'
    assert e.query(query) == [{"tag": "read"}] and e.exists(ground)
    assert len(update(False)["removed"]) == expected and not e.exists(ground)

    # Time the two commits separately so deletion and rederivation are visible.
    adds, removes = [], []
    for _ in range(args.repeats):
        adds.append(measure(lambda: update(True), 1))
        removes.append(measure(lambda: update(False), 1))
    # Populate every pair for the read benchmark, including both index columns.
    e.apply([f'EntSource("{a}","{b}")' for a, b in pairs])
    assert e.tables("Out")[0]["count"] == len(pairs)
    reads = [lambda: e.query(query), lambda: e.exists(ground)]
    if hasattr(e, "contains"):
        assert e.contains("Out", "read", t, x)
        reads.append(lambda: e.contains("Out", "read", t, x))
    times = [measure(op, args.repeats, 200) for op in reads]
    label = "tuples" if native else "text"
    if indexed:
        label += "+indexes"
    if filtered:
        label += "+Out"
    print(f"{label:21} {median(adds):9.1f} {median(removes):9.1f}",
          " ".join(f"{n:9.3f}" for n in times))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--size", type=int, default=96, help="tenants and entities per tenant")
    parser.add_argument("--batch", type=int, default=128)
    parser.add_argument("--repeats", type=int, default=15)
    args = parser.parse_args()
    if args.size < 1 or not 1 <= args.batch <= args.size**2 or args.repeats < 1:
        parser.error("choose positive sizes and a batch no larger than size squared")
    print(f"resinten-mud {__version__}, {args.size**2} pairs, {args.batch} changes/commit, "
          f"medians of {args.repeats} samples (µs)")
    print("mode                        add    remove     query    exists  contains")
    run(args)
    if hasattr(Engine, "apply_facts"):
        run(args, True)
        run(args, True, True)
        run(args, True, True, True)
