/* A portable backtracking regular expression engine.
   Supports literals, ., character classes, shorthand escapes, anchors,
   word boundaries, groups, alternation, greedy/lazy repetition with
   {n,m}, backreferences, and case-insensitive / multiline / dotall flags. */

#include "ironrt.h"

#include <stdint.h>
#include <string.h>

#define RE_FLAG_CASE_INSENSITIVE 1u
#define RE_FLAG_MULTILINE 2u
#define RE_FLAG_DOTALL 4u

#define RE_MAX_REPEAT 10000
#define RE_MAX_INSTS 1000000
#define RE_MAX_GROUPS 1024
#define RE_MAX_STEPS 50000000ull

typedef struct {
    uint32_t lo;
    uint32_t hi;
} Range;

typedef enum {
    A_EMPTY,
    A_CHAR,
    A_ANY,
    A_CLASS,
    A_ASSERT,
    A_BACKREF,
    A_CONCAT,
    A_ALT,
    A_GROUP,
    A_REPEAT
} AstKind;

typedef struct Ast Ast;
struct Ast {
    AstKind kind;
    uint32_t ch;
    Range* ranges;
    size_t range_count;
    int negated;
    int assert_kind; /* 0 start, 1 end, 2 word boundary, 3 non-word boundary */
    int backref;
    Ast** kids;
    size_t kid_count;
    size_t kid_cap;
    Ast* child;
    int min;
    int max; /* -1 = unbounded */
    int lazy;
    int group_index; /* 1-based capture index, 0 = non-capturing */
};

typedef struct {
    const uint8_t* p;
    size_t len;
    size_t pos;
    int error;
    int capture_count;
    uint32_t flags;
    IronString* err;
} Parser;

typedef struct {
    Range* ranges;
    size_t count;
    size_t cap;
} ClassBuilder;

static void set_err(IronString* err, const char* message) {
    if (err != NULL) {
        iron_string_append_cstr(err, message);
    }
}

static void parser_error(Parser* ps, const char* message) {
    if (!ps->error) {
        ps->error = 1;
        set_err(ps->err, message);
    }
}

static Ast* ast_new(AstKind kind) {
    Ast* n = (Ast*)iron_alloc(sizeof(Ast));
    memset(n, 0, sizeof(Ast));
    n->kind = kind;
    n->group_index = 0;
    n->max = 1;
    return n;
}

static void ast_add_kid(Ast* parent, Ast* kid) {
    if (parent->kid_count == parent->kid_cap) {
        size_t new_cap = parent->kid_cap == 0 ? 4 : parent->kid_cap * 2;
        parent->kids = (Ast**)iron_realloc(parent->kids, new_cap * sizeof(Ast*));
        parent->kid_cap = new_cap;
    }
    parent->kids[parent->kid_count++] = kid;
}

static void ast_free(Ast* node) {
    if (node == NULL) {
        return;
    }
    if (node->ranges != NULL) {
        iron_free(node->ranges);
    }
    for (size_t i = 0; i < node->kid_count; i++) {
        ast_free(node->kids[i]);
    }
    if (node->kids != NULL) {
        iron_free(node->kids);
    }
    ast_free(node->child);
    iron_free(node);
}

static void cb_add(ClassBuilder* b, uint32_t lo, uint32_t hi) {
    if (lo > hi) {
        return;
    }
    if (b->count == b->cap) {
        size_t new_cap = b->cap == 0 ? 8 : b->cap * 2;
        b->ranges = (Range*)iron_realloc(b->ranges, new_cap * sizeof(Range));
        b->cap = new_cap;
    }
    b->ranges[b->count].lo = lo;
    b->ranges[b->count].hi = hi;
    b->count++;
}

static void cb_add_shorthand(ClassBuilder* b, int kind, int negated) {
    /* kind: 0 digit, 1 word, 2 space */
    if (!negated) {
        if (kind == 0) {
            cb_add(b, '0', '9');
        } else if (kind == 1) {
            cb_add(b, '0', '9');
            cb_add(b, 'A', 'Z');
            cb_add(b, '_', '_');
            cb_add(b, 'a', 'z');
        } else {
            cb_add(b, 9, 13);
            cb_add(b, 32, 32);
        }
        return;
    }
    if (kind == 0) {
        cb_add(b, 0, '0' - 1);
        cb_add(b, '9' + 1, 0x10FFFF);
    } else if (kind == 1) {
        cb_add(b, 0, '0' - 1);
        cb_add(b, '9' + 1, 'A' - 1);
        cb_add(b, 'Z' + 1, '_' - 1);
        cb_add(b, '_' + 1, 'a' - 1);
        cb_add(b, 'z' + 1, 0x10FFFF);
    } else {
        cb_add(b, 0, 8);
        cb_add(b, 14, 31);
        cb_add(b, 33, 0x10FFFF);
    }
}

static int hex_digit(uint8_t c) {
    if (c >= '0' && c <= '9') {
        return (int)(c - '0');
    }
    if (c >= 'a' && c <= 'f') {
        return (int)(c - 'a') + 10;
    }
    if (c >= 'A' && c <= 'F') {
        return (int)(c - 'A') + 10;
    }
    return -1;
}

