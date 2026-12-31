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

- Integers and quoted strings are distinct. Dedicated keys go directly to their assigned partitions. All other keys use 64-bit FNV-1a over the UTF-8 bytes of the canonical JSON literal, modulo the shared partition count.
- Each partition owns a separate MUD engine. A worker can hold several partitions. Facts go to one partition. Rule definitions go to every partition. Recursion within a key works, including removals.
- Every predicate in a rule, including the head, or in a joined query must use the same first variable or the same literal. The coordinator rejects zero-argument predicates, cross-key joins and anonymous keys in joins. For example, `Connected(a,c) :- Edge(a,b), Edge(b,c)` needs data exchange. Use `Connected(t,a,c) :- Edge(t,a,b), Edge(t,b,c)` if the graph belongs to tenant `t`.
- A bound key goes directly to one partition. An unbound key fans out to all partitions. The coordinator sorts and deduplicates the projected rows. `?Player(_,name)` can therefore return a name just once even if it appears in multiple zones.

## Drive a stream

| Command | Effect |
| --- | --- |
| `Player(0,"tom")`, `-Player(0,"tom")` | Add or remove a fact. The same signs apply to rules. |
| `begin`, `commit`, `rollback` | Buffer one transaction, publish its net delta or discard it. Validation runs at commit. Reads see the previous committed state. |
| `?Player(0,name)` | Read the current rows. |
| `tables`, `rules Can` | List tables with global counts or rules, optionally by prefix. |
| `status` | Inspect live, durable and checkpoint epochs, scheduling, halt state partition placement and row counts by worker and partition. |
| `subscribe ["CanTake"]`, `subscribe []`, `subscribe *` | Emit changes for specific tables, none or all. All views remain queryable. Defaults to all on each new session. |
| `checkpoint` | Save a coordinated snapshot now when running with `--state`. |
| `halt` | Pause writes and automatic checkpoints. Queries and explicit checkpoints remain available. |
| `restore` or `restore 42` | While halted, discard changes since the latest complete checkpoint. The optional number checks its epoch. |
| `promote ["big-store",42]` | While halted at a checkpoint, give each listed ownership key its own partition. Send `checkpoint` again to persist the key list. |
| `rebalance` or `rebalance [0,1,1,0]` | Redistribute partitions on the configured workers while halted at a checkpoint. |
| `resume` | Allow writes and automatic checkpoints again. |

Every successful transaction advances the epoch, including a no-op. A standalone mutation is a transaction. A client error returns an `error` field and cancels any open batch. Send one request at a time and consume its response before sending more.

For repeatable ingestion, send JSON batches starting at epoch 1 on fresh state. Each input is one line.

```jsonl
{"epoch":1,"changes":["Out(t,x) :- Watch(t,x), Enabled(t,x)","Watch(0,42)","Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
{"epoch":2,"changes":["-Enabled(0,42)"]}
```

The last two requests return the same removal. Only an exact retry of the most recent epoch and ordered change strings returns its saved response. Gaps, older epochs and conflicting retries are rejected. Persist the source position and use the epoch to deduplicate output at the sink. A successful commit in MUD alone cannot guarantee exactly-once delivery to another system.

## Who connects to the coordinator?

| Launch | Connections | Lifetime |
| --- | --- | --- |
| `mud-cluster` | One application on stdin/stdout | Ends on stdin EOF |
| `mud-cluster --serve 127.0.0.1:7432` | Up to 64 authenticated TCP sessions, including the pretty console | Persists across disconnects and ignores stdin |
| Development build with `--debug` or `--debug-write` | One stdin application plus one temporary console | Ends on stdin EOF |

Each mode uses the same partitioned coordinator. Workers do not listen for connections. The default launch and the standalone `mud` engine are unchanged.

## Run a multi-client server

Use the standard build. Run this in a shell to try the service locally with a temporary pair of credentials. In a deployment, inject persistent credentials through your secret manager. The write credential grants full administrative access, including restore and shutdown.

