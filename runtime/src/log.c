/* Process-wide default logger configuration. The formatting and I/O live in
   std/log.fe; this file only keeps the small amount of mutable global state
   that Iron cannot express at module scope. */

#include "ironrt.h"

#include <stdint.h>
#include <string.h>

static int32_t g_log_level = 1;      /* Debug=0, Info=1, Warn=2, Error=3, Off=4 */
static int32_t g_log_dest = 0;       /* Stderr=0, Stdout=1, File=2 */
static bool g_log_timestamps = true;
static char g_log_file[4096] = {0};

int32_t iron_log_global_level(void) {
    return g_log_level;
}

void iron_log_set_global_level(int32_t level) {
    if (level < 0) {
        level = 0;
    }
    if (level > 4) {
        level = 4;
    }
    g_log_level = level;
}

int32_t iron_log_global_dest(void) {
    return g_log_dest;
}

void iron_log_set_global_dest(int32_t dest, IronStr path) {
    if (dest < 0 || dest > 2) {
        dest = 0;
    }
    g_log_dest = dest;
    if (dest == 2 && path.data != NULL && path.len > 0) {
        size_t n = path.len;
        if (n >= sizeof(g_log_file)) {
            n = sizeof(g_log_file) - 1;
        }
        memcpy(g_log_file, path.data, n);
        g_log_file[n] = '\0';
    } else if (dest != 2) {
        g_log_file[0] = '\0';
    }
}

void iron_log_global_path(IronString* out) {
    if (g_log_file[0] != '\0') {
        iron_string_append_cstr(out, g_log_file);
    }
}

bool iron_log_global_timestamps(void) {
    return g_log_timestamps;
}

void iron_log_set_global_timestamps(bool enabled) {
    g_log_timestamps = enabled;
}
