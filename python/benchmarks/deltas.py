"""Time an atomic change from ownership to sharing, or to disjoint grants."""
import argparse
from statistics import median
from time import perf_counter_ns

from resinten_mud import Engine, __version__


def run(args):
    engine = Engine(threads=args.threads)
    engine.subscribe([])
    rules = ["Access(x) :- Owner(x)", "Access(x) :- Shared(x)"]
    prev = "Access"
    for i in range(args.depth):
        rules.append(f"View{i}(x) :- {prev}(x)")
        prev = f"View{i}"
    engine.apply(rules)
    engine.apply_facts(("Owner", i) for i in range(args.rows))
    engine.subscribe([prev])
    overlap = args.batch * args.overlap // 100
    owners = [("Owner", i) for i in range(args.batch)]
    shared = [("Shared", i if i < overlap else args.rows + i) for i in range(args.batch)]
    expected = args.batch - overlap

    def sample():
        start = perf_counter_ns()
        forward = engine.apply_facts(add=shared, remove=owners)
        middle = perf_counter_ns()
        reverse = engine.apply_facts(add=owners, remove=shared)
        end = perf_counter_ns()
        assert len(forward["added"]) == len(forward["removed"]) == expected
        assert forward["removed"] == reverse["added"]
        assert forward["added"] == reverse["removed"]
        assert engine.tables(prev)[0]["count"] == args.rows
        return (middle - start) / 1e6, (end - middle) / 1e6

    sample()
    times = [t for _ in range(args.repeats) for t in sample()]
    try:
        import resource
        import sys
        peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        rss = f"{peak / (1024 ** (2 if sys.platform == 'darwin' else 1)):.1f} MiB"
    except ImportError:
        rss = "unavailable"
    print(f"{__version__} rows={args.rows} batch={args.batch} depth={args.depth} "
          f"threads={args.threads} overlap={args.overlap}% "
          f"median={median(times):.3f} ms per commit, peak RSS={rss}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=int, default=4096)
    parser.add_argument("--batch", type=int, default=1024)
    parser.add_argument("--depth", type=int, default=6)
    parser.add_argument("--overlap", type=int, default=100, help="percentage retaining access")
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=11)
    args = parser.parse_args()
    if not 0 <= args.overlap <= 100 or args.depth < 0:
        parser.error("use overlap from 0 to 100 and nonnegative depth")
    if min(args.batch, args.repeats, args.threads) < 1 or args.batch > args.rows:
        parser.error("use positive sizes and batch <= rows")
    run(args)
