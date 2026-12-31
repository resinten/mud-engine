# Cluster state adapters

The coordinator manages transactions, checksums, checkpoint epochs and replay. The storage backend keeps the objects durable. The standalone `mud` engine and workers have no storage plugin dependency.

| Launch | Storage |
| --- | --- |
| `mud-cluster` | Memory only |
| `mud-cluster --state ./data` | Built-in local directory with an exclusive lock |
| `mud-cluster --state s3://my-bucket/streams/orders` | Optional `mud-state-s3` executable on the coordinator's PATH |
| `mud-cluster --state mydb://orders --state-adapter /opt/bin/my-adapter` | Your own trusted executable |

A location identifies one world. Switching to an empty location starts a fresh world. There is no automatic migration between locations.

## Partition placement

The legacy `workers` field in `CURRENT` counts shared hash partitions. Snapshot object names include the partition ID. Physical hosts are chosen at launch. See [distributing state across VMs](README.md#distribute-state-across-vms) for scaling a worker pool, splitting older snapshots and moving partitions while halted. Changing placement or splitting on read has no S3 write cost. A subsequent checkpoint at a newer epoch publishes the expanded partition count. New snapshots also record each partition’s internal payload CRC to detect accidental substitution of another valid snapshot.

[Hybrid routing](README.md#hybrid-routing-for-skewed-keys) uses manifest version 2. The ordered `dedicated` list contains typed keys. Its first `snapshot_dedicated` keys already have their own objects after the shared partitions. The coordinator extracts later keys from their original shared objects during recovery. This lets a checkpoint publish a promotion with one conditional update of `CURRENT` and no changes to existing snapshot objects. The storage adapter protocol is unchanged.

## Durability and scheduling

New adapter locations use `--durability checkpoint`. Every ordinary commit updates the live cluster without writing to storage. Automatic snapshots default to 300 seconds after the first unsaved commit. Use `--checkpoint-every 500` for a batch count, `--checkpoint-interval 60` for a timer or both to use the first trigger reached. Either flag replaces the default schedule. Set `--checkpoint-interval 0` alone for manual-only snapshots. Closing stdin does not flush pending changes.

New local directories use `--durability journal`, with manual snapshots by default. Existing locations use the mode recorded in `CURRENT`. Older manifests imply journal mode. An explicit `--durability` selects a mode for this launch and persists it with the next manifest update. When switching from journal to checkpoint mode, first recover the published tail. Then checkpoint the next batch to persist the new mode. Schedules are launch settings.

The coordinator reports live, durable and checkpoint epochs through `status`. See [client controls](README.md#restore-from-a-client) for halting writes, restoring the latest snapshot and resuming. An explicit rollback of a durable tail updates the manifest and removes the discarded journal, even during a mode transition.

## Start with S3

Use an existing general-purpose S3 bucket and a **dedicated, nonempty prefix**. The adapter creates the objects. Never share or nest prefixes with another application. Keep the bucket private. Use the correct region and a role with access to that prefix.

Install Python 3.10 or later and the optional adapter on the coordinator. The packaged wheel installs a console script and pulls in Boto3. From an unpacked cluster archive on Linux or macOS, run

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install ./mud_state_s3-*.whl
export AWS_DEFAULT_REGION=us-east-1
./mud-cluster --workers 4 --state s3://my-bucket/streams/orders
```

On Windows, activate the environment with `.venv\Scripts\Activate.ps1` in PowerShell and pass the wheel's exact filename to pip. From a repository checkout, install with `python -m pip install ./distributed/adapters/s3`. You can set `--state-adapter` to the absolute installed executable path to avoid relying on PATH.

Use the normal AWS SDK credential chain, such as an instance role, a workload role or an `AWS_PROFILE`. Keep credentials out of the URI, command line, checkpoints and logs. `AWS_ENDPOINT_URL_S3` can point to a trusted S3-compatible service. Verify strong read-after-write consistency and conditional PUT support before using a different provider. An endpoint that ignores `If-Match` can corrupt state.

Try this on a fresh test prefix.

```text
{"epoch":1,"changes":["Player(0,\"tom\")","Player(1,\"eve\")"]}
checkpoint
{"epoch":2,"changes":["-Player(0,\"tom\")"]}
status
```

The live epoch is 2. The checkpoint and durable epochs are 1. Close stdin before the next automatic checkpoint, then restart with the same URI and partition count. `?Player(zone,name)` returns both Tom and Eve. Replay epoch 2 to remove Tom again. Send `checkpoint` to save the removal immediately. In journal mode both commits are already durable and restart replays the removal automatically.

## Permissions and failure handling

Grant the coordinator the following permissions for its dedicated location.

- `s3:ListBucket` on the bucket for checking an empty prefix. The adapter needs a missing key to return `NoSuchKey`. An access-denied response stops startup.
- `s3:GetObject` and `s3:PutObject` for objects under the prefix, including `CURRENT`.
- `s3:DeleteObject` for obsolete journal and snapshot objects, and `s3:AbortMultipartUpload` for failed uploads. Exclude `CURRENT` from delete permissions where possible.
- For SSE-KMS, allow the role to use the configured key for data key generation and decryption. The adapter uses the bucket's default encryption.

Run **one active coordinator per prefix**. S3 uses optimistic concurrency. A second process can open the same state and serve stale reads. Each session creates an independent random writer ID and writes only to its own object keys. Publishing `CURRENT` uses `If-None-Match: *` for new state or `If-Match` with the last observed ETag. A losing writer stops at publication. In checkpoint mode it may already have acknowledged in-memory changes and served reads. There is no distributed lease or automatic failover.

In checkpoint mode, startup reads the manifest or checks for an empty prefix. The first checkpoint reserves an empty manifest before uploading any data, allowing recovery if the first upload fails. Each checkpoint uploads the shards and a single latest-batch retry record, then conditionally publishes the new manifest. Repeating a checkpoint without new commits or newly dedicated keys performs no writes.

In journal mode every batch additionally waits for its journal upload and a conditional manifest PUT. These two serial requests can dominate latency for small batches. Batch changes and use subscriptions to limit journaled results.

`checkpoint` pauses new commands, streams each partition through a private temporary file and uploads its snapshot. Only after all uploads succeed does the coordinator replace `CURRENT`. The SDK uses multipart uploads for large files. Reserve temporary disk for the largest shard or journal entry. Monitor the cost of storage, requests and replay, particularly across regions.

If publication fails or the connection breaks, restart from the same URI, check the recovered epoch and replay missing batches from that point. An error after a successful PUT can leave the outcome unknown until recovery. A missing manifest in a nonempty prefix, missing objects, bad checksums or an incompatible partition count stop startup.

Checkpoint cleanup removes superseded objects in batches and retains the latest journal entry for retries. Cleanup errors are warnings after publication. Failed attempts can leave unreferenced objects. Consider a lifecycle rule to abort incomplete multipart uploads. Avoid age-based expiry of current objects, including data under older writer IDs. A recent manifest can still reference them. Versioned buckets may retain older versions and delete markers. Back up or inspect the whole prefix while stopped.

## Write another adapter

Pass `--state-adapter PROGRAM --state URI`. The coordinator starts one trusted local child directly without a shell. One UTF-8 JSON request line on stdin corresponds to one flushed JSON reply line on stdout. Use stderr only for safe diagnostics. The coordinator waits synchronously, so set timeouts for backend operations. Expect termination at any time, including immediately after the last reply.

The adapter handles opaque binary files. For downloads, write into the existing temporary file in place, close it and then reply. For uploads, read the entire file and confirm durability before replying. The coordinator owns and discards these paths. Keep keys relative to the opened location and treat them as opaque identifiers.

| Request | Contract |
| --- | --- |
| `{"op":"open","version":1,"uri":"mydb://orders","file":"..."}` | Read `CURRENT` and its revision together. Write the bytes to the file if present. Return `{"ok":true,"version":1,"writer":"0123456789abcdef0123456789abcdef","exists":true}`. Generate a fresh random 32-digit lowercase hex ID on every open. Return `exists:false` only for a verified empty location. |
| `{"op":"put","key":"...","file":"..."}` | Store a new immutable object under this writer's ID. |
| `{"op":"publish","key":"CURRENT","file":"..."}` | Atomically replace the manifest only if its revision still matches the one held by the session, or create it only if absent. Remember the new revision. An exclusive writer lock with equivalent guarantees also works. |
| `{"op":"get","key":"...","file":"..."}` | Download a previously published object. Fail on missing or incomplete data. |
| `{"op":"remove","keys":["..."]}` | Reclaim up to 1,000 superseded objects after publication. Missing objects can be ignored. Never delete the manifest. |

Reply `{"ok":true}` to successful operations after open. On failure return `{"error":"safe diagnostic"}`. Avoid secrets in diagnostics. Only cleanup is best effort. The protocol has no commit-on-exit step.

## Test without AWS

From the repository root, build the cluster, activate a test virtual environment and run

```sh
python -m pip install ./distributed/adapters/s3 'moto[s3]>=5.2.7,<6' 'flask>=3,<4' flask-cors
python distributed/s3_smoke.py
```

The test runs real coordinator processes with dummy credentials against a loopback Moto server, including conditional publication races, interrupted uploads, recovery and multipart transfers.
