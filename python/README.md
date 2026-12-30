# resinten-mud

An in-process Rust rules engine for Python. Define facts and positive Datalog
rules at runtime. Transactions return net changes to base facts and derived
views by default. Indexed joins and incremental view maintenance support
recursive rules, deletion and multiple proofs of the same fact.

## Quick start

Install the wheel for your platform with pip. Prebuilt wheels target standard
CPython 3.10+ on Linux x86-64, Windows x86-64 and Apple Silicon macOS. Building
from source also requires a stable Rust toolchain.

```python
from resinten_mud import Engine

world = Engine()
delta = world.apply([
    'Player("tom")',
    'At("tom", "hall")',
    'Exit("hall", "garden")',
    'CanGo(p,d) :- Player(p), At(p,r), Exit(r,d)',
])
assert len(delta["added"]) == 4
assert world.exists('Player("tom")')
assert world.query('CanGo("tom", destination)') == [{"destination": "garden"}]

world.save("world.mud")
changes = world.execute('-Exit("hall", "garden")')
assert len(changes["removed"]) == 2
assert not world.exists('CanGo("tom", _)')
Engine.verify("world.mud")
world.load("world.mud")
```

## Updating and querying by tenant and entity

Use Datalog to define the rules once. Pass application values directly as
tuples on the hot path. Python strings are always data, including `"_"`,
quotes and newlines.

```python
from resinten_mud import Engine

engine = Engine()
engine.create_index("Watch", [0, 1, 2])
engine.create_index("Out", [1, 2])
engine.subscribe(["Out"])
engine.apply([
    'Matched(t,x,tag) :- EntSource(t,x), Watch(t,x,"active",tag)',
    'Out(tag,t,x) :- Matched(t,x,tag), Allowed(t,tag)',
])

tenant, entity = "tenant1", "ent1"
delta = engine.apply_facts(add=[
    ("EntSource", tenant, entity),
    ("Watch", tenant, entity, "active", "read"),
    ("Allowed", tenant, "read"),
], remove=[])
assert delta["added"] == [{"table": "Out", "row": ["read", tenant, entity]}]
assert engine.contains("Out", "read", tenant, entity)
assert engine.contains("Matched", tenant, entity, "read")
assert engine.query('Out(tag,"tenant1","ent1")') == [{"tag": "read"}]

delta = engine.apply_facts(remove=[("EntSource", tenant, entity)])
assert len(delta["removed"]) == 1
engine.subscribe_all()
```

* `apply_facts(add=None, remove=None)` takes iterables of tuples starting with a
  predicate name. Use strings or signed 64-bit integers for fields. Booleans
  and floats are rejected. Use `("Flag",)` for zero fields. The entire batch
  is atomic. Duplicate rows collapse and removals run first, so a row in
  both lists ends up present. Finish any manual transaction first.
* Use `apply(["+A(1)", "-A(1)"])` for an ordered command stream. The last
  command for each fact determines its assertion. A rule can still derive
  the row. When moving a grant from ownership to sharing, send the old and
  new facts together in one `apply_facts` or `apply` call. Eligible views
  automatically combine gains and losses within that commit.
* `contains(table, *values)` checks a complete committed row in the hash set.
  An unknown table returns `False`. A wrong field count on a known table
  raises `EngineError`. For patterns, `exists` uses direct membership for
  a single fully bound fact and stops at the first match for other queries.
* `create_index(table, columns)` registers an equality index outside a
  transaction. Column numbers are zero-based, distinct and order-independent.
  Register before first use or backfill existing rows. Out-of-range columns
  fail at registration or when the table first acquires an arity. Each index
  costs memory and write time. Choose columns commonly bound **together** in
  queries or joins. Partial keys still use the automatic single-column indexes
  or another applicable composite index.
* `subscribe(names)` replaces the list of tables returned by future commits
  through `apply`, `apply_facts` and `execute`. Pass `[]` for empty deltas or
  call `subscribe_all()` to restore the default. No existing rows are replayed.
  All tables remain available for inference, queries and checkpoints.
* Index definitions and subscriptions belong to the engine instance. A load
  on the same engine rebuilds indexes and keeps the filter. A conflicting
  arity fails the load atomically. Configure a fresh engine separately.
* Interned values are shared within one world and retained after deletion.
  For workloads with many unique, short-lived IDs, saving and reloading
  rebuilds the dictionary from current rows and rules.

Run `python python/benchmarks/tenant.py` from the repository root using
each installed wheel to compare commit and lookup timings.

## Bulk lookups

Use a single call for a batch of probes against one committed table or
derived view. Both methods accept iterables of tuples and preserve the
order of the inputs, including duplicates and misses.

