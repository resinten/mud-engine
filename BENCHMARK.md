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

## Parallel commit experiment

Compare one and several threads **with the same experimental wheel**.
The [driver](python/benchmarks/propagation.py) creates a separate engine
for each thread count, so allow enough RAM for multiple copies of the
catalog. For a production-sized replay, use one process at a time with
the same checkpoint and sequence of changes.

```sh
python python/benchmarks/propagation.py --threads 1 2 3
python python/benchmarks/propagation.py --rows 500000 --rules 1 64 --batches 1024 8192 --threads 1 2 --api facts --output --repeats 9
python python/benchmarks/propagation.py --rows 100000 --rules 256 --batches 128 2048 --threads 1 2 3
```

Each entity belongs to one group in `Catalog`. For every group number
`k`, a separate rule derives `Out(x,k)` from `Active(x)`, `Catalog(x,g)`
and `Policy(g,k)` with `k` fixed in the rule. Each active entity produces
one output regardless of rule count. Increasing the number of rules makes
the engine check more joins per change. Increasing the catalog size grows
the index working set without increasing the number of matches.

Each sample adds a random batch of distinct entities and retracts that
same batch. All engines see identical changes. The driver rotates their
order, skips one warm-up pair per batch size, and checks the view count
and delta sizes after each commit. Times are medians in milliseconds.
The pair column is the median of the sums, so it can differ from the sum
of the two medians. Speedup divides the one-thread pair time by the
selected budget's pair time. CPU ms includes all threads in the process.

By default only the two synchronous `commit` calls are timed. Staging,
setup and verification are excluded, and subscriptions are empty.
`--api facts` times the complete `apply_facts` calls with prepared tuples.
`--output` includes returning all changed `Out` rows to Python.

### Measurements

Linux x86-64, CPython 3.12, release wheel 0.1.2.dev2, three visible virtual
CPUs with a quota of two CPU-seconds per second. Timings on this shared
host vary. Three workers test oversubscription. The initial commit-only
sweep used seven samples per configuration.

