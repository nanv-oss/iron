#ifndef IRONRT_H
#define IRONRT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* A borrowed UTF-8 string slice. */
typedef struct IronStr {
    const char* data;
    size_t len;
} IronStr;

/* An owned, growable UTF-8 string. */
typedef struct IronString {
    char* data;
    size_t len;
    size_t cap;
} IronString;

/* A dynamically typed value (`any`). */
typedef enum IronAnyTag {
    IRON_ANY_NULL = 0,
    IRON_ANY_INT,
    IRON_ANY_FLOAT,
    IRON_ANY_BOOL,
    IRON_ANY_CHAR,
    IRON_ANY_STR,
    IRON_ANY_STRING
} IronAnyTag;

typedef struct IronAny {
    IronAnyTag tag;
    union {
        int64_t int_value;
        double float_value;
        bool bool_value;
        uint32_t char_value;
        IronStr str_value;
        IronString string_value;
    } data;
} IronAny;

IronAny iron_any_null(void);
IronAny iron_any_from_i64(int64_t v);
IronAny iron_any_from_f64(double v);
IronAny iron_any_from_bool(bool v);
IronAny iron_any_from_char(uint32_t v);
IronAny iron_any_from_str(IronStr v);
IronAny iron_any_from_string(IronString v);
void iron_any_drop(IronAny* v);

IronStr iron_str(const char* data, size_t len);
IronStr iron_str_cstr(const char* data);
size_t iron_str_len(IronStr s);

IronString iron_string_new(void);
IronString iron_string_with_capacity(size_t cap);
IronString iron_string_from_str(IronStr s);
IronString iron_string_from_cstr(const char* s);
void iron_string_reserve(IronString* s, size_t additional);
void iron_string_append_str(IronString* s, IronStr v);
void iron_string_append_cstr(IronString* s, const char* v);
void iron_string_append_char(IronString* s, uint32_t c);
void iron_string_append_string(IronString* s, const IronString* v);
void iron_string_append_i64(IronString* s, int64_t v);
void iron_string_append_u64(IronString* s, uint64_t v);
void iron_string_append_f64(IronString* s, double v);
void iron_string_append_json_f64(IronString* s, double v);
void iron_string_append_bool(IronString* s, bool v);
void iron_string_append_debug_str(IronString* s, IronStr v);
void iron_string_append_debug_string(IronString* s, const IronString* v);
void iron_string_append_debug_char(IronString* s, uint32_t c);
void iron_string_append_any_debug(IronString* s, IronAny v);
void iron_string_push_char(IronString* s, uint32_t c);
void iron_string_clear(IronString* s);
bool iron_str_starts_with(IronStr s, IronStr prefix);
bool iron_str_ends_with(IronStr s, IronStr suffix);
bool iron_str_contains(IronStr s, IronStr needle);
int64_t iron_str_find(IronStr s, IronStr needle);
int64_t iron_str_rfind(IronStr s, IronStr needle);
IronStr iron_str_trim(IronStr s);
IronStr iron_str_trim_start(IronStr s);
IronStr iron_str_trim_end(IronStr s);
IronStr iron_str_slice(IronStr s, size_t start, size_t end);
IronString iron_str_substring(IronStr s, size_t start, size_t end);
IronString iron_string_replace(IronStr s, IronStr from, IronStr to);
IronString iron_string_repeat(IronStr s, size_t count);
IronString iron_string_reverse(IronStr s);
size_t iron_str_char_len(IronStr s);
int64_t iron_str_char_at(IronStr s, size_t index);
uint8_t iron_str_byte_at(IronStr s, size_t index);
IronString iron_string_uppercase(IronStr s);
IronString iron_string_lowercase(IronStr s);
IronStr iron_string_as_str(IronString s);
bool iron_str_eq(IronStr a, IronStr b);
bool iron_string_eq(IronString a, IronString b);
bool iron_string_eq_str(IronString a, IronStr b);
void iron_string_free(IronString* s);

void iron_print_str(IronStr s);
void iron_println_str(IronStr s);
void iron_eprint_str(IronStr s);
void iron_eprintln_str(IronStr s);

void* iron_alloc(size_t size);
void* iron_realloc(void* ptr, size_t size);
void iron_free(void* ptr);

/* Platform and standard-library support. */
void iron_set_args(int argc, char** argv);
size_t iron_env_args_count(void);
bool iron_env_arg(size_t index, IronString* out);
bool iron_env_var(IronStr name, IronString* out);
bool iron_read_line(IronString* out);
bool iron_fs_read_to_string(IronStr path, IronString* out);
bool iron_fs_write_string(IronStr path, IronStr contents);
bool iron_fs_append_string(IronStr path, IronStr contents);
bool iron_fs_exists(IronStr path);
bool iron_fs_is_file(IronStr path);
bool iron_fs_is_dir(IronStr path);
bool iron_fs_create_dir(IronStr path);
bool iron_fs_create_dir_all(IronStr path);
bool iron_fs_remove_file(IronStr path);
bool iron_fs_remove_dir(IronStr path);
bool iron_fs_remove_dir_all(IronStr path);
bool iron_fs_rename(IronStr from, IronStr to);
bool iron_fs_copy(IronStr from, IronStr to);
bool iron_fs_read_dir(IronStr path, IronString* out);
void* iron_fs_stream_open(IronStr path, int32_t mode);
bool iron_fs_stream_write(void* handle, IronStr contents);
bool iron_fs_stream_flush(void* handle);
bool iron_fs_stream_read_to_string(void* handle, IronString* out);
int32_t iron_fs_stream_read_line(void* handle, IronString* out);
bool iron_fs_stream_close(void* handle);
bool iron_fs_stream_seek(void* handle, int64_t offset, int32_t whence);
int64_t iron_fs_stream_tell(void* handle);
bool iron_str_parse_f64(IronStr s, double* out);

/* Marshaling helpers: owned C strings and UTF-8 <-> UTF-16 conversion. */
char* iron_marshal_cstr_from_str(IronStr s);
void iron_marshal_cstr_free(char* ptr);
bool iron_marshal_string_from_cstr(const char* ptr, IronString* out);
IronStr iron_marshal_str_from_cstr(const char* ptr);
typedef struct IronVecRaw {
    void* data;
    size_t len;
    size_t cap;
} IronVecRaw;
typedef struct IronSliceRaw {
    const void* data;
    size_t len;
} IronSliceRaw;
void iron_marshal_utf8_to_utf16(IronStr s, IronVecRaw* out);
bool iron_marshal_utf16_to_utf8(IronSliceRaw units, IronString* out);
int64_t iron_time_millis(void);
void iron_time_sleep_millis(uint64_t ms);
void iron_process_exit(int32_t code);
size_t iron_thread_spawn(void (*f)(void));
void iron_thread_join(size_t handle);

/* Grow a dynamic array so it can hold at least `min_cap` elements. */
void iron_vec_reserve(void** data, size_t* cap, size_t elem_size, size_t min_cap);

#if defined(_MSC_VER)
#define IRON_NORETURN __declspec(noreturn)
#else
#define IRON_NORETURN _Noreturn
#endif

IRON_NORETURN void iron_panic(IronStr message);

#ifdef __cplusplus
}
#endif

#endif /* IRONRT_H */
