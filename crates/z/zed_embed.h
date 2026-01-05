#pragma once

#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct zed_editor_t zed_editor_t;

bool zed_embed_init(void);
zed_editor_t *zed_editor_create(void *host_view, const char *path);
void zed_editor_destroy(zed_editor_t *editor);
bool zed_editor_set_text(zed_editor_t *editor, const char *text);
bool zed_editor_save(zed_editor_t *editor);
bool zed_editor_focus(zed_editor_t *editor);

#ifdef __cplusplus
}
#endif