```python
from resinten_mud import Engine

engine = Engine()
engine.create_index("Watch", [0, 1])
engine.execute("Out(x,y) :- Watch(x,y,_)")
engine.apply_facts(add=[
    ("Watch", "x", "y", "out2"),
    ("Watch", "x", "y", "out1"),
    ("Watch", "b", "c", "out3"),
])

keys = [("x", "y"), ("z", "a"), ("b", "c")]
assert engine.contains_many("Out", keys) == [True, False, True]
assert engine.query_many("Watch", [(x, y, None) for x, y in keys]) == [
    [("out1",), ("out2",)], [], [("out3",)]
]
assert engine.query_many("Watch", [(None, "c", None)]) == [[("b", "out3")]]
```

* `contains_many(table, rows)` probes the row hash set. Supply a string or
  signed 64-bit integer for every column.
* `query_many(table, patterns)` returns one list of matching tuples per
  pattern. Each `None` selects an independent output column, in left-to-right
  order. Patterns in a batch may select different columns. A fully bound
  hit returns `[()]` for that pattern. Every miss returns `[]`. Matches are
  sorted by the canonical literal spellings of the projected values.
* An unknown table produces misses. Incorrect arity on a known table raises
  `EngineError`. Reads during a transaction see the last committed state.
* The engine uses available single-column and composite indexes on bound
  values. All-`None` patterns read the full table. Results are materialized
  in memory, so split very large batches if each pattern has many matches.

Both methods borrow text from the input tuples and release the GIL while
Rust runs the batch. To compare against individual calls run
`python python/benchmarks/bulk.py`.

## Optional Arrow batches

Install with `pip install 'resinten-mud[arrow]'` to use PyArrow arrays. The
regular wheel and tuple API work without PyArrow. Use columns for large
batches with the same bound fields, especially if your next step also
accepts Arrow data. Use tuples for different wildcard positions per row,
multiple tables in one transaction, or small requests.

```python
import pyarrow as pa
from resinten_mud import Engine, arrow

engine = Engine()
engine.create_index("Watch", [0, 1])
delta = arrow.apply_columns(engine, "Watch", add=[
    pa.array(["a", "a", "b"]),
    pa.array([1, 1, 2]),
    pa.array(["open", "take", "read"]),
])
groups = arrow.query_columns(engine, "Watch", [
    pa.array(["a", "missing", "b"]), pa.array([1, 1, 2]), None,
])
assert groups.offsets.to_pylist() == [0, 2, 2, 3]
assert groups.columns[0].to_pylist() == ["open", "take", "read"]
i = 1
start, end = groups.offsets[i].as_py(), groups.offsets[i + 1].as_py()
assert len(groups.columns[0].slice(start, end - start)) == 0
```

- Each input column is an array of signed `int64`, `string` or
  `large_string` values. Call `combine_chunks()` first for chunked data.
  Null cells and implicit numeric conversions are rejected. Give empty
  input arrays an explicit type. The adapter requires little-endian hardware.
- `apply_columns(engine, table, add=..., remove=...)` commits one table
  atomically and returns the usual subscribed delta. Each batch must have
  equal column lengths. Remove and add counts may differ. As with
  `apply_facts`, removals run first and additions win ties. Omit a batch to
  skip it. An empty column list denotes one fact with zero fields.
- `query_columns` uses the same indexes and ordering as `query_many`.
  Each `None` projects one column for the entire batch, in table order.
  All wildcards request one full scan. With all fields bound, there are
  no output columns and each offset difference is 1 for a hit or 0 for
  a miss. Zero bound rows return offsets `[0]`.
- Each input row has a group, including duplicates and misses. Its rows
  span `offsets[i]` through `offsets[i + 1]` (exclusive) in each flat
  output column. Offsets are `int64`. Columns are `int64`, `large_string`,
  or a dense union of both when a field mixes types. A column with no
  results has Arrow's null type and length zero.
- The adapter copies the selected input ranges into immutable bytes
  before Rust releases the GIL. Keep the input stable during the call.
  The engine owns committed facts. Result arrays retain their own
  read-only buffers, so they survive later writes and engine deletion.
  Both directions involve buffer copies. Columnar queries avoid building
  a Python tuple for each match. Commit deltas still use Python objects,
  so subscribe only to the views you consume.

Run `python python/benchmarks/columnar.py --api arrow` and repeat with
`--api tuples` to measure conversion, ingestion, lookup and peak memory.

## Prepared queries

Use a prepared query for a repeated lookup or join with changing inputs.
Use a materialized view if the engine should maintain results at commit
time or send you changes through subscriptions.