```sh
export MUD_CLUSTER_TOKEN="$(openssl rand -hex 16)"
export MUD_CLUSTER_READ_TOKEN="$(openssl rand -hex 16)"
./mud-cluster --serve 127.0.0.1:7432 --workers 2 --partitions 8 --state ./world &
# Wait for the listening message before running the next command.
MUD_DEBUG_TOKEN="$MUD_CLUSTER_TOKEN" ./mud --connect 7432 --pretty
```

The coordinator prints the bound address and port on stderr after recovery. Wait for that line before connecting. Use port 0 to request an ephemeral port. The stock client reads `MUD_DEBUG_TOKEN` or prompts at the terminal. Type `:quit` to close only that client. Use the read token for a second console while a producer is running. In a shell with the same environment you can also run

```sh
printf 'status\n?Player(t,name)\n' | MUD_DEBUG_TOKEN="$MUD_CLUSTER_READ_TOKEN" ./mud --connect 7432 --json
```

**TCP is plaintext.** Keep the listener on loopback and use SSH port forwarding for remote clients, or put an authenticated TLS tunnel in front of it. For example, run `ssh -N -L 7432:127.0.0.1:7432 coordinator-host` on your workstation. Binding a non-loopback address exposes the service on that network. Never expose tokens or application traffic on an untrusted network. Worker SSH settings do not encrypt the client connection.

### Wire protocol

Open a TCP connection and send the case-sensitive 32-digit hex token and an LF within five seconds. The write token is required at startup. The optional read token must be distinct. Failed logins are closed without a reply. A successful login returns one JSON line such as `{"connected":true,"writable":true}`. Read credentials allow queries, `status`, `tables` and `rules`. Do not combine `--serve` with development console flags.

After login, send one UTF-8 command per LF-terminated line and read one JSON reply per command. Wait for the reply before sending more. Invalid commands return an `error` field. Oversized, incomplete or invalid UTF-8 lines close only that session. The raw service accepts up to 8 MiB per line including LF. The stock interactive client retains its 64 KiB command limit and ten-second read timeout. Use a raw client with a suitable timeout for long operations.

A minimal Python session from the unpacked archive uses the helper in `examples/service.py`.

```python
import json
import os
from examples.service import connect

with connect(7432, os.environ["MUD_CLUSTER_TOKEN"]) as call:
    print(call('subscribe ["Visible"]'))
    print(call(json.dumps([
        "Visible(t,n) :- Player(t,n)",
        'Player(1,"tom")',
    ])))
    print(call("?Visible(1,name)"))
```

### Ordering and recovery

- Every connection has a private transaction buffer. Other clients can commit during a `begin` block. Reads see the latest committed state, including other writers' commits, and exclude staged edits. By default the coordinator executes one command at a time and assigns one global epoch per successful commit. A long query or checkpoint delays other requests.
- A JSON array of signed or unsigned change strings is a single atomic server batch. This lets independent writers commit without guessing the next epoch. Unnumbered changes have no retry guarantee. A disconnected client loses staged edits. A submitted commit may still succeed if the connection drops before its reply.
- The original numbered batch format is for one sequenced producer. Exact retries of the latest epoch return the **original** reply, including its original filter. A later commit by any writer replaces the retry record. Use a read token for observers.
- `subscribe` filters only that connection's own commit replies. New connections receive all their own changes by default. No unsolicited notifications are sent. Reads always see all tables. Use `status` to inspect the shared epochs and the calling session's transaction state.
- Timed checkpoints continue with zero clients. `halt` invalidates all earlier open transactions. For a planned stop with persistent state, pause producers, send `halt`, then `checkpoint`, wait for success and send `shutdown` as a writer. Shutdown does not save implicitly. It closes the coordinator and other sessions. A worker or storage failure still stops the whole coordinator to prevent partial results.

