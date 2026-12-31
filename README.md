# MUD rules engine

Each engine owns one in-memory world. Download the artifact for your platform from the [Actions runs](https://github.com/resinten/mud-engine/actions/workflows/build.yml). Extract the ZIP and, on Linux or macOS, the enclosed tar.gz to preserve executable permissions. Run `./mud < demo.mud` in Bash or `mud.exe < demo.mud` in Windows cmd.

The engine workflow builds unsigned CLI, C shared library and Godot extension artifacts for Linux x86-64, Windows x86-64 and macOS Apple Silicon.

Engine, Python, Java and C# workflows run on relevant pull requests, changes to `main` and tag pushes. A newer run for the same pull request or `main` supersedes an older run of that workflow. To test an unmerged branch without opening a pull request, select the workflow and branch under **Actions → Run workflow**. Leave the Python publish version empty for a build-only run.

## Start here

- **[Release notes](CHANGELOG.md)** explain which performance improvements apply automatically and how to enable the new APIs.
- **[Building a game with the MUD engine](docs/game-development.md)** walks through the sea chest puzzle, from modeling permissions to keeping the UI in sync.
- **[Instructions for coding agents](docs/agent-integration.md)** is a reusable integration brief for games and other applications, with a worked document-review example and acceptance checklist.

## Python

Install from the repository root with `python -m pip install .` and a stable Rust
toolchain, or use a [prebuilt wheel](https://github.com/resinten/mud-engine/actions/workflows/python.yml).

```python
from resinten_mud import Engine

world = Engine()
changes = world.apply(['Player("tom")', 'CanPlay(p) :- Player(p)'])
assert world.exists('Player("tom")')
assert world.query("CanPlay(name)") == [{"name": "tom"}]
```

See the [Python API](python/README.md) and [release guide](python/RELEASING.md).

## Java (experimental)

The [Java 17+ API](java/README.md) embeds the Rust engine through JNI.
Build the JAR and platform library with `bash java/build.sh test`.
It supports transactional updates, indexed bulk reads, prepared joins
and [checkpoint exchange with Python](java/README.md#compare-with-python).

## C# and Unity (preview)

The [C# binding](csharp/README.md) targets .NET Standard 2.1 and uses
the typed C ABI. The [C# workflow](https://github.com/resinten/mud-engine/actions/workflows/csharp.yml)
builds desktop plugin bundles and a NuGet package. Use the managed and
native libraries from the same build.

```csharp
using Resinten.Mud;

using var world = new MudEngine();
world.ApplyFacts(add: new[] { new Fact("Player", "tom") });
bool present = world.Contains("Player", "tom");
```

## Play the Godot example

[Last Light](examples/last_light) is a short point-and-click game. Hover
over a harbor object to query the engine for available commands. Try the
sea chest before and after taking the key. Download the `last-light`
artifact for your platform or follow the example's build instructions.

[![Last Light showing hover commands](examples/last_light/preview.png)](examples/last_light)

## Build from source

Use stable Rust. Omit `--workspace` to build just the core and CLI.

```sh
cargo test --locked --workspace
cargo build --release --locked --workspace
target/release/mud < demo.mud
```

## Debug a live game

Use the separate `development-only-<platform>` artifact and follow the
[Godot, Rust and C setup](DEBUG.md). Run `mud --connect PORT` and enter
the local session token to open the interactive console on the running
world. Ship the standard `mud-<platform>` artifact. Its libraries have
the debug server compiled out.

## Interactive console

Run `mud --pretty` in a terminal, or `cargo run --release -- --pretty` from
source. Commands go in the bottom prompt. The transcript above shows
additions in green, removals in red, result counts and execution time.
The header indicates whether writes are staged. Try the commands below
one line at a time.

| Key | Action |
|---|---|
| Enter | Execute the current line |
| ↑ / ↓ | Recall commands or restore the current draft |
| ← / → / Home / End | Move the cursor |
| Page Up / Page Down | Scroll the transcript |
| Esc | Reset the prompt and scroll position |
| Ctrl+L or `:clear` | Clear the display and keep the world |
| `:help` | Show command examples |
| Ctrl+C, Ctrl+D or `:quit` | Exit and discard the in-memory world |

The console retains 256 commands and 5,000 transcript entries, and previews
up to 1,000 items per result array. Run without flags for complete JSON
output and scripting.

## Command protocol

Send one UTF-8 command per line. Read one flushed JSON object per command.
The following transaction opens a new exit to Tom and then queries it.

```
begin
CanGo(p,d) :- Player(p), At(p,r), Exit(r,d)
Player("tom")
At("tom","hall")
Exit("hall","garden")
commit
?CanGo("tom",destination)
```

The last reply is `{"rows":[{"destination":"garden"}]}`.
Remove Tom with `-Player("tom")`. The resulting delta includes both changes.

```json
{"added":[],"removed":[{"table":"CanGo","row":["tom","garden"]},{"table":"Player","row":["tom"]}]}
```

* Bare facts and rules (optionally prefixed with +) create tables on first use, including body predicates. The number of columns stays fixed even when a table empties. A trailing period is optional. Use JSON strings or signed 64-bit integers. Identifiers are case-sensitive ASCII letters, digits and underscores, starting with a letter or underscore.
* Prefix a fact or exact rule with - to retract it. Assertions and rules are sets. Removing an assertion leaves the row visible if another derivation supports it. Multiple rules with the same head contribute a union.
* Commas join predicates. Bare argument names are variables. Repeat names to enforce equality. Use _ to ignore a column. Every head variable must occur in the body. Positive recursion is supported. Negation, arithmetic and aggregation are outside this dialect.
* `?Player(name)` returns every player. `?Player(p), At(p,"hall")` returns players in the hall. Results are distinct bindings. A ground query returns [{}] for true and [] for false in the rows field. Unknown tables read as empty.
* `tables` includes names, arities and visible row counts. `rules` lists definitions. Use `tables Can` and `rules Can` to filter by predicate or rule head prefix.
* Writes auto-commit unless grouped with begin and commit. Staged writes, begin and rollback acknowledge with {"ok":true}. Queries and catalog commands see the last commit. Any command error returns an error field and aborts the entire open batch. Stop sending the batch on error because later writes will auto-commit. EOF discards pending work.
* Commit returns net added and removed arrays, including derived rows. Apply the entire delta before rendering a frame. Changes to definitions alone can produce empty arrays.

## Reclaiming unused values

The engine interns distinct strings and integers. Deleting facts leaves
those values available for reuse. If a long-running world cycles through
many unique IDs, run `compact` between transactions during a loading
screen or maintenance window. This is optional and synchronous. It works
in memory without writing a file or publishing a fact delta.

```text
Player("visitor")
-Player("visitor")
Player("tom")
compact
```

In a new world the last reply is
`{"symbols_before":2,"symbols_after":1,"reclaimed":1}`. Counts describe
distinct typed values. A symbol stays live while any visible row or
installed rule references it, including a constant in a rule that has
never matched.

- Rust callers use `let stats = world.compact()?;` and read
  `stats.symbols_before`, `stats.symbols_after` and `stats.reclaimed()`.
- Python callers use [engine.compact()](python/README.md#dictionary-compaction).
- The CLI, Godot and C bindings accept the same `compact` command.
  In Godot use `world.compact()`.

Direct Rust, Godot and Python calls reject an open batch without changing it.
A failed text command follows the usual rollback rule. Compaction preserves
rules, prepared queries, indexes, subscriptions and thread settings. It
can pause for longer when live IDs move and indexes need rebuilding.
Freed memory may stay available to the process for later allocations.
See [pause and memory measurements](BENCHMARK.md#dictionary-compaction).

## Single-file checkpoints

Checkpoint commands work in local sessions, Godot and C. Attached debug clients cannot access files.
Use a native filesystem path. A relative path starts in the process working
directory. The parent directory must exist. Paths may be plain or JSON-quoted.

```text
Player("tom")
CanPlay(p) :- Player(p)
save world.mud
verify world.mud
-Player("tom")
load world.mud
?CanPlay("tom")
```

A successful save replies with
`{"ok":true,"checkpoint":"save","path":"world.mud"}`.
Check for `ok` before rotating files. Errors contain an `error` string.

* **save** writes a temporary file in the same directory, syncs it, compares
  the bytes read back, then installs the file atomically. Saving to the same
  path replaces a previous MUD checkpoint. Existing destinations must be
  regular files with the MUD header. On Unix the engine also syncs the
  directory. If that last sync fails the error says the file was already
  installed. Use one writer per path and a filesystem supporting atomic renames.
* **verify** reads the checksum and fully decodes the file into a temporary
  world without changing live data. It checks structural validity and
  rebuilds indexes. It does not recalculate rule results.
* **load** replaces the whole world only after successful decoding. A
  missing, corrupt or unsupported file leaves the current world intact.
  Loading rebuilds internal support counts from stored rows and rules.
  This can add time for joins with many matches.
  Requery any client-side caches after load. No change delta is emitted.
* Commit or roll back before saving or loading. As with other command errors,
  attempting either command inside a transaction aborts it. Direct Rust
  methods return an error while leaving the open transaction alone.

For rotation with a fallback, save to the inactive slot, for example
`save world-b.mud`, then run `verify world-b.mud`. After both succeed,
mark B current in your application. Keep A until the next rotation.
A single slot also works if the built-in readback and replacement are sufficient.

```rust
world.save("world.mud")?;
mud::Engine::verify("world.mud")?;
world.load("world.mud")?;
```

In Godot, the native checkpoint helpers resolve `user://` automatically.

```gdscript
if world.save("user://world.mud") == null:
    push_error(world.last_error())
```

Checkpoints include declared arities (even for empty tables), rules, asserted
facts and materialized views. The engine reconstructs hash indexes directly.
A load temporarily holds the old world, the file bytes and the new world in
memory. Operations are synchronous. Keep file commands and checkpoint files
under application control. Only pass trusted commands to the engine since
they have the process's filesystem access. CRC32 detects accidental corruption
and provides no authentication.

The extension is arbitrary. The header selects the codec. The default is
`CheckpointFormat::BinaryV1`, also available through `Engine::save_as`.
See [the format specification](CHECKPOINT.md) and run
`cargo bench --locked --bench checkpoint` to measure local performance.

## Embedding

Add this directory as a Cargo path dependency. Keep an engine per world.

```rust
let mut world = mud::Engine::default();
world.execute(r#"Player("tom")"#).unwrap();
let snapshot = world.execute("?Player(name)").unwrap();
assert_eq!(snapshot["rows"][0]["name"], "tom");
```

### Godot 4.2+

Copy the artifact's `addons/mud` folder into `res://addons/mud` and restart the editor. The extension embeds its own engine. Each RefCounted instance holds an independent world.

```gdscript
var world = MudEngine.new()

func _ready():
    if world.apply_facts([["Player", "tom"]], []) == null:
        push_error(world.last_error())
        return
    print(world.contains("Player", ["tom"]))
    print(world.query("Player(name)"))
```

See the [GDScript API and Python equivalents](godot/README.md) for
batches, prepared joins, subscriptions, profiling and checkpoints.
Existing scripts can keep using `execute` for JSON text. Use
`execute_native` for a Godot dictionary.

On Linux, a first headless editor import can abort at shutdown when it discovers the extension late. The smoke project pre-registers the extension before launching Godot. For your own project, with the editor closed, add `res://addons/mud/mud.gdextension` on its own line in `.godot/extension_list.cfg` if needed. Preserve existing entries.

To test a local Linux build from the repository root, run

```sh
mkdir -p godot/addons/mud/bin
cp target/release/libmud_godot.so godot/addons/mud/bin/
mkdir -p godot/.godot
echo "res://addons/mud/mud.gdextension" > godot/.godot/extension_list.cfg
godot --headless --path godot --import
godot --headless --path godot --script smoke.gd
```

### C ABI

The [structured C API](C_API.md) accepts typed batches, bulk probes and
prepared joins with reusable result buffers. The original JSON API and
the structured calls share the same world.

Use mud.h with libmud.so, mud.dll or libmud.dylib. Pass commands to mud_execute, copy the
JSON into client-owned memory, release the response with mud_free_string. Serialize access to each handle and call
mud_free once on teardown. The dynamic library requires this adapter for
Godot. See tests/client.c for a standalone caller.

```sh
cc tests/client.c -Ltarget/release -lmud -o client
LD_LIBRARY_PATH=target/release ./client
```

## Incremental view maintenance

Transactions stage the last operation for each fact and rule. For example,
`+A(1)` followed by `-A(1)` leaves no direct assertion, while the reverse
order leaves one. A rule may still derive the same row. Structured
`apply_facts` batches have separate lists, so a fact in both lists ends up
asserted. The engine resolves these choices before propagating changes.

At commit, each visible insertion or deletion drives the matching rule body positions.
Every table indexes the rules that read it, including each occurrence in
a self-join. A second index narrows the search for surviving proofs after
deletion to rules that produce that table. Both indexes update on rule
edits and rebuild on checkpoint load.

The engine automatically filters these rules by literal values. For example,
`Watch(x,"read",1)` only receives deltas with both that string and that
integer in the specified columns. `Watch(x,_,_)` still receives every
change to the table. Existing rules benefit without any configuration or
`create_index` calls. See the [dependency](BENCHMARK.md#rule-dependency-indexes)
and [literal](BENCHMARK.md#literal-dispatch) benchmarks.

Rows, index keys and variable bindings use world-local 32-bit IDs for typed
values. Rows and composite keys with up to four IDs store them inline.
Wider rows use a separate buffer automatically. The table and its indexes
share the same stored row. This requires no API, rule or checkpoint changes.
See the [row storage benchmark](BENCHMARK.md#compact-rows).

Each relation has hash indexes on each column. Rust and Python callers
can register additional composite indexes with `create_index`. A two-column
index such as `create_index("Watch", [0, 1])` packs both 32-bit IDs into
one 64-bit key. This applies automatically to existing index declarations.
Joins and bulk lookups probe the smallest available bucket for the current
bindings and check remaining columns. A partially bound pair can still use
a single-column index. A newly installed rule is evaluated against existing data.

When a rule joins several inputs, the engine can reuse a compiled layout
for each input that can trigger a change. It records which columns supply
new values and which can probe an index. Each change uses current bucket
sizes to choose the join order and picks up new indexes. Rules with two to eight body
atoms, up to eight fields per body atom and up to sixteen variables use
this path automatically. Other rules use the general iterative evaluator.
Both paths support the same syntax and checkpoint format. See the
[rule join benchmark](BENCHMARK.md#compiled-rule-joins).

The engine uses randomized FoldHash for internal ID indexes and row sets.
The symbol dictionary, external strings and staged facts retain their
existing hashers. Hash values are local to the running engine. Checkpoint
loads rebuild indexes using the current settings. See the
[index benchmark](BENCHMARK.md#integer-hashing-and-packed-keys).

For acyclic views, the engine counts independent ways to produce each row.
For example, if both a team grant and a direct grant imply `Access(7)`,
removing the team grant leaves `Access(7)` and its downstream views in place.
Only the last lost support triggers a retraction. A direct assertion counts
once, even if repeated. Each matching combination of body rows contributes
one proof, including matches that differ only in anonymous columns. The
engine stores an extra counter only for rows with multiple supports.

When a fact batch mixes additions and removals, the engine combines proof
changes for each eligible view row before updating its indexes and consumers.
For example, if `Owner(7)` and `Shared(7)` both imply `Access(7)`, replacing
one with the other in a single commit leaves `Access(7)` in place. Separate
commits still expose each transition. This optimization is automatic.
It applies to acyclic views that do not feed a cycle. Recursive tables,
their inputs and transactions containing rule commands keep the existing
propagation order. See the [delta consolidation benchmark](BENCHMARK.md#delta-consolidation).

Recursive tables use delete/rederive (DRed) so a cycle cannot sustain
itself after losing its last outside proof. The engine detects cycles
automatically on rule edits and checkpoint load. No API or rule changes
are required. See the [support count benchmark](BENCHMARK.md#support-counts).

Clients receive only net visible changes. Removing a rule can require
evaluating its complete body. Changes with high fan-out, large recursive
closures, unbound cross products and full result serialization can still
be expensive. The indexes also cost memory. Use trusted rules and benchmark
your workload before running it on the rendering thread.

Checkpoints are explicit. There is no automatic saving. The optional local debug server is disabled by default.

## Bulk reads

`contains_many` checks complete rows in one batch. `query_many` returns one
group per pattern and projects every unbound column in column order.
Both use committed rows, including derived views. See the [Python examples](python/README.md#bulk-lookups).

```rust
use mud::ScalarRef::Text;

let hits = world.contains_many("Out", &[vec![Text("x"), Text("y")]])?;
let groups = world.query_many("Watch", &[vec![Some(Text("x")), None, None]])?;
```

Rust inputs use borrowed `ScalarRef` values. Projected values borrow from
the engine. Consume or copy them before mutating the world.

## Prepared queries

Use `prepare` when the same query runs repeatedly with different inputs.
It parses the query once and reuses the join patterns. Each execution reads
current committed data through the available indexes.

```rust
use mud::{Engine, ScalarRef::Text};

let mut world = Engine::default();
let plan = world.prepare("Watch(t,x,k), Allowed(t,k)", &["t", "x"])?;
world.execute(r#"Watch("a","door","open")"#)?;
world.execute(r#"Allowed("a","open")"#)?;
assert_eq!(plan.columns(), &["k"]);
let one = plan.query(&world, &[Text("a"), Text("door")])?;
let batch = plan.query_many(&world, &[
    vec![Text("a"), Text("door")],
    vec![Text("a"), Text("window")],
])?;
assert_eq!(batch[0], one);
assert!(batch[1].is_empty());
```

Inputs follow `plan.parameters()`. Other named variables become tuple
columns in lexical name order. Use `_` for a column you want to ignore.
The Rust plan is independent of the engine. Results borrow from the
engine passed to the call. You can reuse a plan after edits, index
backfill and checkpoint loads. Missing tables or values give no matches.
A table with incompatible arity returns an error, even after a load.
See [Python usage](python/README.md#prepared-queries) and
[measurements](BENCHMARK.md#prepared-queries).

## Commit profiling

Enable diagnostics on one engine between transactions. Existing callers
can leave profiling off, which is the default. Python has the
[same controls and extra conversion timings](python/README.md#commit-profiling).

```rust
let mut world = mud::Engine::default();
world.execute("CanAct(x) :- Player(x), Ready(x)")?;
world.execute("Ready(7)")?;
world.set_profiling(true)?;
let delta = world.execute("Player(7)")?;
let p = world.last_profile().unwrap();
assert_eq!(p["candidate_rows"], 1);
assert_eq!(p["added"], 2);
world.set_profiling(false)?;
```

`last_profile()` returns an owned JSON snapshot of the most recent successful
commit, including automatic and empty commits. Before the first sample it
returns `None`. Queries, rollbacks and errors leave it alone. `reset_profile()`
and successful checkpoint loads clear the snapshot and preserve the setting.
Disabling clears the snapshot too. Checkpoints contain no profiling data.

### Reading a profile

`commit_ns` measures elapsed time inside the Rust commit. Five fields
partition this time. All timings use nanoseconds.

| Field | Work measured |
| --- | --- |
| `input_ns` | Declare tables, intern values and determine assertion changes |
| `index_ns` | Apply support changes and update row membership and indexes |
| `rederive_ns` | Search for surviving proofs after recursive deletion |
| `output_ns` | Sort and encode subscribed deltas |
| `propagation_ns` | Remaining commit time, including dispatch, joins, rule edits, queues, worker coordination and cleanup |

`process_cpu_ns` covers the same commit across all process threads on Linux,
macOS and Windows. It includes unrelated work in the host process and can
exceed elapsed time. It is null when unavailable. `staging_ns` separately
sums parsing, validation and staging before commit, excluding time between
commands. Report assembly and snapshot retrieval fall outside the timers.

- `staged_facts` and `staged_rules` count distinct changes submitted after
  resolving repeated writes. `added` and `removed` count returned rows.
- `rows_inserted` and `rows_deleted` count actual membership transitions,
  including hidden and temporary changes. `restored_rows` counts overdeleted
  rows requeued directly by the surviving-proof search.
- `rule_evaluations` counts dispatched rule occurrences, full evaluations
  and proof searches. `candidate_rows` counts rows visited in join buckets,
  excluding the incoming delta anchor. `derivations` counts complete proofs
  enumerated for additions, losses and support rebuilds. A search that
  stops at its first witness contributes candidates only. `rules` groups
  these counters by rule text under `evaluations`, `candidate_rows` and
  `derivations`. Worker counts are summed once.
- `duplicate_derivations` counts extra positive supports at insertion after
  consolidation, including an assertion overlapping a rule proof. Repeating
  an asserted fact is a no-op.
- `index_suggestions` groups probes by table and bound columns. A broad
  probe has at least eight candidates, with at least four of the first
  eight failing a bound-column comparison. Eight such probes in a commit
  trigger a suggestion for a missing composite index. Hash iteration order
  can affect this sample. The engine never creates an index automatically.

Profile representative batches briefly. Verify a suggested index by
replaying the same workload with profiling off and measuring memory and
write costs too. See the [overhead benchmark](BENCHMARK.md#commit-profiling).

## Experimental parallel commits

```rust
let mut world = mud::Engine::with_threads(2)?;
assert_eq!(world.threads(), 2);
```

Rust `Engine::default()` and Python `Engine()` use one thread with no worker
pool. Set a positive budget with `Engine::with_threads(n)` or Python
`Engine(threads=n)`. Each engine with a larger budget owns a reusable Rayon
pool of that size. A synchronous commit waits for the pool. Keep access to
each engine serialized. The budget stays local to the instance across loads.

During propagation the caller handles up to 8,192 pending changes at a
time. Workers check joins against shared, read-only indexes after inserting
a group of rows or before retracting it. The caller merges the resulting
work and updates the indexes. Multiple workers can find the same proof,
so the normal row uniqueness checks still apply. After deletion, workers
can also check for surviving proofs. Groups below 128 rows run inline.
Staging, initial evaluation of added or removed rules, index mutations,
queries and result encoding remain serial.

See [the parallel commit benchmark](BENCHMARK.md#parallel-commit-experiment)
for measured tradeoffs and how to compare budgets.

## Performance

The Rust and Python APIs expose `apply_facts` for atomic tuple batches,
`contains` for direct membership tests and `subscribe` / `subscribe_all`
to filter commit output. See the [tenant example](python/README.md#updating-and-querying-by-tenant-and-entity).
Run `python python/benchmarks/tenant.py` against an installed wheel to
measure these features. The script also works with the earlier text-only API.

Run `cargo bench --locked --bench scale` for the 100,000-player workload.
See [benchmark results and methodology](BENCHMARK.md) for the cost of joins,
view reads and single-player updates.