static uint32_t decode_utf8(const uint8_t* s, size_t len, size_t pos, size_t* next) {
    uint8_t b = s[pos];
    if (b < 0x80) {
        *next = pos + 1;
        return b;
    }
    int n;
    uint32_t cp;
    if ((b & 0xE0) == 0xC0) {
        n = 2;
        cp = b & 0x1F;
    } else if ((b & 0xF0) == 0xE0) {
        n = 3;
        cp = b & 0x0F;
    } else if ((b & 0xF8) == 0xF0) {
        n = 4;
        cp = b & 0x07;
    } else {
        *next = pos + 1;
        return b;
    }
    if (pos + (size_t)n > len) {
        *next = pos + 1;
        return b;
    }
    for (int i = 1; i < n; i++) {
        if ((s[pos + (size_t)i] & 0xC0) != 0x80) {
            *next = pos + 1;
            return b;
        }
        cp = (cp << 6) | (s[pos + (size_t)i] & 0x3F);
    }
    *next = pos + (size_t)n;
    return cp;
}

static uint32_t fold_cp(uint32_t cp) {
    if (cp >= 'A' && cp <= 'Z') {
        return cp + 32;
    }
    return cp;
}

static int is_word_cp(uint32_t cp) {
    return (cp >= '0' && cp <= '9') || (cp >= 'A' && cp <= 'Z') ||
           (cp >= 'a' && cp <= 'z') || cp == '_';
}

/* ------------------------------------------------------------------ */
/* Parser                                                              */
/* ------------------------------------------------------------------ */

static int parse_hex_escape(Parser* ps, uint32_t* out) {
    if (ps->pos >= ps->len) {
        parser_error(ps, "incomplete escape sequence");
        return -1;
    }
    uint8_t kind = ps->p[ps->pos++];
    if (kind != 'x' && kind != 'u') {
        parser_error(ps, "invalid hex escape");
        return -1;
    }
    if (ps->pos < ps->len && ps->p[ps->pos] == '{') {
        ps->pos++;
        uint32_t value = 0;
        int digits = 0;
        while (ps->pos < ps->len && ps->p[ps->pos] != '}') {
            int d = hex_digit(ps->p[ps->pos]);
            if (d < 0) {
                parser_error(ps, "invalid unicode escape");
                return -1;
            }
            value = (value << 4) | (uint32_t)d;
            if (value > 0x10FFFF) {
                parser_error(ps, "unicode escape out of range");
                return -1;
            }
            digits++;
            ps->pos++;
        }
        if (ps->pos >= ps->len || ps->p[ps->pos] != '}' || digits == 0) {
            parser_error(ps, "unterminated unicode escape");
            return -1;
        }
        ps->pos++;
        *out = value;
        return 0;
    }
    int digits = kind == 'x' ? 2 : 4;
    uint32_t value = 0;
    for (int i = 0; i < digits; i++) {
        if (ps->pos >= ps->len) {
            parser_error(ps, "incomplete hex escape");
            return -1;
        }
        int d = hex_digit(ps->p[ps->pos]);
        if (d < 0) {
            parser_error(ps, "invalid hex escape");
            return -1;
        }
        value = (value << 4) | (uint32_t)d;
        ps->pos++;
    }
    *out = value;
    return 0;
}

typedef struct {
    int is_set;
    uint32_t cp;
} ClassItem;

/* Parse one item inside a character class. If `add` is nonzero, shorthand
   class escapes are added directly to `out`. */
static ClassItem parse_class_item(Parser* ps, ClassBuilder* out, int add) {
    ClassItem item;
    item.is_set = 0;
    item.cp = 0;
    if (ps->pos >= ps->len) {
        parser_error(ps, "unterminated character class");
        return item;
    }
    uint8_t c = ps->p[ps->pos];
    if (c == '\\') {
        ps->pos++;
        if (ps->pos >= ps->len) {
            parser_error(ps, "incomplete escape in character class");
            return item;
        }
        uint8_t e = ps->p[ps->pos++];
        if (e == 'd' || e == 'D' || e == 'w' || e == 'W' || e == 's' || e == 'S') {
            int kind = (e == 'd' || e == 'D') ? 0 : ((e == 'w' || e == 'W') ? 1 : 2);
            int neg = (e == 'D' || e == 'W' || e == 'S');
            if (add) {
                cb_add_shorthand(out, kind, neg);
            }
            item.is_set = 1;
            return item;
        }
        switch (e) {
            case 'n': item.cp = '\n'; return item;
            case 'r': item.cp = '\r'; return item;
            case 't': item.cp = '\t'; return item;
            case 'f': item.cp = '\f'; return item;
            case 'v': item.cp = '\v'; return item;
            case 'a': item.cp = '\a'; return item;
            case 'e': item.cp = 27; return item;
            case 'b': item.cp = '\b'; return item;
            case '0': item.cp = 0; return item;
            case 'x': {
                ps->pos--;
                uint32_t cp = 0;
                if (parse_hex_escape(ps, &cp) < 0) {
                    return item;
                }
                item.cp = cp;
                return item;
            }
            case 'u': {
                ps->pos--;
                uint32_t cp = 0;
                if (parse_hex_escape(ps, &cp) < 0) {
                    return item;
                }
                item.cp = cp;
                return item;
            }
            default: {
                if ((e >= 'a' && e <= 'z') || (e >= 'A' && e <= 'Z')) {
                    parser_error(ps, "invalid escape in character class");
                    return item;
                }
                /* Escaped punctuation or UTF-8 lead byte: decode from here,
                   stepping back so decode_utf8 sees the original byte. */
                ps->pos--;
                size_t next = ps->pos;
                item.cp = decode_utf8(ps->p, ps->len, ps->pos, &next);
                ps->pos = next;
                return item;
            }
        }
    }
    size_t next = ps->pos;
    item.cp = decode_utf8(ps->p, ps->len, ps->pos, &next);
    ps->pos = next;
    return item;
}

