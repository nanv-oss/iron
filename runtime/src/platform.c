/* Platform services used by the Iron standard library. */

#if !defined(_WIN32)
#ifndef _XOPEN_SOURCE
#define _XOPEN_SOURCE 700
#endif
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <errno.h>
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
#include <sys/wait.h>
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

void* iron_env_arg_ptr(size_t index) {
    if (g_argv == NULL || index >= (size_t)g_argc) {
        return NULL;
    }
    return (void*)g_argv[index];
}

static char* dup_str(IronStr s) {
    char* out = (char*)iron_alloc(s.len + 1);
    if (s.len > 0) {
        memcpy(out, s.data, s.len);
    }
    out[s.len] = '\0';
    return out;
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

static bool iron_fs_path_exists_c(const char* p) {
#if defined(_WIN32)
    return _access(p, 0) == 0;
#else
    return access(p, F_OK) == 0;
#endif
}

#if defined(_WIN32)
static int64_t iron_filetime_to_unix_millis(FILETIME ft) {
    ULARGE_INTEGER t;
    t.LowPart = ft.dwLowDateTime;
    t.HighPart = ft.dwHighDateTime;
    return (int64_t)(t.QuadPart / 10000ULL) - 11644473600000LL;
}
#endif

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

static int iron_fs_name_cmp(const void* a, const void* b) {
    const char* const* sa = (const char* const*)a;
    const char* const* sb = (const char* const*)b;
    return strcmp(*sa, *sb);
}

static void iron_fs_names_push(char*** names, size_t* len, size_t* cap, const char* name) {
    if (*len == *cap) {
        size_t next = *cap == 0 ? 16 : *cap * 2;
        char** grown = (char**)iron_realloc(*names, next * sizeof(char*));
        *names = grown;
        *cap = next;
    }
    size_t n = strlen(name);
    char* copy = (char*)iron_alloc(n + 1);
    memcpy(copy, name, n + 1);
    (*names)[(*len)++] = copy;
}

bool iron_fs_read_dir(IronStr path, IronString* out) {
    char* p = dup_str(path);
    char** names = NULL;
    size_t count = 0;
    size_t cap = 0;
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
        iron_fs_names_push(&names, &count, &cap, data.cFileName);
    } while (FindNextFileA(h, &data));
    FindClose(h);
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
        iron_fs_names_push(&names, &count, &cap, ent->d_name);
    }
    closedir(d);
#endif
    if (count > 1) {
        qsort(names, count, sizeof(char*), iron_fs_name_cmp);
    }
    for (size_t i = 0; i < count; i++) {
        iron_string_append_cstr(out, names[i]);
        iron_string_append_char(out, 0);
        iron_free(names[i]);
    }
    iron_free(names);
    return true;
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

/* Bit flags for iron_fs_stream_open_options. */
#define IRON_OPEN_READ 1
#define IRON_OPEN_WRITE 2
#define IRON_OPEN_APPEND 4
#define IRON_OPEN_CREATE 8
#define IRON_OPEN_CREATE_NEW 16
#define IRON_OPEN_TRUNCATE 32

void* iron_fs_stream_open_options(IronStr path, int32_t flags) {
    char* p = dup_str(path);
    bool read = (flags & IRON_OPEN_READ) != 0;
    bool write = (flags & IRON_OPEN_WRITE) != 0;
    bool append = (flags & IRON_OPEN_APPEND) != 0;
    bool create = (flags & IRON_OPEN_CREATE) != 0;
    bool create_new = (flags & IRON_OPEN_CREATE_NEW) != 0;
    bool truncate = (flags & IRON_OPEN_TRUNCATE) != 0;
    if ((!read && !write && !append) || (truncate && !write && !append)) {
        iron_free(p);
        return NULL;
    }
    bool exists = iron_fs_path_exists_c(p);
    if (create_new) {
        if (exists || (!write && !append)) {
            iron_free(p);
            return NULL;
        }
        create = true;
        truncate = true;
    }
    if (!create && !exists) {
        iron_free(p);
        return NULL;
    }
    FILE* f = NULL;
    if (append) {
        f = fopen(p, read ? "a+b" : "ab");
    } else if (write) {
        if (truncate) {
            f = fopen(p, read ? "w+b" : "wb");
        } else if (exists) {
            f = fopen(p, "r+b");
        } else {
            f = fopen(p, read ? "w+b" : "wb");
        }
    } else {
        if (create && !exists) {
            FILE* empty = fopen(p, "wb");
            if (empty == NULL) {
                iron_free(p);
                return NULL;
            }
            fclose(empty);
        }
        f = fopen(p, "rb");
    }
    iron_free(p);
    return (void*)f;
}

