// Native Lua 5.4 / LuaJIT 2.1 adapter for the structured MUD ABI.
#include <lua.h>
#include <lauxlib.h>
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <stdlib.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include "mud.h"

#if LUA_VERSION_NUM == 501
#define lua_rawlen lua_objlen
#else
_Static_assert(sizeof(lua_Integer) == 8, "64-bit Lua integers required");
#endif

#define WORLD "mud.world"
#define PLAN "mud.plan"
#define CALL "mud.call"
#define I64 "mud.integer"
#define SAFE_INT INT64_C(9007199254740991)

static char any;
typedef struct { MudEngine *engine; MudResult *cache; } World;
typedef struct { MudPlan *plan; int owner; } Plan;

// A Lua error can unwind C without returning. A finalizable call owns native
// temporaries until normal cleanup, including during output conversion.
typedef struct Block {
    struct Block *next;
    max_align_t alignment;
    unsigned char data[];
} Block;
typedef struct {
    Block *blocks;
    MudResult *out;
    MudPlan *temporary;
    char *json;
} Call;

static void *object(lua_State *L, size_t n, const char *type) {
    void *p = lua_newuserdata(L, n);
    memset(p, 0, n);
    luaL_getmetatable(L, type);
    lua_setmetatable(L, -2);
    return p;
}

static void dispose(Call *c) {
    while (c->blocks) {
        Block *b = c->blocks;
        c->blocks = b->next;
        free(b);
    }
    if (c->json) mud_free_string(c->json);
    if (c->temporary) mud_plan_free(c->temporary);
    if (c->out) mud_result_free(c->out);
    *c = (Call){0};
}

static int collect_call(lua_State *L) {
    dispose(luaL_checkudata(L, 1, CALL));
    return 0;
}

static void *array(lua_State *L, Call *c, size_t n, size_t width) {
    if (!n) return NULL;
    if (n > (SIZE_MAX - sizeof(Block)) / width) luaL_error(L, "batch too large");
    Block *b = malloc(sizeof(Block) + n * width);
    if (!b) luaL_error(L, "out of memory");
    b->next = c->blocks;
    c->blocks = b;
    return b->data;
}

static Call *start(lua_State *L, World *w) {
    Call *c = object(L, sizeof(Call), CALL);
    // Keep the active result private even if a Lua finalizer re-enters the
    // same world or closes it while we are constructing the return tables.
    if (w) {
        if (!w->engine) luaL_error(L, "world is closed");
        c->out = w->cache;
        w->cache = NULL;
    }
    if (!c->out) c->out = mud_result_new();
    return c;
}

static int finish(World *w, Call *c, int returns) {
    if (w && w->engine && !w->cache) {
        w->cache = c->out;
        c->out = NULL;
    }
    dispose(c);
    return returns;
}

static void push_text(lua_State *L, MudStr s) {
    lua_pushlstring(L, (const char *)s.data, s.len);
}

static const MudView *check(lua_State *L, const MudView *v) {
    if (!v) luaL_error(L, "missing MUD result");
    if (v->error.len) {
        push_text(L, v->error);
        lua_error(L);
    }
    return v;
}

static MudStr text(lua_State *L, int i) {
    luaL_checktype(L, i, LUA_TSTRING);
    MudStr s;
    s.data = (const uint8_t *)lua_tolstring(L, i, &s.len);
    return s;
}

static int64_t integer(lua_State *L, int i) {
#if LUA_VERSION_NUM == 501
    int64_t *boxed = lua_type(L, i) == LUA_TUSERDATA ? luaL_testudata(L, i, I64) : NULL;
    if (boxed) return *boxed;
#else
    if (lua_isinteger(L, i)) return lua_tointeger(L, i);
#endif
    luaL_checktype(L, i, LUA_TNUMBER);
    lua_Number n = lua_tonumber(L, i);
    if (!(n >= -SAFE_INT && n <= SAFE_INT && (int64_t)n == n))
        luaL_error(L, "expected an exact integer, use mud.int64(decimal_string) for large IDs");
    return (int64_t)n;
}

static void push_integer(lua_State *L, int64_t n) {
#if LUA_VERSION_NUM == 501
    if (n < -SAFE_INT || n > SAFE_INT) {
        *(int64_t *)object(L, sizeof(n), I64) = n;
        return;
    }
    lua_pushnumber(L, (lua_Number)n);
#else
    lua_pushinteger(L, (lua_Integer)n);
#endif
}