static Ast* parse_class(Parser* ps) {
    /* Current byte is '['. */
    ps->pos++;
    ClassBuilder b;
    memset(&b, 0, sizeof(b));
    int negated = 0;
    if (ps->pos < ps->len && ps->p[ps->pos] == '^') {
        negated = 1;
        ps->pos++;
    }
    int any = 0;
    while (ps->pos < ps->len && ps->p[ps->pos] != ']') {
        ClassItem lo = parse_class_item(ps, &b, 1);
        if (ps->error) {
            if (b.ranges != NULL) {
                iron_free(b.ranges);
            }
            return NULL;
        }
        any = 1;
        if (!lo.is_set && ps->pos + 1 < ps->len && ps->p[ps->pos] == '-' &&
            ps->p[ps->pos + 1] != ']') {
            ps->pos++; /* '-' */
            ClassBuilder tmp;
            memset(&tmp, 0, sizeof(tmp));
            ClassItem hi = parse_class_item(ps, &tmp, 0);
            if (tmp.ranges != NULL) {
                iron_free(tmp.ranges);
            }
            if (ps->error) {
                if (b.ranges != NULL) {
                    iron_free(b.ranges);
                }
                return NULL;
            }
            if (hi.is_set) {
                parser_error(ps, "invalid character class range");
                if (b.ranges != NULL) {
                    iron_free(b.ranges);
                }
                return NULL;
            }
            if (lo.cp > hi.cp) {
                parser_error(ps, "character class range out of order");
                if (b.ranges != NULL) {
                    iron_free(b.ranges);
                }
                return NULL;
            }
            cb_add(&b, lo.cp, hi.cp);
        } else if (!lo.is_set) {
            cb_add(&b, lo.cp, lo.cp);
        }
    }
    if (ps->pos >= ps->len || ps->p[ps->pos] != ']') {
        parser_error(ps, "unterminated character class");
        if (b.ranges != NULL) {
            iron_free(b.ranges);
        }
        return NULL;
    }
    ps->pos++; /* ']' */
    if (!any) {
        parser_error(ps, "empty character class");
        if (b.ranges != NULL) {
            iron_free(b.ranges);
        }
        return NULL;
    }
    Ast* node = ast_new(A_CLASS);
    node->ranges = b.ranges;
    node->range_count = b.count;
    node->negated = negated;
    return node;
}

static Ast* parse_alt(Parser* ps);

static Ast* make_class_from_shorthand(Parser* ps, int kind, int negated) {
    ClassBuilder b;
    memset(&b, 0, sizeof(b));
    cb_add_shorthand(&b, kind, 0);
    Ast* node = ast_new(A_CLASS);
    node->ranges = b.ranges;
    node->range_count = b.count;
    node->negated = negated;
    (void)ps;
    return node;
}

static Ast* parse_atom(Parser* ps) {
    if (ps->pos >= ps->len) {
        parser_error(ps, "unexpected end of pattern");
        return NULL;
    }
    uint8_t c = ps->p[ps->pos];
    switch (c) {
        case '(': {
            ps->pos++;
            int group_index = 0;
            if (ps->pos < ps->len && ps->p[ps->pos] == '?') {
                ps->pos++;
                if (ps->pos < ps->len && ps->p[ps->pos] == ':') {
                    ps->pos++;
                    group_index = 0;
                } else {
                    parser_error(ps, "unsupported group syntax (only `(?:...)` is supported)");
                    return NULL;
                }
            } else {
                if (ps->capture_count >= RE_MAX_GROUPS) {
                    parser_error(ps, "too many capture groups");
                    return NULL;
                }
                ps->capture_count++;
                group_index = ps->capture_count;
            }
            Ast* inner = parse_alt(ps);
            if (ps->error) {
                ast_free(inner);
                return NULL;
            }
            if (ps->pos >= ps->len || ps->p[ps->pos] != ')') {
                ast_free(inner);
                parser_error(ps, "unclosed group");
                return NULL;
            }
            ps->pos++;
            Ast* node = ast_new(A_GROUP);
            node->group_index = group_index;
            node->child = inner;
            return node;
        }
        case '[':
            return parse_class(ps);
        case '.': {
            ps->pos++;
            return ast_new(A_ANY);
        }
        case '^': {
            ps->pos++;
            Ast* node = ast_new(A_ASSERT);
            node->assert_kind = 0;
            return node;
        }
        case '$': {
            ps->pos++;
            Ast* node = ast_new(A_ASSERT);
            node->assert_kind = 1;
            return node;
        }
        case '\\': {
            ps->pos++;
            if (ps->pos >= ps->len) {
                parser_error(ps, "trailing backslash");
                return NULL;
            }
            uint8_t e = ps->p[ps->pos++];
            if (e == 'd' || e == 'D' || e == 'w' || e == 'W' || e == 's' || e == 'S') {
                int kind = (e == 'd' || e == 'D') ? 0 : ((e == 'w' || e == 'W') ? 1 : 2);
                int neg = (e == 'D' || e == 'W' || e == 'S');
                return make_class_from_shorthand(ps, kind, neg);
            }
            if (e == 'b' || e == 'B') {
                Ast* node = ast_new(A_ASSERT);
                node->assert_kind = e == 'b' ? 2 : 3;
                return node;
            }
            if (e >= '1' && e <= '9') {
                Ast* node = ast_new(A_BACKREF);
                node->backref = (int)(e - '0');
                return node;
            }
            uint32_t cp = 0;
            switch (e) {
                case 'n': cp = '\n'; break;
                case 'r': cp = '\r'; break;
                case 't': cp = '\t'; break;
                case 'f': cp = '\f'; break;
                case 'v': cp = '\v'; break;
                case 'a': cp = '\a'; break;
                case 'e': cp = 27; break;
                case '0': cp = 0; break;
                case 'x':
                case 'u': {
                    ps->pos--;
                    if (parse_hex_escape(ps, &cp) < 0) {
                        return NULL;
                    }
                    break;
                }
                default: {
                    if ((e >= 'a' && e <= 'z') || (e >= 'A' && e <= 'Z')) {
                        parser_error(ps, "invalid escape sequence");
                        return NULL;
                    }
                    ps->pos--;
                    size_t next = ps->pos;
                    cp = decode_utf8(ps->p, ps->len, ps->pos, &next);
                    ps->pos = next;
                    break;
                }
            }
            Ast* node = ast_new(A_CHAR);
            node->ch = cp;
            return node;
        }
        case '*':
        case '+':
        case '?':
        case '{':
            parser_error(ps, "nothing to repeat");
            return NULL;
        case ')':
        case '|':
            parser_error(ps, "unexpected token");
            return NULL;
        default: {
            size_t next = ps->pos;
            uint32_t cp = decode_utf8(ps->p, ps->len, ps->pos, &next);
            ps->pos = next;
            Ast* node = ast_new(A_CHAR);
            node->ch = cp;
            return node;
        }
    }
}

