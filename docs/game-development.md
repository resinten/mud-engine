# Building a game with the MUD engine

Imagine a locked sea chest. The player can inspect it. Picking up a brass key makes **Unlock** appear. Dropping the key hides that button again. Now imagine a companion who can lend a key, a spell that opens locks, and a guard who can confiscate items. How many places in the game need to know what “can unlock” means?

This is where the engine earns its keep. Describe the circumstances that permit an action once. The hover menu, keyboard handler, NPC planner and server can all ask the same question. The engine keeps the answers current as the world changes.

[Try the playable Last Light example](../examples/last_light/README.md) · [Command reference](../README.md#command-protocol) · [Coding agent guide](agent-integration.md)

## Decide what belongs in the engine

| Question | Good place to answer it |
|---|---|
| Who can open this door? Which quests just became available? | A rule joining inventory, location and progression facts |
| Which rooms are reachable through open exits? | A recursive rule, if the resulting set stays small |
| Is the cursor over the chest? Is the player close enough? | Godot hit testing and physics. Send a `Near` fact when the answer changes |
| How much damage did a critical hit deal? | Game code computes the result, then commits the new gameplay state |
| When should the lid animation start? | Presentation code responding to a successful action |
| Who may change a multiplayer world? Where is its durable history? | Your authoritative host, authentication and storage services |

A useful first feature is one whose answer depends on several things and has several consumers. If one sprite needs a single local flag, keep it simple. You can adopt the engine for one subsystem at a time.

## Play through one interaction in the console

Run `mud --pretty` or `cargo run --release -- --pretty` from the repository root. Enter each line separately in a fresh world. This tutorial adds a proximity check to the puzzle in Last Light.

### 1. Describe the world

```text
begin
Player("tom")
Chest("wreck")
Near("tom","wreck")
Locked("wreck")
Fits("brass","wreck")
CanDo(p,c,"inspect") :- Player(p), Chest(c), Near(p,c)
CanDo(p,c,"unlock") :- Player(p), Chest(c), Near(p,c), Locked(c), Has(p,k), Fits(k,c)
CanDo(p,c,"open") :- Player(p), Near(p,c), Unlocked(c)
commit
?CanDo("tom","wreck",verb)
```

You should see only `inspect`. Read `:-` as “if” and the commas as “and.” Reusing `k` in `Has` and `Fits` requires the very same key to satisfy both conditions. Quoted strings are values. Bare names such as `p` and `verb` are variables.

The engine calls explicitly supplied rows **assertions**. The `CanDo` rows are **derived** from those assertions. They form a materialized view, a stored answer updated whenever relevant facts change.

### 2. Give Tom the right key

```text
Has("tom","brass")
?CanDo("tom","wreck",verb)
?CanDo("tom","wreck","unlock")
```

The first line adds two visible rows, the inventory fact and the newly available command. The second lists both verbs. The third asks a yes/no question. A successful match with no variables returns `{"rows":[{}]}`. No match returns `{"rows":[]}`. Check the length of `rows`, or use Python's `exists()`.

**The chest is still locked.** A permission says what the player may do. It does not perform the action. This distinction lets you preview choices without triggering side effects.

### 3. Turn a click into a transaction

Recheck the permission at the moment of the click. If it still holds, run the following lines together.

```text
begin
-Locked("wreck")
Unlocked("wreck")
commit
```

The commit gives the host a **delta**, the net difference between the old and new visible worlds. In this example it contains exactly these four changes.

| Removed | Added |
|---|---|
| `Locked("wreck")` | `Unlocked("wreck")` |
| `CanDo("tom","wreck","unlock")` | `CanDo("tom","wreck","open")` |

`inspect` remains available and appears in neither list. The game can refresh just the chest's buttons and play the lock sound once.

Now try `-Near("tom","wreck")`. Both remaining commands disappear, while the chest stays unlocked. Restore proximity and they return. None of those changes required the movement code to know anything about locks.

## Connect the game loop

Pick one owner for each world, such as a Godot autoload or a server-side match object. Pass that same instance to systems that need it. Two engine instances have independent facts, even if you installed identical rules.

1. **Start up.** Create a world and batch the initial rules and facts, or load a checkpoint. Query the starting state to populate the scene.
2. **Observe.** Translate meaningful transitions into facts. Entering a trigger adds `Near`. Leaving retracts it. Keep continuous positions and velocity in the physics engine.
3. **Offer actions.** Query when focus changes. Keep the last selection while the pointer travels to a button. Refresh a stationary menu when a relevant `CanDo` row changes.
4. **Validate and act.** Resolve the player from trusted game state. Recheck the verb against the current target, dispatch an explicit action handler and commit its changes. Serialize validation and commit so another action cannot slip between them.
5. **Present.** Apply the whole delta before rendering. Play one-shot effects only for a confirmed action. A permission can appear during a load, a debug edit or a change to a rule.

### A Godot hover query

With the [GDExtension installed](../README.md#godot-42), call this from an item's `mouse_entered` handler. Pass the initialized world, your player's stable ID and the hovered object's ID.

```gdscript
func available_actions(world: MudEngine, player_id: String, item_id: String) -> Array[String]:
    var verbs: Array[String] = []
    var command := '?CanDo(%s,%s,verb)' % [JSON.stringify(player_id), JSON.stringify(item_id)]
    var reply: Dictionary = JSON.parse_string(world.execute(command))
    if reply.has("error"):
        push_error(reply.error)
        return verbs
    for row in reply.rows:
        verbs.append(row.verb)
    return verbs
```

Build one button per returned verb. Map identifiers to localized labels and handlers. Keep a stable display order of your choosing. Never turn arbitrary verb text into a method call.

In Last Light, read [the eligibility rules and action handlers](../examples/last_light/rules.gd) alongside [the hover and click handlers](../examples/last_light/main.gd). The game rechecks every click because a developer can remove the key while the menu is open.

### The same idea in Python

Install the [Python package](../python/README.md). This standalone example demonstrates why the host should read the changes returned by the engine.

```python
from resinten_mud import Engine

world = Engine()
world.apply([
    'Locked("wreck")',
    'Fits("brass","wreck")',
    'CanUnlock(p,c) :- Has(p,k), Fits(k,c), Locked(c)',
])
delta = world.execute('Has("tom","brass")')
assert world.exists('CanUnlock("tom","wreck")')
assert {"table": "CanUnlock", "row": ["tom", "wreck"]} in delta["added"]

world.apply(['-Locked("wreck")', 'Unlocked("wreck")'])
assert not world.exists('CanUnlock("tom","wreck")')
```

## Model state that stays correct

**Use stable identities.** Two chests can share a display name. Give them distinct IDs such as `"wreck_01"` and `"wreck_02"`. Use the same column order everywhere. `Has(player,item)` and `Has(item,player)` have the same arity, so a swap can silently return wrong answers.

**Distinguish uniqueness from exclusivity.** Inserting `At("tom","hall")` twice is harmless. Inserting `At("tom","garden")` leaves Tom in both rooms. To move him, retract the old location and add the new one in one batch. Use distinct item IDs for two identical potions, or keep a count and replace it atomically.

**Give derived tables one job.** If you assert `CanUnlock("tom","wreck")` directly, it can survive loss of the key. Model a special permission as a separate fact and add a second rule for it. Removing one proof only removes the result if no other proof supports it.

**Represent absence carefully.** This dialect supports positive rules. It has no general negation, aggregation or arithmetic. Removing `Locked` alone doesn't imply `Unlocked`. Maintain explicit alternatives together, or let the host calculate a value and assert it. A missing fact can also mean “unknown.”

**Batch around player intent.** A trade should transfer both items together. Queries inside a transaction still see the last commit. Check every response and stop on the first error. A command error aborts the batch, so later writes can otherwise auto-commit. Avoid external effects such as charging a card or granting achievements until the host has confirmed success.

## Find mistakes and keep the game responsive

| Symptom | First thing to check |
|---|---|
| An action never appears | Run `tables` and `rules Can`. Check spelling and arity. Query each body predicate, then join them one by one |
| An action survives losing a key | Look for another matching key, another rule with the same head, or a direct assertion |
| A button stays visible until the mouse moves | Check that the host processes removals as well as additions and refreshes the focused target |
| A frame stalls | Time the query and the number of returned rows. Bind the player and target instead of fetching every player's commands |
| Restoring an old save brings back obsolete behavior | Checkpoints contain rules too. Test a migration before changing predicate names or arities |

Hash indexes help when columns are bound. A disconnected join like `?Player(p), Chest(c)` returns every pair. A single widely shared fact can also invalidate thousands of answers. The [benchmarks](../BENCHMARK.md) illustrate the difference between moving one player and reading a whole view. Measure your own worst case, including UI work and JSON conversion.

For local diagnosis, [attach the terminal](../DEBUG.md) to a development build and add or retract one fact while watching the game. Ship the standard library with the listener compiled out. Never accept raw engine commands from players. The local command interface can access files.

## Before the first playtest

- Try the wrong key, two fitting keys, walking away and a double-click. Check both the buttons and the underlying state.
- Save to an inactive slot, verify it, then mark it current. [Loading replaces the world](../CHECKPOINT.md). Rebuild presentation caches from queries after a load. Keep synchronous saves off time-critical frames.
- In multiplayer, let the authoritative host validate actions. Send each client only the changes it may see. The engine doesn't authenticate players, replicate worlds or hide secret facts for you.
