"""Compare the same rules with and without literal dispatch using two installed wheels."""
import argparse
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def run(args, kinds):
    world = Engine(threads=args.threads)
    world.subscribe([])
    # Only the first rule for each kind has a matching Enabled fact.
    # This holds the number of derived rows constant as selectivity varies.
    world.apply_facts(("Enabled", i) for i in range(kinds))
    world.apply([f"Out(x,{i}) :- Watch(x,{i % kinds}), Enabled({i})"
                 for i in range(args.rules)])

    def commit(add):
        prefix = "" if add else "-"
        world.execute("begin")
        for x in range(args.batch):
            world.execute(f"{prefix}Watch({x},{x % kinds})")
        start = perf_counter_ns()
        world.execute("commit")
        elapsed = (perf_counter_ns() - start) / 1e6
        assert world.tables("Out")[0]["count"] == (args.batch if add else 0)
        return elapsed

    commit(True)
    assert all(world.contains("Out", x, x % kinds) for x in range(args.batch))
    commit(False)
    pairs = [(commit(True), commit(False)) for _ in range(args.repeats)]
    add, remove = map(median, zip(*pairs))
    pair = median(a + b for a, b in pairs)
    print(f"{kinds:6} {args.rules // kinds:10} {add:10.3f} {remove:10.3f} {pair:10.3f}",
          flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rules", type=int, default=256)
    parser.add_argument("--kinds", nargs="+", type=int, default=[1, 16, 256])
    parser.add_argument("--batch", type=int, default=512)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=9)
    args = parser.parse_args()
    if min(args.kinds + [args.rules, args.batch, args.threads, args.repeats]) < 1:
        parser.error("use positive values")
    if any(args.rules % k for k in args.kinds):
        parser.error("each kind count must divide the rule count")
    print(f"resinten-mud {__version__}, {args.rules} rules, {args.threads} thread(s), "
          f"batch {args.batch}, median ms over {args.repeats} samples")
    print(" kinds  matching        add     remove       pair")
    for k in args.kinds:
        run(args, k)