static Ast* parse_quant(Parser* ps) {
    Ast* atom = parse_atom(ps);
    if (ps->error) {
        ast_free(atom);
        return NULL;
    }
    if (ps->pos >= ps->len) {
        return atom;
    }
    uint8_t c = ps->p[ps->pos];
    int min = 0;
    int max = 0;
    int has_quant = 0;
    if (c == '*') {
        ps->pos++;
        min = 0;
        max = -1;
        has_quant = 1;
    } else if (c == '+') {
        ps->pos++;
        min = 1;
        max = -1;
        has_quant = 1;
    } else if (c == '?') {
        ps->pos++;
        min = 0;
        max = 1;
        has_quant = 1;
    } else if (c == '{' && ps->pos + 1 < ps->len && ps->p[ps->pos + 1] >= '0' &&
               ps->p[ps->pos + 1] <= '9') {
        size_t save = ps->pos;
        ps->pos++; /* '{' */
        long lo = 0;
        while (ps->pos < ps->len && ps->p[ps->pos] >= '0' && ps->p[ps->pos] <= '9') {
            lo = lo * 10 + (ps->p[ps->pos] - '0');
            if (lo > RE_MAX_REPEAT) {
                break;
            }
            ps->pos++;
        }
        long hi = lo;
        int unbounded = 0;
        if (ps->pos < ps->len && ps->p[ps->pos] == ',') {
            ps->pos++;
            if (ps->pos < ps->len && ps->p[ps->pos] == '}') {
                unbounded = 1;
            } else {
                hi = 0;
                int digits = 0;
                while (ps->pos < ps->len && ps->p[ps->pos] >= '0' && ps->p[ps->pos] <= '9') {
                    hi = hi * 10 + (ps->p[ps->pos] - '0');
                    digits++;
                    if (hi > RE_MAX_REPEAT) {
                        break;
                    }
                    ps->pos++;
                }
                if (digits == 0) {
                    ast_free(atom);
                    parser_error(ps, "invalid repetition count");
                    return NULL;
                }
            }
        }
        if (ps->pos >= ps->len || ps->p[ps->pos] != '}') {
            /* Not a valid quantifier; treat '{' as a literal by rewinding. */
            ps->pos = save;
            return atom;
        }
        ps->pos++;
        if (lo > RE_MAX_REPEAT || hi > RE_MAX_REPEAT) {
            ast_free(atom);
            parser_error(ps, "repetition count too large");
            return NULL;
        }
        if (!unbounded && hi < lo) {
            ast_free(atom);
            parser_error(ps, "repetition range out of order");
            return NULL;
        }
        min = (int)lo;
        max = unbounded ? -1 : (int)hi;
        has_quant = 1;
    }
    if (!has_quant) {
        return atom;
    }
    int lazy = 0;
    if (ps->pos < ps->len && ps->p[ps->pos] == '?') {
        lazy = 1;
        ps->pos++;
    }
    Ast* node = ast_new(A_REPEAT);
    node->child = atom;
    node->min = min;
    node->max = max;
    node->lazy = lazy;
    return node;
}

static Ast* parse_concat(Parser* ps) {
    Ast* node = ast_new(A_CONCAT);
    while (ps->pos < ps->len) {
        uint8_t c = ps->p[ps->pos];
        if (c == '|' || c == ')') {
            break;
        }
        Ast* part = parse_quant(ps);
        if (ps->error) {
            ast_free(part);
            ast_free(node);
            return NULL;
        }
        ast_add_kid(node, part);
    }
    if (node->kid_count == 0) {
        ast_free(node);
        return ast_new(A_EMPTY);
    }
    if (node->kid_count == 1) {
        Ast* only = node->kids[0];
        node->kid_count = 0;
        node->kids[0] = NULL;
        ast_free(node);
        return only;
    }
    return node;
}