static int int64_from_text(lua_State *L) {
    MudStr s = text(L, 1);
    const char *p = (const char *)s.data;
    char *end;
    errno = 0;
    intmax_t n = strtoimax(p, &end, 10);
    if (!s.len || (*p != '-' && (*p < '0' || *p > '9')) ||
        end != p + s.len || errno == ERANGE || n < INT64_MIN || n > INT64_MAX)
        return luaL_error(L, "expected a signed 64-bit decimal integer");
    push_integer(L, (int64_t)n);
    return 1;
}

#if LUA_VERSION_NUM == 501
static int int64_text(lua_State *L) {
    char buf[32];
    snprintf(buf, sizeof(buf), "%" PRId64, integer(L, 1));
    lua_pushstring(L, buf);
    return 1;
}

static int int64_equal(lua_State *L) {
    lua_pushboolean(L, integer(L, 1) == integer(L, 2));
    return 1;
}
#endif

static MudValue value(lua_State *L, int i) {
    if (lua_type(L, i) == LUA_TLIGHTUSERDATA && lua_touserdata(L, i) == &any)
        return (MudValue){.kind = MUD_ANY};
    if (lua_type(L, i) == LUA_TSTRING)
        return (MudValue){.kind = MUD_TEXT, .text = text(L, i)};
    return (MudValue){.kind = MUD_INT, .integer = integer(L, i)};
}

static void plain_table(lua_State *L, int i) {
    luaL_checktype(L, i, LUA_TTABLE);
    if (lua_getmetatable(L, i)) luaL_error(L, "expected a plain table");
}

// Lua's length operator alone can silently truncate sparse arrays.
static int length(lua_State *L, int i) {
    if (i < 0) i += lua_gettop(L) + 1;
    plain_table(L, i);
    size_t n = lua_rawlen(L, i), count = 0;
    if (n >= INT_MAX) luaL_error(L, "array too large");
    lua_pushnil(L);
    while (lua_next(L, i)) {
        if (lua_type(L, -2) != LUA_TNUMBER) luaL_error(L, "expected an array");
        int64_t k = integer(L, -2);
        if (k < 1 || k > (int64_t)n) luaL_error(L, "expected a dense array");
        ++count;
        lua_pop(L, 1);
    }
    if (count != n) luaL_error(L, "expected a dense array, use mud.ANY for projections");
    return (int)n;
}

static MudStr *names(lua_State *L, Call *c, int i, size_t *count) {
    if (lua_isnil(L, i)) { *count = 0; return NULL; }
    int n = length(L, i);
    MudStr *items = array(L, c, n, sizeof(*items));
    for (int j = 0; j < n; ++j) {
        lua_rawgeti(L, i, j + 1);
        items[j] = text(L, -1);
        lua_pop(L, 1);
    }
    *count = n;
    return items;
}

// Two contiguous allocations per batch. Strings stay rooted in the caller's
// plain tables. No Lua callbacks or allocating Lua operations during filling.
static void *batch(lua_State *L, Call *c, int i, int facts, size_t *count) {
    int n = length(L, i);
    size_t total = 0;
    for (int j = 1; j <= n; ++j) {
        lua_rawgeti(L, i, j);
        int width = length(L, -1);
        if (width < facts) luaL_error(L, "fact needs a table name");
        if (SIZE_MAX - total < (size_t)(width - facts)) luaL_error(L, "batch too large");
        total += width - facts;
        lua_pop(L, 1);
    }
    void *items = array(L, c, n, facts ? sizeof(MudFact) : sizeof(MudRow));
    MudValue *cells = array(L, c, total, sizeof(*cells));
    size_t used = 0;
    for (int j = 0; j < n; ++j) {
        lua_rawgeti(L, i, j + 1);
        int width = (int)lua_rawlen(L, -1) - facts;
        MudRow row = {width ? cells + used : NULL, (size_t)width};
        if (facts) {
            lua_rawgeti(L, -1, 1);
            ((MudFact *)items)[j] = (MudFact){text(L, -1), row};
            lua_pop(L, 1);
        } else {
            ((MudRow *)items)[j] = row;
        }
        for (int k = 0; k < width; ++k) {
            lua_rawgeti(L, -1, k + 1 + facts);
            cells[used++] = value(L, -1);
            lua_pop(L, 1);
        }
        lua_pop(L, 1);
    }
    *count = n;
    return items;
}

