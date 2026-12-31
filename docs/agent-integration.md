# Instructions for coding agents using the MUD engine

Use this file as a task brief in a consuming repository. Follow the user's requested scope and the host project's instructions. These are integration defaults. They do not authorize changing the engine, publishing packages or deploying services.

## Objective

Implement the requested feature using the MUD engine as the embedded rules backend. Keep the host's public interfaces, security boundaries and existing data ownership intact. Deliver a working integration with tests against the real engine.

If you are assigning the work, copy this prompt and fill in the brackets.

> Read the attached MUD integration guide. Implement [feature] in [host project]. The authoritative source for [state] is [owner]. Users should be able to [allowed action] when [conditions]. Block [forbidden action]. Verify [observable outcome] through the application's existing entry point. Preserve [compatibility requirements].

## 1. Inspect before editing

- Locate the application's composition root, state owner, command handlers, persistence, update loop and test entry points. Check the installed engine version and existing wrapper. Prefer one adapter shared by callers.
- Identify the unit of isolation, such as a game save, server match, tenant or document. Use one long-lived engine per independent world unless the project already provides isolation. Never create a fresh engine for each query.
- Decide which state the engine owns. If an external database is authoritative, project committed records into facts and provide a rebuild path. Do not silently introduce a second writer or assume an engine commit also commits a database transaction.
- Establish what the feature actually needs. The engine handles discrete facts, joins, positive recursion, dynamic rules and incremental changes. Keep rendering, physics, timers, random outcomes, identifiers, authentication, external I/O and durable workflow coordination in the host.

Before implementing, be able to name the **inputs**, **derived answers**, **allowed mutations**, **consumer of changes** and **failure behavior**. Record the mapping near the adapter or in existing project documentation when useful.

## 2. Pick the existing interface

| Host | Entry point | Response and error handling |
|---|---|---|
| Rust | `mud::Engine::default()`, then `execute(&str)` | Handle `Result<serde_json::Value, String>`. Use `respond` only for serialized JSON |
| Godot 4.2+ | Install the matching native addon and retain `MudEngine.new()` | Use [native methods](../godot/README.md) for batches, reads and checkpoints. Check for `null` and read `last_error()`. Legacy `execute(command)` returns JSON text |
| Python | Install distribution `resinten-mud`, import `Engine, EngineError` from `resinten_mud` | Native dictionaries and lists. Catch `EngineError`. Use `apply([...])` for atomic fact/rule changes |
| C or C++ | Include `mud.h`, retain `mud_new()`, call `mud_execute` | Check pointers, copy UTF-8 JSON, release each response with `mud_free_string` and destroy the engine once with `mud_free` |
| Other language | Keep a single `mud --json` subprocess alive per world | Send one command per line and wait for one JSON reply. Keep stderr separate. Treat EOF as world loss unless restored |

Do not parse the interactive UI. Do not assume the Python package has been published. Use an approved wheel or source checkout when necessary. The host must serialize access to each instance across a complete read/validate/write operation. Do not hold an open batch while waiting for user input or network I/O.

## 3. Define the data contract

Use a small vocabulary. Here is a model for a non-game application that assigns reviewers to documents.

| Predicate | Owner | Meaning or invariant |
|---|---|---|
| `Assigned(user,doc)` | Project service | Many users may review one document |
| `Ready(doc)` | Workflow service | Present only while the document accepts reviews |
| `CanReview(user,doc)` | Rule | Both assignment and readiness are required |
| `Approved(doc,user)` | Validated action | Recorded together with removal of readiness in this example |

For a game, the same roles could be `Has(player,key)`, `Locked(door)`, `CanUnlock(player,door)` and `Unlocked(door)`. Add a relation connecting keys to doors. Never treat possession of any key as permission to open every door.

Respect the actual language and set semantics.

- Names are case-sensitive. First use fixes arity, including in rule bodies. A typo can create an empty table. Querying an unknown predicate can simply return no matches.
- Values are JSON-quoted strings or signed 64-bit integers. Bare identifiers are variables. Each `_` is an independent wildcard. Every head variable must be bound in the body.
- Repeated variables express equality. Commas join predicates. Multiple rules with the same head provide alternative proofs. Negation, aggregation, arithmetic and comparisons such as `hp > 0` are unsupported. Materialize explicit host-computed facts where needed.
- Exact duplicates are no-ops. There is no primary-key constraint on a subset of columns. Replace old values explicitly. Preserve invariants such as one active location or one workflow status in the mutation adapter.
- Keep assertions separate from derived predicates. Retract a fact or an exact rule by prefixing it with `-`. A visible row persists as long as any assertion or derivation supports it.
- Use stable IDs. Encode every dynamic string with a JSON serializer. Keep predicate names, verbs, rule templates and command types under application control. Never execute player text, UI text, network input or model-generated strings as unrestricted engine commands.