static Ast* parse_alt(Parser* ps) {
    Ast* node = ast_new(A_ALT);
    Ast* first = parse_concat(ps);
    if (ps->error) {
        ast_free(first);
        ast_free(node);
        return NULL;
    }
    ast_add_kid(node, first);
    while (ps->pos < ps->len && ps->p[ps->pos] == '|') {
        ps->pos++;
        Ast* next = parse_concat(ps);
        if (ps->error) {
            ast_free(next);
            ast_free(node);
            return NULL;
        }
        ast_add_kid(node, next);
    }
    if (node->kid_count == 1) {
        Ast* only = node->kids[0];
        node->kid_count = 0;
        node->kids[0] = NULL;
        ast_free(node);
        return only;
    }
    return node;
}

/* ------------------------------------------------------------------ */
/* Compiler                                                            */
/* ------------------------------------------------------------------ */

typedef enum {
    OP_CHAR,
    OP_ANY,
    OP_CLASS,
    OP_SPLIT,
    OP_JMP,
    OP_SAVE,
    OP_MARK,
    OP_NO_PROGRESS,
    OP_ASSERT,
    OP_BACKREF,
    OP_MATCH
} OpKind;

typedef struct {
    OpKind op;
    int x;
    int y;
    uint32_t ch;
    Range* ranges;
    size_t range_count;
    int negated;
} Inst;

typedef struct {
    Inst* code;
    size_t len;
    size_t cap;
    int loops;
    IronString* err;
    int failed;
} Compiler;

typedef struct IronRegex {
    Inst* code;
    size_t code_len;
    size_t groups; /* includes group 0 */
    size_t loops;
    uint32_t flags;
} IronRegex;

static void comp_error(Compiler* c, const char* message) {
    if (!c->failed) {
        c->failed = 1;
        set_err(c->err, message);
    }
}

static int emit_inst(Compiler* c, Inst inst) {
    if (c->failed) {
        return -1;
    }
    if (c->len >= RE_MAX_INSTS) {
        comp_error(c, "pattern is too complex");
        return -1;
    }
    if (c->len == c->cap) {
        size_t new_cap = c->cap == 0 ? 64 : c->cap * 2;
        c->code = (Inst*)iron_realloc(c->code, new_cap * sizeof(Inst));
        c->cap = new_cap;
    }
    c->code[c->len] = inst;
    return (int)c->len++;
}

static int emit_op(Compiler* c, OpKind op, int x, int y) {
    Inst in;
    memset(&in, 0, sizeof(in));
    in.op = op;
    in.x = x;
    in.y = y;
    return emit_inst(c, in);
}

static int compile_node(Compiler* c, Ast* node);

static int compile_alt_kids(Compiler* c, Ast* node, size_t index) {
    if (index + 1 == node->kid_count) {
        return compile_node(c, node->kids[index]);
    }
    int split = emit_op(c, OP_SPLIT, 0, 0);
    if (split < 0) {
        return -1;
    }
    c->code[split].x = (int)c->len;
    if (compile_node(c, node->kids[index]) < 0) {
        return -1;
    }
    int jmp = emit_op(c, OP_JMP, 0, 0);
    if (jmp < 0) {
        return -1;
    }
    c->code[split].y = (int)c->len;
    if (compile_alt_kids(c, node, index + 1) < 0) {
        return -1;
    }
    c->code[jmp].x = (int)c->len;
    return 0;
}

static int compile_repeat(Compiler* c, Ast* node) {
    int min = node->min;
    int max = node->max;
    if (max >= 0 && max > RE_MAX_REPEAT) {
        comp_error(c, "repetition count too large");
        return -1;
    }
    for (int i = 0; i < min; i++) {
        if (compile_node(c, node->child) < 0) {
            return -1;
        }
    }
    if (max < 0) {
        int split = emit_op(c, OP_SPLIT, 0, 0);
        if (split < 0) {
            return -1;
        }
        int body = (int)c->len;
        if (c->loops >= RE_MAX_INSTS) {
            comp_error(c, "pattern is too complex");
            return -1;
        }
        int loop_slot = c->loops++;
        if (emit_op(c, OP_MARK, loop_slot, 0) < 0) {
            return -1;
        }
        if (compile_node(c, node->child) < 0) {
            return -1;
        }
        if (emit_op(c, OP_NO_PROGRESS, loop_slot, 0) < 0) {
            return -1;
        }
        if (emit_op(c, OP_JMP, split, 0) < 0) {
            return -1;
        }
        int exit_pc = (int)c->len;
        if (node->lazy) {
            c->code[split].x = exit_pc;
            c->code[split].y = body;
        } else {
            c->code[split].x = body;
            c->code[split].y = exit_pc;
        }
        return 0;
    }
    int extra = max - min;
    for (int i = 0; i < extra; i++) {
        int split = emit_op(c, OP_SPLIT, 0, 0);
        if (split < 0) {
            return -1;
        }
        int body = (int)c->len;
        if (compile_node(c, node->child) < 0) {
            return -1;
        }
        int exit_pc = (int)c->len;
        if (node->lazy) {
            c->code[split].x = exit_pc;
            c->code[split].y = body;
        } else {
            c->code[split].x = body;
            c->code[split].y = exit_pc;
        }
    }
    return 0;
}

