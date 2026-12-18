# MUD rules engine

Each engine owns one in-memory world. Download the artifact for your platform from the [Actions runs](https://github.com/resinten/mud-engine/actions/workflows/build.yml). Extract the ZIP and, on Linux or macOS, the enclosed tar.gz to preserve executable permissions. Run `./mud < demo.mud` in Bash or `mud.exe < demo.mud` in Windows cmd.

Every push, pull request and manual run builds the CLI, C shared library and Godot extension for Linux x86-64, Windows x86-64 and macOS Apple Silicon. Builds are unsigned.

## Build from source

Use stable Rust. Omit `--workspace` to build just the core and CLI.

```sh
cargo test --locked --workspace
cargo build --release --locked --workspace
target/release/mud < demo.mud
```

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
    world.execute('Player("tom")')
    var result = JSON.parse_string(world.execute("?Player(name)"))
    print(result.rows)
```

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

Use mud.h with libmud.so, mud.dll or libmud.dylib. Pass commands to mud_execute, copy the
JSON into client-owned memory, release the response with mud_free_string. Serialize access to each handle and call
mud_free once on teardown. The dynamic library requires this adapter for
Godot. See tests/client.c for a standalone caller.

```sh
cc tests/client.c -Ltarget/release -lmud -o client
LD_LIBRARY_PATH=target/release ./client
```

## Incremental view maintenance

Transactions stage the last operation for each fact and rule. At commit,
each visible insertion or deletion drives the matching rule body positions.
Every relation has hash indexes on each column. Joins probe the smallest
available bucket for the current bindings and check any remaining columns.
A newly installed rule is evaluated against existing data.

Deletions use delete/rederive (DRed). The engine temporarily removes affected
consequences, checks for surviving proofs, and propagates restorations.
This handles recursive cycles without counting circular proofs as support.
Clients receive only net visible changes. Removing a rule can require
evaluating its complete body. Changes with high fan-out, large recursive
closures, unbound cross products and full result serialization can still
be expensive. The indexes also cost memory. Use trusted rules and benchmark
your workload before running it on the rendering thread.

There is no persistence or network server.

## Performance

Run `cargo bench --locked --bench scale` for the 100,000-player workload.
See [benchmark results and methodology](BENCHMARK.md) for the cost of joins,
view reads and single-player updates.