| Catalog | Rules | Batch | 1 thread (ms) | 2 threads (ms) | 3 threads (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 1 | 1,024 | 11.47 | 14.16 | 13.32 |
| 10,000 | 1 | 8,192 | 137.58 | 150.25 | 150.72 |
| 10,000 | 64 | 1,024 | 76.00 | 64.48 | 70.40 |
| 10,000 | 64 | 8,192 | 513.77 | 513.19 | 486.39 |
| 100,000 | 1 | 1,024 | 11.06 | 11.96 | 10.87 |
| 100,000 | 1 | 8,192 | 126.69 | 121.25 | 126.73 |
| 100,000 | 64 | 1,024 | 64.24 | 49.83 | 46.29 |
| 100,000 | 64 | 8,192 | 704.88 | 525.91 | 619.31 |

The 32-row controls stayed on the serial path. Their timing differences
reflect measurement variability. The largest 100,000-row case overlapped
the start of a local build. A separate nine-sample repeat with no build
running took 676.87, 487.43 and 664.47 ms for one, two and three threads.
The two-thread run cut elapsed time by 28% while using 29% more CPU time
(863.20 versus 671.46 CPU ms).

With prepared `apply_facts` input and `Out` subscriptions, nine samples per
configuration on 500,000 catalog rows gave the following pair times.

| Rules | Batch | 1 thread (ms) | 2 threads (ms) | CPU ms, 1 thread | CPU ms, 2 threads |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1,024 | 17.44 | 20.00 | 17.47 | 22.03 |
| 1 | 8,192 | 236.80 | 250.84 | 236.81 | 283.23 |
| 64 | 1,024 | 78.14 | 75.58 | 78.16 | 126.67 |
| 64 | 8,192 | 671.06 | 792.74 | 670.07 | 1,284.53 |

Two threads used more CPU time in every case here. At 64 rules and
8,192 changes the median add time fell from 326 to 306 ms, but removal
rose from 340 to 408 ms. This experiment changes both catalog size and
API compared with the first sweep. It cannot isolate a cost for Python
conversion or scheduling alone.

With 256 rules, 100,000 rows, empty subscriptions and only `commit` timed,
the seven-sample medians show where a second thread helped latency.

| Batch | 1 thread (ms) | 2 threads (ms) | 3 threads (ms) | CPU ms, 1 thread | CPU ms, 2 threads |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 128 | 48.27 | 36.81 | 42.02 | 48.86 | 67.61 |
| 2,048 | 518.76 | 469.58 | 488.53 | 518.45 | 903.77 |

**Recommendation.** Keep one thread for low CPU cost or cheap rules.
Try two for expensive joins if wall time is the priority. Compare adds and
removals separately with the subscriptions used in production. A large
transaction alone does not predict a win. These are synthetic runs and
the worker threshold of 128 is experimental.

## Rule dependency indexes

Run the [dispatch benchmark](python/benchmarks/dispatch.py) from this
branch with each installed wheel. The same script works on main at
`681eaa6` and on `perf/rule-dispatch`.

```sh
python python/benchmarks/dispatch.py --rules 4 64 512 --batch 512 --repeats 9
```

Each sample commits 512 additions to `Active`, then commits their
retractions. Four rules each derive one row per input. Extra rules read
an unrelated table, except in the final control where they read `Active`
and join with an empty filter. That keeps the number of output rows
constant. All rows are maintained, with subscriptions empty. Staging and
result checks are outside the timer. The driver skips a warm-up pair.

Local Linux x86-64, CPython 3.12, one thread, release wheels 0.1.2.dev2
and 0.1.2.dev4. Times are medians of five runs' median add-plus-retract
times. Each run has nine measured pairs per configuration.

| Rules | Rules reading Active | Main (ms) | Indexed dispatch (ms) | Speedup |
| ---: | ---: | ---: | ---: | ---: |
| 4 | 4 | 4.84 | 3.69 | 1.31× |
| 64 | 4 | 7.50 | 3.37 | 2.22× |
| 512 | 4 | 33.65 | 4.59 | 7.33× |
| 512 | 512 | 101.66 | 74.89 | 1.36× |

The biggest gain came from skipping unrelated rules. Even in the final
control, dispatch can skip work on derived tables and during rederivation.
At 512 rules with four consumers, individual run medians ranged from
26.37 to 37.51 ms on main and 3.87 to 6.59 ms on the branch. Smaller
differences are sensitive to noise on the shared host. These synthetic
timings exclude rule installation and removal. Removing a rule scans
the affected tables' dependency lists.

## Bulk reads from Python

Run `python python/benchmarks/bulk.py --size 320 --batch 10000 --repeats 15`
with the [bulk benchmark](python/benchmarks/bulk.py) and the branch wheel
installed. The driver creates 102,400 `Watch` facts and 51,200 derived
`Out` pairs. Half the tenant/entity combinations exist. Every individual
tenant and entity is present, so misses exercise indexes too.

The benchmark times 10,000 deterministic random probes. Membership uses
the derived view. The lookup projects two columns of `Watch` using a
composite index on the first two. Each hit returns two tuples. Both input
tuples and Datalog queries are prepared before timing. The individual
query baseline converts the returned dictionaries to equivalent tuples.
The driver checks equality and alternates the order of the two methods.

Local Linux x86-64, CPython 3.12, release wheel 0.1.2.dev3. Each entry
is the median of three runs' median times on a shared machine.

| Operation | Individual calls | One batch | Speedup |
| --- | ---: | ---: | ---: |
| Membership | 10.16 ms | 8.08 ms | 1.26× |
| Two output columns | 50.40 ms | 14.46 ms | 3.48× |

Membership already uses direct hash probes in both cases. Bulk queries
also avoid parsing each query and building dictionaries. Returned data
volume, key distribution and batch size will affect the savings.

## Literal dispatch

The engine automatically indexes rule body occurrences and heads by
their literal positions and values. Each change probes one bucket per
distinct set of literal positions. A pattern without constants is always
considered. Repeated variables still require a binding check.

Run the [benchmark](python/benchmarks/literals.py) using each release wheel.

```sh
python python/benchmarks/literals.py --rules 256 --kinds 1 16 256 --batch 512 --repeats 9
```

All 256 rules read the same table. Rule number `i` has the form
`Out(x,i) :- Watch(x,k), Enabled(i)` with the numbers substituted as
literals and `k = i % kinds`. One rule per kind has a matching enabled
fact. This keeps the output at one row per input. As the number of kinds
increases, fewer body occurrences match each change. The number of
candidate heads for each removed output also drops from 256 to one with
literal dispatch.

Each sample times the commits for adding and removing 512 rows.
Staging, setup, Python output and verification are excluded. The script
checks the result count on every commit and the complete set of expected
outputs after the warm-up addition. The following figures are medians
of seven runs' median pair times on a shared Linux x86-64 host using
CPython 3.12 and one thread. The baseline is the combined bulk lookup
and dependency index commit `a7306a2` (0.1.2.dev5).

| Kinds | Body candidates before → after | Baseline (ms) | Literal dispatch (ms) | Speedup |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 256 → 256 | 28.60 | 30.04 | 0.95× |
| 16 | 256 → 16 | 12.58 | 3.99 | 3.15× |
| 256 | 256 → 1 | 12.05 | 2.13 | 5.67× |

Candidate counts follow from the rule definitions. The benefit is largest
when constants exclude many rules. When all constants match, the extra
probe saves no body checks and the median was about 5% slower. Timing
variation on this host was larger than that small difference.

## Support counts

Use the same script from this checkout with each installed wheel.

```sh
python python/benchmarks/supports.py --rows 4096 --batch 1024 --depth 6 --sources 1 2 8
```

Each source independently derives the same 4,096 Access rows. Six more
views form a chain after Access. Only the last view is subscribed. Each
sample removes 1,024 facts from the first source and then adds them back.
With one source, the whole chain must change. With two or eight sources
the last view must emit nothing. The script checks both deltas and the
restored row count. Times include Python conversion and result delivery
through `apply_facts`. Rule setup and initial population are excluded.

These are median times in milliseconds from three interleaved runs of
11 samples each (median of run medians after warmup) on a shared Linux
x86-64 host with CPython 3.12, release wheels and one engine thread.
The pair is timed across both commits. Main is `681eaa6`, dispatch is
`670fa9a`, and counts is the combined build (0.1.2.dev7).

| Sources | Main remove | Dispatch remove | Counts remove | Main pair | Dispatch pair | Counts pair |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 29.30 | 31.70 | 24.85 | 40.09 | 45.57 | 37.82 |
| 2 | 49.71 | 45.50 | 3.30 | 54.76 | 50.71 | 8.48 |
| 8 | 42.81 | 39.82 | 3.52 | 48.25 | 47.24 | 9.93 |

The combined build completed the two- and eight-source pairs about 6.5×
and 4.9× faster than main. The one-source difference is small relative
to run-to-run variation. These results depend on downstream fan-out and
overlapping proofs. Joins with many matches that differ only in anonymous
columns can cost more to count than an existence check. Checkpoint loads
also rebuild counts. Benchmark these separately on representative data.

Run `cargo test --release --lib metadata_scales -- --nocapture` to inspect
the sparse counter payload. For 1,024 visible Access rows the map had no
entries at one proof, then 1,024 entries from two through eight proofs.
Each holds a shared row pointer and a counter (16 KiB total on this host).
This excludes table metadata, hash capacity, allocator overhead and
temporary work queues. It is not an estimate of process memory.

## Delta consolidation

Use this script from the same checkout with each installed release wheel.
Each invocation runs in a fresh process so peak resident memory can be
measured independently on platforms with Python's `resource` module.

```sh
for overlap in 100 50 0; do
    python python/benchmarks/deltas.py --overlap "$overlap"
done
```

The initial world has 4,096 owners. Ownership and sharing both grant Access,
which feeds six more views. Only the last view is subscribed. One commit
replaces 1,024 owners with 1,024 shares. The next reverses the swap. At
100% overlap the same keys keep access. At 0% every old key loses its last
proof and every new key gains access. The script checks the delta sizes,
reverse changes and restored view count. Timing includes Python conversion,
commit and returned changes. Peak RSS includes setup, Python and the engine.

These are medians across three interleaved runs per configuration on a
shared Linux x86-64 machine with CPython 3.12 and one engine thread. Each
run measures the median of 22 commits after a warm-up pair. The parent is
`perf/mega-optimizations` at `0ba7254` (0.1.2.dev7). The new build is 0.1.2.dev8.

| Overlap | Parent ms | Consolidated ms | Parent peak MiB | Consolidated peak MiB |
| ---: | ---: | ---: | ---: | ---: |
| 100% | 33.61 | 4.09 | 21.1 | 21.1 |
| 50% | 27.16 | 19.56 | 22.2 | 22.3 |
| 0% | 33.39 | 29.11 | 24.1 | 24.3 |

The full swap was about 8.2× faster in this workload. With no overlap the
timings varied widely (25–44 ms on the new build), so the difference is
inconclusive. Pending counts consume temporary space per distinct view
row touched. Hashing can add overhead when few changes cancel.

The Rust test `swap_retains_intermediate_rows_and_matches_immediate_propagation`
compares the same swap with consolidation enabled and disabled. It holds
references to all 7,168 affected Access and downstream rows. Immediate
propagation removed and reinserted all 7,168. Consolidation replaced zero.
Both paths emitted identical deltas for the swap and subsequent loss of
the last proof with one and three threads.

## Compact rows

Run one width per process to isolate peak resident memory. The first
invocation times operations. The second counts allocation calls separately.

```sh
for width in 1 2 3 4 5 8; do
    cargo bench --locked --bench rows -- "$width" 50000
    cargo bench --locked --bench rows -- "$width" 50000 --count
done
```

Each process adds 50,000 distinct integer facts to Source in one
`apply_facts` call. A single rule copies every column to Mirror, producing
100,000 visible rows in total. The first column is unique and later columns
cycle through 64 values. The benchmark checks each Mirror row with
`contains`, removes all source facts and verifies that Mirror is empty.
It excludes input construction from timing, uses one thread, keeps the
default per-column indexes and suppresses client deltas. For the nullary
case use `cargo bench --locked --bench rows -- 0 1`.

For the baseline, use a separate checkout of `perf/mega-optimizations`
at `bb043ed`. Copy `benches/rows.rs` and the `[[bench]]` entry for `rows`
from Cargo.toml into that checkout. Run the same commands in both trees.

The compact version stores zero through four IDs inline using
`SmallVec`. On this 64-bit host the row header still occupies 24 bytes.
Indexes keep their existing shared pointers. Asserting an already derived
row now shares that allocation too. This avoids needing a separate arena
and handle lifetime tracking. Wider buffers are sized for the known column
count. The public fact representation stays unchanged.

### Allocation and memory results

Values are parent → compact. Allocation figures are calls per source row
for the entire operation, including derived work. The benchmark executable
counts Rust allocator calls to allocate, zero-allocate and reallocate.
Linux peak RSS includes the whole process and caller input buffers.

| Columns | Add calls | Read calls | Remove calls | Peak RSS (MiB) |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 12.17 → 8.17 | 1 → 0 | 5 → 3 | 41.9 → 39.0 |
| 2 | 12.19 → 8.19 | 1 → 0 | 5 → 3 | 44.7 → 41.6 |
| 3 | 12.22 → 8.22 | 1 → 0 | 5 → 3 | 47.1 → 44.3 |
| 4 | 12.24 → 8.24 | 1 → 0 | 5 → 3 | 49.4 → 46.3 |
| 5 | 12.26 → 12.26 | 2 → 1 | 6 → 5 | 51.4 → 51.4 |
| 8 | 12.33 → 12.33 | 2 → 1 | 6 → 5 | 60.1 → 60.1 |

### Throughput

Each cell shows parent → compact in thousands of source rows or probes
per second. Throughput and peak RSS are medians of five interleaved runs
per build on a shared Linux x86-64 host. Counts come from a separate run.

| Columns | Add | Read | Remove |
| ---: | ---: | ---: | ---: |
| 1 | 221.0 → 237.6 | 540.6 → 722.5 | 139.4 → 166.1 |
| 2 | 109.3 → 159.8 | 445.5 → 1012.8 | 109.8 → 140.5 |
| 3 | 135.4 → 143.7 | 681.8 → 811.3 | 72.4 → 96.3 |
| 4 | 112.9 → 120.2 | 651.0 → 614.7 | 83.6 → 95.7 |
| 5 | 92.2 → 93.0 | 629.8 → 798.6 | 72.9 → 87.7 |
| 8 | 71.9 → 77.3 | 610.4 → 500.6 | 62.5 → 51.2 |

The clearest gains were fewer allocation calls and lower peak RSS for
short rows. Timing varied substantially across runs. Four-column reads
and eight-column reads and removals had lower medians on this host.
Check these cases against representative data before extrapolating.

In a second set of five runs per build pinned to one CPU with
`taskset -c 1`, four-column read throughput changed direction (674.0 →
720.2 thousand/s) while inserts fell (109.2 → 91.3 thousand/s).
Eight-column reads and removals were again slower (588.3 → 551.4 and
59.8 → 54.2 thousand/s). The peak memory results for both widths repeated.

## Integer hashing and packed keys

Run each layout in a fresh process with the same CPU and thread settings.

```sh
cargo bench --locked --bench hashing
cargo bench --locked --bench hashing -- --skew
```

The benchmark loads 65,536 Watch rows, then backfills an index declared
as `[1, 0]`. Each tenant has 256 entities. Adjacent even and odd entities
belong to different tenants, so both IDs in a missing pair exist in the
dictionary and in the individual indexes. The uniform layout has 256
tenants, each with one tag per entity. The skewed layout has 128 tenants.
One holds 129 tags per entity, accounting for 33,024 rows. The rest have one.

Four builds isolate the two changes. All use the same benchmark source.

| Build | Integer hasher | Two-column key | How to reproduce |
| --- | --- | --- | --- |
| Parent | Standard | Row | `a3a490a` adds the benchmark to `c298d6b` |
| Hash only | FoldHash | Row | `7e67831` |
| Pack only | Standard | u64 | In a checkout of `a5a983a`, set the `IdState` alias in `src/ivm.rs` to `std::collections::hash_map::RandomState` |
| Both | FoldHash | u64 | `a5a983a` |

The tables show median **nanoseconds per input** (lower is better) and
peak process RSS in MiB. Each run warms up once and takes the median
of seven samples. Each cell is the median across six interleaved runs
on a shared Linux x86-64 host pinned to one CPU, using one engine thread.

- Member checks 4,096 complete rows with `contains_many`, half present.
- Hit and miss each use 2,048 `query_many` patterns with the tag unbound.
- Join inserts 2,048 requests for `Out(t,x,k) :- Request(t,x), Watch(t,x,k)`.
- Update replaces the tag on 2,048 Watch rows in one transaction.
- Setup, input construction, verification and restoration are outside the
  timers. Client deltas are disabled. Peak RSS includes the whole process.

### Uniform keys

| Build | Member | Hit | Miss | Join | Update | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Parent | 598 | 1407.5 | 222 | 4012 | 12578 | 36.5 |
| Hash only | 492.5 | 1340.5 | 183 | 3814 | 10982.5 | 34.8 |
| Pack only | 474.5 | 1196.5 | 186 | 4252.5 | 11365.5 | 33.1 |
| Both | 396.5 | 1178.5 | 139 | 3789.5 | 10375.5 | 29.8 |

### Skewed keys

| Build | Member | Hit | Miss | Join | Update | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Parent | 535 | 1675.5 | 244 | 5223.5 | 10787 | 26.9 |
| Hash only | 545.5 | 1696 | 160 | 4437.5 | 9749 | 26.5 |
| Pack only | 512.5 | 1652.5 | 196 | 5422.5 | 10932 | 25.5 |
| Both | 595.5 | 1560.5 | 137.5 | 5217.5 | 9839 | 23.3 |

The combined build reduced median composite miss time by 37% on uniform
keys and 44% on skewed keys. Peak RSS fell by about 18% and 13%. Results
varied by operation. With skew, join time was essentially flat and full-row
membership took 11% longer. Membership bypasses the pair index, so even
the pack-only variation on this control illustrates timing noise. Test
representative distributions before predicting application gains.

## Prepared queries

```sh
python python/benchmarks/prepared.py --batch 1024 --repeats 12
```

The Python benchmark uses 16,384 Watch facts across 32 tenants with two
tags per entity. The join also reads Policy and Enabled, including a fixed
string literal. Each relation has a two-column index. A quarter of the
inputs miss. Every hit returns two rows. The benchmark compares every
result against the equivalent text query, preserving order and empty groups.

These are microseconds per input, except for preparation which is
microseconds per new handle. Each number is the median of five run
medians after a warm-up on a shared Linux x86-64 host pinned to one CPU
with CPython 3.12 and release wheel 0.1.2.dev11.

| Query | Prepare once | Text per call | Prepared per call | Prepared batch per input |
| --- | ---: | ---: | ---: | ---: |
| Watch lookup | 1.060 | 2.969 | 1.570 | 1.539 |
| Three-table join | 2.459 | 6.998 | 2.558 | 2.593 |

Text queries were formatted and escaped before timing. All timings include
Python result construction. Text queries return dictionaries and prepared
queries return tuples, so this measures the end-to-end API difference.
Reusing a prepared join was about 2.7× faster than issuing the text query
in this workload. Batch and individual prepared times were similar.
Preparation is an extra cost, so keep a handle for repeated use.

## Compiled rule joins

Run a mode in a fresh process for timings and repeat with `--count` for
allocation counts. The benchmark uses the same counting allocator as the
short-row benchmark. Compare against `103f8e3` with only the new benchmark,
its Cargo.toml entry and `benches/common/mod.rs` copied to the baseline.

```sh
for mode in unary pair chain fanout
do
  cargo bench --locked --bench rule_plans -- "$mode"
  cargo bench --locked --bench rule_plans -- "$mode" --count
done
```

Installation commits 1,024 staged rules with distinct heads and empty input
tables. This includes plan compilation, dispatch registration, initial
evaluation and dependency bookkeeping. Parsing and staging are outside the
timer. A separate engine measures 12 cycles of adding and removing 1,024
Trigger facts per transaction after one warm-up cycle. Each cycle has two
commits, for 24,576 input changes in total. The benchmark checks the output
count after warm-up and verifies that removals clear the view. The tests
compare individual proofs against the general join walker.

- Unary copies Trigger to a view.
- Pair joins Trigger with Watch on tenant and entity.
- Chain joins Trigger, Watch, Policy, Enabled and Owner with one proof per key.
- Fanout uses the same five relations with 16 proofs per output.

All cases use one thread and empty subscriptions. The four lookup tables
have composite indexes on their first two columns. The data and input
batches are constructed outside the update timer. Peak RSS from Linux
`VmHWM` covers the whole process, including the catalog and staged inputs.

The compiled layout supports two through eight input occurrences, at most
eight columns per input and at most sixteen variable slots. Each qualifying
rule retains one small array with ten bytes per occurrence plus the boxed
slice handle on the plan. The array is shared by workers. The bounded
executor keeps variable slots and join steps on the stack. Single-input
rules have no join to plan and stay on the original path. The unary case is
a control for timing variation.

Medians over 21 fresh processes per mode and build on a shared Linux
x86-64 host, pinned to one CPU. Runs alternated which binary went first.
Each cell shows `103f8e3` → compiled. Rates are rules installed per second
and input changes per second. The last column is peak process memory.

| Mode | Installation/s | Changes/s | Change in throughput | Peak RSS (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Unary | 349,188 → 429,947 | 696,429 → 740,348 | +6.3% | 7.00 → 7.10 |
| Pair | 254,082 → 291,211 | 596,556 → 594,784 | -0.3% | 7.01 → 7.05 |
| Chain | 185,090 → 153,523 | 253,275 → 314,554 | +24.2% | 6.91 → 6.97 |
| Fanout | 155,706 → 159,161 | 30,860 → 34,526 | +11.9% | 15.58 → 15.62 |

Allocation calls in a separate run with counting enabled, covering the
full 1,024-rule installation or the 24 timed commits. Counts include
reallocations and can vary slightly with hash table growth.

| Mode | Installation calls | Commit calls | Reduction in commit calls |
| --- | ---: | ---: | ---: |
| Unary | 19,867 → 19,867 | 108,982 → 109,008 | 0.0% |
| Pair | 25,010 → 22,962 | 158,144 → 59,851 | 62.2% |
| Chain | 40,441 → 38,393 | 231,879 → 59,836 | 74.2% |
| Fanout | 40,441 → 38,393 | 1,337,877 → 428,579 | 68.0% |

The two five-input workloads improved commit throughput in 15 and 18 of
21 paired runs respectively. The two-input join used fewer allocation
calls with little difference between throughput medians. Peak RSS moved
by less than 0.1 MiB in each mode. The unary control also moved despite
using the original walker, so small timing differences merit caution.

Installation was particularly noisy. Chain and Fanout install identical
rules on empty tables before constructing their different input data.
The separate installation medians moved by −17.1% and +2.2%. Pooling
those identical installation phases across 42 runs per build gives
157,842 → 156,342 rules/s (−1.0%). Measure startup and steady-state
changes separately on a representative game or application.

## Dictionary compaction

```sh
cargo bench --locked --bench dictionary -- --tail
cargo bench --locked --bench dictionary
cargo bench --locked --bench dictionary -- --tail --memory
cargo bench --locked --bench dictionary -- --memory
```

Each process starts with 10,000 Watch facts, 32 Allowed facts and 10,000
derived Out rows. Both Watch and Out have a two-column composite index.
Each of five rounds inserts and retracts 100,000 unique 64-character
strings in batches of 10,000. The engine also keeps one new Watch value
per round. Each round verifies the dictionary counts, view cardinality and
membership of the new result.

- `--tail` creates the survivor first. All dead IDs are at the end of
  the dictionary, so the remaining IDs and indexes can stay in place.
- The default creates the survivor last. Its new ID requires remapping
  Watch and Out, including their indexes. Allowed can keep its indexes.

Heap tracking uses the benchmark's system allocator wrapper. It measures
outstanding requested bytes before, during and after each compaction.
The peak includes the starting heap. It excludes allocator metadata,
internal copies during reallocation and pages cached by the allocator.
Process peak RSS covers the entire run, including staging and commits.
The timing runs disable heap tracking and measure only `Engine::compact()`.

The table uses a release build on a shared Linux x86-64 host pinned to
one CPU. Each layout has five heap samples and ten pause measurements
from two separate timing processes. RSS is the larger timing-process peak.

| Layout | Median heap before / peak / after (MiB) | Peak RSS (MiB) | Median pause (ms) | Observed range (ms) |
| --- | ---: | ---: | ---: | ---: |
| Dead suffix | 34.42 / 34.43 / 9.53 | 45.56 | 36.22 | 26.21–85.20 |
| Remap two tables | 34.38 / 34.39 / 9.49 | 47.23 | 52.85 | 45.14–80.97 |

Each compaction reclaimed exactly 100,000 values, leaving 10,002 after
the first round and 10,006 after the fifth. The median reduction in
outstanding heap requests was about 24.9 MiB in both layouts. An allocator
can retain freed pages, so process RSS may stay high. This workload has
far more dead than live values. With a larger surviving world, rebuilding
indexes may take longer and require more temporary memory. Schedule
compaction explicitly outside frame-sensitive gameplay.

## Commit profiling

```sh
python python/benchmarks/profiling.py --batch 2048 --repeats 7
python python/benchmarks/profiling.py --batch 2048 --repeats 7 --profile
python python/benchmarks/profiling.py --batch 4096 --repeats 7
python python/benchmarks/profiling.py --batch 4096 --repeats 7 --profile
```

Run the unprofiled commands with both wheels and the profiled commands
with dev16. Each pair adds a batch of Request tuples and retracts the
same batch. Each request joins two indexed Watch rows with Enabled,
yielding two Hit rows and one Out row with two independent proofs.
Subscriptions are empty. The timer includes tuple conversion, commit,
report construction when enabled and conversion of the empty delta.
Setup, checking Out cardinality and reading snapshots are outside the
timed calls. Two warm-up pairs precede each process's seven samples.

These are medians of 12 fresh process medians per configuration on a
shared Linux x86-64 host, CPython 3.12, one engine thread pinned to one
CPU. Each of the six possible configuration orders ran twice. Baseline
is the dev15 wheel from the source tree merged at `03a7023`. Times are
elapsed milliseconds per add/remove pair.

| Requests | Baseline | dev16 off | dev16 on | Off vs baseline | On vs off |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2,048 | 14.51 | 13.92 | 17.92 | −4.1% | +28.7% |
| 4,096 | 40.31 | 37.47 | 54.43 | −7.0% | +45.3% |

The disabled build was slower than baseline in 5 of 12 and 6 of 12
paired runs. The lower medians do not establish a speedup. For example,
at 4,096 requests the baseline process medians ranged from 29.19 to
54.12 ms and the disabled build ranged from 28.20 to 54.40 ms.

Recording was slower than leaving profiling off in 9 of 12 and 12 of
12 runs respectively. Each support mutation reads the clock twice while
recording, and each rule evaluation updates statistics. Enable diagnostics
for short intervals and turn them off when comparing production throughput.

## Java and Python

The first comparison measures the initial Java prototype at `0aa8b8c`.
See [reusable buffers and membership](#reusable-buffers-and-membership)
for the updated Java binding measured alongside that prototype.

Use the [Java binding instructions](java/README.md#build-and-run) and
install the Python wheel from the same revision. On Linux, pick an
available CPU. The driver checks a Python → Java → Python checkpoint
exchange first. Both runtimes exercise the same Rust engine, scalar types,
rules, composite indexes, subscriptions and single engine thread.

```sh
bash java/build.sh test
python -m pip install .
taskset -c 1 python java/benchmarks/compare.py --runs 12
```

The [driver](java/benchmarks/compare.py) alternates which runtime goes
first in each pair. The [Java worker](java/benchmarks/Benchmark.java)
uses a 32–512 MiB heap, one active CPU and Serial GC. These measurements
use a shared Linux x86-64 AMD EPYC host, Rust 1.100.1 release builds,
Temurin 17.0.21.1 and CPython 3.12.14.

- Each fresh process runs the entire workload twice, with a new engine
  each time. First ingest includes the first large call after setup.
  Warmed ingest uses the second world. Both exclude runtime startup,
  rule installation and constructing input lists.
- Each ingest commits 102,400 facts for 16 tenants with four Watch facts
  per entity, producing 16,384 Out rows through two joins.
- Each read sample checks 2,048 alternating hits and misses. A projection
  and a prepared two-table join each return 4,096 values in 2,048 groups.
  Individual membership uses a host-language loop. The other reads make
  one binding call per batch.
- Updates time removing and restoring 1,024 Owner facts. Empty subscriptions
  suppress all deltas. Subscribing to Out returns 1,024 rows per commit.
- Timings include conversion, native work and materializing results.
  Validation runs outside the timer. In the second world, each repeated
  operation has six warm-ups and 11 timed samples. Peak RSS covers both
  worlds, the entire runtime, input and result objects, and native memory.

The table gives medians across 12 process pairs (two runs of six pairs)
using each process's median for repeated operations. Units are elapsed
milliseconds unless marked. Lower is better. The final column counts
pairs with a lower Java measurement.

| Operation | Python | Java | Java vs Python | Java lower |
| --- | ---: | ---: | ---: | ---: |
| First ingest | 1,078.028 | 1,174.778 | +9.0% | 3/12 |
| Warmed ingest | 923.532 | 1,072.344 | +16.1% | 3/12 |
| Individual membership | 0.793 | 2.899 | +265.4% | 0/12 |
| Bulk membership | 0.461 | 0.810 | +75.5% | 0/12 |
| Projected lookups | 5.207 | 4.716 | -9.4% | 7/12 |
| Prepared joins | 10.944 | 9.910 | -9.4% | 7/12 |
| Updates with empty subscriptions | 18.540 | 20.285 | +9.4% | 4/12 |
| Updates with Out deltas | 25.798 | 27.236 | +5.6% | 7/12 |
| Peak process RSS (MiB) | 71.564 | 141.131 | +97.2% | 0/12 |

The clearest differences were membership and memory. Python had lower
times in all 12 pairs for both membership workloads. Java's own median
fell from 2.899 ms to 0.810 ms when switching from 2,048 individual calls
to one batch. That makes batching a good first choice in JVM applications.
Java used about 70 MiB more peak process memory under these JVM settings.

Projected lookups and prepared joins had lower Java medians, but Java
won only seven of 12 pairs for each. The prepared join process medians
ranged from 7.79 to 20.00 ms on Java and from 9.30 to 44.21 ms on Python.
The difference is too variable to justify switching runtimes for speed.
Warmed ingest favored Python in nine pairs.

### Reusable buffers and membership

To repeat the three-way comparison on Linux, build `0aa8b8c` separately
and copy its `mud.jar` and `libmud_java.so` into one directory. Build the
current Java binding and install the Python wheel as above. Run from the
current checkout with the original pair of artifacts in `$BASELINE`.

```sh
taskset -c 1 python java/benchmarks/compare.py --baseline "$BASELINE" --runs 6
```

The workload and runtime configuration match the comparison above. Each
round runs Python, the Java prototype and the updated Java binding in
fresh processes on the same CPU. Each of the six possible execution orders
runs once. Both Java builds pass the checkpoint exchange first. The table
reports medians across processes in milliseconds except where marked.
The last two columns compare updated Java with the original Java prototype.

| Operation | Python | Original Java | Updated Java | Change | Updated Java lower |
| --- | ---: | ---: | ---: | ---: | ---: |
| First ingest | 1,066.400 | 1,383.475 | 1,475.750 | +6.7% | 4/6 |
| Warmed ingest | 1,403.918 | 1,284.483 | 1,093.384 | -14.9% | 4/6 |
| Individual membership | 0.955 | 2.787 | 1.893 | -32.1% | 4/6 |
| Bulk membership | 0.525 | 1.164 | 0.847 | -27.2% | 5/6 |
| Projected lookups | 4.077 | 6.697 | 4.212 | -37.1% | 5/6 |
| Prepared joins | 10.092 | 11.350 | 10.202 | -10.1% | 3/6 |
| Updates with empty subscriptions | 20.263 | 22.769 | 19.519 | -14.3% | 5/6 |
| Updates with Out deltas | 33.266 | 31.188 | 26.333 | -15.6% | 5/6 |
| Peak process RSS (MiB) | 71.613 | 140.660 | 145.236 | +3.3% | 0/6 |

The most consistent time reductions were in bulk membership, projection
and updates. Python still had lower membership medians. The projection
and prepared-query medians were within 4% of Python. The shared host
showed substantial variation. For example, the original Java point loop
ranged from 2.41 to 7.70 ms, and the updated loop from 1.31 to 2.66 ms.
First ingest had a higher median even though the updated build was faster
in four rounds. Treat both ingestion results and the split prepared-join
results as inconclusive.

The cost was a higher peak RSS in all six rounds, about 4.6 MiB at the
median. The two 1 MiB limits apply to idle buffer capacity per engine.
Growth during a large request can temporarily keep several allocations
alive. These results cover the combined changes, including the short-key
JNI path. They do not isolate the effect of each optimization.

#### Java heap allocation

This separate [HotSpot diagnostic](java/benchmarks/Allocations.java) checks
2,048 string/integer keys, half hits, on an already populated table. It
uses 100 warm-up batches, then averages the calling thread's allocated
Java heap bytes over 200 batches. Run it once per build with matching
JAR and native library paths.

```sh
javac --release 17 -cp java/target/mud.jar -d java/target/bench java/benchmarks/Allocations.java
for dir in "$BASELINE" java/target; do
    lib="$dir"
    if [ "$dir" = java/target ]; then lib="$dir/release"; fi
    taskset -c 0 java -Xms32m -Xmx512m -XX:ActiveProcessorCount=1 -XX:+UseSerialGC \
        -Djava.library.path="$lib" -cp "$dir/mud.jar:java/target/bench" Allocations
done
```

| Heap bytes per 2,048 keys, median of three JVMs | Original Java | Updated Java |
| --- | ---: | ---: |
| Individual `contains` calls | 770,048 | 0 |
| One `containsMany` call | 292,272 | 102,439 |

HotSpot eliminated the remaining short-lived Java objects in this warmed
point loop. Other call sites and JVMs can allocate differently. These
counters exclude JNI string conversions, direct buffers and Rust storage.

## Java Foreign Function and Memory experiment

[Issue #36](https://github.com/resinten/mud-engine/issues/36) compares the
existing optimized JNI transport with JDK 22's final Foreign Function and
Memory API (FFM) calling [structured C ABI v1](C_API.md). **Keep JNI as the
default.** The existing Java 17 package and public API are unchanged.

### Reproduce

Use a Linux x86-64 machine, a JDK 22+ HotSpot installation on PATH, Python
3.10+, a C11 compiler and stable Rust. Choose an available CPU. These commands
start at the repository root and build both libraries from the same source.

```sh
bash java/build.sh
cargo build --locked --release --lib --no-default-features
taskset -c 1 python3 java/benchmarks/ffm/run.py --runs 6
taskset -c 1 python3 java/benchmarks/ffm/run.py --runs 4 --long-probes
```

The [runner](java/benchmarks/ffm/run.py) checks the C layouts, compiles
benchmark classes outside the JAR, then checks both paths against the same
expected answers. Tests cover rollback, duplicate keys, multiple projections,
empty groups, signed integer limits, NULs, Unicode, invalid surrogates and
prepared queries before and after changes. The benchmark JVMs use
`--enable-native-access=ALL-UNNAMED` to allow classpath code to call native
libraries. Only enable this with trusted code and matching libraries.

The [experimental adapter](java/benchmarks/ffm/ForeignWorld.java) implements
the measured subset on one thread with one live plan. It reuses a 1 MiB
native input buffer, releases overflow blocks after each call and copies
typed results into Java objects before recycling the result view. Its JVM
loads `libmud.so` directly and excludes the JNI library from the search path.
The control uses the normal JAR and `libmud_java.so`. Both use the same
Java fact and delta records. Neither adapter shares a world with the other.

### Mixed workload

Medians of six alternating pairs of fresh Temurin 25.0.5.1 processes on a
shared AMD EPYC Linux x86-64 host. Both use a 32–512 MiB heap, Serial GC,
one active CPU and one engine thread. Each process runs the
[Java workload](java/benchmarks/Benchmark.java) twice with fresh worlds.
The second world supplies the warmed ingest and the medians of eleven
timed samples after six warm-ups per operation. Inputs and rules are set
up before timing. Output conversion is timed and validation is separate.

Each ingest commits 102,400 facts with composite indexes and two rules.
Both adapters verify the 16,384 derived Out rows with an untimed projection.
The reads cover 2,048 alternating hits and misses. Projection and join
each return 4,096 values. An update removes and restores 1,024 Owner
facts in two commits. Subscribing to Out returns 1,024 changes per commit.

| Operation | JNI ms | FFM ms | FFM lower time | JNI heap bytes | FFM heap bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| First ingest | 1,096.87 | 1,408.81 | 0/6 | 3,280,152 | 8,059,252 |
| Warmed ingest | 909.94 | 951.41 | 2/6 | 3,279,560 | 4,100,040 |
| Individual membership | 2.356 | 7.570 | 1/6 | 51,216 | 542,736 |
| Bulk membership | 0.827 | 2.800 | 1/6 | 102,432 | 84,184 |
| Projection | 5.526 | 6.667 | 2/6 | 532,600 | 417,992 |
| Prepared join | 9.386 | 11.912 | 2/6 | 532,600 | 417,952 |
| Updates with no deltas | 16.599 | 18.742 | 2/6 | 67,544 | 82,648 |
| Updates with Out deltas | 24.316 | 31.187 | 1/6 | 1,481,512 | 988,008 |

HotSpot thread counters measure Java heap bytes allocated by the calling
thread per complete operation. They exclude native allocations, other
threads and retained memory. Linux peak process RSS includes both worlds,
the JVM and native memory. Its medians were 155.2 MiB for JNI and 153.9 MiB
for FFM. The small difference does not establish a memory advantage.

FFM allocated 21.5% fewer Java bytes for projections and prepared joins and
33.3% fewer with subscribed updates. These savings were consistent across
all six pairs. They did not translate into lower median elapsed times in
the mixed workload. Timing varied considerably on the shared machine,
especially during JVM warm-up. FFM point timings ranged from 1.64 to
21.38 ms per 2,048 calls.

### Sustained membership

To check sensitivity to warm-up, four more alternating process pairs each
loaded one world with the same data. They ran only membership checks after
ingestion. Each operation had 256 warm-up batches followed by 51 measured
batches of 2,048 probes.

| Operation | JNI ms | FFM ms | FFM lower time | JNI heap bytes | FFM heap bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Individual membership | 0.647 | 0.627 | 2/4 | 2,064 | 296,976 |
| Bulk membership | 0.630 | 0.531 | 3/4 | 102,432 | 84,104 |

Sustained bulk membership is a candidate for further testing. FFM's
median was 15.8% lower and it allocated 17.9% fewer Java heap bytes.
The point timings were close and the JNI point loop allocated just the
boolean result array. Four pairs on a shared host are too few to predict
a speedup for a specific game or data pipeline. A useful next experiment
would be decoding typed deltas directly in the existing JNI binding and
measuring allocation and pauses on a long-running update workload.
