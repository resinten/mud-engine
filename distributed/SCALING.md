# How ingestion scales through the coordinator

On one Linux machine with a two-CPU quota, four local worker processes delivered **1.23×** single-worker throughput with 32 shared partitions. In the skewed run with 19 additional dedicated partitions they delivered **1.07×**. Four times the throughput would be linear scaling on four equivalent independent nodes. This experiment added processes within a fixed CPU budget. It cannot establish how much throughput adding VMs will buy.

## Results

These are medians of five fresh runs at each worker count. Speedup uses the one-worker median for that profile. Efficiency is speedup divided by worker count. Latency is the median of each trial's 95th percentile for a 4,096-fact transaction, including queueing. Coordinator CPU is process CPU time divided by elapsed time in units of one core. [Raw results for all 60 runs](benchmarks/serve-scaling.csv) include elapsed time and final row counts by worker.

| Workload | Workers | Input facts/s | Speedup | Efficiency | p95 ms | Coordinator cores |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Uniform, 32 shared | 1 | 108,575 | 1.00× | 100.0% | 244.1 | 0.18 |
| Uniform, 32 shared | 2 | 129,158 | 1.19× | 59.5% | 176.7 | 0.33 |
| Uniform, 32 shared | 4 | 134,034 | 1.23× | 30.9% | 171.4 | 0.27 |
| Skewed, 32 shared + 19 dedicated | 1 | 127,891 | 1.00× | 100.0% | 196.1 | 0.18 |
| Skewed, 32 shared + 19 dedicated | 2 | 126,260 | 0.99× | 49.4% | 244.5 | 0.37 |
| Skewed, 32 shared + 19 dedicated | 4 | 136,873 | 1.07× | 26.8% | 201.6 | 0.30 |
| Uniform, SSH loopback, 32 shared | 1 | 69,839 | 1.00× | 100.0% | 484.1 | 0.11 |
| Uniform, SSH loopback, 32 shared | 2 | 82,607 | 1.18× | 59.1% | 391.9 | 0.14 |
| Uniform, SSH loopback, 32 shared | 4 | 112,906 | 1.62× | 40.4% | 216.5 | 0.15 |
| Uniform, 4 shared | 1 | 119,662 | 1.00× | 100.0% | 217.1 | 0.12 |
| Uniform, 4 shared | 2 | 139,152 | 1.16× | 58.1% | 190.3 | 0.20 |
| Uniform, 4 shared | 4 | 151,755 | 1.27× | 31.7% | 157.0 | 0.15 |

All clients connected over TCP loopback. Local workers used private process pipes. The SSH profile used separate authenticated OpenSSH sessions on the same machine. Its higher relative speedup starts from a slower baseline. At four workers SSH still processed fewer facts per second than local pipes. Inter-host network latency and independent VM resources remain unmeasured.

There was substantial variation. For example, the 32-partition uniform four-worker runs ranged from 94,658 to 215,011 facts/s. Treat small differences as inconclusive. The two skew and uniform profiles also differ in partition count, so their comparison cannot isolate the cost of skew or the benefit of hybrid routing.

## Method

- Rust release build, one coordinator, four simultaneous application clients, 1,200 integer ownership keys and a fixed 65,536 entities per run. Each client sent 16 transactions, one at a time. Alternate trials reversed the worker-count order.
- Each entity added a Source, Active, Watch and Enabled fact. One four-way join produced Out. There were 262,144 input facts and 65,536 derived rows per run. The skewed distribution directs about 54% of input to 19 keys. Each has a dedicated partition. The remainder hash into 32 shared partitions. All profiles used default round-robin placement.
- Timing covers the prepared JSON batches, request and response traffic, parsing, routing, staging, index updates, rule evaluation and commit. Worker startup, payload generation, rule installation, verification and shutdown are outside timing. Each writer used `subscribe []`. There were no checkpoints or storage writes.
- Each run checked the complete sequence of assigned epochs, total and derived row counts, and the exact derived changes after removing 256 Active facts. One coordinator serializes requests. Within a transaction different workers process their partitions concurrently.

## Where to look next

With four local workers, reducing the shared partition count from 32 to 4 raised median uniform throughput by 13% and reduced coordinator CPU from 0.27 to 0.15 cores. This also changes per-engine table sizes and memory locality. It suggests a testable optimization.

The coordinator currently stages and commits each active partition separately. It waits for one response per worker before dispatching another round on that connection. A batch touching all 32 partitions on four balanced workers requires eight rounds for staging and another eight for commit. Four partitions need only one round per phase. The next experiment should group the partition requests for each worker and compare with the same 32-partition workload, especially across real network links. Low coordinator CPU alone does not exclude wait time as a bottleneck.

## Reproduce

From the repository's `distributed` directory, run `cargo build --release --locked` first. From an unpacked archive, the scripts locate the included executable. Python 3 uses only the standard library.

```sh
python3 examples/scaling.py --entities 65536 --partitions 32 --trials 5 --csv uniform.csv
python3 examples/scaling.py --entities 65536 --partitions 32 --trials 5 --skew --dedicate --csv hybrid.csv
python3 examples/scaling.py --entities 65536 --partitions 4 --trials 5 --csv four.csv
```

To measure independent nodes, put identical builds on the noninteractive PATH of four equally sized hosts. Configure SSH aliases and verify host keys first. Run from a separate coordinator host. The benchmark starts an ephemeral server and uses the first N SSH hosts at each point. It creates no persistent world.

```sh
python3 examples/scaling.py --ssh vm-a --ssh vm-b --ssh vm-c --ssh vm-d \
  --counts 1 2 4 --clients 4 --entities 65536 --partitions 32 --trials 5 --csv nodes.csv
```

For a longer test, increase `--entities` to a size that fits on the single-worker baseline. Rerun with `--skew --dedicate`, then with `--skew` alone to keep the key distribution fixed while testing isolation. Record VM specifications, actual CPU utilization, network RTT and throughput alongside the CSV. A fixed workload measures strong scaling. Growing state capacity with additional nodes is a separate question.
