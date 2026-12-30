"""Time complete structured add/remove calls against a wheel with or without profiling."""
import argparse
from statistics import median
from time import perf_counter_ns, process_time_ns

from resinten_mud import Engine, __version__


def run(args):
    e = Engine(threads=args.threads)
    e.subscribe([])
    e.create_index("Watch", [0, 1])
    e.apply(["Hit(t, x, v) :- Request(t, x), Watch(t, x, v), Enabled(v)",
             "Out(t, x) :- Hit(t, x, _)"])
    requests = [("Request", i % 32, i // 32) for i in range(args.batch)]
    e.apply_facts(add=[("Enabled", i) for i in range(2)] +
                  [("Watch", t, x, i) for _, t, x in requests for i in range(2)])
    if args.profile:
        e.set_profiling(True)

    def pair():
        cpu = process_time_ns()
        start = perf_counter_ns()
        e.apply_facts(add=requests)
        added = perf_counter_ns() - start
        added_cpu = process_time_ns() - cpu
        assert e.tables("Out")[0]["count"] == args.batch
        cpu = process_time_ns()
        start = perf_counter_ns()
        e.apply_facts(remove=requests)
        removed = perf_counter_ns() - start
        removed_cpu = process_time_ns() - cpu
        assert e.tables("Out")[0]["count"] == 0
        if args.profile:
            assert e.last_profile()["derivations"] == 4 * args.batch
        return (added + removed) / 1e6, (added_cpu + removed_cpu) / 1e6

    pair()
    pair()
    wall, cpu = map(median, zip(*(pair() for _ in range(args.repeats))))
    print(__version__, "on" if args.profile else "off", args.threads, args.batch,
          f"{wall:.3f} wall {cpu:.3f} CPU ms/pair")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--batch", type=int, default=4096)
    parser.add_argument("--repeats", type=int, default=9)
    parser.add_argument("--profile", action="store_true")
    args = parser.parse_args()
    if min(args.threads, args.batch, args.repeats) < 1:
        parser.error("use positive values")
    run(args)
