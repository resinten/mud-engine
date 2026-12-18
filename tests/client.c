#include "../mud.h"
#include <stdio.h>
#include <string.h>
#include <assert.h>

int main(void) {
    MudEngine *world = mud_new();
    char *reply = mud_execute(world, "Player(\"tom\")");
    puts(reply);
    mud_free_string(reply);
    reply = mud_execute(world, "?Player(name)");
    assert(strstr(reply, "\"name\":\"tom\""));
    puts(reply);
    mud_free_string(reply);
    mud_free(world);
}
