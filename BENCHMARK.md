# Scaling the MUD engine

Run `cargo bench --locked --bench scale` from the repository root. The
[benchmark](benches/scale.rs) uses the public Rust API and no new dependencies.
It runs separately from the normal test suite. It checks result counts, the
point lookup and the exact four-row change to the world. Failed checks stop
the run. Timings are observations, with no pass/fail threshold.

## World simulation

Each player has one location. Ten rooms each have one exit, each exit leads
to a destination in one zone, and each zone requires one key. Five of the ten
keys are enabled. The large world contains 100,035 asserted facts. All
100,000 locations participate in the joins, with 50,000 matching players
in each of the two resulting views.

```prolog
CanGo(p,d) :- At(p,r), Exit(r,d), Zone(d,z), Requires(z,k), Enabled(k)
CanEnter(p,z) :- CanGo(p,d), Zone(d,z)
```

Staging includes formatting and parsing commands in a single transaction.
The first commit builds the fact delta. The second commit installs both
previously staged rules and materializes the views. The ad hoc query runs
the first rule's body and returns all five variables. The full view returns
two columns. Timings include constructing JSON values in memory and exclude
destroying the returned results, encoding them as text, IPC and rendering.

The first timed move moves player 0 from room 0 to room 1. This adds one
location and retracts the previous location and both permissions. The
measurement includes beginning the transaction, staging both changes and
committing. The benchmark then moves 1,000 distinct players
between neighboring rooms, one transaction at a time, checking the number
of insertions and deletions each time. The reported percentiles include
command formatting, parsing, staging, propagation and delta construction.
They exclude result validation and destruction.


## Indexed engine results

Median of three optimized runs on Linux x86-64 (AMD EPYC 9V74, Rust 1.100.1).
The p50 and p95 entries are medians of per-run percentiles. The first move
immediately follows a large query, so it is reported separately. All numbers
are wall-clock measurements on a shared host, not latency guarantees.

| Operation | 5,000 players | 10,000 players | 100,000 players |
|---|---:|---:|---:|
| Stage facts | 4.583 ms | 7.433 ms | 85.929 ms |
| Commit facts | 21.012 ms | 41.683 ms | 564.138 ms |
| Commit both rules | 27.463 ms | 61.967 ms | 1,174.709 ms |
| Read one player | 1.097 ms | 1.139 ms | 5.356 ms |
| Full CanGo view | 5.746 ms | 19.008 ms | 470.812 ms |
| Five-table query | 7.461 ms | 30.146 ms | 474.887 ms |
| First move | 0.129 ms | 1.491 ms | 2.826 ms |
| Repeated moves, p50 | 11.930 µs | 14.180 µs | 16.640 µs |
| Repeated moves, p95 | 37.050 µs | 34.790 µs | 37.880 µs |

## Equal-sized joins

Each player matches one location in `?Player(p), At(p,r)`. Only the query
is timed. The original figures come from [the pre-index benchmark](https://github.com/resinten/mud-engine/blob/b87c137/BENCHMARK.md)
using Rust 1.85.1. Toolchains and host load differ between measurements.

| Rows per table | Original | Indexed |
|---|---:|---:|
| 1,000 | 97.28 ms | 2.52 ms |
| 2,000 | 432.46 ms | 5.57 ms |
| 4,000 | 1,759.68 ms | 16.53 ms |
| 10,000 | — | 58.96 ms |

At 10,000 players the original engine took 715.68 ms for the first move.
It rebuilt both views. The new engine probes hash buckets using the changed
row, then propagates matching consequences. Initial loads still populate
every index. Rules affecting many players can still produce large deltas.
Peak resident memory for the full process rose from about 202 MiB to
259 MiB (Linux getrusage, excluding compilation). The new benchmark also
includes more test cases. The workload measures the Rust library only.

## Tenant and entity lookups in Python

Run the [tenant benchmark](python/benchmarks/tenant.py) in a virtual
environment with the wheel you want to test. To compare with an earlier
wheel, run the same script with the Python interpreter from that wheel's
environment. It skips features the older engine lacks.

```sh
python python/benchmarks/tenant.py --size 96 --batch 128 --repeats 31
```

Each of 96 tenants watches the same 96 entity IDs. Adding an `EntSource`
row joins with `Watch` to derive `Matched`, then joins with `Allowed` to
derive `Out`. Each transaction adds or removes 128 source rows. All-delta
mode returns 384 rows per commit. The `Out` subscription returns 128.
Write timings include building the Python inputs and consuming the return
value. Setup and initial index construction are excluded.

The read test fills all 9,216 pairs. It times a query for the tag given
a tenant and entity, a ground `exists` call and direct `contains` for the
same complete row. Query strings are prebuilt. Each read sample averages
200 calls.

### Local Linux x86-64 results

Medians of five runs with 31 samples each, pinned to one virtual CPU,
CPython 3.12, release wheels. Times varied on this shared machine.
Treat these numbers as observations for this workload.

| Configuration | Add 128 (ms) | Remove 128 (ms) | Query (µs) | Exists (µs) | Contains (µs) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Main 5669af5, text | 6.83 | 6.78 | 12.19 | 1.83 | — |
| Branch, text | 2.68 | 2.44 | 3.98 | 0.81 | 0.41 |
| Branch, tuples | 1.40 | 1.36 | 4.46 | 0.77 | 0.40 |
| Tuples and composite indexes | 1.67 | 1.56 | 2.35 | 0.76 | 0.42 |
| Tuples, composite indexes and only Out deltas | 0.75 | 0.85 | 2.09 | 0.80 | 0.40 |

The indexed runs use `Watch[0,1,2]` and `Out[1,2]`. Indexing narrowed the
tag query from 96 candidate rows to one. Maintaining the extra index on
`Out` costs work on each update. Test the read/write mix you expect in
production. Filtering output also changes how much data reaches Python.
