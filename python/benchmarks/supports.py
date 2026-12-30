"""Compare retraction of one support with removal of the last support."""
import argparse
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def run(args, sources):
    engine = Engine(threads=args.threads)
    engine.subscribe([])
    rules = [f"Access(x) :- Source{i}(x)" for i in range(sources)]
    prev = "Access"
    for i in range(args.depth):
        rules.append(f"View{i}(x) :- {prev}(x)")
        prev = f"View{i}"
    engine.apply(rules)
    for i in range(sources):
        engine.apply_facts((f"Source{i}", x) for x in range(args.rows))
    engine.subscribe([prev])
    keys = [("Source0", i) for i in range(args.batch)]
    expected = args.batch if sources == 1 else 0

    def sample():
        start = perf_counter_ns()
        lost = engine.apply_facts(remove=keys)
        middle = perf_counter_ns()
        gained = engine.apply_facts(add=keys)
        end = perf_counter_ns()
        assert len(lost["removed"]) == expected and not lost["added"]
        assert lost["removed"] == gained["added"] and not gained["removed"]
        assert engine.tables(prev)[0]["count"] == args.rows
        return (middle - start) / 1e6, (end - middle) / 1e6

    sample()
    samples = [sample() for _ in range(args.repeats)]
    remove, add = map(median, zip(*samples))
    pair = median(a + b for a, b in samples)
    print(f"{sources:8} {remove:10.3f} {add:10.3f} {pair:10.3f}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=int, default=4096)
    parser.add_argument("--batch", type=int, default=1024)
    parser.add_argument("--sources", nargs="+", type=int, default=[1, 2, 8])
    parser.add_argument("--depth", type=int, default=6)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=11)
    args = parser.parse_args()
    if (min(args.sources + [args.threads, args.batch, args.repeats]) < 1
            or args.depth < 0 or args.batch > args.rows):
        parser.error("use positive sizes, batch <= rows and depth >= 0")
    print(f"resinten-mud {__version__}, {args.rows} rows per source, {args.depth} downstream "
          f"views, batch {args.batch}, {args.threads} thread(s), median ms of {args.repeats}")
    print(" sources     remove        add       pair")
    for n in args.sources:
        run(args, n)