static int compile_node(Compiler* c, Ast* node) {
    if (c->failed) {
        return -1;
    }
    switch (node->kind) {
        case A_EMPTY:
            return 0;
        case A_CHAR: {
            Inst in;
            memset(&in, 0, sizeof(in));
            in.op = OP_CHAR;
            in.ch = node->ch;
            return emit_inst(c, in) < 0 ? -1 : 0;
        }
        case A_ANY: {
            return emit_op(c, OP_ANY, 0, 0) < 0 ? -1 : 0;
        }
        case A_CLASS: {
            Inst in;
            memset(&in, 0, sizeof(in));
            in.op = OP_CLASS;
            if (node->range_count > 0) {
                in.ranges = (Range*)iron_alloc(node->range_count * sizeof(Range));
                memcpy(in.ranges, node->ranges, node->range_count * sizeof(Range));
            } else {
                in.ranges = NULL;
            }
            in.range_count = node->range_count;
            in.negated = node->negated;
            return emit_inst(c, in) < 0 ? -1 : 0;
        }
        case A_ASSERT: {
            return emit_op(c, OP_ASSERT, node->assert_kind, 0) < 0 ? -1 : 0;
        }
        case A_BACKREF: {
            return emit_op(c, OP_BACKREF, node->backref, 0) < 0 ? -1 : 0;
        }
        case A_CONCAT: {
            for (size_t i = 0; i < node->kid_count; i++) {
                if (compile_node(c, node->kids[i]) < 0) {
                    return -1;
                }
            }
            return 0;
        }
        case A_ALT:
            return compile_alt_kids(c, node, 0);
        case A_GROUP: {
            if (node->group_index > 0) {
                if (emit_op(c, OP_SAVE, node->group_index * 2, 0) < 0) {
                    return -1;
                }
            }
            if (compile_node(c, node->child) < 0) {
                return -1;
            }
            if (node->group_index > 0) {
                if (emit_op(c, OP_SAVE, node->group_index * 2 + 1, 0) < 0) {
                    return -1;
                }
            }
            return 0;
        }
        case A_REPEAT:
            return compile_repeat(c, node);
    }
    comp_error(c, "internal regex error");
    return -1;
}

static void compiler_free(Compiler* c) {
    if (c->code != NULL) {
        for (size_t i = 0; i < c->len; i++) {
            if (c->code[i].op == OP_CLASS && c->code[i].ranges != NULL) {
                iron_free(c->code[i].ranges);
            }
        }
        iron_free(c->code);
    }
    c->code = NULL;
    c->len = 0;
    c->cap = 0;
}

static int has_bad_backref(Ast* node, int capture_count) {
    if (node == NULL) {
        return 0;
    }
    if (node->kind == A_BACKREF && (node->backref < 1 || node->backref > capture_count)) {
        return 1;
    }
    for (size_t i = 0; i < node->kid_count; i++) {
        if (has_bad_backref(node->kids[i], capture_count)) {
            return 1;
        }
    }
    return has_bad_backref(node->child, capture_count);
}

void* iron_regex_compile(IronStr pattern, uint32_t flags, IronString* err) {
    Parser ps;
    memset(&ps, 0, sizeof(ps));
    ps.p = (const uint8_t*)pattern.data;
    ps.len = pattern.len;
    ps.flags = flags;
    ps.err = err;
    Ast* root = parse_alt(&ps);
    if (ps.error) {
        ast_free(root);
        return NULL;
    }
    if (ps.pos < ps.len) {
        ast_free(root);
        set_err(err, "unexpected trailing characters in pattern");
        return NULL;
    }
    if (has_bad_backref(root, ps.capture_count)) {
        ast_free(root);
        set_err(err, "invalid backreference");
        return NULL;
    }
    Compiler c;
    memset(&c, 0, sizeof(c));
    c.err = err;
    if (emit_op(&c, OP_SAVE, 0, 0) < 0) {
        compiler_free(&c);
        ast_free(root);
        return NULL;
    }
    if (compile_node(&c, root) < 0) {
        compiler_free(&c);
        ast_free(root);
        return NULL;
    }
    if (emit_op(&c, OP_SAVE, 1, 0) < 0 ||
        emit_op(&c, OP_MATCH, 0, 0) < 0) {
        compiler_free(&c);
        ast_free(root);
        return NULL;
    }
    ast_free(root);
    IronRegex* re = (IronRegex*)iron_alloc(sizeof(IronRegex));
    memset(re, 0, sizeof(IronRegex));
    re->code = c.code;
    re->code_len = c.len;
    re->groups = (size_t)ps.capture_count + 1;
    re->loops = (size_t)c.loops;
    re->flags = flags;
    return re;
}

void iron_regex_free(void* handle) {
    if (handle == NULL) {
        return;
    }
    IronRegex* re = (IronRegex*)handle;
    if (re->code != NULL) {
        for (size_t i = 0; i < re->code_len; i++) {
            if (re->code[i].op == OP_CLASS && re->code[i].ranges != NULL) {
                iron_free(re->code[i].ranges);
            }
        }
        iron_free(re->code);
    }
    iron_free(re);
}

size_t iron_regex_groups(const void* handle) {
    const IronRegex* re = (const IronRegex*)handle;
    return re->groups;
}

size_t iron_regex_loop_count(const void* handle) {
    const IronRegex* re = (const IronRegex*)handle;
    return re->loops;
}

