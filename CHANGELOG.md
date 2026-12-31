# Release notes

## Faster commits and opt-in tools for reads, memory and profiling

[PR #14](https://github.com/resinten/mud-engine/pull/14) · Python development build `0.1.2.dev16`

**The core optimizations apply automatically.** Keep your rules,
calls and V1 checkpoints. The engine preserves set semantics and returns
net changes at commit. The new APIs below let you batch reads, reuse a
query, reclaim memory or investigate a slow commit.

### What to opt into

| When you need to… | Use | Available in |
| --- | --- | --- |
| Check many complete rows in one call | [`contains_many`](README.md#bulk-reads) | Rust, Python |
| Fetch matching values for many partial keys | [`query_many`](python/README.md#bulk-lookups) | Rust, Python |
| Run the same query or join with different inputs | [`prepare`](README.md#prepared-queries), then `query` or `query_many` on the plan | Rust, Python |
| Reclaim unused values after heavy churn | [`compact()`](README.md#reclaiming-unused-values) or the `compact` command | Rust, Python, CLI, Godot, C |
| Find costly rules and missing composite indexes | [`set_profiling` and `last_profile`](README.md#commit-profiling) | Rust, Python |

#### Batch reads and reuse joins

The following Python example checks which doors have actions, retrieves
those actions, then filters them through a reusable two-table join.

```python
from resinten_mud import Engine

world = Engine()
world.create_index("Action", [0, 1])
world.execute("HasAction(room, item) :- Action(room, item, _)")
world.apply_facts(add=[
    ("Action", "hall", "door", "open"),
    ("Action", "hall", "door", "lock"),
    ("Allowed", "tom", "open"),
])

items = [("hall", "door"), ("hall", "window")]
assert world.contains_many("HasAction", items) == [True, False]
assert world.query_many("Action", [(r, i, None) for r, i in items]) == [
    [("lock",), ("open",)], []
]

actions = world.prepare(
    "Action(room, item, verb), Allowed(player, verb)",
    ["player", "room", "item"],
)
assert actions.query("tom", "hall", "door") == [("open",)]
assert actions.query_many([("tom", r, i) for r, i in items]) == [[("open",)], []]
```

- Each bulk call crosses the Python/Rust boundary once. Results keep input
  order, duplicates and misses. In a table lookup, each `None` returns one
  column in left-to-right order. Several columns can be unbound.
- A prepared query parses once and reads the latest committed state each
  time, including after a compatible checkpoint load. Check `actions.columns`
  for the output order. Use a rule for views that should emit changes on commit.
- Bulk results are materialized in memory. Split a large batch if each key
  can return many matches.

#### Reclaim unused values during a pause

Call `world.compact()` **between transactions** after removing many distinct
IDs. In Python, use `report = world.compact()` and read `report["reclaimed"]`.
In Godot use `JSON.parse_string(world.execute("compact"))`. The CLI and C
command interface accept `compact` too.

Compaction runs synchronously and can rebuild indexes. It preserves rules,
visible rows and prepared queries without writing a checkpoint or emitting
a delta. The allocator can keep freed memory for reuse, so process memory
may stay high.

#### Profile a representative commit

Profiling starts **off**. Enable it between transactions. Continuing the
example above, add an action to a chest and grant Tom permission to lock
the door. The action triggers a rule and the grant changes the prepared result.

```python
world.set_profiling(True)
try:
    world.apply_facts(add=[
        ("Action", "hall", "chest", "open"),
        ("Allowed", "tom", "lock"),
    ])
    report = world.last_profile()
    print(report["commit_ns"], report["process_cpu_ns"])
    print(report["rules"], report["index_suggestions"])
finally:
    world.set_profiling(False)

assert actions.query("tom", "hall", "door") == [("lock",), ("open",)]
```

The snapshot covers the latest successful commit, including per-rule work,
candidate rows and duplicate derivations. Queries and rollbacks leave it
unchanged. `reset_profile()` clears it while keeping the current setting.
Disabling profiling or loading a checkpoint clears it too. Suggestions
require an explicit `create_index` call. Check memory and write costs before
keeping an index.

Use short samples. Recording added 29–45% to elapsed time in two
[benchmark cases](BENCHMARK.md#commit-profiling). Disable it for throughput
comparisons. See the [timing and counter reference](README.md#reading-a-profile)
for the distinction between elapsed time and process CPU time.

### What happens automatically

- The engine selects rules by changed table and literal constraints. It
  reuses compiled join layouts for eligible rules and keeps the general
  evaluator for larger rules.
- Nonrecursive views count independent proofs. Removing one proof keeps a
  row visible while another proof remains. Mixed batches combine changes
  before propagating them through eligible views. Recursive rules retain
  deletion and rederivation.
- Short rows use inline storage. Internal ID indexes use faster hashing,
  and existing two-column composite indexes use packed keys.
- [V1 checkpoints](CHECKPOINT.md) remain compatible. Loading rebuilds
  support counts, which can take extra time for large joins.

### Measured impact

In a single-threaded Linux replay, median time to ingest 102,400 facts
fell from 2.29 s to 1.21 s. Replacing and reversing 1,024 overlapping
proofs fell from 89.43 ms to 30.19 ms. Peak Python process memory fell
from 181.95 to 172.43 MiB. These are synthetic measurements. The
[full comparison](https://github.com/resinten/mud-engine/pull/14#issuecomment-8238694998)
includes latency, memory and workload details. Use the **#14** column for
this update.

### Existing options and separate experiments

Existing options still require explicit calls. Use `apply_facts` for
structured writes, `create_index` for composite indexes, `subscribe` to
limit returned deltas and `subscribe_all()` to restore all changes.
Python `Engine(threads=n)` and Rust `Engine::with_threads(n)` enable
parallel propagation. The default remains one thread.

[PyArrow batches](https://github.com/resinten/mud-engine/pull/23) and
[adaptive join ordering](https://github.com/resinten/mud-engine/pull/24)
remain separate experiments.
