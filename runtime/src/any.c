/* Tagged dynamic values (`any`). */

#include "ironrt.h"

#include <string.h>

IronAny iron_any_null(void) {
    IronAny v;
    memset(&v, 0, sizeof(v));
    v.tag = IRON_ANY_NULL;
    return v;
}

IronAny iron_any_from_i64(int64_t x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_INT;
    v.data.int_value = x;
    return v;
}

IronAny iron_any_from_f64(double x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_FLOAT;
    v.data.float_value = x;
    return v;
}

IronAny iron_any_from_bool(bool x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_BOOL;
    v.data.bool_value = x;
    return v;
}

IronAny iron_any_from_char(uint32_t x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_CHAR;
    v.data.char_value = x;
    return v;
}

IronAny iron_any_from_str(IronStr x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_STR;
    v.data.str_value = x;
    return v;
}

IronAny iron_any_from_string(IronString x) {
    IronAny v = iron_any_null();
    v.tag = IRON_ANY_STRING;
    v.data.string_value = x;
    return v;
}

void iron_any_drop(IronAny* v) {
    if (v->tag == IRON_ANY_STRING) {
        iron_string_free(&v->data.string_value);
    }
    v->tag = IRON_ANY_NULL;
}

void iron_string_append_any_debug(IronString* s, IronAny v) {
    switch (v.tag) {
    case IRON_ANY_NULL:
        iron_string_append_cstr(s, "Null");
        break;
    case IRON_ANY_INT:
        iron_string_append_cstr(s, "Int(");
        iron_string_append_i64(s, v.data.int_value);
        iron_string_append_char(s, ')');
        break;
    case IRON_ANY_FLOAT:
        iron_string_append_cstr(s, "Float(");
        iron_string_append_f64(s, v.data.float_value);
        iron_string_append_char(s, ')');
        break;
    case IRON_ANY_BOOL:
        iron_string_append_cstr(s, "Bool(");
        iron_string_append_bool(s, v.data.bool_value);
        iron_string_append_char(s, ')');
        break;
    case IRON_ANY_CHAR:
        iron_string_append_cstr(s, "Char(");
        iron_string_append_debug_char(s, v.data.char_value);
        iron_string_append_char(s, ')');
        break;
    case IRON_ANY_STR:
        iron_string_append_cstr(s, "Str(");
        iron_string_append_debug_str(s, v.data.str_value);
        iron_string_append_char(s, ')');
        break;
    case IRON_ANY_STRING:
        iron_string_append_cstr(s, "String(");
        iron_string_append_debug_string(s, &v.data.string_value);
        iron_string_append_char(s, ')');
        break;
    default:
        iron_string_append_cstr(s, "Unknown");
        break;
    }
}