static void push_row(lua_State *L, const MudFact *f, int fact) {
    lua_createtable(L, (int)f->row.len + fact, 0);
    if (fact) {
        push_text(L, f->table);
        lua_rawseti(L, -2, 1);
    }
    for (size_t j = 0; j < f->row.len; ++j) {
        MudValue cell = f->row.values[j];
        if (cell.kind == MUD_INT) push_integer(L, cell.integer);
        else push_text(L, cell.text);
        lua_rawseti(L, -2, (int)j + 1 + fact);
    }
}

static void group(lua_State *L, const MudView *v, size_t i, int facts) {
    size_t first = v->offsets[i], last = v->offsets[i + 1];
    lua_createtable(L, (int)(last - first), 0);
    for (size_t j = first; j < last; ++j) {
        push_row(L, &v->rows[j], facts);
        lua_rawseti(L, -2, (int)(j - first) + 1);
    }
}

static void groups(lua_State *L, const MudView *v) {
    lua_createtable(L, (int)v->group_count, 0);
    for (size_t i = 0; i < v->group_count; ++i) {
        group(L, v, i, 0);
        lua_rawseti(L, -2, (int)i + 1);
    }
}

static World *world(lua_State *L, int i) {
    World *w = luaL_checkudata(L, i, WORLD);
    if (!w->engine) luaL_error(L, "world is closed");
    return w;
}

static int new_world(lua_State *L) {
    int64_t threads = lua_isnoneornil(L, 1) ? 1 : integer(L, 1);
    if (threads < 1 || (uint64_t)threads > SIZE_MAX) return luaL_error(L, "invalid thread count");
    Call *c = start(L, NULL);
    World *w = object(L, sizeof(World), WORLD);
    w->engine = mud_open((size_t)threads, c->out);
    check(L, mud_result_view(c->out));
    return finish(w, c, 1);
}

static int close_world(lua_State *L) {
    World *w = luaL_checkudata(L, 1, WORLD);
    if (w->engine) mud_free(w->engine);
    if (w->cache) mud_result_free(w->cache);
    *w = (World){0};
    return 0;
}

static int threads(lua_State *L) {
    lua_pushinteger(L, mud_threads(world(L, 1)->engine));
    return 1;
}

static int in_transaction(lua_State *L) {
    lua_pushboolean(L, mud_in_transaction(world(L, 1)->engine));
    return 1;
}

static int delta(lua_State *L, World *w, Call *c, const MudView *v) {
    check(L, v);
    lua_createtable(L, 0, 2);
    group(L, v, 0, 1);
    lua_setfield(L, -2, "added");
    group(L, v, 1, 1);
    lua_setfield(L, -2, "removed");
    return finish(w, c, 1);
}

static int apply(lua_State *L) {
    World *w = world(L, 1);
    luaL_checktype(L, 2, LUA_TTABLE);
    Call *c = start(L, w);
    size_t n;
    MudStr *lines = names(L, c, 2, &n);
    return delta(L, w, c, mud_apply(w->engine, lines, n, c->out));
}

static int apply_facts(lua_State *L) {
    World *w = world(L, 1);
    if (lua_gettop(L) != 2) return luaL_error(L, "expected {add=..., remove=...}");
    Call *c = start(L, w);
    plain_table(L, 2);
    size_t na = 0, nr = 0;
    MudFact *add = NULL, *remove = NULL;
    lua_pushnil(L);
    while (lua_next(L, 2)) {
        MudStr key = text(L, -2);
        if (key.len == 3 && !memcmp(key.data, "add", 3))
            add = batch(L, c, lua_gettop(L), 1, &na);
        else if (key.len == 6 && !memcmp(key.data, "remove", 6))
            remove = batch(L, c, lua_gettop(L), 1, &nr);
        else
            return luaL_error(L, "expected only add and remove");
        lua_pop(L, 1);
    }
    return delta(L, w, c, mud_apply_facts(w->engine, add, na, remove, nr, c->out));
}

