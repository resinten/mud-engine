# Lua 5.4 and LuaJIT 2.1

Embed a synchronous MUD world with `require("resinten_mud")`. The same Lua code
runs on both interpreters. Each native module uses the host's Lua C API and
calls the structured MUD ABI directly. There is no server, JSON dependency
or FFI requirement.

## Try it on Linux x86-64

Download the matching package from [Lua bindings](https://github.com/resinten/mud-engine/actions/workflows/lua.yml).
Use `mud-lua54-linux-x64` with stock Lua 5.4 or `mud-luajit-linux-x64` with
LuaJIT 2.1 and LuaJIT-based LÖVE. Keep `resinten_mud.so` and `libmud.so`
together and put their directory on `package.cpath`. Loading a module built
for the wrong Lua ABI can crash the process.

From the unpacked directory, run the following with the matching interpreter.

```sh
LUA_CPATH='./?.so;;' lua5.4 -e 'local m=require("resinten_mud") local w=m.new() print(w:threads()) w:close()'
```

For the [LÖVE example](https://github.com/resinten/mud-engine/tree/main/examples/love),
run `love .` in the unpacked **LuaJIT** directory. Hover the chest, press
Space to pick up the key and watch Unlock appear. Press Space to drop it.

## A world with a prepared join

```lua
local mud = require("resinten_mud")
local w = mud.new()
w:create_index("Has", {1, 2}) -- Lua column numbers start at 1
w:subscribe{"CanOpen"}
w:apply{'CanOpen(p,d) :- Has(p,k), Opens(k,d)'}
local delta = w:apply_facts{add={
    {"Has", "tom", "brass"},
    {"Opens", "brass", "gate"}
}}
assert(delta.added[1][1] == "CanOpen")
assert(w:contains("CanOpen", "tom", "gate"))
local hits = w:contains_many("CanOpen", {{"tom","gate"}, {"bob","gate"}})
assert(hits[1] and not hits[2])

local results = w:query_many("Has", {{"tom",mud.ANY}, {"bob",mud.ANY}})
assert(results[1][1][1] == "brass" and #results[2] == 0)
local plan, columns = w:prepare("Has(p,k), Opens(k,d)", {"p","k"})
local groups = plan:query_many{{"tom","brass"}, {"bob","brass"}}
assert(columns[1] == "d" and groups[1][1][1] == "gate")
w:apply_facts{remove={{"Has","tom","brass"}}}
assert(#plan:query_many{{"tom","brass"}}[1] == 0)
plan:close()
w:close()
```

## Contract

- `mud.new(threads)` defaults to one worker. Use `w:threads()` and
  `w:in_transaction()` for inspection. Each plan keeps its world alive.
  `:close()` on either handle is idempotent. Closing a world invalidates
  outstanding plans. Lua 5.4 also supports `local w <close> = mud.new()`.
  Both runtimes have garbage collection as a fallback.
- Inputs are plain, dense arrays. Use UTF-8 strings (embedded NUL allowed)
  or signed integers. Numeric-looking strings remain text. Lua 5.4 with
  64-bit integers supports the entire signed range. Floating-point inputs
  must be integral and between −(2⁵³−1) and 2⁵³−1. On either runtime
  `mud.int64("9223372036854775807")` accepts an exact decimal string.
  LuaJIT returns larger integers as immutable userdata. Compare them with
  `==`, pass them back to the engine, or use `tostring(id)` for display
  and table keys. Arithmetic on boxed IDs is unsupported.
- `w:apply{line, ...}` commits ordered rule and fact statements.
  `w:apply_facts{add=..., remove=...}` accepts either or both lists and
  applies removals first. Both return `{added=..., removed=...}` containing
  arrays in the same form as inputs, with the table name first. Duplicate
  facts are harmless. Both reject an existing transaction. Use `pcall` for
  validation and engine errors. A failed batch leaves no partial changes.
- `w:subscribe{}` suppresses deltas, `w:subscribe{"Out"}` selects views, and
  `w:subscribe_all()` restores all. Internal maintenance always runs.
- `w:exists('Player("tom")')` accepts a pattern. `w:contains("Player","tom")`
  avoids parsing. `local rows, columns = w:query("Player(name)")` returns
  positional rows with their column names. A true ground query returns
  one empty row. A false query returns no rows.
- `query_many` projects each `mud.ANY` in column order. Lua treats `nil` as
  an absent field. Batches preserve order, duplicates and empty groups.
  `prepare` returns a plan and its output column names. Pass parameter
  values in the declared order. Plans see subsequent commits and loads.
  Results are copied Lua snapshots and survive later calls.
- `w:save(path)`, `mud.verify(path)` and `w:load(path)` share the native
  checkpoint format. Verification returns true or raises an error.
  Use real filesystem paths such as `love.filesystem.getSaveDirectory()`
  plus a filename in an existing directory. Native I/O bypasses virtual
  filesystems. `w:execute_json("tables Can")` and `w:execute_json("rules Can")`
  return the legacy JSON response including command errors. NUL bytes
  are forbidden in this text command channel.
- Use only in trusted hosts that allow native modules and export the
  matching Lua API. A sandbox that disables native loading, a browser
  runtime or a Lua dialect such as Roblox Luau cannot use these binaries.
  Native libraries must be real files outside a zipped game. Loading a
  module grants process-level access, including filesystem operations.

## Build, test and measure

On Linux with stable Rust, a C11 compiler and pkg-config, run from the
repository root. The script stages two independent bundles under
`target/lua`, tests copies in another directory and loads each runtime's
checkpoint in the other.

```sh
sudo apt-get install lua5.4 liblua5.4-dev luajit libluajit-5.1-dev love
bash lua/build.sh
bash lua/test-love.sh
love target/lua/luajit
for runtime in lua5.4 luajit; do
    LUA_CPATH="./target/lua/$runtime/?.so" "$runtime" lua/bench.lua
done
```

The optional benchmark checks 102,400 facts, 16,384 derived rows,
2,048 alternating hits and misses, projections, prepared joins and
two commits removing and restoring 1,024 facts. It reports CPU milliseconds
using `os.clock()`, one ingestion and the median of eleven samples after six
warm-ups per repeated operation. These timings are distinct from the
wall-clock measurements in the Java/Python comparison.

The LuaJIT run also probes the same checkpoint via a small direct FFI
experiment. It compares repacking into reusable typed buffers on each
batch with keeping the exact same keys packed. Both copy hits into Lua.
The experiment assumes known valid key types and bypasses the native
module's general input validation. It is benchmark code only. The
supported interface on both runtimes is the checked native module.
