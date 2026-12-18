#pragma once
#ifdef __cplusplus
extern "C" {
#endif
typedef struct MudEngine MudEngine;
MudEngine *mud_new(void);
// Serialize calls per engine. Input is borrowed NUL-terminated UTF-8.
// Release each returned JSON string once with mud_free_string.
char *mud_execute(MudEngine *engine, const char *input);
void mud_free_string(char *response);
void mud_free(MudEngine *engine);
#ifdef __cplusplus
}
#endif
