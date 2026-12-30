"""Compare rule dispatch across installed release wheels with fixed output size."""
import argparse
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def run(args, rules, dense):
    world = Engine(threads=args.threads)
    world.subscribe([])
    # Four rules always fire. The extra rules either depend on unrelated
    # predicates, or depend on Active but fail a join against an empty table.
    source = "Active" if dense else "Idle"
    world.apply([f"Hit{i}(x) :- Active(x)" for i in range(4)] +
                [f"Other{i}(x) :- {source}(x), Filter{i}(x)" for i in range(4, rules)])
    assert len(world.rules()) == rules

    def commit(add):
        prefix = "" if add else "-"
        world.execute("begin")
        for x in range(args.batch):
            world.execute(f"{prefix}Active({x})")
        start = perf_counter_ns()
        world.execute("commit")
        elapsed = (perf_counter_ns() - start) / 1e6
        expected = args.batch if add else 0
        assert [t["count"] for t in world.tables("Hit")] == [expected] * 4
        assert not any(t["count"] for t in world.tables("Other"))
        return elapsed

    commit(True)
    commit(False)
    samples = [(commit(True), commit(False)) for _ in range(args.repeats)]
    add, remove = map(median, zip(*samples))
    pair = median(a + b for a, b in samples)
    print(f"{rules:6} {rules if dense else 4:10} {add:10.3f} {remove:10.3f} {pair:10.3f}",
          flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rules", nargs="+", type=int, default=[4, 64, 512])
    parser.add_argument("--batch", type=int, default=512)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=9)
    args = parser.parse_args()
    if min(args.rules) < 4 or min(args.batch, args.threads, args.repeats) < 1:
        parser.error("choose at least four rules and positive batch, threads and repeats")
    print(f"resinten-mud {__version__}, {args.threads} thread(s), batch {args.batch}, "
          f"median ms over {args.repeats} samples")
    print(" rules  consumers        add     remove       pair")
    for n in args.rules:
        run(args, n, False)
    if max(args.rules) > 4:
        run(args, max(args.rules), True)
