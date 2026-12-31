# Using MUD from GDScript

Install the matching [Godot 4.2+ addon](../README.md#godot-42). Keep one
`MudEngine` per independent world. The extension runs locally and needs
neither Python nor a server. The default build omits the debug console.
For live development see [DEBUG.md](../DEBUG.md).

## Example

Give a player a key and find everything it unlocks. The game can keep
the prepared query and run it again on hover or after a commit.

```gdscript
var world := MudEngine.new()
var available: MudPreparedQuery

func _ready():
    if world.apply(["CanOpen(p,c) :- Has(p,k), Fits(k,c)"]) == null:
        push_error(world.last_error())
        return
    available = world.prepare("CanOpen(p,c)", ["p"])
    if available == null:
        push_error(world.last_error())
        return
    var delta = world.apply_facts([["Has", "tom", "key"], ["Fits", "key", "chest"]], [])
    if delta == null:
        push_error(world.last_error())
        return
    print(world.contains("CanOpen", ["tom", "chest"]))  # true
    print(available.query(["tom"]))                      # [["chest"]]
    print(available.query_many([["tom"], ["ann"]]))       # [[["chest"]], []]
```

The same operations in [Python](../python/README.md) use tuples.

```python
from resinten_mud import Engine

world = Engine()
world.apply(["CanOpen(p,c) :- Has(p,k), Fits(k,c)"])
available = world.prepare("CanOpen(p,c)", ["p"])
delta = world.apply_facts(add=[("Has", "tom", "key"), ("Fits", "key", "chest")])
assert world.contains("CanOpen", "tom", "chest")
assert available.query("tom") == [("chest",)]
assert available.query_many([("tom",), ("ann",)]) == [[("chest",)], []]
```

## Python to GDScript

Here `e` is a world and `q` is a prepared query. GDScript uses fixed
arguments. Supply `[]` for an empty batch or parameter list and `""` for
an unrestricted catalog prefix.

| Python | GDScript | Result or behavior |
| --- | --- | --- |
| `Engine()`, `Engine(threads=2)` | `MudEngine.new()`, `MudEngine.with_threads(2)` | One inline worker by default. The factory takes a positive integer |
| `e.threads`, `e.in_transaction` | `e.threads()`, `e.in_transaction()` | Worker count and transaction state |
| `e.execute(command)` | `e.execute_native(command)` | Full command response as a dictionary. Legacy `e.execute(command)` still returns JSON text |
| `e.apply(lines)` | `e.apply(lines)` | One ordered batch of fact and rule statements |
| `e.apply_facts(add, remove)` | `e.apply_facts(add, remove)` | One atomic batch of structured facts. Removals precede additions |
| `e.query(pattern)`, `e.exists(pattern)` | `e.query(pattern)`, `e.exists(pattern)` | Binding dictionaries or a boolean. The leading `?` is optional |
| `e.contains("Has", p, k)` | `e.contains("Has", [p, k])` | Direct membership in committed data |
| `e.contains_many("Has", [(p,k)])` | `e.contains_many("Has", [[p,k]])` | One boolean per row |
| `e.query_many("Has", [(p,None)])` | `e.query_many("Has", [[p,null]])` | One array of matching rows per pattern |
| `e.prepare(pattern, names)` | `e.prepare(pattern, names)` | A reusable join tied to this world |
| `q.parameters`, `q.columns` | `q.parameters()`, `q.columns()` | Parameters in caller order and output names in lexical order |
| `q.query(p,k)`, `q.query_many([(p,k)])` | `q.query([p,k])`, `q.query_many([[p,k]])` | Rows or groups of rows |
| `e.tables("Can")`, `e.rules("Can")` | `e.tables("Can")`, `e.rules("Can")` | Table metadata or rule strings filtered by prefix |
| `e.create_index("Has", [0,1])` | `e.create_index("Has", [0,1])` | Zero-based composite index, before or after loading facts |
| `e.subscribe(["CanOpen"])`, `e.subscribe_all()` | `e.subscribe(["CanOpen"])`, `e.subscribe_all()` | Replace the emitted table set or restore all. An empty list suppresses all deltas |
| `e.set_profiling(True)`, `e.profiling` | `e.set_profiling(true)`, `e.profiling()` | Enable profiling between transactions and read its state |
| `e.last_profile()`, `e.reset_profile()` | `e.last_profile()`, `e.reset_profile()` | Snapshot of Rust counters or clear it. Python conversion timers are specific to Python |
| `e.compact()` | `e.compact()` | Dictionary counts before and after compaction, plus reclaimed symbols |
| `e.save(path)`, `e.load(path)`, `Engine.verify(path)` | `e.save(path)`, `e.load(path)`, `e.verify(path)` | Save, restore or validate a portable checkpoint |

## Data and errors

- Use ordinary Godot arrays for rows. A fact starts with its table name.
  Fields are strings or signed 64-bit integers. Use `null` only in
  `query_many` patterns. Each `null` projects one column in table order.
  Batches preserve input order, duplicate requests and empty groups. A
  fully specified hit gives `[[]]` and a miss gives `[]` within its group.
  Use ordinary arrays for mixed types and wildcards. Godot strings
  truncate at an embedded NUL. For that case the extension returns a
  UTF-8 `PackedByteArray` for the field. You can pass it back as text.
  Invalid UTF-8 is rejected. There is no columnar adapter.
- Fallible operations return `null` on error. Read `e.last_error()` or
  `q.last_error()` immediately on the object you called. The next successful
  fallible call on that object clears the message. A valid miss returns
  `false` or an empty array. `last_profile()` also returns `null` when no
  snapshot exists. The static factory reports construction failures in
  Godot's error log and returns `null`.
- Index creation, subscription selection, profiling configuration and
  checkpoint operations return `true` on success. Both batch methods
  return a dictionary with `added` and `removed` arrays of
  `{"table": "Has", "row": ["tom", "key"]}`. Duplicate facts are harmless.
  Invalid batches leave committed data intact. A batch cannot join an
  open transaction. A failed text command, including a malformed
  `query`, cancels a manual transaction. Legacy `execute` reports errors
  inside its JSON response.
- Serialize access to each world and its queries. Worker threads only
  parallelize internal propagation. A prepared query keeps the world
  alive and sees subsequent commits, index changes and compatible loads.
  An incompatible table arity produces an error on execution.
- Use `e.save("user://world.mud")` for writable game saves. The extension
  globalizes `user://` and `res://` for the native checkpoint helpers.
  A path must refer to a real file system location with an existing
  parent directory. Resources inside an exported PCK must be copied to
  writable storage first. A successful load ends any active debug session.

## Verifying parity

After staging the addon in this project, install the wheel from the
same checkout and run these commands from the repository root.

```sh
python -m pip install .
python tests/godot_parity.py godot
```

The test runs shared scenarios, compares typed results, exchanges
checkpoints in both directions and checks every restored table. CI runs
it against both the standard and development extensions. When adding
a public method, check the [Python signatures](../python/resinten_mud/__init__.pyi)
and update both sides of the [comparison](../tests/godot_parity.py),
including [the Godot worker](parity.gd), and the table above.
