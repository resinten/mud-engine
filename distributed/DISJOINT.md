# Concurrent writes to disjoint partitions

Use this experiment when independent producers already send batches with different partition keys. On four local workers, giving each writer its own partition improved median throughput by **36.7%**. In the original [scaling workload](SCALING.md) every 4,096-fact batch touched every partition, including on the skewed layout. None of those transactions could run concurrently under this policy. Keep the default for broad batches and sequenced ingestion.

## Try it

Follow the [server setup](README.md#run-a-multi-client-server) for authentication. Add the experimental flag to the coordinator.

```sh
./mud-cluster --serve 127.0.0.1:7432 --workers 4 --partitions 4 --experimental-disjoint
```

Install rules first. Use the same subscriptions across connections. Send complete JSON arrays such as `["In(0,42)"]` and `["In(1,43)"]` from separate clients. Unnumbered writes keep their existing retry limitations. Never split an atomic transaction just to get more parallelism.

Compare deltas of `parallel_transactions` and `parallel_groups` in `status` over an ingestion interval. They count transactions dispatched together and the number of such groups since startup. Two distinct keys may hash to one partition. Distinct partitions on one worker still execute sequentially, so the counters measure eligibility and dispatch, not simultaneous CPU execution.

## Scheduling and recovery

- Take up to 16 already queued requests in arrival order. Never wait for a second request. The combined input budget is 8 MiB. A transaction may touch more than one partition.
- Stop at the first partition conflict, read, control command, schema or rule change, filter switch, explicit transaction, numbered request or invalid input. Never skip ahead. Known-schema fact arrays with the active subscription can share a dispatch.
- Stage all participating partitions, then commit. A rejected stage aborts the group and the coordinator processes the first request normally. This isolates bad input and lets unrelated writers proceed. A worker, transport or persistence failure still stops the coordinator.
- Publish one epoch, journal entry (when enabled) and delta per successful request, in queue order. Clients receive only their own changes. No reads interleave with a group. Count-based checkpoints bound the group so no snapshot includes a future epoch. Timer checkpoints run between groups. Recovery uses the ordinary durable prefix, so a disconnect or crash can still leave a submitted write with an unknown outcome.

## Measurements

The same release binary ran with the flag off and on, alternating order across five pairs per profile. Four TCP clients sent 256 transactions in total, each with 128 entities and 512 input facts. Four local workers on the same two-CPU-quota Linux host maintained a four-way join. Each run verified consecutive epochs, 32,768 outputs and 163,840 total rows. Clients requested no deltas. Timings exclude setup and verification. Persistence was off.

| Profile | Default facts/s | Enabled facts/s | Change | Faster pairs | Default p95 ms | Enabled p95 ms | Grouped transactions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| disjoint | 128,390 | 175,456 | +36.7% | 5/5 | 29.9 | 18.4 | 212/256 |
| overlap | 136,398 | 148,540 | +8.9% | 5/5 | 26.6 | 26.3 | 0/256 |
| scatter | 158,333 | 168,258 | +6.3% | 3/5 | 23.5 | 21.8 | 0/256 |

Rates, p95 latencies and participation are medians of five runs. Each disjoint writer owned one partition. In the overlap control all writers targeted one partition. In the scatter control every batch touched all four. Both controls had zero grouped transactions. Their rate differences illustrate variation and differences in coordinator processing. One disjoint trial had a worse p95 with the flag enabled. See [all 30 runs](benchmarks/disjoint.csv).

Run from an unpacked archive or from `distributed` after `cargo build --release --locked`.

```sh
python3 examples/disjoint.py --trials 5 --csv disjoint.csv
```

Before enabling this by default, measure real key overlap, latency with mixed readers and writers, and journal publication cost across independent nodes. This experiment leaves coordinator parsing, publication and storage serial.