static int contains(lua_State *L) {
    World *w = world(L, 1);
    MudStr table = text(L, 2);
    int n = lua_gettop(L) - 2;
    Call *c = start(L, w);
    MudValue local[8];
    MudValue *cells = n <= 8 ? local : array(L, c, n, sizeof(*cells));
    for (int i = 0; i < n; ++i) cells[i] = value(L, i + 3);
    const MudView *v = check(L, mud_contains(w->engine, table, (MudRow){cells, (size_t)n}, c->out));
    lua_pushboolean(L, v->hits[0]);
    return finish(w, c, 1);
}

static int exists(lua_State *L) {
    World *w = world(L, 1);
    MudStr pattern = text(L, 2);
    Call *c = start(L, w);
    const MudView *v = check(L, mud_exists(w->engine, pattern, c->out));
    lua_pushboolean(L, v->hits[0]);
    return finish(w, c, 1);
}

static int lookup(lua_State *L, int project) {
    World *w = world(L, 1);
    MudStr table = text(L, 2);
    Call *c = start(L, w);
    size_t n;
    MudRow *rows = batch(L, c, 3, 0, &n);
    if (project) {
        groups(L, check(L, mud_query_many(w->engine, table, rows, n, c->out)));
    } else {
        const MudView *v = check(L, mud_contains_many(w->engine, table, rows, n, c->out));
        lua_createtable(L, (int)n, 0);
        for (size_t i = 0; i < n; ++i) {
            lua_pushboolean(L, v->hits[i]);
            lua_rawseti(L, -2, (int)i + 1);
        }
    }
    return finish(w, c, 1);
}

static int contains_many(lua_State *L) { return lookup(L, 0); }
static int query_many(lua_State *L) { return lookup(L, 1); }

static int create_index(lua_State *L) {
    World *w = world(L, 1);
    MudStr table = text(L, 2);
    Call *c = start(L, w);
    int n = length(L, 3);
    uint32_t *cols = array(L, c, n, sizeof(*cols));
    for (int i = 0; i < n; ++i) {
        lua_rawgeti(L, 3, i + 1);
        int64_t k = integer(L, -1);
        if (k < 1 || k > UINT32_MAX) return luaL_error(L, "column numbers start at 1");
        cols[i] = (uint32_t)(k - 1);
        lua_pop(L, 1);
    }
    check(L, mud_create_index(w->engine, table, cols, n, c->out));
    return finish(w, c, 0);
}

static int subscribe(lua_State *L) {
    World *w = world(L, 1);
    luaL_checktype(L, 2, LUA_TTABLE);
    Call *c = start(L, w);
    size_t n;
    MudStr *tables = names(L, c, 2, &n);
    check(L, mud_subscribe(w->engine, tables, n, c->out));
    return finish(w, c, 0);
}

static int subscribe_all(lua_State *L) {
    World *w = world(L, 1);
    Call *c = start(L, w);
    check(L, mud_subscribe_all(w->engine, c->out));
    return finish(w, c, 0);
}

static int prepare(lua_State *L) {
    World *w = world(L, 1);
    MudStr pattern = text(L, 2);
    lua_settop(L, 3);
    Plan *p = object(L, sizeof(Plan), PLAN);
    p->owner = LUA_NOREF;
    lua_pushvalue(L, 1);
    p->owner = luaL_ref(L, LUA_REGISTRYINDEX);
    Call *c = start(L, w);
    size_t n;
    MudStr *params = names(L, c, 3, &n);
    p->plan = mud_prepare(w->engine, pattern, params, n, c->out);
    const MudView *v = check(L, mud_result_view(c->out));
    lua_pushvalue(L, 4);
    push_row(L, &v->rows[1], 0);
    return finish(w, c, 2);
}

static int close_plan(lua_State *L) {
    Plan *p = luaL_checkudata(L, 1, PLAN);
    if (p->plan) mud_plan_free(p->plan);
    luaL_unref(L, LUA_REGISTRYINDEX, p->owner);
    p->plan = NULL;
    p->owner = LUA_NOREF;
    return 0;
}

static int plan_query_many(lua_State *L) {
    Plan *p = luaL_checkudata(L, 1, PLAN);
    if (!p->plan) return luaL_error(L, "plan is closed");
    luaL_checktype(L, 2, LUA_TTABLE);
    lua_rawgeti(L, LUA_REGISTRYINDEX, p->owner);
    World *w = world(L, -1);
    Call *c = start(L, w);
    if (!p->plan) return luaL_error(L, "plan is closed");
    size_t n;
    MudRow *keys = batch(L, c, 2, 0, &n);
    groups(L, check(L, mud_plan_query_many(w->engine, p->plan, keys, n, c->out)));
    return finish(w, c, 1);
}