For independent writers, the optional [disjoint transaction experiment](DISJOINT.md) lets workers process concurrent batches on separate partitions. Add `--experimental-disjoint` to `--serve` to try it.

See [scaling measurements](SCALING.md) for a multi-writer benchmark with local and SSH workers.

## Attach a live console

The standard build excludes the debug listener. Download the **mud-cluster-development-only** archive for your platform to get a development coordinator and the regular `mud` client. Both builds open a listener only on explicit request. This section covers attaching to a coordinator using stdin. Workers never listen.

Start the coordinator in one terminal. Leave its stdin open for your application or interactive commands.

```sh
./mud-cluster --state ./stream-state --debug
```

The coordinator prints one JSON line on **stderr** with the assigned port, a fresh 32-digit hex token and the write permission. Keep that line private. JSON replies for your producer continue on stdout. In a second terminal, replace 49152 with the printed port and paste the token at the prompt.

```sh
./mud --connect 49152 --pretty
```

The stock client displays “Attached to game”. You are connected to the coordinator and can inspect all shards. Try `status`, `tables`, `rules Can` or `?Player(zone,name)`. Type `:quit` to detach. For scripts, use `mud --connect PORT --json` with `MUD_DEBUG_TOKEN` set privately.

- **`--debug`** allows inspection only. Choose it when an application owns the sequence of numbered batches.
- **`--debug-write`** also allows fact and rule edits, transactions, `checkpoint`, `halt`, `restore`, `promote`, `rebalance` and `resume`. Every console commit advances the shared epoch and replaces the previous retry record. Pause or coordinate numbered producers before editing. Only the console receives its commit response. The producer's subscription filter applies to the delta. Queries can still inspect every view.
- Stdin and the console stage separate batches. Reads see committed data. An open stdin transaction blocks console edits. Disconnecting drops uncommitted console changes. A command already submitted may finish after disconnect. Only stdin can change subscriptions or send numbered batches.
- One authenticated client can connect at a time, on 127.0.0.1 only. For a remote coordinator, tunnel the port over SSH, for example `ssh -N -L 127.0.0.1:49152:127.0.0.1:49152 user@coordinator`, then connect locally. The console protocol by itself is unencrypted. Use trusted development environments and keep stderr out of shared logs.
- The client accepts commands up to 64 KiB and times out after ten seconds without response data. Long queries and checkpoints block the coordinator. If the client disconnects, reconnect and inspect `status` before retrying. For long checkpoints use stdin.

To build and test the development tools from the repository root, run

```sh
cargo build --release --locked --bin mud
cargo build --release --locked --manifest-path distributed/Cargo.toml --features debug-server
python3 distributed/debug_smoke.py
```

The binaries are `target/release/mud` and `distributed/target/release/mud-cluster`. The development build uses the same output path as the standard cluster build.

## State storage

Omit `--state` for an ephemeral session. Use `--state ./stream-state` for a local directory. For S3, install the optional adapter **on the coordinator** and use a dedicated bucket prefix.

```sh
python3 -m pip install ./mud_state_s3-*.whl
./mud-cluster --workers 4 --state s3://my-bucket/streams/orders
```

The wheel comes with the cluster archive. From source use `python3 -m pip install ./distributed/adapters/s3` in the repository root. Use a single active coordinator per prefix. **New S3 worlds write only at checkpoints.** An acknowledged batch can still be lost before the next successful checkpoint. Keep the source available for replay. Existing journaled worlds keep journaling unless you explicitly switch modes.

See [State adapters](STATE.md) for credentials, recovery, permissions, costs and the executable plugin protocol.

## Multi-machine execution and recovery

```sh
./mud-cluster --workers 4 --state ./stream-state
./mud-cluster --ssh host-a --ssh host-b --ssh host-c --state ./remote-state
```

