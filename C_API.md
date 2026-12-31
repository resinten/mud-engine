# Structured C ABI v1

Include [mud.h](mud.h) and link against the matching shared library.
`mud_abi_version()` must match `MUD_ABI_VERSION` before using the layouts.
The original JSON entry points still work on the same engine handles.
Use the platform C calling convention and natural struct alignment.

```c
#include "mud.h"
#include <stdio.h>

#define STR(s) ((MudStr){(const uint8_t *)(s), sizeof(s) - 1}) /* literals only */

int main(void) {
    if (mud_abi_version() != MUD_ABI_VERSION) return 1;
    MudEngine *world = mud_new();
    MudResult *out = mud_result_new();
    MudValue tom = {MUD_TEXT, 0, STR("tom")};
    MudFact player = {STR("Player"), {&tom, 1}};
    const MudView *v = mud_apply_facts(world, &player, 1, NULL, 0, out);
    if (!v->error.len)
        v = mud_contains(world, player.table, player.row, out);
    int ok = !v->error.len && v->hits[0];
    if (v->error.len) fwrite(v->error.data, 1, v->error.len, stderr);
    mud_result_free(out);
    mud_free(world);
    return ok ? 0 : 1;
}
```

## Ownership

- Serialize calls per world and result. Use live handles of the right type.
  `mud_open(threads, out)` creates a world with a worker budget. `mud_new()`
  uses one worker. Free either with `mud_free`. A prepared plan owns its
  layout independently. Free it with `mud_plan_free`.
- Initialize all struct members. Counts are element counts. A `MudStr`
  contains a UTF-8 pointer and a byte count and can include NUL. For each
  nonempty span the caller must supply aligned, initialized, readable
  storage in a single allocation and keep it unchanged until return.
  Zero-length spans can use NULL. Rust cannot validate arbitrary addresses.
- Pass a reusable `mud_result_new()` handle as the last argument.
  Read the returned view directly. The memory remains valid even after
  freeing the engine or plan, until the next operation **using that
  result** or `mud_result_free`. Never modify or free individual view
  fields. Use a second result to pass previous output back as input.
  Capacity follows peak use. Free and replace the result to release it.
- Check `view->error.len` before reading anything else. A nonzero length
  means the operation failed. `mud_open` and `mud_prepare` return NULL on
  failure. Read their diagnostics with `mud_result_view(out)`. A NULL
  result argument returns NULL without running the operation.
  A native panic is reported as an error. Discard the affected engine.
  Release legacy `mud_execute` strings separately with `mud_free_string`.

## Operations

- `mud_apply` commits ordered fact and rule statements. `mud_apply_facts`
  validates both input arrays and stages removals followed by additions.
  Both reject an already open transaction and return two groups, added
  and removed. Duplicate assertions are idempotent. Use `mud_subscribe`
  to select emitted tables, an empty selection for no changes, or
  `mud_subscribe_all` to restore all. All views continue to update.
- For group `i`, iterate `rows[offsets[i]]` up to but excluding
  `rows[offsets[i+1]]`. Only read offsets when `group_count > 0`.
  A query row has an empty table name. A delta row includes its table.
- `mud_contains`, `mud_exists` and `mud_contains_many` set the byte-valued
  `hits` array. `mud_query_many` projects every `MUD_ANY` in column order.
  Each input has one group, preserving duplicates and empty groups. A
  fully bound hit has one zero-width row. `mud_create_index` takes zero-based
  columns. Point and batch keys distinguish `MUD_TEXT` from `MUD_INT`.
- `mud_prepare` accepts a query and ordered variable names. Its view
  contains two rows of text, parameter names and output column names.
  `mud_plan_query_many` accepts complete parameter rows and returns one
  group per input. For an ad hoc query, prepare with zero names and
  execute with one empty `MudRow`. A plan works with compatible worlds
  and sees the latest committed data, including checkpoint loads.
- `mud_save`, `mud_verify` and `mud_load` use native paths and the same
  checkpoint format as the other bindings. Save and load require no open
  transaction. Use `mud_execute` for the remaining command protocol.

See [the standalone C test](tests/structured.c) for a complete example.
Run it from the repository root on Linux with a fresh temporary path.

```sh
cargo build --locked --release --lib
cc -std=c11 tests/structured.c -Ltarget/release -lmud -o target/structured
LD_LIBRARY_PATH=target/release target/structured "$(mktemp -d)/test.mud"
```