static int query(lua_State *L) {
    World *w = world(L, 1);
    MudStr pattern = text(L, 2);
    Call *c = start(L, w);
    c->temporary = mud_prepare(w->engine, pattern, NULL, 0, c->out);
    const MudView *meta = check(L, mud_result_view(c->out));
    push_row(L, &meta->rows[1], 0);
    if (!w->engine) return luaL_error(L, "world is closed");
    MudRow empty = {NULL, 0};
    const MudView *v = check(L, mud_plan_query_many(w->engine, c->temporary, &empty, 1, c->out));
    group(L, v, 0, 0);
    lua_insert(L, -2); // rows, columns
    return finish(w, c, 2);
}

static int execute_json(lua_State *L) {
    World *w = world(L, 1);
    MudStr s = text(L, 2);
    if (memchr(s.data, 0, s.len)) return luaL_error(L, "NUL in command");
    Call *c = start(L, w);
    c->json = mud_execute(w->engine, (const char *)s.data);
    if (!c->json) return luaL_error(L, "missing command response");
    lua_pushstring(L, c->json);
    return finish(w, c, 1);
}

static int save(lua_State *L) {
    World *w = world(L, 1);
    MudStr path = text(L, 2);
    Call *c = start(L, w);
    check(L, mud_save(w->engine, path, c->out));
    return finish(w, c, 0);
}

static int load(lua_State *L) {
    World *w = world(L, 1);
    MudStr path = text(L, 2);
    Call *c = start(L, w);
    check(L, mud_load(w->engine, path, c->out));
    return finish(w, c, 0);
}

static int verify(lua_State *L) {
    MudStr path = text(L, 1);
    Call *c = start(L, NULL);
    check(L, mud_verify(path, c->out));
    lua_pushboolean(L, 1);
    return finish(NULL, c, 1);
}

static const luaL_Reg worlds[] = {
    {"apply", apply}, {"apply_facts", apply_facts}, {"contains", contains},
    {"contains_many", contains_many}, {"exists", exists}, {"query", query},
    {"query_many", query_many}, {"prepare", prepare}, {"create_index", create_index},
    {"subscribe", subscribe}, {"subscribe_all", subscribe_all}, {"threads", threads},
    {"in_transaction", in_transaction}, {"execute_json", execute_json},
    {"save", save}, {"load", load}, {"close", close_world}, {NULL, NULL}
};
static const luaL_Reg plans[] = {
    {"query_many", plan_query_many}, {"close", close_plan}, {NULL, NULL}
};
static const luaL_Reg module[] = {
    {"new", new_world}, {"verify", verify}, {"int64", int64_from_text}, {NULL, NULL}
};

static void metatable(lua_State *L, const char *name, const luaL_Reg *methods, lua_CFunction close) {
    luaL_newmetatable(L, name);
    lua_pushboolean(L, 0);
    lua_setfield(L, -2, "__metatable");
    lua_pushcfunction(L, close);
    lua_setfield(L, -2, "__gc");
    if (methods) {
        lua_pushcfunction(L, close);
        lua_setfield(L, -2, "__close");
        lua_newtable(L);
        luaL_setfuncs(L, methods, 0);
        lua_setfield(L, -2, "__index");
    }
    lua_pop(L, 1);
}

#ifdef _WIN32
__declspec(dllexport)
#endif
int luaopen_resinten_mud(lua_State *L) {
    if (mud_abi_version() != MUD_ABI_VERSION) return luaL_error(L, "MUD ABI mismatch");
    metatable(L, WORLD, worlds, close_world);
    metatable(L, PLAN, plans, close_plan);
    metatable(L, CALL, NULL, collect_call);
#if LUA_VERSION_NUM == 501
    luaL_newmetatable(L, I64);
    lua_pushboolean(L, 0);
    lua_setfield(L, -2, "__metatable");
    lua_pushcfunction(L, int64_text);
    lua_setfield(L, -2, "__tostring");
    lua_pushcfunction(L, int64_equal);
    lua_setfield(L, -2, "__eq");
    lua_pop(L, 1);
#endif
    luaL_newlib(L, module);
    lua_pushlightuserdata(L, &any);
    lua_setfield(L, -2, "ANY");
    return 1;
}
