/* Platform services used by the Iron standard library. */

#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <errno.h>
#include <float.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <direct.h>
#include <io.h>
#include <windows.h>
#else
#include <dirent.h>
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

bool iron_fs_append_string(IronStr path, IronStr contents) {
    char* p = dup_str(path);
    FILE* f = fopen(p, "ab");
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

static bool iron_fs_path_is_dir(const char* p) {
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) != 0;
#else
    struct stat st;
    return stat(p, &st) == 0 && S_ISDIR(st.st_mode);
#endif
}

static bool iron_fs_path_is_file(const char* p) {
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) == 0;
#else
    struct stat st;
    return stat(p, &st) == 0 && S_ISREG(st.st_mode);
#endif
}

static bool iron_fs_mkdir_one(const char* p) {
#if defined(_WIN32)
    return _mkdir(p) == 0;
#else
    return mkdir(p, 0777) == 0;
#endif
}

bool iron_fs_is_file(IronStr path) {
    char* p = dup_str(path);
    bool ok = iron_fs_path_is_file(p);
    iron_free(p);
    return ok;
}

bool iron_fs_is_dir(IronStr path) {
    char* p = dup_str(path);
    bool ok = iron_fs_path_is_dir(p);
    iron_free(p);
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
    int rc = iron_fs_mkdir_one(p) ? 0 : -1;
    iron_free(p);
    return rc == 0;
}

bool iron_fs_create_dir_all(IronStr path) {
    char* p = dup_str(path);
    bool ok = true;
    if (p[0] == '\0') {
        iron_free(p);
        return false;
    }
    size_t len = strlen(p);
    for (size_t i = 1; i <= len; i++) {
        bool at_sep = i == len || p[i] == '/' || p[i] == '\\';
        if (!at_sep) {
            continue;
        }
        char saved = p[i];
        p[i] = '\0';
        bool skip = p[0] == '\0' || (p[1] == ':' && (p[2] == '\0'));
        if (!skip && !iron_fs_path_is_dir(p)) {
            if (!iron_fs_mkdir_one(p) && !iron_fs_path_is_dir(p)) {
                ok = false;
                p[i] = saved;
                break;
            }
        }
        p[i] = saved;
    }
    if (ok) {
        ok = iron_fs_path_is_dir(p);
    }
    iron_free(p);
    return ok;
}

bool iron_fs_remove_file(IronStr path) {
    char* p = dup_str(path);
    int rc = remove(p);
    iron_free(p);
    return rc == 0;
}

bool iron_fs_remove_dir(IronStr path) {
    char* p = dup_str(path);
#if defined(_WIN32)
    int rc = _rmdir(p);
#else
    int rc = rmdir(p);
#endif
    iron_free(p);
    return rc == 0;
}

static bool iron_fs_remove_tree(const char* path) {
    if (iron_fs_path_is_dir(path)) {
#if defined(_WIN32)
        size_t plen = strlen(path);
        char* pattern = (char*)iron_alloc(plen + 3);
        memcpy(pattern, path, plen);
        if (plen > 0 && (path[plen - 1] == '\\' || path[plen - 1] == '/')) {
            pattern[plen] = '*';
            pattern[plen + 1] = '\0';
        } else {
            pattern[plen] = '\\';
            pattern[plen + 1] = '*';
            pattern[plen + 2] = '\0';
        }
        WIN32_FIND_DATAA data;
        HANDLE h = FindFirstFileA(pattern, &data);
        iron_free(pattern);
        if (h == INVALID_HANDLE_VALUE) {
            return false;
        }
        bool ok = true;
        do {
            if (strcmp(data.cFileName, ".") == 0 ||
                strcmp(data.cFileName, "..") == 0) {
                continue;
            }
            size_t nlen = strlen(data.cFileName);
            char* child = (char*)iron_alloc(plen + nlen + 3);
            memcpy(child, path, plen);
            size_t off = plen;
            if (plen > 0 && path[plen - 1] != '\\' && path[plen - 1] != '/') {
                child[off++] = '\\';
            }
            memcpy(child + off, data.cFileName, nlen + 1);
            bool okc = iron_fs_remove_tree(child);
            iron_free(child);
            if (!okc) {
                ok = false;
            }
        } while (FindNextFileA(h, &data));
        FindClose(h);
        if (!ok) {
            return false;
        }
        return _rmdir(path) == 0;
#else
        DIR* d = opendir(path);
        if (d == NULL) {
            return false;
        }
        size_t plen = strlen(path);
        bool ok = true;
        struct dirent* ent;
        while ((ent = readdir(d)) != NULL) {
            if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) {
                continue;
            }
            size_t nlen = strlen(ent->d_name);
            char* child = (char*)iron_alloc(plen + nlen + 3);
            memcpy(child, path, plen);
            size_t off = plen;
            if (plen > 0 && path[plen - 1] != '/') {
                child[off++] = '/';
            }
            memcpy(child + off, ent->d_name, nlen + 1);
            bool okc = iron_fs_remove_tree(child);
            iron_free(child);
            if (!okc) {
                ok = false;
            }
        }
        closedir(d);
        if (!ok) {
            return false;
        }
        return rmdir(path) == 0;
#endif
    }
    return remove(path) == 0;
}

bool iron_fs_remove_dir_all(IronStr path) {
    char* p = dup_str(path);
    bool ok = iron_fs_remove_tree(p);
    iron_free(p);
    return ok;
}

