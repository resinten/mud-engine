"""Compare batched and individual lookups on identical, prebuilt inputs."""
import argparse
from random import Random
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def compare(label, single, batch, repeats):
    assert single() == batch(), label
    samples = [[], []]
    for i in range(repeats):
        for j in (i % 2, 1 - i % 2):
            op = (single, batch)[j]
            start = perf_counter_ns()
            result = op()
            samples[j].append((perf_counter_ns() - start) / 1e6)
            del result
    old, new = map(median, samples)
    print(f"{label:20} {old:9.3f} {new:9.3f} {old/new:7.2f}x")


def run(size, batch, repeats):
    e = Engine()
    e.subscribe([])
    e.create_index("Watch", [0, 1])
    e.execute("Out(t,x) :- Watch(t,x,_,_)")
    tenants = [f"tenant-{i}" for i in range(size)]
    entities = [f"entity-{i}" for i in range(size)]
    # Half the pairs exist. Both values are known even on misses.
    for i, tenant in enumerate(tenants):
        e.apply_facts(("Watch", tenant, entities[j], tag, k)
                      for j in range(i % 2, size, 2)
                      for k, tag in enumerate(["a", "b"]))
    rng = Random(42)
    pairs = [(rng.choice(tenants), rng.choice(entities)) for _ in range(batch)]
    patterns = [(t, x, None, None) for t, x in pairs]
    queries = [f'Watch("{t}","{x}",a,b)' for t, x in pairs]
    print(f"resinten-mud {__version__}, {size**2} Watch rows, {batch} probes, "
          f"median ms over {repeats} samples")
    print("operation               single     batch  speedup")
    compare("contains_many", lambda: [e.contains("Out", t, x) for t, x in pairs],
            lambda: e.contains_many("Out", pairs), repeats)
    compare("query_many", lambda: [[(r["a"], r["b"]) for r in e.query(q)] for q in queries],
            lambda: e.query_many("Watch", patterns), repeats)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--size", type=int, default=320)
    parser.add_argument("--batch", type=int, default=10000)
    parser.add_argument("--repeats", type=int, default=15)
    args = parser.parse_args()
    if min(args.size, args.batch, args.repeats) < 1 or args.size % 2:
        parser.error("use positive arguments and an even --size")
    run(args.size, args.batch, args.repeats)
