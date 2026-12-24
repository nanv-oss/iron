/* Platform services used by the Iron standard library. */

#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <direct.h>
#include <io.h>
#include <windows.h>
#else
#include <pthread.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#endif

static int g_argc = 0;
static char** g_argv = NULL;

void iron_set_args(int argc, char** argv) {
    g_argc = argc;
    g_argv = argv;
}

size_t iron_env_args_count(void) {
    return (size_t)g_argc;
}

bool iron_env_arg(size_t index, IronString* out) {
    if (g_argv == NULL || index >= (size_t)g_argc) {
        return false;
    }
    iron_string_append_cstr(out, g_argv[index]);
    return true;
}

bool iron_env_var(IronStr name, IronString* out) {
    char* key = (char*)iron_alloc(name.len + 1);
    memcpy(key, name.data, name.len);
    key[name.len] = '\0';
    const char* value = getenv(key);
    iron_free(key);
    if (value == NULL) {
        return false;
    }
    iron_string_append_cstr(out, value);
    return true;
}

bool iron_read_line(IronString* out) {
    int c;
    bool any = false;
    while ((c = fgetc(stdin)) != EOF) {
        any = true;
        if (c == '\n') {
            break;
        }
        if (c == '\r') {
            continue;
        }
        iron_string_append_char(out, (uint32_t)(unsigned char)c);
    }
    return any;
}

static char* dup_str(IronStr s) {
    char* out = (char*)iron_alloc(s.len + 1);
    if (s.len > 0) {
        memcpy(out, s.data, s.len);
    }
    out[s.len] = '\0';
    return out;
}

bool iron_fs_read_to_string(IronStr path, IronString* out) {
    char* p = dup_str(path);
    FILE* f = fopen(p, "rb");
    iron_free(p);
    if (f == NULL) {
        return false;
    }
    char buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        iron_string_append_str(out, iron_str(buf, n));
    }
    bool ok = ferror(f) == 0;
    fclose(f);
    return ok;
}

bool iron_fs_write_string(IronStr path, IronStr contents) {
    char* p = dup_str(path);
    FILE* f = fopen(p, "wb");
    iron_free(p);
    if (f == NULL) {
        return false;
    }
    bool ok = true;
    if (contents.len > 0) {
        ok = fwrite(contents.data, 1, contents.len, f) == contents.len;
    }
    if (fclose(f) != 0) {
        ok = false;
    }
    return ok;
}

bool iron_fs_exists(IronStr path) {
    char* p = dup_str(path);
#if defined(_WIN32)
    bool exists = _access(p, 0) == 0;
#else
    bool exists = access(p, F_OK) == 0;
#endif
    iron_free(p);
    return exists;
}

bool iron_fs_create_dir(IronStr path) {
    char* p = dup_str(path);
#if defined(_WIN32)
    int rc = _mkdir(p);
#else
    int rc = mkdir(p, 0777);
#endif
    iron_free(p);
    return rc == 0;
}

bool iron_fs_remove_file(IronStr path) {
    char* p = dup_str(path);
    int rc = remove(p);
    iron_free(p);
    return rc == 0;
}

int64_t iron_time_millis(void) {
#if defined(_WIN32)
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER t;
    t.LowPart = ft.dwLowDateTime;
    t.HighPart = ft.dwHighDateTime;
    /* 100ns intervals since 1601 -> milliseconds since the Unix epoch. */
    return (int64_t)(t.QuadPart / 10000ULL) - 11644473600000LL;
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
#endif
}

void iron_time_sleep_millis(uint64_t ms) {
#if defined(_WIN32)
    Sleep((DWORD)ms);
#else
    struct timespec ts;
    ts.tv_sec = (time_t)(ms / 1000);
    ts.tv_nsec = (long)((ms % 1000) * 1000000);
    nanosleep(&ts, NULL);
#endif
}

void iron_process_exit(int32_t code) {
    exit((int)code);
}

#if defined(_WIN32)

typedef struct IronThreadStart {
    void (*fn)(void);
} IronThreadStart;

static DWORD WINAPI iron_thread_entry(LPVOID arg) {
    IronThreadStart start = *(IronThreadStart*)arg;
    iron_free(arg);
    start.fn();
    return 0;
}

size_t iron_thread_spawn(void (*f)(void)) {
    IronThreadStart* start = (IronThreadStart*)iron_alloc(sizeof(IronThreadStart));
    start->fn = f;
    HANDLE handle = CreateThread(NULL, 0, iron_thread_entry, start, 0, NULL);
    if (handle == NULL) {
        iron_free(start);
        iron_panic(iron_str_cstr("could not spawn thread"));
    }
    return (size_t)handle;
}

void iron_thread_join(size_t handle) {
    HANDLE h = (HANDLE)handle;
    WaitForSingleObject(h, INFINITE);
    CloseHandle(h);
}

#else

typedef struct IronThreadStart {
    void (*fn)(void);
} IronThreadStart;

static void* iron_thread_entry(void* arg) {
    IronThreadStart start = *(IronThreadStart*)arg;
    iron_free(arg);
    start.fn();
    return NULL;
}

size_t iron_thread_spawn(void (*f)(void)) {
    IronThreadStart* start = (IronThreadStart*)iron_alloc(sizeof(IronThreadStart));
    start->fn = f;
    pthread_t thread;
    if (pthread_create(&thread, NULL, iron_thread_entry, start) != 0) {
        iron_free(start);
        iron_panic(iron_str_cstr("could not spawn thread"));
    }
    return (size_t)thread;
}

void iron_thread_join(size_t handle) {
    pthread_join((pthread_t)handle, NULL);
}

#endif
