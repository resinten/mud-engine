# Live console for local development

The terminal controls the exact engine instance that starts the server.
Only one terminal can attach at a time. Network I/O is nonblocking on the
game side. The game chooses when to run commands by polling on its own thread.

## Choose the right build

* **Shipping** — use the standard `mud-<platform>` artifact or run
  `cargo build --release --locked --workspace` without features. The
  listener, C debug symbols and Godot debug methods are compiled out.
* **Development** — use `development-only-<platform>` from GitHub Actions
  or run `cargo build --release --locked --workspace --features debug-server`.
  This is an optimized build with an optional listener. Nothing listens at startup.

The two builds use the same filenames. Copy only the intended build's
`addons/mud` into the Godot project with the editor closed. Before exporting
a game, replace the development addon with the shipping addon. Godot's export
mode alone does not rebuild Rust. A safe check for a shipping build is
`not world.has_method("start_debug")`. Both packages include a CLI client.

## Connect from Godot

Use the same world as the rest of the game. This example attaches a Node
and opens the listener only in a Godot debug build when explicitly enabled
in the Inspector. Dynamic calls keep the script compatible with both addons.

```gdscript
extends Node

@export var enable_mud_console := false
var world := MudEngine.new()
var listening := false

func _ready():
    world.execute('Player("tom")')
    if enable_mud_console and OS.is_debug_build() and world.has_method("start_debug"):
        var info = JSON.parse_string(world.call("start_debug"))
        if info != null:
            listening = true
            print("mud --connect ", int(info.port))
            print("Local debug token: ", info.token)

func _process(_delta):
    if listening:
        var reply: String = world.call("poll_debug")
        if not reply.is_empty():
            var changes = JSON.parse_string(reply)
            # Pass changes to the same handler as a normal game commit.
            print(changes)

func _exit_tree():
    if listening:
        world.call("stop_debug")
        listening = false
```

Use the actual port from the Godot console. For example, run

```sh
mud --connect 49152
```

Paste the token at the prompt and press Enter. This opens the same
Ratatui console as `--pretty`. The header reads **Attached to game**.
The prompt uses ordinary terminal input, so keep the display and logs private.
The token grants full rule and fact access until the server stops.
Avoid logging it in shared environments.

```text
?Player(name)
begin
Player("maya")
CanPlay(p) :- Player(p)
commit
?CanPlay(p)
```

Use `:quit` or Ctrl+C to detach. The game continues and committed edits
stay in memory. Use `stop_debug` to disconnect the terminal and close the
port. Restarting produces fresh credentials. Loading a checkpoint in the
host closes the listener too. For automation, supply the token through the
`MUD_DEBUG_TOKEN` environment variable and use `mud --connect PORT --json`
for the regular line-based protocol. No token is needed in command arguments.

## Rust and C

Enable the `debug-server` feature of the `mud` crate. The host keeps
ownership of its engine. Call the following at startup, at a safe point
each frame, and at shutdown respectively.

```rust
let info = world.start_debug()?; // JSON with port and token
if let Some(changes) = world.poll_debug() {
    // Apply changes["added"] and changes["removed"] to game objects.
}
world.stop_debug();
```

For C, define `MUD_DEBUG_SERVER` before including `mud.h` and link the
development library. Call `mud_debug_start`, `mud_debug_poll` and
`mud_debug_stop` on the same handle. Start returns credentials or an
error as JSON. Poll returns NULL unless a commit produced a delta response.
Release each non-null string with `mud_free_string`.

## Behavior and limits

* The server binds only to 127.0.0.1 on an OS-assigned port and uses a random
  128-bit token. Keep the connection local. There is no encryption. Remote
  save, load and verify are disabled. Only trusted developers should connect.
* Each poll processes at most one command. Keep polling while paused if
  debugging paused gameplay, for example with an always-processing Node.
  Commands still execute synchronously, so a large join can stall a frame.
  The terminal shows round-trip time, including waiting for the next poll.
* Terminal and game transactions have separate staged changes. Queries read
  committed state. A terminal commit applies its writes to the latest state.
  If both write the same fact, the last commit wins. An incompatible new
  arity or a command during an open game transaction aborts the terminal
  batch and leaves the game transaction intact. Poll between game commits.
* Dropping the terminal discards its uncommitted writes once the host detects
  disconnect. Issued commands may still complete after a connection failure.
  Check state before retrying. The client never falls back to a local world.
* Commands are limited to 64 KiB. Login must reach the server within five
  seconds of acceptance. The client times out after ten seconds without
  response data. Start a fresh terminal session to reconnect.
