# Last Light

A ferry is approaching a dark harbor. As the lighthouse keeper, bring it
home using the objects on the pier.

![Last Light showing the commands for the brass key](preview.png)

## Play

Download the **last-light** artifact matching your platform from
[GitHub Actions](https://github.com/resinten/mud-engine/actions/workflows/build.yml).
Extract it, import `project.godot` into Godot 4.2+ and press F5. The artifact
includes the standard MUD extension. No Rust build is needed.

For a source checkout, run these commands at the repository root with
Godot, Python 3 and Rust installed. On Windows use `py` in place of `python3`.

```sh
cargo build --locked --release -p mud_godot
python3 examples/last_light/prepare.py
godot --path examples/last_light
```

Hover over an object or click it. The last object stays selected when
the mouse moves to the command bar. Click a command or use its number.
Try inspecting the sea chest before and after taking the brass key.
Restart clears the world.

## How hovering works

1. [main.gd](main.gd) connects each object's `mouse_entered` signal to
   `select_item`. The same function handles clicks and keyboard focus.
2. [rules.gd](rules.gd) prepares `CanDo(p,i,verb)` once and indexes the
   player and item columns. Hovering over the chest calls
   `available.query(["keeper", "chest"])`. Each result row contains a verb.
3. The interface creates one button per returned binding. For example,
   the engine derives the unlock command with this rule.

   ```prolog
   CanDo(p,i,"unlock") :- Has(p,k), Fits(k,i), Locked(i)
   ```

4. On activation, `perform` checks availability again and commits the
   corresponding fact changes together with `apply_facts`. The engine maintains the derived
   commands. Godot refreshes the picture, inventory and current menu immediately.
   The artwork in [harbor.gd](harbor.gd) is drawn in GDScript.

To add a command, declare its eligibility in `SETUP`, add the changes to
`EFFECTS` and provide feedback in `STORIES`. The UI requires no new button code.

## Try a live rule change

Build with `cargo build --workspace --release --locked --features debug-server`
and run the preparation script again. Launch with
`godot --path examples/last_light -- --mud-debug`. Use the printed port and
private token with `target/release/mud --connect PORT`. See [DEBUG.md](../../DEBUG.md)
for the development-only setup.

Hover over the locked chest. In the terminal, enter `Has("keeper","key")`.
The new Unlock button appears without moving the pointer. Enter
`-Has("keeper","key")` to remove it. These edits are temporary.

## Test

After preparation, run `godot --headless --path examples/last_light --script smoke.gd`.
The test sends mouse motion and clicks through the viewport, checks the
available verbs at each step, and verifies that the ferry reaches safety.
