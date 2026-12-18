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

The final transaction moves player 0 from room 0 to room 1. This adds one
location and retracts the previous location and both permissions. The
measurement includes beginning the transaction, staging both changes and
committing. Copying the location set on first write and rebuilding affected
views both contribute to the cost.

## Measurements

These are median wall-clock times from three separate runs of the optimized
executable on Linux x86-64 (AMD EPYC 9V74, Rust 1.85.1, engine ba62752).
Each process runs the smaller tests first. Results vary with allocator,
hardware and host load.

| Operation | 10,000 players | 100,000 players |
|---|---:|---:|
| Stage facts | 8.02 ms | 132.22 ms |
| Commit facts | 16.63 ms | 578.96 ms |
| Commit both rules | 703.34 ms | 10,271.84 ms |
| Read one player from CanGo | 3.80 ms | 6.62 ms |
| Read all CanGo rows | 20.98 ms | 388.42 ms |
| Run five-table query | 264.10 ms | 2,721.64 ms |
| Move one player | 715.68 ms | 9,499.70 ms |

## When both tables grow

A separate query joins two equally sized tables on player ID.
Each player matches exactly one location. Only the query is timed.

```prolog
?Player(p), At(p,r)
```

| Rows per table | Candidate pairs | Median |
|---:|---:|---:|
| 1,000 | 1,000,000 | 97.28 ms |
| 2,000 | 4,000,000 | 432.46 ms |
| 4,000 | 16,000,000 | 1,759.68 ms |

Doubling both inputs roughly quadruples elapsed time. The current join
scans every candidate for each binding and clones that binding before
checking equality. At 100,000 rows on each side this would examine ten
billion pairs. That case was deliberately excluded from the default run.

For interactive use, the main costs to address are indexing joins by bound
columns and updating derived rows from transaction deltas. A small output
delta alone gives no guarantee of a cheap commit. Until then, batch changes
and keep expensive commits off the rendering thread.

Peak resident memory across the last two runs was about 202 MiB, measured
for the benchmark process on Linux via getrusage, excluding Cargo.
