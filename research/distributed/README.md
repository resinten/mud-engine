# When one MUD world no longer fits in memory

**Recommendation for [#41](https://github.com/resinten/mud-engine/issues/41)**

Build an optional streaming host around independent Rust engines. Start with a workload where a tenant, entity or zone owns all inputs and outputs of each rule. Keep the embedded engine unchanged. Add explicit exchanges between stages only when a rule must change keys. Reject a plan that splits a recursive component across workers.

The first sizing question is **how much live, indexed state must meet in one place?** A very large stream can have tiny live state. A small stream can produce an enormous materialized join. Measure the largest key, its fan-out and the size of its outputs before choosing a machine count.

[Measurements](#what-the-experiments-established) · [Exchange correctness](#a-safe-exchange-for-acyclic-rules) · [Streaming host](#proposed-streaming-host) · [MMOs](#mmo-adaptation) · [Next steps](#next-experiment-and-decision-criteria) · [Run it](#reproduction-and-evidence)

## What the experiments established

We loaded **1,056,768 logical facts** into the current release-mode engine. A single worker peaked at **650 MiB RSS**. Four workers each constrained to **256 MiB of virtual address space** handled the same workload and recovered their state. The busiest peaked at **173 MiB RSS**. The limit applies to each worker separately. Each worker used at most 205 MiB of address space in this run. All processes ran on one Linux host. This establishes a per-worker capacity result. It leaves real network costs, cluster throughput, durable delivery and failover latency open.

### Placement matters more than worker count

| Same 262,144 entities | Largest partition | Largest worker RSS after ingest | Peak worker RSS | Peak worker address space | Sum of post-ingest RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| One worker, balanced | 262,144 | 614.9 MiB | 650.1 MiB | 695.5 MiB | 614.9 MiB |
| Four by tenant, balanced | 65,536 | 165.0 MiB | 173.5 MiB | 204.6 MiB | 659.7 MiB |
| Four by tenant, one tenant at 75% | 212,212 | 403.2 MiB | 428.4 MiB | 468.6 MiB | 568.1 MiB |
| Four by entity, same skew | 65,536 | 165.1 MiB | 173.4 MiB | 204.6 MiB | 659.9 MiB |

Rows correspond to `one`, `balanced`, `hot` and `striped` in the [worker measurements](measurements.csv). The one-worker and hot-tenant runs were unconstrained. Both exceeded the target budget. The other two ran under the cap. RSS includes each process's runtime and allocator. Summing process RSS can count shared pages more than once. Do not interpret this sum as unique physical RAM or assume a constant cost per fact.

The hottest tenant shared its worker with smaller tenants. Together they owned 81% of entities. More workers cannot divide that tenant if the partition key remains unchanged. Splitting entities fixed placement here because each entity can be evaluated independently once it has access to a small table of enabled tags.

```prolog
Eligible(t,x) :- Watch(t,x,k), Enabled(t,k)
Out(t,x) :- Eligible(t,x), Ready(t,x), Owner(t,x)
```

- Each entity has two matching watches, one ready fact and one owner. There are 64 tenants and 128 enabled tags per tenant. Each of the six tables has a composite index on its first two columns.
- With tenant placement, each worker keeps its own enabled tags. With entity placement, each worker keeps all 8,192 tags. That adds 24,576 physical facts across four workers, about 2.3% over the logical input. Every later tag update must reach all relevant replicas at the same logical time. A large, fast-changing dimension could reverse this tradeoff.
- The model stripes sequential entity IDs in blocks of 64 for reproducible distribution. Production placement should use stable logical partitions and observed load. The input is generated at each worker. There is no full input copy on the coordinator.
- Every run checked all expected `Out` memberships and cardinality, saved each shard, restarted in fresh processes and checked again. Removing every 17th owner retracted exactly 15,421 rows at full scale. Repeating removals produced no more changes. All 246,723 survivors were checked.

### Holding the worker budget fixed

| Workers capped at 256 MiB each | Logical input facts | Entities | Maximum peak RSS | Maximum peak address space | Total checkpoint size |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 270,336 | 65,536 | 175.0 MiB | 206.5 MiB | 6.75 MiB |
| 2 | 532,480 | 131,072 | 174.0 MiB | 205.3 MiB | 13.63 MiB |
| 4 | 1,056,768 | 262,144 | 173.5 MiB | 204.6 MiB | 27.80 MiB |

These are successful operating points. No attempt was made to exhaust memory or find a maximum. The single-worker full-size checkpoint was only 27.8 MiB for 614.9 MiB resident after loading the input. Sizing machines from checkpoint bytes alone would substantially underestimate this workload.

## Choosing the execution model

| Workload | Initial design | Boundary |
| --- | --- | --- |
| Independent tenants or game instances | Route one logical partition to one engine owner. Keep recursion within it. | One oversized key still dominates. |
| Many entities share a small dimension | Split by entity and replicate the dimension with versioned updates. | Budget replica memory, broadcast traffic and recomputation per update. |
| A downstream join needs another key | Exchange subscribed changes, repartition by the new key and commit one batch per destination. | Hot destinations, duplicated proof state and network fan-out. |
| One key has a huge join | Split the larger side, replicate a bounded smaller side, or split both into blocks and schedule all necessary block pairs. | A materialized many-to-many result can itself exceed the budget. A hash split of both sides can silently omit pairs. |
| Cold, independent worlds | Evict whole idle worlds to checkpoints and restore on demand. | Loading incurs synchronous latency. Frequent access causes thrashing. |
| One indivisible live component exceeds RAM | Change the rule or materialization boundary, or investigate disk-backed indexed state and a distributed dataflow runtime. | More independent MUD worlds alone cannot solve this case. |

### What the current engine gives us

The [store](../../src/ivm.rs) holds assertions, visible rows, single-column indexes, composite indexes and rule dispatch in one world. Rayon parallelizes local work against that state. An [interned ID](../../src/facts.rs) is a world-local 32-bit value, and [compaction](../../src/ivm/compact.rs) can renumber it. Send typed strings and signed integers across boundaries. Never route by a local ID or by a process-random hash.

The dialect uses positive set semantics. A subscription selects emitted changes while all intermediate rows remain materialized. Two identical assertions in one table collapse. The engine [counts independent proofs](../../src/ivm/support.rs) for acyclic relations and uses delete/rederive for recursion. A single world can reason only about the proofs it sees.

[Checkpoints](../../src/checkpoint.rs) store rules, arities, assertions and materialized rows. Save builds the encoded bytes in memory. Load holds the file and a candidate world, rebuilds indexes and supports, and retains any current world until success. Configure subscriptions, composite indexes and worker budgets on new engines. Restore emits no change feed. A new streaming host must manage source offsets, routing metadata, delivery state and publication separately.

## A safe exchange for acyclic rules

Consider a different pipeline where the input key is an entity and the output key is a topic.

```prolog
Hit(t,k) :- Watch(t,x,k), Ready(t,x)
Out(t,k) :- Hit(t,k), Allowed(t,k)
```

```mermaid
flowchart LR
    W["Watch and Ready"] -->|"tenant, entity"| A["Stage A · local Hit"]
    A -->|"Contribution with stable producer ID"| B["Stage B · union and join"]
    K["Allowed"] -->|"tenant, topic"| B
    B -->|"net Out changes"| O["Staged output"]
    O -->|"completed epoch"| S["Sink and query readers"]
```

1. Stage A subscribes to `Hit`. It emits one addition when the first local proof appears and one removal when the last disappears.
2. Route each change by `(tenant, topic)`. At stage B assert or retract `Contribution(t,k,producer)`. The producer identifies a **logical upstream partition and rule stream**, independent of which machine currently owns it. Union locally with `Hit(t,k) :- Contribution(t,k,producer)`. Apply the same ownership principle to multiple independent source systems asserting the same input fact.
3. Send `Allowed` changes to that same destination. Wait for all expected producers, including those with no changes. Commit the complete epoch once at each destination. A proof that moves between producers within a batch never emits a transient loss.
4. Keep the stage outputs private until the epoch has completed. In a general join that drops a partition key, the resulting tuple needs a unique owner even when no new join follows.

The [exchange model](exchange.py) uses fixed logical partition IDs as producer IDs and runs independent engines in a single process. It compares every final delta and the complete visible `Hit` and `Out` sets with a single engine after each deterministic batch. Duplicate final rows fail the check. All 400 randomized batch comparisons passed. Separate failure scenarios exercised checkpoint selection and replay.

| Logical partitions per stage | Changes to contributions over 100 batches | Final changes |
| ---: | ---: | ---: |
| 1 | 50 | 155 |
| 2 | 275 | 155 |
| 4 | 905 | 155 |
| 8 | 1,622 | 155 |

At eight partitions the same final stream required roughly 32 times as many intermediate contribution changes as at one. These are logical records before transport, including local transfers. `Allowed` can change final output independently. Additional partitions reduce per-worker state while also reducing the number of proofs that can cancel locally. Measure both effects.

### Two failure cases reproduced

- **Premature deletion.** If two producers send the same bare `Hit`, they become one assertion. Retracting either one can erase a still-valid result. The contribution key above fixes this.
- **A cycle survives removal of its seed.** Let `A` follow from `Seed` or `B`, and `B` follow from `A`. On one engine removing the seed clears both. Across two engines, asserting a remote echo as a source fact leaves both alive indefinitely. Producer IDs alone cannot repair this. Keep every recursive component and its relevant data together. A future implementation needs distributed fixed-point progress and deletion semantics, or a bounded full recomputation from original inputs. Reject unsupported placements before accepting writes.

## Proposed streaming host

**First deployment.** Use a replayable partitioned log, a small versioned rule and routing catalog, single-writer workers embedding Rust MUD, durable checkpoint storage and a transactional or idempotent sink. A coordinator tracks progress and ownership. Keep data and query fan-out off the coordinator. For a team running Flink, a keyed operator with explicit native snapshot and restore hooks is a useful control. Flink cannot checkpoint an opaque native handle automatically. For a standalone service, start with one keyed stage and broker-managed partition assignment. Add a second stage only after measuring the exchange.

### Placement and queries

- Start with explicit placement declarations per predicate. Validate joins, constants, repeated variables, every rule producing a head, and recursive dependency components. A local rule must see every matching combination at one owner. Head rows must preserve ownership or go through a union stage. Reject unbounded cross products and unplanned distributed joins.
- Map a canonical, type-tagged, length-delimited key to a fixed set of logical partitions with a specified, versioned hash. Keep a separate partition-to-host map with fencing tokens so a replaced worker cannot publish late writes. For the first prototype use one engine per independently movable partition. Grouping many partitions in one engine saves overhead but today's snapshots cannot export just one partition's assertions.
- Route bound queries to a single owner. Group bulk probes by owner, carry original positions and restore order including misses. For a full scan, pin a published generation, page results and apply limits. A join on unrelated keys needs an explicit plan or a precomputed view. The rules catalog is versioned centrally. Sum counts only for disjoint outputs and count replicated tables once.
- Local MUD exposes the latest commit, with no historical snapshots. For an initial consistent read service, hold workers at the published barrier while serving reads or use a separate query replica advanced only from completed batches. A partial response cannot masquerade as an empty table.

### Ordering, publication and recovery

An **epoch** is a finite batch with an immutable input boundary. Choose atomicity explicitly. Independent keys need only partition-local ordering. Use coordinated epochs for source transactions that span partitions, replicated dimensions, or readers requiring a consistent global cut. A distributed epoch can stall on one partition.

1. Record a source offset range per input partition plus the rule and placement versions. Preserve transaction boundaries. Distinct sources need a declared conflict policy or separate source identities. For ordered input, reduce to the last operation per assertion before routing. Passing separate remove and add lists directly always gives additions precedence.
2. Workers process bounded batches. Exchange records carry epoch, stage, logical producer, destination, sequence and operation. Deduplicate repeated records and wait for missing sequences before accepting an end marker. A marker must cover every expected input. An event-time watermark is a separate decision about late data. Represent an update as retract-old plus insert-new. Implement windows and expiration upstream through explicit retractions.
3. Stage net results with a deterministic identity, for example epoch, output relation, typed row and sign. Seal an outbox or sink transaction per epoch. Publish only after all required acknowledgements, using a durable compare-and-set on the current generation and owner term. Deliver from the outbox with sink-side deduplication. A sink requiring all-or-nothing visibility must also stage writes and switch its generation atomically. Never promise exactly-once external effects to a sink that cannot cooperate.
4. Initially take aligned checkpoints after draining exchanges. Save to unique paths and verify before publishing one manifest with shard files, checksums, source positions, rule version, ownership, indexes, subscriptions and sink progress. Keep the prior generation. Use a durable log of epoch decisions between snapshots so checkpoints can be less frequent than commits.
5. On a partial write or lost worker, fence the old owner, discard tentative worlds and restore a complete manifest. Replay the **same** bounded inputs and rule versions. Rebuild state for already published epochs without duplicating delivery, then finish unpublished work. Resume any committed but unacknowledged outbox writes. With aligned cuts there are no in-flight exchange buffers to restore at the cut. Keep source retention longer than the recovery window.
6. Bound in-flight bytes, queue sizes, batch size and concurrent checkpoints. Pause upstream when an owner falls behind. A single input can still expand into an enormous join. Put limits on rules and fan-out, track lag and abort an unpublishable generation rather than drop retractions. Current commits have no general spill mechanism.

The model simulates a partial snapshot, duplicate and missing epoch IDs, a handoff of the last proof, interruption after one destination commits, and replay from the prior complete cut. It uses a local file rename and hard-coded input batches. It does **not** implement a durable distributed coordinator, broker protocol, output transactions or real machine loss.

### Moving state

At a completed barrier, drain a logical partition, save its world, transfer the immutable checkpoint, restore with the correct settings and validate. Change the owner term atomically and resume after its recorded offset. Preserve logical producer identity across moves. For a key change, split or rule edit, replay the original assertions into a new generation, validate full outputs, then cut over and retire obsolete contributions. Replaying visible derived rows as direct facts breaks future deletions. The current public API lacks a streaming assertion-only export, so retain a replayable source of truth.

## If aggregate state or a single key still exceeds RAM

Estimate capacity from observed **peak per worker** under real update, restore and compaction pressure. Budget for the resident worlds assigned to a host, replicated facts, result and exchange buffers, temporary checkpoint bytes, any simultaneous old and new generations, and spare capacity to absorb one failed host. Count a cost once if it is already in a measured peak. Size storage separately for retained generations, logs and outboxes. Load tests should include both the largest tenant and the most expensive update. These may differ.

- Expire data only where business semantics permit it. Retractions do not immediately reclaim all dictionary space. Schedule `compact()` between epochs and measure its pause.
- Use coarser checkpointed worlds for cold tenants. Restoring on every event is unsuitable for a hot key. A cold tier helps only if the active working set fits.
- For a permanently oversized active shard, evaluate a disk-backed operator or a dedicated state backend. Moving base rows alone leaves indexes, support counts, views and the dictionary in memory. A real backend needs keyed index probes, atomic updates of row and support state, consistent iterators, bounded caches and recovery. Compare against Flink's managed disk-backed state before redesigning the core.
- For globally recursive, highly connected graphs, benchmark a distributed incremental dataflow runtime first. Its progress tracking is relevant even if MUD remains the local evaluator. No architecture makes an unbounded materialized output cheap.

## MMO adaptation

Use a zone, solar system or encounter as an authority boundary. Run tick-critical permissions and local visibility in that world. Let distant systems consume versioned summaries through asynchronous subscriptions. A chat channel, market or guild roster can have its own owner. A global barrier on each frame would make every zone wait for the slowest fight.

For player migration, persist a transfer ID and freeze the source at a tick boundary. Stage the destination from authoritative base facts, atomically switch the ownership record, then activate the destination and retire the source. Fence late commands by owner term. Retry the same transfer ID after failure. Keep currency, inventory transfers and contested trades under an authoritative command ledger with atomic invariants. Derived views can explain eligibility but cannot serialize competing purchases.

A crowded encounter where everyone interacts with everyone remains a single hot dependency group. Spatial cells with bounded visibility halos help when interaction distance is limited. They cannot divide a truly all-to-all simulation without changing synchronization, fidelity or game design.

## Next experiment and decision criteria

1. **Trace first.** On a representative stream, measure live rows and distinct symbols by key, update rates, cross-key rule edges, proof counts, fan-out, largest batches, retention and output bytes. Try tenant placement before adding replication. Reject plans that drop dependencies.
2. **Run a shadow pipeline on three hosts.** Compare one owner, balanced owners, a hot tenant and entity placement with a changing dimension. Run fixed-size and fixed-state-per-worker sweeps. Increase live state past the RAM of the largest host. Where a single reference cannot fit, compare per-key windows with an independent implementation or a known-good pipeline.
3. **Break it.** Kill an owner during input, after local commit, during snapshot, and after publication before sink acknowledgement. Delay or duplicate a producer, rebalance during backlog, and replay a ruleset change. Check every committed output and recovery position, including removals.
4. **Proceed only with exact parity**, no duplicate externally visible effects for the selected sink, no stale-owner writes, bounded queues and memory, and demonstrated catch-up after a failure. Measure steady and catch-up records/s, p50/p95/p99 input-to-output lag, shuffle bytes per input, worst partition, checkpoint pauses, recovery time and cost per million updates. Compare against the existing pipeline using identical durability, ordering and lateness guarantees. Set latency and recovery targets from the workload before the run.

## Reproduction and evidence

[Capacity harness](capacity.py) and [exchange model](exchange.py) use the existing Python binding to drive Rust. From the repository root on Linux with Python 3.10+ and stable Rust, use an isolated environment. Pick a host with enough memory for the unconstrained cases. A too-small address-space limit may terminate a worker.

```sh
python -m pip install .
cd research/distributed
python exchange.py
python capacity.py --workers 1
python capacity.py --workers 4
python capacity.py --workers 4 --skew
python capacity.py --workers 4 --skew --partition entity
python capacity.py --workers 1 --entities 65536 --limit-mib 256
python capacity.py --workers 2 --entities 131072 --limit-mib 256
python capacity.py --workers 4 --limit-mib 256
python capacity.py --workers 4 --skew --partition entity --limit-mib 256
```

Recorded once per configuration on commit `d1c6bf6`, CPython 3.12.14, Linux x86-64, AMD EPYC, two CPUs of quota and 8 GiB of container memory. One engine thread per child. Input batches cover up to 2,048 entities. The cap is Linux `RLIMIT_AS` on each child after interpreter startup. `VmRSS` is read immediately after ingest. Peaks use the maximum `VmHWM` and `VmPeak` across build and fresh restore processes. The coordinator holds small worker summaries. The CSV includes diagnostic per-process times. Some runs overlapped on this shared host, so they do not support a throughput comparison.

### Design references

- [Flink stateful stream processing](https://nightlies.apache.org/flink/flink-docs-stable/docs/concepts/stateful-stream-processing/) explains key groups, aligned barriers and replay.
- [Flink state backends](https://nightlies.apache.org/flink/flink-docs-stable/docs/ops/state/state_backends/) describes disk-backed keyed state and incremental checkpoints.
- [Kafka delivery semantics](https://kafka.apache.org/41/design/design/) explains why external sinks participate in end-to-end delivery guarantees.
- [Differential Dataflow](https://www.microsoft.com/en-us/research/publication/differential-dataflow/) discusses incremental computation with iterative queries.
