#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct MudEngine MudEngine;
MudEngine *mud_new(void);
// Serialize calls per engine. Input is borrowed NUL-terminated UTF-8.
// Release each returned JSON string once with mud_free_string.
char *mud_execute(MudEngine *engine, const char *input);
void mud_free_string(char *response);
#ifdef MUD_DEBUG_SERVER
// Only provided by debug-server builds. Free non-null JSON with mud_free_string.
char *mud_debug_start(MudEngine *engine);
char *mud_debug_poll(MudEngine *engine); // NULL when no delta
void mud_debug_stop(MudEngine *engine);
#endif
void mud_free(MudEngine *engine);

/* Structured ABI v1. See C_API.md for examples and the ownership contract.
 * Initialize every field, including unused fields. Input spans are borrowed
 * only during the call. NULL is valid for a span with length zero. */
#define MUD_ABI_VERSION 1
uint32_t mud_abi_version(void);

typedef struct MudResult MudResult;
typedef struct MudPlan MudPlan;
typedef struct { const uint8_t *data; size_t len; } MudStr; /* UTF-8 bytes */
enum { MUD_ANY = 0, MUD_INT = 1, MUD_TEXT = 2 };
typedef struct { uint32_t kind; int64_t integer; MudStr text; } MudValue;
typedef struct { const MudValue *values; size_t len; } MudRow;
typedef struct { MudStr table; MudRow row; } MudFact;
typedef struct {
    MudStr error;                 /* len == 0 on success */
    const MudFact *rows;
    size_t row_count;
    const size_t *offsets;        /* group i spans [offsets[i], offsets[i+1]) */
    size_t group_count;
    const uint8_t *hits;          /* membership and exists, 0 or 1 per probe */
    size_t hit_count;
} MudView;

/* The view and everything it points to belong to result. Valid until the
 * next use of that result as output or mud_result_free. Never feed pointers
 * back as inputs to the same result. Calls with a NULL result return NULL. */
MudResult *mud_result_new(void);
void mud_result_free(MudResult *result);
const MudView *mud_result_view(const MudResult *result);

/* mud_open and mud_prepare return NULL on error. Inspect mud_result_view.
 * mud_free works with both mud_new and mud_open. */
MudEngine *mud_open(size_t threads, MudResult *result);
size_t mud_threads(const MudEngine *engine);
uint8_t mud_in_transaction(const MudEngine *engine);

/* Two result groups, added then removed. apply_facts stages removals first. */
const MudView *mud_apply(MudEngine *, const MudStr *lines, size_t count, MudResult *);
const MudView *mud_apply_facts(MudEngine *, const MudFact *add, size_t add_count,
                               const MudFact *remove, size_t remove_count, MudResult *);
const MudView *mud_contains(MudEngine *, MudStr table, MudRow row, MudResult *);
const MudView *mud_contains_many(MudEngine *, MudStr table, const MudRow *, size_t count, MudResult *);
const MudView *mud_exists(MudEngine *, MudStr pattern, MudResult *);
/* MUD_ANY projects a column. One group per input, including misses. */
const MudView *mud_query_many(MudEngine *, MudStr table, const MudRow *, size_t count, MudResult *);

/* Prepare returns two metadata rows in one group, parameters then columns.
 * A plan is independent of the engine. Use one input row for a single query. */
MudPlan *mud_prepare(const MudEngine *, MudStr pattern, const MudStr *parameters,
                     size_t count, MudResult *);
const MudView *mud_plan_query_many(MudEngine *, const MudPlan *, const MudRow *, size_t count, MudResult *);
void mud_plan_free(MudPlan *);

const MudView *mud_create_index(MudEngine *, MudStr table, const uint32_t *columns, size_t count, MudResult *);
const MudView *mud_subscribe(MudEngine *, const MudStr *names, size_t count, MudResult *);
const MudView *mud_subscribe_all(MudEngine *, MudResult *);
const MudView *mud_save(MudEngine *, MudStr path, MudResult *);
const MudView *mud_load(MudEngine *, MudStr path, MudResult *);
const MudView *mud_verify(MudStr path, MudResult *);
#ifdef __cplusplus
}
#endif