## 4. Implement the command path

1. Load the initial rules and assertions in one batch, or restore a compatible checkpoint. Query an initial snapshot for consumers.
2. Accept typed application intent. Resolve the actor from trusted host context. Validate the target, ownership, scope and current permission. A visible button or an earlier query is insufficient authorization.
3. Query committed state. A query starts with `?`. Python's `query` and `exists` also accept a bare pattern. Ground truth is `rows == [{}]` and falsehood is `rows == []`. Distinguish errors from denied or empty results.
4. Compute the complete list of mutations before opening a batch. Use `begin`, one command at a time, then `commit`, or use Python's `apply`. Never nest transactions. Reads while staging see the last committed state.
5. Stop on the first command error. It aborts the batch. Sending the remaining commands can auto-commit part of the intended change. If the host abandons an otherwise valid open batch, explicitly roll it back. Python's `apply` refuses to enter an existing manual batch and leaves it open.
6. Process the successful commit's `added` and `removed` arrays as one change. Each entry has `table` and `row`. They cover asserted and derived changes, with no ordering contract for side effects. An empty delta can be correct. Never infer the history of actions from a set difference.
7. Update affected caches, views and notifications after commit. Do not drive irreversible effects directly from eligibility changes. For reliable external delivery use the host's durable transaction, idempotency or outbox mechanism.

### Executable acceptance fixture

Run the following against a fresh engine. In the host, obtain the user ID from the authenticated session and use an explicit action handler. The literal IDs here are test data.

```text
begin
CanReview(u,d) :- Assigned(u,d), Ready(d)
Assigned("ana","draft-7")
Ready("draft-7")
commit
?CanReview("ana","draft-7")
?CanReview("bob","draft-7")
begin
-Ready("draft-7")
Approved("draft-7","ana")
commit
?CanReview("ana","draft-7")
```

Expected query results in order are `[{}]`, `[]`, `[]`. The final commit adds `Approved("draft-7","ana")` and removes both `Ready("draft-7")` and `CanReview("ana","draft-7")`. Check these as sets. A repeated approval must fail validation before the handler writes anything.

## 5. Integrate lifecycle and operations

- **Performance.** Prefer a reusable derived predicate for frequent questions. Bind actor and target IDs. Avoid disconnected joins, unconstrained transitive closure and full snapshots every frame. Measure common and high-fan-out changes separately. Include host serialization, rendering and checkpoint time.
- **Persistence.** Saves are explicit and synchronous. Save committed worlds only. For rotation, save and verify the inactive slot before switching the active pointer. Verification checks structure and integrity, not application semantics. Load only trusted files. A successful load replaces facts, rules and views without a delta. Rebuild caches, check schema compatibility and migrate obsolete rules deliberately. Failed loads preserve committed state.
- **Debugging.** Use `tables`, `rules`, `tables Can` and `rules Can` to inspect the catalog. Reproduce one failing join with bound IDs. The optional development server requires host polling. Feed its deltas through the same consumer. Standard builds omit the listener. Never ship development libraries or record tokens in fixtures.
- **Security.** Use a trusted adapter for all writes. Local commands can access the filesystem. Limit expensive queries and filter results by caller before exposing them. For externally authoritative state, handle projection lag and perform final authorization in the authoritative service.

## 6. Verify and hand off

Add regression tests appropriate to the feature. Use the real binding for at least one end-to-end path.

- [ ] A permitted and a denied actor exercise the same application handler.
- [ ] Removing one prerequisite retracts the dependent answer. With two independent proofs, removing just one preserves it.
- [ ] A duplicate assertion and a net-zero transaction produce no duplicate effects.
- [ ] An invalid command midway through a batch leaks no partial state. The next valid action works.
- [ ] Stale UI actions are revalidated. A change to one world cannot modify another.
- [ ] If persistent, save, restore into another instance, then mutate and check derived removals. Reject corrupt input without losing the live world.
- [ ] Test dynamic strings containing quotes, commas and Unicode. Confirm they remain data.
- [ ] Run the host's existing build and tests. Report what ran, remaining limitations and any schema, migration or packaging decisions.

## References in the engine repository

[Protocol and embedding](../README.md) · [Game design walkthrough](game-development.md) · [Godot example](../examples/last_light/rules.gd) · [Python API](../python/README.md) · [C header](../mud.h) · [Checkpoints](../CHECKPOINT.md) · [Debugging](../DEBUG.md) · [Benchmarks](../BENCHMARK.md)

---

*Two facts we’re happy to assert.* 😎
`Cool("resinten")` · `Awesome("HackBerry Group")`
