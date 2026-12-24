/* String and formatting support. */

#include "ironrt.h"

#include <stdio.h>
#include <string.h>

#include <ctype.h>

IronStr iron_str(const char* data, size_t len) {
    IronStr s;
    s.data = data;
    s.len = len;
    return s;
}

IronStr iron_str_cstr(const char* data) {
    return iron_str(data, strlen(data));
}

size_t iron_str_len(IronStr s) {
    return s.len;
}

IronString iron_string_new(void) {
    IronString s;
    s.data = NULL;
    s.len = 0;
    s.cap = 0;
    return s;
}

IronString iron_string_with_capacity(size_t cap) {
    IronString s = iron_string_new();
    if (cap > 0) {
        s.data = (char*)iron_alloc(cap);
        s.cap = cap;
    }
    return s;
}

IronString iron_string_from_str(IronStr v) {
    IronString s = iron_string_with_capacity(v.len + 1);
    if (v.len > 0) {
        memcpy(s.data, v.data, v.len);
    }
    s.len = v.len;
    s.data[s.len] = '\0';
    return s;
}

IronString iron_string_from_cstr(const char* v) {
    return iron_string_from_str(iron_str_cstr(v));
}

void iron_string_reserve(IronString* s, size_t additional) {
    size_t needed = s->len + additional + 1;
    if (needed <= s->cap) {
        return;
    }
    size_t new_cap = s->cap == 0 ? 16 : s->cap;
    while (new_cap < needed) {
        new_cap *= 2;
    }
    s->data = (char*)iron_realloc(s->data, new_cap);
    s->cap = new_cap;
}

void iron_string_append_str(IronString* s, IronStr v) {
    if (v.len == 0) {
        return;
    }
    iron_string_reserve(s, v.len);
    memcpy(s->data + s->len, v.data, v.len);
    s->len += v.len;
    s->data[s->len] = '\0';
}

void iron_string_append_cstr(IronString* s, const char* v) {
    iron_string_append_str(s, iron_str_cstr(v));
}

void iron_string_append_string(IronString* s, const IronString* v) {
    iron_string_append_str(s, iron_str(v->data, v->len));
}

static void iron_string_append_utf8(IronString* s, uint32_t cp) {
    char buf[4];
    size_t n = 0;
    if (cp <= 0x7F) {
        buf[n++] = (char)cp;
    } else if (cp <= 0x7FF) {
        buf[n++] = (char)(0xC0 | (cp >> 6));
        buf[n++] = (char)(0x80 | (cp & 0x3F));
    } else if (cp <= 0xFFFF) {
        buf[n++] = (char)(0xE0 | (cp >> 12));
        buf[n++] = (char)(0x80 | ((cp >> 6) & 0x3F));
        buf[n++] = (char)(0x80 | (cp & 0x3F));
    } else {
        buf[n++] = (char)(0xF0 | (cp >> 18));
        buf[n++] = (char)(0x80 | ((cp >> 12) & 0x3F));
        buf[n++] = (char)(0x80 | ((cp >> 6) & 0x3F));
        buf[n++] = (char)(0x80 | (cp & 0x3F));
    }
    iron_string_append_str(s, iron_str(buf, n));
}

void iron_string_append_char(IronString* s, uint32_t c) {
    iron_string_append_utf8(s, c);
}

void iron_string_append_i64(IronString* s, int64_t v) {
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%lld", (long long)v);
    iron_string_append_str(s, iron_str(buf, (size_t)n));
}

void iron_string_append_u64(IronString* s, uint64_t v) {
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%llu", (unsigned long long)v);
    iron_string_append_str(s, iron_str(buf, (size_t)n));
}

void iron_string_append_f64(IronString* s, double v) {
    char buf[64];
    int n = snprintf(buf, sizeof(buf), "%g", v);
    iron_string_append_str(s, iron_str(buf, (size_t)n));
}

void iron_string_append_bool(IronString* s, bool v) {
    if (v) {
        iron_string_append_cstr(s, "true");
    } else {
        iron_string_append_cstr(s, "false");
    }
}

