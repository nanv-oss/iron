#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct {
    int64_t* data;
    size_t len;
    size_t cap;
} Vec;

static void reserve(Vec* v, size_t min_cap) {
    if (v->cap >= min_cap) {
        return;
    }
    size_t new_cap = v->cap ? v->cap : 4;
    while (new_cap < min_cap) {
        new_cap *= 2;
    }
    v->data = realloc(v->data, new_cap * sizeof(int64_t));
    v->cap = new_cap;
}

int main(void) {
    Vec v = {0};
    for (int32_t i = 0; i < 5000000; i++) {
        reserve(&v, v.len + 1);
        v.data[v.len++] = (int64_t)i;
    }
    int64_t total = 0;
    for (size_t i = 0; i < v.len; i++) {
        total += v.data[i];
    }
    printf("%lld\n", (long long)total);
    free(v.data);
    return 0;
}