/* ------------------------------------------------------------------ */
/* Virtual machine                                                     */
/* ------------------------------------------------------------------ */

typedef struct {
    int pc;
    size_t pos;
    size_t undo_len;
} Choice;

typedef struct {
    size_t slot;
    int64_t old;
} Undo;

typedef struct {
    Choice* choices;
    size_t choice_len;
    size_t choice_cap;
    Undo* undo;
    size_t undo_len;
    size_t undo_cap;
    int64_t* state;
    size_t state_len;
    uint64_t steps;
} Vm;

static bool push_choice(Vm* vm, int pc, size_t pos) {
    if (vm->choice_len == vm->choice_cap) {
        size_t new_cap = vm->choice_cap == 0 ? 64 : vm->choice_cap * 2;
        vm->choices = (Choice*)iron_realloc(vm->choices, new_cap * sizeof(Choice));
        vm->choice_cap = new_cap;
    }
    vm->choices[vm->choice_len].pc = pc;
    vm->choices[vm->choice_len].pos = pos;
    vm->choices[vm->choice_len].undo_len = vm->undo_len;
    vm->choice_len++;
    return true;
}

static void push_undo(Vm* vm, size_t slot, int64_t old) {
    if (vm->undo_len == vm->undo_cap) {
        size_t new_cap = vm->undo_cap == 0 ? 64 : vm->undo_cap * 2;
        vm->undo = (Undo*)iron_realloc(vm->undo, new_cap * sizeof(Undo));
        vm->undo_cap = new_cap;
    }
    vm->undo[vm->undo_len].slot = slot;
    vm->undo[vm->undo_len].old = old;
    vm->undo_len++;
}

static void state_set(Vm* vm, size_t slot, int64_t value) {
    if (vm->state[slot] == value) {
        return;
    }
    push_undo(vm, slot, vm->state[slot]);
    vm->state[slot] = value;
}

static void state_restore(Vm* vm, size_t target) {
    while (vm->undo_len > target) {
        vm->undo_len--;
        vm->state[vm->undo[vm->undo_len].slot] = vm->undo[vm->undo_len].old;
    }
}

static int match_class(const Inst* in, uint32_t cp, uint32_t flags) {
    int found = 0;
    for (size_t i = 0; i < in->range_count; i++) {
        if (cp >= in->ranges[i].lo && cp <= in->ranges[i].hi) {
            found = 1;
            break;
        }
    }
    if (!found && (flags & RE_FLAG_CASE_INSENSITIVE) != 0) {
        if (cp >= 'A' && cp <= 'Z') {
            uint32_t low = cp + 32;
            for (size_t i = 0; i < in->range_count; i++) {
                if (low >= in->ranges[i].lo && low <= in->ranges[i].hi) {
                    found = 1;
                    break;
                }
            }
        } else if (cp >= 'a' && cp <= 'z') {
            uint32_t up = cp - 32;
            for (size_t i = 0; i < in->range_count; i++) {
                if (up >= in->ranges[i].lo && up <= in->ranges[i].hi) {
                    found = 1;
                    break;
                }
            }
        }
    }
    if (in->negated) {
        found = !found;
    }
    return found;
}

