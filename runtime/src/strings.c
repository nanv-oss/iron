/* String and formatting support. */

#include "ironrt.h"

#include <stdio.h>
#include <string.h>

#include <ctype.h>
#include <stdlib.h>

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

void iron_string_append_json_f64(IronString* s, double v) {
    char buf[64];
    if (v != v || v > 1.7976931348623157e308 || v < -1.7976931348623157e308) {
        iron_string_append_cstr(s, "null");
        return;
    }
    for (int prec = 15; prec <= 17; prec++) {
        snprintf(buf, sizeof(buf), "%.*g", prec, v);
        char* end = NULL;
        double parsed = strtod(buf, &end);
        if (end != NULL && *end == '\0' && parsed == v) {
            iron_string_append_cstr(s, buf);
            return;
        }
    }
    snprintf(buf, sizeof(buf), "%.17g", v);
    iron_string_append_cstr(s, buf);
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

int64_t iron_str_find(IronStr s, IronStr needle) {
    if (needle.len == 0) {
        return 0;
    }
    if (needle.len > s.len || s.data == NULL) {
        return -1;
    }
    for (size_t i = 0; i + needle.len <= s.len; i++) {
        if (memcmp(s.data + i, needle.data, needle.len) == 0) {
            return (int64_t)i;
        }
    }
    return -1;
}

int64_t iron_str_rfind(IronStr s, IronStr needle) {
    if (needle.len == 0) {
        return (int64_t)s.len;
    }
    if (needle.len > s.len || s.data == NULL) {
        return -1;
    }
    size_t i = s.len - needle.len;
    for (;;) {
        if (memcmp(s.data + i, needle.data, needle.len) == 0) {
            return (int64_t)i;
        }
        if (i == 0) {
            break;
        }
        i--;
    }
    return -1;
}

IronStr iron_str_trim_start(IronStr s) {
    size_t start = 0;
    while (start < s.len && isspace((unsigned char)s.data[start])) {
        start++;
    }
    return iron_str(s.data == NULL ? "" : s.data + start, s.len - start);
}

IronStr iron_str_trim_end(IronStr s) {
    size_t end = s.len;
    while (end > 0 && isspace((unsigned char)s.data[end - 1])) {
        end--;
    }
    return iron_str(s.data == NULL ? "" : s.data, end);
}

IronStr iron_str_slice(IronStr s, size_t start, size_t end) {
    if (s.data == NULL) {
        return iron_str("", 0);
    }
    if (start > s.len) {
        start = s.len;
    }
    if (end > s.len) {
        end = s.len;
    }
    if (end < start) {
        end = start;
    }
    return iron_str(s.data + start, end - start);
}

IronString iron_str_substring(IronStr s, size_t start, size_t end) {
    return iron_string_from_str(iron_str_slice(s, start, end));
}

IronString iron_string_replace(IronStr s, IronStr from, IronStr to) {
    if (from.len == 0 || s.len < from.len || s.data == NULL) {
        return iron_string_from_str(s);
    }
    IronString out = iron_string_new();
    size_t i = 0;
    while (i < s.len) {
        if (i + from.len <= s.len && memcmp(s.data + i, from.data, from.len) == 0) {
            iron_string_append_str(&out, to);
            i += from.len;
        } else {
            size_t next = i + 1;
            while (next + from.len <= s.len &&
                   memcmp(s.data + next, from.data, from.len) != 0) {
                next++;
            }
            iron_string_append_str(&out, iron_str(s.data + i, next - i));
            i = next;
        }
    }
    return out;
}

IronString iron_string_repeat(IronStr s, size_t count) {
    IronString out = iron_string_new();
    if (s.len == 0 || count == 0 || s.data == NULL) {
        return out;
    }
    for (size_t i = 0; i < count; i++) {
        iron_string_append_str(&out, s);
    }
    return out;
}

static size_t iron_utf8_decode(const char* data, size_t len, uint32_t* out) {
    if (len == 0) {
        *out = 0;
        return 0;
    }
    unsigned char b0 = (unsigned char)data[0];
    if (b0 < 0x80) {
        *out = b0;
        return 1;
    }
    uint32_t cp;
    size_t need;
    if ((b0 & 0xE0) == 0xC0) {
        cp = b0 & 0x1F;
        need = 1;
    } else if ((b0 & 0xF0) == 0xE0) {
        cp = b0 & 0x0F;
        need = 2;
    } else if ((b0 & 0xF8) == 0xF0) {
        cp = b0 & 0x07;
        need = 3;
    } else {
        *out = 0xFFFD;
        return 1;
    }
    if (len < need + 1) {
        *out = 0xFFFD;
        return 1;
    }
    for (size_t i = 0; i < need; i++) {
        unsigned char b = (unsigned char)data[1 + i];
        if ((b & 0xC0) != 0x80) {
            *out = 0xFFFD;
            return 1;
        }
        cp = (cp << 6) | (b & 0x3F);
    }
    if ((need == 1 && cp < 0x80) || (need == 2 && cp < 0x800) ||
        (need == 3 && cp < 0x10000) || cp > 0x10FFFF ||
        (cp >= 0xD800 && cp <= 0xDFFF)) {
        *out = 0xFFFD;
        return 1;
    }
    *out = cp;
    return need + 1;
}

size_t iron_str_char_len(IronStr s) {
    size_t count = 0;
    size_t i = 0;
    while (i < s.len) {
        uint32_t cp = 0;
        i += iron_utf8_decode(s.data + i, s.len - i, &cp);
        count++;
    }
    return count;
}

int64_t iron_str_char_at(IronStr s, size_t index) {
    size_t i = 0;
    size_t current = 0;
    while (i < s.len) {
        uint32_t cp = 0;
        i += iron_utf8_decode(s.data + i, s.len - i, &cp);
        if (current == index) {
            return (int64_t)cp;
        }
        current++;
    }
    return -1;
}

uint8_t iron_str_byte_at(IronStr s, size_t index) {
    if (index >= s.len || s.data == NULL) {
        return 0;
    }
    return (uint8_t)s.data[index];
}

IronString iron_string_reverse(IronStr s) {
    if (s.len == 0 || s.data == NULL) {
        return iron_string_new();
    }
    uint32_t* cps = (uint32_t*)iron_alloc(s.len * sizeof(uint32_t));
    size_t count = 0;
    size_t i = 0;
    while (i < s.len) {
        uint32_t cp = 0;
        i += iron_utf8_decode(s.data + i, s.len - i, &cp);
        cps[count++] = cp;
    }
    IronString out = iron_string_with_capacity(s.len);
    while (count > 0) {
        count--;
        iron_string_append_utf8(&out, cps[count]);
    }
    iron_free(cps);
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
