#include "../mud.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

#define STR(s) ((MudStr){(const uint8_t *)(s), sizeof(s) - 1})
#define TEXT(s) ((MudValue){MUD_TEXT, 0, STR(s)})
#define INT(n) ((MudValue){MUD_INT, (n), {0}})
#define ANY ((MudValue){0})
#define ROW(a) ((MudRow){a, sizeof(a) / sizeof((a)[0])})

static void ok(const MudView *v) {
    assert(v);
    if (v->error.len) fprintf(stderr, "%.*s\n", (int)v->error.len, v->error.data);
    assert(!v->error.len);
}

static void failed(const MudView *v) {
    assert(v && v->error.len && !v->row_count && !v->hit_count && !v->group_count);
}

static int eq(MudStr a, MudStr b) {
    return a.len == b.len && !memcmp(a.data, b.data, a.len);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    MudStr file = {(const uint8_t *)argv[1], strlen(argv[1])};
    assert(mud_abi_version() == MUD_ABI_VERSION);
    MudResult *r = mud_result_new(), *keep = mud_result_new();
    assert(!mud_open(0, r));
    failed(mud_result_view(r));
    MudEngine *e = mud_open(2, r);
    assert(e && mud_threads(e) == 2);
    MudStr table = STR("Out");
    MudStr rule = STR("Out(t,x) :- Source(t,x), Ready(x)");
    ok(mud_apply(e, &rule, 1, r));
    uint32_t index[] = {0, 1};
    ok(mud_create_index(e, table, index, 2, r));
    ok(mud_subscribe(e, &table, 1, r));
    MudValue key[] = {TEXT("a\0猫"), INT(INT64_MIN)};
    MudFact facts[] = {{STR("Source"), ROW(key)}, {STR("Ready"), {key+1, 1}}};
    const MudView *saved = mud_apply_facts(e, facts, 2, NULL, 0, keep);
    ok(saved);
    assert(saved->group_count == 2 && saved->offsets[1] == 1 && saved->offsets[2] == 1);
    assert(eq(saved->rows[0].table, table));
    ok(mud_apply_facts(e, facts, 2, facts, 2, r));
    assert(!mud_result_view(r)->row_count);
    assert(mud_contains(e, table, ROW(key), r)->hits[0]);
    assert(mud_exists(e, STR("Out(_,_)"), r)->hits[0]);
    MudValue miss[] = {TEXT("a"), INT(INT64_MIN)};
    MudRow probes[] = {ROW(key), ROW(miss), ROW(key)};
    const MudView *v = mud_contains_many(e, table, probes, 3, r);
    ok(v);
    assert(v->hit_count == 3 && v->hits[0] && !v->hits[1] && v->hits[2]);
    MudValue pattern[] = {ANY, ANY};
    MudRow patterns[] = {ROW(pattern), ROW(miss), ROW(pattern), ROW(key)};
    v = mud_query_many(e, table, patterns, 4, r);
    ok(v);
    assert(v->group_count == 4 && v->offsets[0] == 0 && v->offsets[1] == 1);
    assert(v->offsets[2] == 1 && v->offsets[3] == 2 && v->offsets[4] == 3);
    assert(v->rows[2].row.len == 0 && v->rows[0].row.values[1].integer == INT64_MIN);
    ok(mud_query_many(e, table, NULL, 0, r));
    assert(!mud_result_view(r)->group_count);
    MudStr name = STR("t");
    MudPlan *q = mud_prepare(e, STR("Source(t,x), Ready(x)"), &name, 1, r);
    assert(q);
    v = mud_result_view(r);
    assert(v->row_count == 2 && eq(v->rows[0].row.values[0].text, name));
    assert(eq(v->rows[1].row.values[0].text, STR("x")));
    MudRow params[] = {{key, 1}, {miss, 1}, {key, 1}};
    ok(mud_save(e, file, r));
    ok(mud_verify(file, r));
    MudValue bad[] = {TEXT("\xff")};
    MudFact broken = {STR("Ready"), ROW(bad)};
    failed(mud_apply_facts(e, &broken, 1, facts, 2, r));
    bad[0].kind = 99;
    failed(mud_apply_facts(e, &broken, 1, facts, 2, r));
    failed(mud_contains(e, table, ROW(pattern), r));
    failed(mud_contains_many(e, table, NULL, 1, r));
    failed(mud_query_many(e, table, probes, SIZE_MAX, r));
    failed(mud_apply_facts(NULL, NULL, 0, NULL, 0, r));
    assert(!mud_apply_facts(e, NULL, 0, NULL, 0, NULL));
    assert(mud_contains(e, table, ROW(key), r)->hits[0]);
    MudStr invalid[] = {STR("-Ready(-9223372036854775808)"), STR("commit")};
    failed(mud_apply(e, invalid, 2, r));
    assert(!mud_in_transaction(e) && mud_contains(e, table, ROW(key), r)->hits[0]);
    v = mud_apply_facts(e, NULL, 0, facts, 2, r);
    ok(v);
    assert(v->offsets[1] == 0 && v->offsets[2] == 1);
    assert(mud_plan_query_many(e, q, params, 3, r)->row_count == 0);
    mud_free(e);
    e = mud_new();
    ok(mud_load(e, file, r));
    v = mud_plan_query_many(e, q, params, 3, r);
    ok(v);
    assert(v->group_count == 3 && v->offsets[1] == 1 && v->offsets[2] == 1 && v->offsets[3] == 2);
    assert(v->rows[1].row.values[0].integer == INT64_MIN);
    ok(mud_subscribe_all(e, r));
    mud_plan_free(q);
    mud_free(e);
    mud_result_free(r);
    assert(eq(saved->rows[0].row.values[0].text, STR("a\0猫")));
    assert(saved->rows[0].row.values[1].integer == INT64_MIN);
    mud_result_free(keep);
    puts("Structured C ABI passed");
}