bool iron_fs_rename(IronStr from, IronStr to) {
    char* a = dup_str(from);
    char* b = dup_str(to);
#if defined(_WIN32)
    bool ok = MoveFileExA(a, b, MOVEFILE_REPLACE_EXISTING) != 0;
#else
    bool ok = rename(a, b) == 0;
#endif
    iron_free(a);
    iron_free(b);
    return ok;
}

bool iron_fs_copy(IronStr from, IronStr to) {
    char* a = dup_str(from);
    char* b = dup_str(to);
    FILE* in = fopen(a, "rb");
    if (in == NULL) {
        iron_free(a);
        iron_free(b);
        return false;
    }
    FILE* out = fopen(b, "wb");
    iron_free(a);
    iron_free(b);
    if (out == NULL) {
        fclose(in);
        return false;
    }
    char buf[8192];
    size_t n;
    bool ok = true;
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) {
            ok = false;
            break;
        }
    }
    if (ferror(in)) {
        ok = false;
    }
    if (fclose(in) != 0) {
        ok = false;
    }
    if (fclose(out) != 0) {
        ok = false;
    }
    return ok;
}

bool iron_fs_read_dir(IronStr path, IronString* out) {
    char* p = dup_str(path);
#if defined(_WIN32)
    size_t plen = strlen(p);
    char* pattern = (char*)iron_alloc(plen + 3);
    memcpy(pattern, p, plen);
    if (plen > 0 && (p[plen - 1] == '\\' || p[plen - 1] == '/')) {
        pattern[plen] = '*';
        pattern[plen + 1] = '\0';
    } else {
        pattern[plen] = '\\';
        pattern[plen + 1] = '*';
        pattern[plen + 2] = '\0';
    }
    iron_free(p);
    WIN32_FIND_DATAA data;
    HANDLE h = FindFirstFileA(pattern, &data);
    iron_free(pattern);
    if (h == INVALID_HANDLE_VALUE) {
        return false;
    }
    do {
        if (strcmp(data.cFileName, ".") == 0 ||
            strcmp(data.cFileName, "..") == 0) {
            continue;
        }
        iron_string_append_str(out, iron_str_cstr(data.cFileName));
        iron_string_append_char(out, 0);
    } while (FindNextFileA(h, &data));
    FindClose(h);
    return true;
#else
    DIR* d = opendir(p);
    iron_free(p);
    if (d == NULL) {
        return false;
    }
    struct dirent* ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) {
            continue;
        }
        iron_string_append_str(out, iron_str_cstr(ent->d_name));
        iron_string_append_char(out, 0);
    }
    closedir(d);
    return true;
#endif
}

void* iron_fs_stream_open(IronStr path, int32_t mode) {
    char* p = dup_str(path);
    FILE* f = NULL;
    if (mode == 0) {
        f = fopen(p, "rb");
    } else if (mode == 1) {
        f = fopen(p, "wb");
    } else if (mode == 2) {
        f = fopen(p, "ab");
    } else if (mode == 3) {
        f = fopen(p, "r+b");
        if (f == NULL) {
            f = fopen(p, "w+b");
        }
    }
    iron_free(p);
    return (void*)f;
}

bool iron_fs_stream_write(void* handle, IronStr contents) {
    if (handle == NULL) {
        return false;
    }
    FILE* f = (FILE*)handle;
    if (contents.len > 0 &&
        fwrite(contents.data, 1, contents.len, f) != contents.len) {
        return false;
    }
    return true;
}

bool iron_fs_stream_flush(void* handle) {
    if (handle == NULL) {
        return false;
    }
    return fflush((FILE*)handle) == 0;
}

bool iron_fs_stream_read_to_string(void* handle, IronString* out) {
    if (handle == NULL) {
        return false;
    }
    FILE* f = (FILE*)handle;
    char buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        iron_string_append_str(out, iron_str(buf, n));
    }
    return ferror(f) == 0;
}

int32_t iron_fs_stream_read_line(void* handle, IronString* out) {
    if (handle == NULL) {
        return -1;
    }
    FILE* f = (FILE*)handle;
    int c = 0;
    bool any = false;
    while ((c = fgetc(f)) != EOF) {
        any = true;
        if (c == '\n') {
            break;
        }
        if (c == '\r') {
            continue;
        }
        iron_string_append_char(out, (uint32_t)(unsigned char)c);
    }
    if (ferror(f)) {
        return -1;
    }
    if (!any) {
        return 0;
    }
    return 1;
}

bool iron_fs_stream_close(void* handle) {
    if (handle == NULL) {
        return false;
    }
    return fclose((FILE*)handle) == 0;
}

bool iron_fs_stream_seek(void* handle, int64_t offset, int32_t whence) {
    if (handle == NULL) {
        return false;
    }
    int origin = SEEK_SET;
    if (whence == 1) {
        origin = SEEK_CUR;
    } else if (whence == 2) {
        origin = SEEK_END;
    }
    return fseek((FILE*)handle, (long)offset, origin) == 0;
}

int64_t iron_fs_stream_tell(void* handle) {
    if (handle == NULL) {
        return -1;
    }
    long pos = ftell((FILE*)handle);
    return pos < 0 ? -1 : (int64_t)pos;
}

bool iron_str_parse_f64(IronStr s, double* out) {
    char* p = (char*)iron_alloc(s.len + 1);
    if (s.len > 0 && s.data != NULL) {
        memcpy(p, s.data, s.len);
    }
    p[s.len] = '\0';
    char* end = NULL;
    errno = 0;
    double v = strtod(p, &end);
    bool ok = end != NULL && end != p && *end == '\0' && errno != ERANGE &&
              v == v && v <= DBL_MAX && v >= -DBL_MAX;
    iron_free(p);
    if (ok) {
        *out = v;
    }
    return ok;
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