Use 1–256 local workers or repeat `--ssh` once per remote worker. Install the same `mud-cluster` build for each host's architecture on its noninteractive PATH. Use trusted hosts with preconfigured SSH authentication and verified host keys. The coordinator invokes `mud-cluster worker` over each private SSH session. SSH config aliases work. Remote startup scripts must keep stdout clear. Closing a session discards the worker's world.

For local state, choose a dedicated directory on a durable filesystem. An exclusive lock prevents a second local writer. The coordinator serializes commands and stages changes on every affected worker before committing. Transport, publication and worker failures stop the coordinator. After restarting with the same location and partition count, read `status` to find the recovered epoch. Upgrade coordinator and worker binaries together. Worker protocol v3 groups partition operations by worker automatically. Client commands and saved state are unchanged. See the [paired benchmark](SCALING.md#grouping-requests-by-worker).

### Distribute state across VMs

Pick more logical partitions than VMs to leave room for growth. For example, start with 32 partitions on two hosts. Install the S3 adapter only on the coordinator.

```sh
./mud-cluster --state s3://my-bucket/orders --partitions 32 --ssh vm-a --ssh vm-b
```

To add hosts, pause the producer, send `halt` then `checkpoint`, wait for success and close stdin. Restart with the same state and partition count on the new pool. Do not run both coordinators at once.

```sh
./mud-cluster --state s3://my-bucket/orders --partitions 32 --ssh vm-a --ssh vm-b --ssh vm-c --ssh vm-d
```

The four workers now own eight partitions each. Check `status` and resume the producer at the recovered epoch. You can shrink the pool the same way if the remaining VMs have enough memory. Substitute `--workers 4` for the SSH options to run four processes on one machine.

- One worker process runs per SSH argument, in command-line order. The coordinator keeps the routing map. Each worker stores only its assigned engines. Choose 1–256 workers, up to the total number of partitions. The default remains one shared partition per worker. You can configure up to 256 shared partitions and 256 additional dedicated partitions.
- Partition IDs are stable across pool changes. By default partition `i` lives on worker `i % worker_count`. To place four partitions explicitly across two workers, pass `--partitions 4 --placement '[0,0,1,1]'`. The JSON array maps each partition ID to a zero-based worker ID. An unused worker can serve as a spare.
- To expand an older world with two partitions, explicitly pass `--partitions 32`. An increase must be an integer multiple of the saved count. The coordinator splits BinaryV1 snapshots one parent at a time through temporary files, routes each row by key, preserves asserted and derived support and replays any durable journal tail. No machine has to load the original parent into an engine. The new count becomes durable at the next checkpoint **after a new commit**. Until then, restarting with that count repeats the split. Reducing the number of partitions is unsupported.

### Hybrid routing for skewed keys

For 1,200 ownership keys where 19 account for most of the state, list the 19 known heavy keys in `--dedicate` and choose a shared pool for the remaining 1,181 keys. For example, 32 shared plus 19 dedicated gives 51 independently movable partitions. You can use far more ownership keys than partitions. Selection is explicit. The coordinator does not monitor key sizes or automatically promote keys.

For a small example, give `"large-shop"` a partition on vm-a and put four shared partitions on vm-b.

```sh
./mud-cluster --state ./shop-state --ssh vm-a --ssh vm-b \
  --partitions 4 --dedicate '["large-shop"]' --placement '[1,1,1,1,0]'
```

The first field of every fact is the ownership key. Strings and signed 64-bit integers are distinct, so `"42"` and `42` can each have a partition. A dedicated partition uses one independent engine. It may share a VM with other engines unless you assign it an exclusive worker as above. A subsequent automatic rebalance can change that placement.

**Promote existing keys** by pausing producers, finishing open transactions and sending these commands one at a time. Check every reply.

```text
halt
checkpoint
promote ["second-shop",42]
checkpoint
rebalance
status
resume
```

The first checkpoint saves the current epoch. The coordinator streams each affected parent snapshot through temporary files and loads its smaller shared partition before the new dedicated partitions. They start on the same worker as their parent. The second checkpoint saves only routing metadata at that epoch. Use `rebalance` to redistribute the partitions or supply an explicit owner array. Promotion preserves the epoch, retry response, subscriptions and query results. It emits no deltas.

- `status` shows `shared_partitions`, `dedicated_keys` and `dedication_pending`. Dedicated IDs start at the shared count, in saved key order. Increasing the shared count shifts the dedicated IDs. Check the owner array after a change.
- Restart with the same shared count. Saved keys return automatically. Either `--dedicate` or `promote` can append more. Repeating a saved key is harmless. Duplicate entries within one request are rejected. Demotion is unsupported.
- In checkpoint mode, promotion alone issues no writes. While `dedication_pending` is true, a restart can lose the new routing choice. Send `checkpoint` to publish it. Journal mode can also persist the choice on a subsequent commit. The first checkpoint at a newer epoch writes separate objects for the new partitions. Until then, recovery splits the saved parents again. Worker placement is always a launch setting.
- Once a world saves dedicated keys, earlier coordinators reject its new manifest format. Back up existing state before upgrading. Keys are visible in `status` and the state manifest.

### Rebalance while running

To move partitions among already connected workers, pause the producer and issue the following commands one at a time through stdin, a server writer or a write-enabled console. Verify each reply before continuing.

```text
halt
checkpoint
status
rebalance
status
resume
```

`status` reports per-partition `shards`, the owner array `placement` and `worker_rows` in worker order. With no argument, `rebalance` assigns the largest partitions first to the least loaded worker. It skips the move if the highest worker row count would not decrease. Counts include derived rows and only approximate memory usage. For unequal VMs or wide rows, choose the layout yourself with a command such as `rebalance [0,0,1,1]` for four partitions. Record the resulting `placement` and supply it as `--placement` on restart to reuse it. Hostnames and placement are deployment settings and stay out of the checkpoint.

The cluster requires an existing checkpoint at the live epoch. It releases outgoing partitions before importing incoming ones, reads only the required snapshot objects and stays halted for inspection. A move preserves the epoch, retry reply and subscriptions. It emits no fact changes and writes nothing to S3. If a transfer fails, the coordinator exits. Restart from the checkpoint with a known good layout. Adding or removing SSH sessions requires a restart.

Size each VM for all its assigned partitions, their indexes and derived rows, plus working space for the largest partition during import or export. Partition count trades finer placement against duplicated rule metadata, more checkpoint objects and more work on unbound queries. A single ownership key cannot be split across VMs. Choose a finer key up front if a tenant might outgrow a machine, provided all joins remain local to that key.

### Checkpoint frequency

```sh
./mud-cluster --state s3://my-bucket/streams/orders --checkpoint-interval 60 --checkpoint-every 500
./mud-cluster --state ./data --durability checkpoint --checkpoint-interval 0
```

The first command checkpoints after 60 seconds of unsaved changes or 500 successful batches, whichever comes first. The second uses manual checkpoints only. These flags require `--state`.

| Setting | Behavior |
| --- | --- |
| `--durability checkpoint` | New S3 and other adapter locations default to this mode. Only checkpoints persist new batches. The default interval is 300 seconds. |
| `--durability journal` | New local directories and existing journaled worlds default to this mode. Each successful commit is durable. Automatic snapshots default to off. |
| `--checkpoint-every N` | Snapshot on the Nth committed batch since the last checkpoint. Retries, errors and rollbacks do not advance the count. A successful no-op advances the epoch. |
| `--checkpoint-interval SECONDS` | Start the clock on the first unsaved commit. It runs even with idle stdin. A clean cluster never snapshots on a timer. |

Supplying either frequency flag replaces the default schedule. Zero disables that trigger. Pass the flags again on restart. A timer can snapshot committed state while a client has buffered a transaction. It never includes uncommitted writes. Automatic snapshots run synchronously on the coordinator and produce no extra response lines. A busy coordinator may start a timed snapshot late. There is **no implicit checkpoint on exit**. Before a planned stop, halt producers, send `checkpoint` and wait for the reply.

### Restore from a client

Use stdin, a server writer or an authenticated write-enabled debug terminal. Pause the source first, finish open transactions and inspect `status`. For example, if checkpoint 42 is the recovery target, run

```text
halt
status
restore 42
?Player(zone,name)
resume
```

`halt` keeps the process running and suspends automatic checkpoints. It invalidates earlier staged debug writes. Only the latest completed checkpoint is retained. `restore 42` refuses to proceed if the latest checkpoint is different. Bare `restore` uses the latest checkpoint. **Restore discards all later changes, including durable journal entries.** After restore the cluster remains halted so you can inspect it and reset source offsets. The next batch after `resume` in this example is 43. Halt is session-local to the running coordinator and clears on restart. Normal startup recovers the latest durable state, including any published journal tail.

`status` exposes `epoch` (live), `durable_epoch` (restart point), and `checkpoint_epoch` (explicit restore point). A null durable epoch means persistence is disabled. Checkpoint epoch zero means no snapshot yet. Persist source offsets only through the durable epoch. After a crash, replay all missing inputs in order. Rollback emits no compensating deltas to external sinks. Coordinate those systems separately.

### Checkpoint publication

1. The coordinator pauses command processing at the latest committed epoch. Repeating a checkpoint at that epoch is a no-op unless a new dedicated key list needs publication.
2. Each partition in turn saves its complete local state. The coordinator streams and checksums each shard file, then syncs it locally or uploads it through the adapter. All workers stay at the same epoch throughout.
3. After every shard succeeds, the coordinator atomically replaces `CURRENT`, then reclaims old snapshots and journal entries. It keeps the latest batch and response for retries. A success reply looks like `{"checkpoint":42,"ok":true}`.
4. If a worker or disk operation fails before publication, restart uses the previous manifest and ignores incomplete files. Recovery verifies the selected snapshots and replays committed batches through the latest published epoch. External source offsets and sink acknowledgements remain the application's responsibility.

With local storage, allow disk for the journal and old and new snapshots on the coordinator. An adapter requires temporary space for one shard or journal entry at a time. During expansion also reserve temporary disk for the split copies of one parent partition and an open file per child. Each worker also needs temporary space for its own shard. Unix builds sync directory changes. Windows power-loss durability depends on filesystem behavior.

## Scope of this first version

This is an experimental single-coordinator runtime. State can span multiple workers' RAM. The coordinator holds the current batch, its output, the latest retry record and any query results in memory. Filter subscriptions and prefer bounded queries. Client lines and transactions are limited to 8 MiB. An oversized client line ends the input session. A worker frame over 64 MiB stops the coordinator. Binary snapshot transfers stream separately.

Plan capacity using the largest shard and total encoded snapshot size. The coordinator streams one shard through disk at a time. Each worker encodes one full partition at a time in memory and, on restore, releases its old partition before loading the encoded bytes and rebuilding indexes. A failed live import stops the cluster before it can serve a mixed world. Checkpoints still pause commits for the full serial export. For example, 1 TiB of encoded data over a single 10 Gbit/s link takes at least 14.7 minutes per pass before serialization, disk or upload overhead. Measure actual snapshot bytes and pause times before choosing an interval. Terabyte-scale operation is unverified.

There is no automatic failover, cross-key exchange, replication of fact data, uninterrupted migration or broker integration. Back up the coordinator state while stopped. Keep using the same binary version with existing state during this experimental phase.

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

Run `python3 distributed/examples/redistribute.py` to compare fresh restores of one million rows across 32 partitions on one and four local workers. It reports Linux RSS after restore, moves partitions and checks 1,024 retractions. For an SSH trial, append `--ssh vm-a --ssh vm-b --ssh vm-c`. The disposable comparison loads all test data on the first worker for its baseline. Use a sample that fits there. Real deployments can start distributed from the first commit.