static void iron_string_append_escaped_char(IronString* s, uint32_t c, char quote) {
    if (c == (uint32_t)quote || c == '\\') {
        char buf[2];
        buf[0] = '\\';
        buf[1] = (char)c;
        iron_string_append_str(s, iron_str(buf, 2));
    } else if (c == '\n') {
        iron_string_append_cstr(s, "\\n");
    } else if (c == '\r') {
        iron_string_append_cstr(s, "\\r");
    } else if (c == '\t') {
        iron_string_append_cstr(s, "\\t");
    } else if (c < 0x20) {
        char buf[8];
        int n = snprintf(buf, sizeof(buf), "\\u{%x}", c);
        iron_string_append_str(s, iron_str(buf, (size_t)n));
    } else {
        iron_string_append_char(s, c);
    }
}

void iron_string_append_debug_str(IronString* s, IronStr v) {
    iron_string_append_char(s, '"');
    size_t i = 0;
    while (i < v.len) {
        unsigned char b = (unsigned char)v.data[i];
        if (b < 0x80) {
            iron_string_append_escaped_char(s, b, '"');
            i += 1;
        } else {
            /* Copy UTF-8 sequences through unchanged. */
            size_t n = 1;
            if ((b & 0xE0) == 0xC0) {
                n = 2;
            } else if ((b & 0xF0) == 0xE0) {
                n = 3;
            } else if ((b & 0xF8) == 0xF0) {
                n = 4;
            }
            if (i + n > v.len) {
                n = v.len - i;
            }
            iron_string_append_str(s, iron_str(v.data + i, n));
            i += n;
        }
    }
    iron_string_append_char(s, '"');
}

void iron_string_append_debug_string(IronString* s, const IronString* v) {
    iron_string_append_debug_str(s, iron_str(v->data, v->len));
}

void iron_string_append_debug_char(IronString* s, uint32_t c) {
    iron_string_append_char(s, '\'');
    iron_string_append_escaped_char(s, c, '\'');
    iron_string_append_char(s, '\'');
}

void iron_string_push_char(IronString* s, uint32_t c) {
    iron_string_append_utf8(s, c);
}

void iron_string_clear(IronString* s) {
    s->len = 0;
    if (s->data != NULL) {
        s->data[0] = '\0';
    }
}

bool iron_str_starts_with(IronStr s, IronStr prefix) {
    return s.len >= prefix.len &&
           (prefix.len == 0 || memcmp(s.data, prefix.data, prefix.len) == 0);
}

bool iron_str_ends_with(IronStr s, IronStr suffix) {
    return s.len >= suffix.len &&
           (suffix.len == 0 ||
            memcmp(s.data + s.len - suffix.len, suffix.data, suffix.len) == 0);
}

bool iron_str_contains(IronStr s, IronStr needle) {
    if (needle.len == 0) {
        return true;
    }
    if (needle.len > s.len) {
        return false;
    }
    for (size_t i = 0; i + needle.len <= s.len; i++) {
        if (memcmp(s.data + i, needle.data, needle.len) == 0) {
            return true;
        }
    }
    return false;
}

IronStr iron_str_trim(IronStr s) {
    size_t start = 0;
    size_t end = s.len;
    while (start < end && isspace((unsigned char)s.data[start])) {
        start++;
    }
    while (end > start && isspace((unsigned char)s.data[end - 1])) {
        end--;
    }
    return iron_str(s.data + start, end - start);
}

IronString iron_string_uppercase(IronStr s) {
    IronString out = iron_string_from_str(s);
    for (size_t i = 0; i < out.len; i++) {
        if (out.data[i] >= 'a' && out.data[i] <= 'z') {
            out.data[i] = (char)(out.data[i] - 'a' + 'A');
        }
    }
    return out;
}

IronString iron_string_lowercase(IronStr s) {
    IronString out = iron_string_from_str(s);
    for (size_t i = 0; i < out.len; i++) {
        if (out.data[i] >= 'A' && out.data[i] <= 'Z') {
            out.data[i] = (char)(out.data[i] - 'A' + 'a');
        }
    }
    return out;
}

IronStr iron_string_as_str(IronString s) {
    return iron_str(s.data == NULL ? "" : s.data, s.len);
}

bool iron_str_eq(IronStr a, IronStr b) {
    return a.len == b.len && (a.len == 0 || memcmp(a.data, b.data, a.len) == 0);
}

bool iron_string_eq(IronString a, IronString b) {
    return iron_str_eq(iron_string_as_str(a), iron_string_as_str(b));
}

bool iron_string_eq_str(IronString a, IronStr b) {
    return iron_str_eq(iron_string_as_str(a), b);
}

void iron_string_free(IronString* s) {
    if (s->data != NULL) {
        iron_free(s->data);
    }
    s->data = NULL;
    s->len = 0;
    s->cap = 0;
}
