"""Run each API in a fresh process for independent peak RSS measurements."""
import argparse
import json
import sys
from time import perf_counter

from resinten_mud import Engine

try:
    import resource
except ImportError:
    resource = None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--api", choices=("tuples", "arrow"), required=True)
    parser.add_argument("--rows", type=int, default=100_000)
    args = parser.parse_args()
    n = args.rows
    if n <= 0:
        parser.error("--rows must be positive")
    columnar = args.api == "arrow"
    if columnar:
        import pyarrow as pa
        from resinten_mud import arrow

        pa.array(["warmup"])
    e = Engine()
    e.create_index("Watch", [0, 1])
    e.subscribe([])
    labels = [f"t{i}" for i in range(64)]
    tenants = [labels[i % 64] for i in range(n)]
    entities = [i // 64 for i in range(n)]
    outputs = list(range(n))

    start = perf_counter()
    if columnar:
        facts = [pa.array(tenants, type=pa.large_string()), pa.array(entities), pa.array(outputs)]
    else:
        facts = [("Watch", t, k, v) for t, k, v in zip(tenants, entities, outputs)]
    built = perf_counter()
    if columnar:
        arrow.apply_columns(e, "Watch", add=facts)
    else:
        e.apply_facts(add=facts)
    applied = perf_counter()
    # A second client batch, built independently from the original lists.
    if columnar:
        patterns = [pa.array(tenants, type=pa.large_string()), pa.array(entities), None]
    else:
        patterns = [(t, k, None) for t, k in zip(tenants, entities)]
    ready = perf_counter()
    if columnar:
        result = arrow.query_columns(e, "Watch", patterns)
    else:
        result = e.query_many("Watch", patterns)
    done = perf_counter()
    peak = None
    if resource:
        rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        peak = rss / (1024**2 if sys.platform == "darwin" else 1024)

    if columnar:
        assert result.offsets.to_pylist() == list(range(n + 1))
        assert len(result.columns) == 1 and result.columns[0].to_pylist() == outputs
    else:
        assert len(result) == n
        assert all(group == [(i,)] for i, group in enumerate(result))

    print(json.dumps(dict(
        api=args.api, rows=n,
        build_facts_ms=1000 * (built - start), apply_ms=1000 * (applied - built),
        build_patterns_ms=1000 * (ready - applied), query_ms=1000 * (done - ready),
        ingest_rows_s=n / (applied - start), lookup_keys_s=n / (done - applied),
        peak_mib=peak,
    )))


if __name__ == "__main__":
    main()
