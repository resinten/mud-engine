# MUD Cluster

Run `mud-cluster` to try a partitioned rules engine. The single executable starts two private local workers, reads lines from stdin and writes one JSON response per line. It needs no config file, service, open port, SSH installation or data directory. EOF ends the session and discards its in-memory state.

For a game or a single-process pipeline, keep running **`mud`** or using your existing binding. All of those work independently. The optional cluster has its own Cargo workspace, lockfile, tests, build workflow and downloads. Only the worker depends on the core at runtime, through its ordinary public Rust API.

## Try it

Unpack the cluster archive and run `./mud-cluster` (`mud-cluster.exe` on Windows). Enter these lines, or run `./mud-cluster < demo.mud` in a shell that supports input redirection.

```text
begin
CanTake(zone,name,item) :- Player(zone,name), Item(zone,item)
Player(0,"tom")
Item(0,"torch")
Player(1,"eve")
Item(1,"key")
commit
?CanTake(zone,name,item)
?CanTake(0,"tom","key")
status
```

Tom can take the torch in zone 0. Eve can take the key in zone 1. The second query returns `{"rows":[]}` because Tom and the key are in different zones. A fully bound match returns `{"rows":[{}]}`.

## Choose a partition key

Put the tenant, zone or other ownership key **first in every predicate**. Choose a key that keeps related facts together and distributes load evenly. Every key's facts, indexes and derived rows must fit on one worker. A single hot tenant can still overwhelm it.

- Integers and quoted strings are distinct. Routing uses 64-bit FNV-1a over the UTF-8 bytes of the canonical JSON literal, modulo the worker count.
- Workers each own a separate MUD engine. Facts go to the owner. Rule definitions go to every worker. Recursion within a key works, including removals.
- Every predicate in a rule, including the head, or in a joined query must use the same first variable or the same literal. The coordinator rejects zero-argument predicates, cross-key joins and anonymous keys in joins. For example, `Connected(a,c) :- Edge(a,b), Edge(b,c)` needs data exchange. Use `Connected(t,a,c) :- Edge(t,a,b), Edge(t,b,c)` if the graph belongs to tenant `t`.
- A bound key goes directly to one worker. An unbound key fans out to all workers. The coordinator sorts and deduplicates the projected rows. `?Player(_,name)` can therefore return a name just once even if it appears in multiple zones.

## Drive a stream

| Command | Effect |
| --- | --- |
| `Player(0,"tom")`, `-Player(0,"tom")` | Add or remove a fact. The same signs apply to rules. |
| `begin`, `commit`, `rollback` | Buffer one transaction, publish its net delta or discard it. Validation runs at commit. Reads see the previous committed state. |
| `?Player(0,name)` | Read the current rows. |
| `tables`, `rules Can` | List tables with global counts or rules, optionally by prefix. |
| `status` | Show the last committed epoch, transaction and persistence flags, and row counts by shard. |
| `subscribe ["CanTake"]`, `subscribe []`, `subscribe *` | Emit changes for specific tables, none or all. All views remain queryable. Defaults to all on each new session. |
| `checkpoint` | Save a coordinated snapshot when running with `--state DIR`. |

Every successful transaction advances the epoch, including a no-op. A standalone mutation is a transaction. A client error returns an `error` field and cancels any open batch. Send one request at a time and consume its response before sending more.

For repeatable ingestion, send JSON batches starting at epoch 1 on fresh state. Each input is one line.

```jsonl
{"epoch":1,"changes":["Out(t,x) :- Watch(t,x), Enabled(t,x)","Watch(0,42)","Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
```

The last two requests return the same removal. Only an exact retry of the most recent epoch and ordered change strings returns its saved response. Gaps, older epochs and conflicting retries are rejected. Persist the source position and use the epoch to deduplicate output at the sink. A successful commit in MUD alone cannot guarantee exactly-once delivery to another system.

## Multi-machine execution and recovery

```sh
./mud-cluster --workers 4 --state ./stream-state
./mud-cluster --ssh host-a --ssh host-b --ssh host-c --state ./remote-state
```

Use 1–256 local workers or repeat `--ssh` once per remote worker. Install the same `mud-cluster` build for each host's architecture on its noninteractive PATH. Use trusted hosts with preconfigured SSH authentication and verified host keys. The coordinator invokes `mud-cluster worker` over each private SSH session. SSH config aliases work. Remote startup scripts must keep stdout clear. Closing a session discards the worker's world.

Use a dedicated private directory on a durable local filesystem for `--state`. One coordinator holds an exclusive lock. It stages mutations on all affected workers before committing. Only the coordinator can observe workers. It serializes requests and publishes the checksummed journal entry and updated `CURRENT` before sending a successful reply. On transport, publication or commit failure it stops. A lost response may represent a committed batch. Restart with the same directory and worker count, then resend the last numbered request.

`checkpoint` streams each native snapshot to the coordinator and switches the manifest after every shard has been saved. Restart verifies the selected snapshots, loads them into fresh workers and replays the committed journal suffix. The latest response survives checkpoint cleanup. Checkpoint periodically to bound journal growth. Allow disk for the journal, old and new snapshots on the coordinator, and temporary space for one local shard on each worker. Unix builds sync directory changes. Windows power-loss durability depends on filesystem behavior.

## Scope of this first version

This is an experimental single-coordinator runtime. State can span multiple workers' RAM. The coordinator holds the current batch, its output, the latest retry record and any query results in memory. Filter subscriptions and prefer bounded queries. Client lines and transactions are limited to 8 MiB. A client line exceeding that size or a worker frame over 64 MiB ends the session. Binary snapshot transfers stream separately.

There is no automatic failover, cross-key exchange, replication of fact data, online resharding or broker integration. Back up the coordinator state while stopped. Keep using the same binary version with existing state during this experimental phase.

## Build and check from the repository root

```sh
cargo build --locked --release --manifest-path distributed/Cargo.toml
distributed/target/release/mud-cluster < distributed/demo.mud
cargo test --locked --release --workspace --manifest-path distributed/Cargo.toml
cargo build --release --locked --bin mud
python3 distributed/smoke.py
python3 distributed/examples/stream.py
```

The smoke test checks core dependency isolation and runs each executable alone with no arguments. On Linux it also kills a worker and verifies recovery. The synthetic stream uses four local workers, 102,400 input facts and a four-table join. It checks retractions, checkpoint recovery and retry in a disposable directory. Pass `--entities 100000 --ssh host-a --ssh host-b` to try a larger run across hosts.