bool iron_fs_stream_write_byte(void* handle, int32_t byte) {
    if (handle == NULL) {
        return false;
    }
    return fputc((unsigned char)(byte & 0xFF), (FILE*)handle) != EOF;
}

int32_t iron_fs_stream_read_byte(void* handle) {
    if (handle == NULL) {
        return -1;
    }
    int c = fgetc((FILE*)handle);
    return c == EOF ? -1 : (int32_t)(unsigned char)c;
}

int64_t iron_fs_file_size(IronStr path) {
    char* p = dup_str(path);
    int64_t result = -1;
#if defined(_WIN32)
    WIN32_FILE_ATTRIBUTE_DATA data;
    if (GetFileAttributesExA(p, GetFileExInfoStandard, &data)) {
        ULARGE_INTEGER size;
        size.LowPart = data.nFileSizeLow;
        size.HighPart = data.nFileSizeHigh;
        result = (int64_t)size.QuadPart;
    }
#else
    struct stat st;
    if (stat(p, &st) == 0) {
        result = (int64_t)st.st_size;
    }
#endif
    iron_free(p);
    return result;
}

int64_t iron_fs_modified_millis(IronStr path) {
    char* p = dup_str(path);
    int64_t result = -1;
#if defined(_WIN32)
    WIN32_FILE_ATTRIBUTE_DATA data;
    if (GetFileAttributesExA(p, GetFileExInfoStandard, &data)) {
        result = iron_filetime_to_unix_millis(data.ftLastWriteTime);
    }
#else
    struct stat st;
    if (stat(p, &st) == 0) {
#if defined(__APPLE__)
        result = (int64_t)st.st_mtimespec.tv_sec * 1000 +
                 (int64_t)(st.st_mtimespec.tv_nsec / 1000000);
#else
        result = (int64_t)st.st_mtim.tv_sec * 1000 +
                 (int64_t)(st.st_mtim.tv_nsec / 1000000);
#endif
    }
#endif
    iron_free(p);
    return result;
}

