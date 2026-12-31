// Compile-time check for every offset and stride used in the JDK bindings.
#include "../../../mud.h"

#define SIZE(t,n) _Static_assert(sizeof(t) == n, #t " size")
#define AT(t,f,n) _Static_assert(offsetof(t, f) == n, #t "." #f " offset")

_Static_assert(MUD_ABI_VERSION == 1, "FFM experiment requires ABI v1");
_Static_assert(MUD_ANY == 0 && MUD_INT == 1 && MUD_TEXT == 2, "invalid tags");
SIZE(void *, 8);
SIZE(size_t, 8);
SIZE(MudStr, 16);
AT(MudStr, data, 0);
AT(MudStr, len, 8);
SIZE(MudRow, 16);
AT(MudRow, values, 0);
AT(MudRow, len, 8);
SIZE(MudFact, 32);
AT(MudFact, table, 0);
AT(MudFact, row, 16);
SIZE(MudValue, 32);
AT(MudValue, kind, 0);
AT(MudValue, integer, 8);
AT(MudValue, text, 16);
SIZE(MudView, 64);
AT(MudView, error, 0);
AT(MudView, rows, 16);
AT(MudView, row_count, 24);
AT(MudView, offsets, 32);
AT(MudView, group_count, 40);
AT(MudView, hits, 48);
AT(MudView, hit_count, 56);