```python
from resinten_mud import Engine

engine = Engine()
plan = engine.prepare("Watch(t,x,tag), Allowed(t,tag)", ["t", "x"])
engine.create_index("Watch", [0, 1])
engine.apply_facts([
    ("Watch", "a", "door", "open"),
    ("Watch", "a", "door", "lock"),
    ("Allowed", "a", "open"),
])

assert plan.parameters == ["t", "x"]
assert plan.columns == ["tag"]
assert plan.query("a", "door") == [("open",)]
assert plan.query_many([("a", "door"), ("a", "window")]) == [[("open",)], []]
```

- Name input variables in the order you will pass their values. Each name
  must appear in the query and may only be listed once. Pass strings or
  signed 64-bit integers directly, including text containing quotes.
  `None` and booleans are invalid. With no inputs, use `plan.query()`.
- Other named variables are returned in lexical name order. Use
  `plan.columns` to interpret each tuple. Repeated variables enforce
  equality. Each `_` ignores a column independently. Results are distinct
  and sorted by canonical literal spelling. With no output variables,
  a successful match returns `[()]` and a miss returns `[]`.
- `plan.query_many(rows)` accepts an iterable of parameter tuples in one
  Python call. Duplicate inputs and empty result groups keep their places.
  Split large batches if the results may be large.
- A Python plan keeps its engine alive. It reads the latest committed
  state, including new facts, rules and indexes. Missing tables and values
  give empty results. After a checkpoint load, the plan uses the replacement
  data. An incompatible table arity raises `EngineError` until a compatible
  world is loaded. Plans are local handles and are omitted from checkpoints.

Run `python python/benchmarks/prepared.py` to compare preparation, text
queries, single prepared calls and batches.

## Experimental commit threads

```python
from resinten_mud import Engine

world = Engine(threads=2)
assert world.threads == 2
```

The default is one thread. Larger values create a reusable native worker
pool per engine for propagation and checking surviving proofs. Commits
still block until all changes are visible. The Python binding releases the
GIL during the Rust commit. Serialize calls on the same engine. If you use
multiprocessing, create the engine inside the child process to avoid
inheriting a pool across a fork. Loading a checkpoint keeps the local
thread count.

Start by comparing one and two threads. More join work per change can
make parallel execution worthwhile. Index updates and Python result
conversion remain serial. A larger stored world alone may make little
difference. For a comparison that includes Python tuple input and output,
run from the repository root with the experimental wheel installed.

```sh
python python/benchmarks/propagation.py --threads 1 2 4 --api facts --output
```

## API

* `Engine()` creates an independent world. Serialize access to the same instance.
* `execute(command)` returns the complete response as a Python dictionary.
  Plain facts add a row, a leading minus retracts it. The first use fixes
  arity. Identical rows are unique. Strings use JSON quotes, numbers are
  signed 64-bit integers, names are variables and `_` is a wildcard.
* `apply(changes)` commits a list or tuple of facts and rules atomically.
  It returns `added` and `removed` lists of dictionaries with `table` and `row`.
  For manual transactions use `execute("begin")`, `execute("commit")` or
  `execute("rollback")`. Check `in_transaction` to see if one is open.
* `query(pattern)` accepts an optional leading question mark and returns
  distinct bindings. A true ground query returns `[{}]`. Use `exists(pattern)`
  for a boolean. Queries see the last committed state.
* `tables(prefix="")` returns table names, arities and counts. `rules(prefix="")`
  returns rule definitions, filtered by the head predicate.
* `save(path)`, `load(path)` and `Engine.verify(path)` use the same binary
  checkpoints as the Rust executable and Godot extension. Paths can be
  strings or pathlib paths. Loads replace the world only on success.
* Engine errors raise `EngineError`, a subclass of `ValueError`. A failed
  command aborts the current transaction. Calling `apply` during a manual
  transaction raises without disturbing the existing batch.

Pass trusted commands and checkpoints only. Commands include file operations,
and queries with large intermediate results can consume substantial memory.
The module has no Python runtime dependencies or debug listener.

## macOS build and import troubleshooting

For source builds on macOS use the official rustup toolchain **Rust 1.98 or
newer**. Prebuilt wheels do not need Rust. If pip succeeds but importing
fails with `mis-aligned LINKEDIT string pool`, use the latest checked
Apple Silicon wheel or rebuild from the updated repository root in a
virtual environment:

```sh
rustup update stable
RUSTUP_TOOLCHAIN=stable python -m pip install --no-cache-dir --force-reinstall .
python -c 'import resinten_mud as m; print(m.__version__, m.Engine().tables())'
```

Keep the default strip setting. Rust's bundled binary rewriting tool
received an [LLVM alignment fix](https://github.com/rust-lang/rust/pull/158410).
Disabling stripping can leave the original linker's layout unchanged.
If import still fails, report the exact loader error with `rustc -Vv`,
`sw_vers`, `xcrun --show-sdk-version`, the Python version and CPU architecture.