bool iron_fs_is_symlink(IronStr path) {
    char* p = dup_str(path);
    bool result = false;
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    result = attr != INVALID_FILE_ATTRIBUTES &&
             (attr & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
#else
    struct stat st;
    result = lstat(p, &st) == 0 && S_ISLNK(st.st_mode);
#endif
    iron_free(p);
    return result;
}

bool iron_fs_is_readonly(IronStr path) {
    char* p = dup_str(path);
    bool result = false;
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    result = attr != INVALID_FILE_ATTRIBUTES &&
             (attr & FILE_ATTRIBUTE_READONLY) != 0;
#else
    struct stat st;
    if (stat(p, &st) == 0) {
        result = (st.st_mode & (S_IWUSR | S_IWGRP | S_IWOTH)) == 0;
    }
#endif
    iron_free(p);
    return result;
}

bool iron_fs_set_readonly(IronStr path, bool readonly) {
    char* p = dup_str(path);
    bool ok = false;
#if defined(_WIN32)
    DWORD attr = GetFileAttributesA(p);
    if (attr != INVALID_FILE_ATTRIBUTES) {
        if (readonly) {
            attr |= FILE_ATTRIBUTE_READONLY;
        } else {
            attr &= ~(DWORD)FILE_ATTRIBUTE_READONLY;
        }
        ok = SetFileAttributesA(p, attr) != 0;
    }
#else
    struct stat st;
    if (stat(p, &st) == 0) {
        mode_t mode = st.st_mode;
        if (readonly) {
            mode &= (mode_t)~(S_IWUSR | S_IWGRP | S_IWOTH);
        } else {
            mode |= (mode_t)S_IWUSR;
        }
        ok = chmod(p, mode) == 0;
    }
#endif
    iron_free(p);
    return ok;
}

bool iron_fs_canonicalize(IronStr path, IronString* out) {
    char* p = dup_str(path);
    if (!iron_fs_path_exists_c(p)) {
        iron_free(p);
        return false;
    }
    char* resolved = NULL;
#if defined(_WIN32)
    resolved = _fullpath(NULL, p, 0);
#else
    resolved = realpath(p, NULL);
#endif
    iron_free(p);
    if (resolved == NULL) {
        return false;
    }
    iron_string_append_cstr(out, resolved);
    free(resolved);
    return true;
}

bool iron_fs_current_dir(IronString* out) {
    size_t cap = 256;
    char* buf = (char*)iron_alloc(cap);
    for (;;) {
#if defined(_WIN32)
        char* ok = _getcwd(buf, (int)cap);
#else
        char* ok = getcwd(buf, cap);
#endif
        if (ok != NULL) {
            iron_string_append_cstr(out, buf);
            iron_free(buf);
            return true;
        }
        if (errno != ERANGE || cap >= 65536) {
            iron_free(buf);
            return false;
        }
        iron_free(buf);
        cap *= 2;
        buf = (char*)iron_alloc(cap);
    }
}

bool iron_fs_set_current_dir(IronStr path) {
    char* p = dup_str(path);
#if defined(_WIN32)
    bool ok = _chdir(p) == 0;
#else
    bool ok = chdir(p) == 0;
#endif
    iron_free(p);
    return ok;
}

bool iron_fs_temp_dir(IronString* out) {
#if defined(_WIN32)
    char buf[1024];
    DWORD n = GetTempPathA((DWORD)sizeof(buf), buf);
    if (n == 0 || n >= (DWORD)sizeof(buf)) {
        return false;
    }
    iron_string_append_str(out, iron_str(buf, (size_t)n));
    return true;
#else
    const char* tmp = getenv("TMPDIR");
    if (tmp == NULL || tmp[0] == '\0') {
        tmp = "/tmp";
    }
    iron_string_append_cstr(out, tmp);
    return true;
#endif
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
    if (out == NULL) {
        fclose(in);
        iron_free(a);
        iron_free(b);
        return false;
    }
    char buf[8192];
    bool ok = true;
    size_t n;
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
    if (!ok) {
        remove(b);
    }
    iron_free(a);
    iron_free(b);
    return ok;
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

static char* iron_plain_copy(const char* text) {
    size_t len = strlen(text);
    char* out = (char*)malloc(len + 1);
    if (out == NULL) {
        return NULL;
    }
    memcpy(out, text, len + 1);
    return out;
}

static char** iron_process_argv(const char* program, const char* joined, int* out_argc) {
    size_t count = 1;
    if (joined != NULL && joined[0] != '\0') {
        count++;
        const char* p = joined;
        while (*p != '\0') {
            if (*p == '\x1f') {
                count++;
            }
            p++;
        }
    }
    char** argv = (char**)malloc((count + 1) * sizeof(char*));
    if (argv == NULL) {
        return NULL;
    }
    argv[0] = iron_plain_copy(program);
    size_t index = 1;
    if (joined != NULL && joined[0] != '\0') {
        const char* start = joined;
        const char* p = joined;
        while (true) {
            if (*p == '\x1f' || *p == '\0') {
                size_t len = (size_t)(p - start);
                char* item = (char*)malloc(len + 1);
                if (item == NULL) {
                    break;
                }
                memcpy(item, start, len);
                item[len] = '\0';
                argv[index++] = item;
                if (*p == '\0') {
                    break;
                }
                start = p + 1;
            }
            p++;
        }
    }
    argv[index] = NULL;
    if (out_argc != NULL) {
        *out_argc = (int)index;
    }
    return argv;
}

static void iron_process_free_argv(char** argv, int argc) {
    if (argv == NULL) {
        return;
    }
    for (int i = 0; i < argc; i++) {
        free(argv[i]);
    }
    free(argv);
}

#if defined(_WIN32)
static void iron_cmd_append(char** buf, size_t* len, size_t* cap, char ch) {
    if (*len + 2 > *cap) {
        size_t next = *cap == 0 ? 64 : *cap * 2;
        while (*len + 2 > next) {
            next *= 2;
        }
        char* grown = (char*)realloc(*buf, next);
        if (grown == NULL) {
            return;
        }
        *buf = grown;
        *cap = next;
    }
    (*buf)[(*len)++] = ch;
    (*buf)[*len] = '\0';
}

static void iron_cmd_append_text(char** buf, size_t* len, size_t* cap, const char* text) {
    while (*text != '\0') {
        iron_cmd_append(buf, len, cap, *text);
        text++;
    }
}

static void iron_cmd_append_arg(char** buf, size_t* len, size_t* cap, const char* arg) {
    bool needs_quotes = *arg == '\0';
    for (const char* p = arg; *p != '\0'; p++) {
        if (*p == ' ' || *p == '\t' || *p == '"') {
            needs_quotes = true;
            break;
        }
    }
    if (!needs_quotes) {
        iron_cmd_append_text(buf, len, cap, arg);
        return;
    }
    iron_cmd_append(buf, len, cap, '"');
    const char* p = arg;
    while (*p != '\0') {
        size_t backslashes = 0;
        while (*p == '\\') {
            backslashes++;
            p++;
        }
        if (*p == '"') {
            for (size_t i = 0; i < backslashes * 2 + 1; i++) {
                iron_cmd_append(buf, len, cap, '\\');
            }
            iron_cmd_append(buf, len, cap, '"');
            p++;
        } else if (*p == '\0') {
            for (size_t i = 0; i < backslashes * 2; i++) {
                iron_cmd_append(buf, len, cap, '\\');
            }
        } else {
            for (size_t i = 0; i < backslashes; i++) {
                iron_cmd_append(buf, len, cap, '\\');
            }
            iron_cmd_append(buf, len, cap, *p);
            p++;
        }
    }
    iron_cmd_append(buf, len, cap, '"');
}
#endif

int iron_process_run(void* program_ptr, void* args_ptr, void* cwd_ptr) {
    const char* program = (const char*)program_ptr;
    const char* args = (const char*)args_ptr;
    const char* cwd = (const char*)cwd_ptr;
    if (program == NULL || program[0] == '\0') {
        return -1;
    }
    fflush(NULL);
    int argc = 0;
    char** argv = iron_process_argv(program, args, &argc);
    if (argv == NULL) {
        return -1;
    }
#if defined(_WIN32)
    char* command_line = NULL;
    size_t cmd_len = 0;
    size_t cmd_cap = 0;
    for (int i = 0; i < argc; i++) {
        if (i > 0) {
            iron_cmd_append(&command_line, &cmd_len, &cmd_cap, ' ');
        }
        iron_cmd_append_arg(&command_line, &cmd_len, &cmd_cap, argv[i]);
    }
    if (command_line == NULL) {
        command_line = iron_plain_copy("");
    }
    const char* work_dir = (cwd != NULL && cwd[0] != '\0') ? cwd : NULL;
    STARTUPINFOA startup;
    PROCESS_INFORMATION process;
    ZeroMemory(&startup, sizeof(startup));
    ZeroMemory(&process, sizeof(process));
    startup.cb = sizeof(startup);
    BOOL ok = CreateProcessA(
        NULL,
        command_line,
        NULL,
        NULL,
        FALSE,
        0,
        NULL,
        work_dir,
        &startup,
        &process
    );
    free(command_line);
    if (!ok) {
        iron_process_free_argv(argv, argc);
        return -1;
    }
    WaitForSingleObject(process.hProcess, INFINITE);
    DWORD exit_code = 1;
    GetExitCodeProcess(process.hProcess, &exit_code);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    iron_process_free_argv(argv, argc);
    return (int)exit_code;
#else
    const char* work_dir = (cwd != NULL && cwd[0] != '\0') ? cwd : NULL;
    pid_t pid = fork();
    if (pid < 0) {
        iron_process_free_argv(argv, argc);
        return -1;
    }
    if (pid == 0) {
        if (work_dir != NULL && chdir(work_dir) != 0) {
            _exit(127);
        }
        execvp(argv[0], argv);
        _exit(127);
    }
    int status = 0;
    while (waitpid(pid, &status, 0) < 0) {
        if (errno != EINTR) {
            iron_process_free_argv(argv, argc);
            return -1;
        }
    }
    iron_process_free_argv(argv, argc);
    if (WIFEXITED(status)) {
        return WEXITSTATUS(status);
    }
    if (WIFSIGNALED(status)) {
        return 128 + WTERMSIG(status);
    }
    return -1;
#endif
}

#if defined(_WIN32)

typedef struct IronThreadStart {
    IronClosure closure;
} IronThreadStart;

static void iron_closure_call_and_release(IronClosure f) {
    if (f.invoke != NULL) {
        ((void (*)(void*))f.invoke)(f.env);
    }
    if (f.env != NULL && f.drop_env != NULL) {
        f.drop_env(f.env);
    }
}

static DWORD WINAPI iron_thread_entry(LPVOID arg) {
    IronThreadStart start = *(IronThreadStart*)arg;
    iron_free(arg);
    iron_closure_call_and_release(start.closure);
    return 0;
}

size_t iron_thread_spawn(IronClosure f) {
    IronThreadStart* start = (IronThreadStart*)iron_alloc(sizeof(IronThreadStart));
    start->closure = f;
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
    IronClosure closure;
} IronThreadStart;

static void iron_closure_call_and_release(IronClosure f) {
    if (f.invoke != NULL) {
        ((void (*)(void*))f.invoke)(f.env);
    }
    if (f.env != NULL && f.drop_env != NULL) {
        f.drop_env(f.env);
    }
}

static void* iron_thread_entry(void* arg) {
    IronThreadStart start = *(IronThreadStart*)arg;
    iron_free(arg);
    iron_closure_call_and_release(start.closure);
    return NULL;
}

size_t iron_thread_spawn(IronClosure f) {
    IronThreadStart* start = (IronThreadStart*)iron_alloc(sizeof(IronThreadStart));
    start->closure = f;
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
