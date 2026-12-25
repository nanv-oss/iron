/* Marshaling helpers: owned C strings and UTF-8 <-> UTF-16 conversion. */

#include "ironrt.h"

#include <string.h>

char* iron_marshal_cstr_from_str(IronStr s) {
    for (size_t i = 0; i < s.len; i++) {
        if (s.data[i] == '\0') {
            return NULL;
        }
    }
    char* out = (char*)iron_alloc(s.len + 1);
    if (s.len > 0 && s.data != NULL) {
        memcpy(out, s.data, s.len);
    }
    out[s.len] = '\0';
    return out;
}

void iron_marshal_cstr_free(char* ptr) {
    iron_free(ptr);
}

bool iron_marshal_string_from_cstr(const char* ptr, IronString* out) {
    if (ptr == NULL) {
        return false;
    }
    iron_string_append_cstr(out, ptr);
    return true;
}

IronStr iron_marshal_str_from_cstr(const char* ptr) {
    if (ptr == NULL) {
        return iron_str("", 0);
    }
    return iron_str_cstr(ptr);
}

/* Decode one UTF-8 sequence; invalid input yields U+FFFD and advances one byte. */
static size_t marshal_utf8_decode(const char* data, size_t len, uint32_t* out) {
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

void iron_marshal_utf8_to_utf16(IronStr s, IronVecRaw* out) {
    size_t max_units = s.len + 1;
    uint16_t* units =
        (uint16_t*)iron_alloc(max_units * sizeof(uint16_t));
    size_t count = 0;
    size_t i = 0;
    while (i < s.len) {
        uint32_t cp = 0;
        i += marshal_utf8_decode(s.data + i, s.len - i, &cp);
        if (cp <= 0xFFFF) {
            units[count++] = (uint16_t)cp;
        } else {
            cp -= 0x10000;
            units[count++] = (uint16_t)(0xD800 + (cp >> 10));
            units[count++] = (uint16_t)(0xDC00 + (cp & 0x3FF));
        }
    }
    if (count == 0) {
        iron_free(units);
        out->data = NULL;
        out->len = 0;
        out->cap = 0;
        return;
    }
    out->data = units;
    out->len = count;
    out->cap = max_units;
}

bool iron_marshal_utf16_to_utf8(IronSliceRaw units, IronString* out) {
    const uint16_t* u = (const uint16_t*)units.data;
    IronString tmp = iron_string_new();
    for (size_t i = 0; i < units.len; i++) {
        uint32_t cp = u[i];
        if (cp >= 0xD800 && cp <= 0xDBFF) {
            if (i + 1 >= units.len) {
                iron_string_free(&tmp);
                return false;
            }
            uint32_t lo = u[i + 1];
            if (lo < 0xDC00 || lo > 0xDFFF) {
                iron_string_free(&tmp);
                return false;
            }
            cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
            i++;
        } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
            iron_string_free(&tmp);
            return false;
        }
        iron_string_append_char(&tmp, cp);
    }
    iron_string_append_string(out, &tmp);
    iron_string_free(&tmp);
    return true;
}