/* Returns 1 = match, 0 = no match, -1 = step budget exceeded. */
static int vm_run(const IronRegex* re, const uint8_t* text, size_t text_len, size_t start, Vm* vm) {
    vm->choice_len = 0;
    vm->undo_len = 0;
    for (size_t i = 0; i < vm->state_len; i++) {
        vm->state[i] = -1;
    }
    int pc = 0;
    size_t pos = start;
    for (;;) {
        if (++vm->steps > RE_MAX_STEPS) {
            return -1;
        }
        const Inst* in = &re->code[pc];
        int failed = 0;
        switch (in->op) {
            case OP_CHAR: {
                if (pos >= text_len) {
                    failed = 1;
                    break;
                }
                size_t next = pos;
                uint32_t cp = decode_utf8(text, text_len, pos, &next);
                if ((re->flags & RE_FLAG_CASE_INSENSITIVE) != 0) {
                    if (fold_cp(cp) != fold_cp(in->ch)) {
                        failed = 1;
                        break;
                    }
                } else if (cp != in->ch) {
                    failed = 1;
                    break;
                }
                pos = next;
                pc++;
                break;
            }
            case OP_ANY: {
                if (pos >= text_len) {
                    failed = 1;
                    break;
                }
                size_t next = pos;
                uint32_t cp = decode_utf8(text, text_len, pos, &next);
                if (cp == '\n' && (re->flags & RE_FLAG_DOTALL) == 0) {
                    failed = 1;
                    break;
                }
                pos = next;
                pc++;
                break;
            }
            case OP_CLASS: {
                if (pos >= text_len) {
                    failed = 1;
                    break;
                }
                size_t next = pos;
                uint32_t cp = decode_utf8(text, text_len, pos, &next);
                if (!match_class(in, cp, re->flags)) {
                    failed = 1;
                    break;
                }
                pos = next;
                pc++;
                break;
            }
            case OP_ASSERT: {
                bool ok = false;
                if (in->x == 0) {
                    /* ^ */
                    if ((re->flags & RE_FLAG_MULTILINE) != 0) {
                        ok = pos == 0 || text[pos - 1] == '\n';
                    } else {
                        ok = pos == 0;
                    }
                } else if (in->x == 1) {
                    /* $ */
                    if ((re->flags & RE_FLAG_MULTILINE) != 0) {
                        ok = pos == text_len || text[pos] == '\n';
                    } else {
                        ok = pos == text_len;
                    }
                } else {
                    bool prev_word = false;
                    bool next_word = false;
                    if (pos > 0) {
                        /* Decode the codepoint ending at pos by scanning back
                           over continuation bytes. */
                        size_t b = pos - 1;
                        while (b > 0 && (text[b] & 0xC0) == 0x80) {
                            b--;
                        }
                        size_t next = b;
                        uint32_t cp = decode_utf8(text, text_len, b, &next);
                        if (next == pos) {
                            prev_word = is_word_cp(cp);
                        }
                    }
                    if (pos < text_len) {
                        size_t next = pos;
                        uint32_t cp = decode_utf8(text, text_len, pos, &next);
                        next_word = is_word_cp(cp);
                    }
                    bool boundary = prev_word != next_word;
                    ok = in->x == 2 ? boundary : !boundary;
                }
                if (!ok) {
                    failed = 1;
                    break;
                }
                pc++;
                break;
            }
            case OP_BACKREF: {
                int g = in->x;
                int64_t gs = (2 * g < (int)vm->state_len) ? vm->state[2 * g] : -1;
                int64_t ge = (2 * g + 1 < (int)vm->state_len) ? vm->state[2 * g + 1] : -1;
                if (gs < 0 || ge < 0 || ge < gs) {
                    failed = 1;
                    break;
                }
                size_t glen = (size_t)(ge - gs);
                if (pos + glen > text_len) {
                    failed = 1;
                    break;
                }
                if ((re->flags & RE_FLAG_CASE_INSENSITIVE) != 0) {
                    /* Compare decoded codepoints with ASCII folding. */
                    size_t a = (size_t)gs;
                    size_t b = pos;
                    size_t aend = (size_t)ge;
                    size_t bend = pos + glen;
                    bool same = true;
                    while (a < aend && b < bend) {
                        size_t an = a;
                        size_t bn = b;
                        uint32_t ca = decode_utf8(text, text_len, a, &an);
                        uint32_t cb = decode_utf8(text, text_len, b, &bn);
                        if (fold_cp(ca) != fold_cp(cb) || an > aend || bn > bend) {
                            same = false;
                            break;
                        }
                        a = an;
                        b = bn;
                    }
                    if (!same || a != aend || b != bend) {
                        failed = 1;
                        break;
                    }
                } else if (glen > 0 && memcmp(text + gs, text + pos, glen) != 0) {
                    failed = 1;
                    break;
                }
                pos += glen;
                pc++;
                break;
            }
            case OP_SPLIT: {
                push_choice(vm, in->y, pos);
                pc = in->x;
                break;
            }
            case OP_JMP: {
                pc = in->x;
                break;
            }
            case OP_SAVE: {
                state_set(vm, (size_t)in->x, (int64_t)pos);
                pc++;
                break;
            }
            case OP_MARK: {
                state_set(vm, re->groups * 2 + (size_t)in->x, (int64_t)pos);
                pc++;
                break;
            }
            case OP_NO_PROGRESS: {
                size_t slot = re->groups * 2 + (size_t)in->x;
                if (vm->state[slot] == (int64_t)pos) {
                    failed = 1;
                    break;
                }
                pc++;
                break;
            }
            case OP_MATCH: {
                return 1;
            }
        }
        if (failed) {
            if (vm->choice_len == 0) {
                return 0;
            }
            vm->choice_len--;
            Choice frame = vm->choices[vm->choice_len];
            state_restore(vm, frame.undo_len);
            pc = frame.pc;
            pos = frame.pos;
        }
    }
}

int64_t* iron_regex_find(const void* handle, IronStr text, size_t start) {
    const IronRegex* re = (const IronRegex*)handle;
    if (re == NULL) {
        return NULL;
    }
    if (start > text.len) {
        return NULL;
    }
    const uint8_t* data = (const uint8_t*)text.data;
    size_t len = text.len;
    /* Align start to a UTF-8 boundary. */
    while (start < len && (data[start] & 0xC0) == 0x80) {
        start++;
    }
    size_t state_len = re->groups * 2 + re->loops;
    Vm vm;
    memset(&vm, 0, sizeof(vm));
    vm.state_len = state_len;
    vm.state = (int64_t*)iron_alloc(sizeof(int64_t) * (state_len == 0 ? 1 : state_len));
    int64_t* result = NULL;
    size_t pos = start;
    while (pos <= len) {
        int status = vm_run(re, data, len, pos, &vm);
        if (status < 0) {
            break; /* step budget exhausted */
        }
        if (status == 1) {
            size_t slots = re->groups * 2;
            result = (int64_t*)iron_alloc(sizeof(int64_t) * slots);
            for (size_t i = 0; i < slots; i++) {
                result[i] = vm.state[i];
            }
            break;
        }
        if (pos == len) {
            break;
        }
        size_t next = pos;
        decode_utf8(data, len, pos, &next);
        /* Skip zero-length codepoints if the input is invalid UTF-8. */
        pos = next > pos ? next : pos + 1;
    }
    if (vm.choices != NULL) {
        iron_free(vm.choices);
    }
    if (vm.undo != NULL) {
        iron_free(vm.undo);
    }
    if (vm.state != NULL) {
        iron_free(vm.state);
    }
    return result;
}

void iron_regex_free_offsets(int64_t* offsets) {
    iron_free(offsets);
}
