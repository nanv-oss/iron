#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    int32_t key;
    int32_t value;
    bool occupied;
} Entry;

typedef struct {
    Entry* entries;
    size_t len;
    size_t cap;
} Map;

static uint64_t hash32(int32_t v) {
    uint64_t x = (uint64_t)(int64_t)v;
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    x *= 0xc4ceb9fe1a85ec53ULL;
    x ^= x >> 33;
    return x;
}

static void reserve(Map* m, size_t min_cap) {
    if (m->cap >= min_cap) {
        return;
    }
    size_t new_cap = m->cap ? m->cap : 8;
    while (new_cap < min_cap) {
        new_cap *= 2;
    }
    Entry* old = m->entries;
    size_t old_cap = m->cap;
    Entry* entries = (Entry*)malloc(new_cap * sizeof(Entry));
    memset(entries, 0, new_cap * sizeof(Entry));
    m->entries = entries;
    m->cap = new_cap;
    m->len = 0;
    if (old != NULL) {
        for (size_t i = 0; i < old_cap; i++) {
            if (!old[i].occupied) {
                continue;
            }
            size_t j = (size_t)(hash32(old[i].key) & (new_cap - 1));
            while (entries[j].occupied) {
                j = (j + 1) & (new_cap - 1);
            }
            entries[j] = old[i];
            m->len++;
        }
        free(old);
    }
}

static bool map_get(Map* m, int32_t key, int32_t* out) {
    if (m->cap == 0) {
        return false;
    }
    size_t i = (size_t)(hash32(key) & (m->cap - 1));
    while (m->entries[i].occupied) {
        if (m->entries[i].key == key) {
            *out = m->entries[i].value;
            return true;
        }
        i = (i + 1) & (m->cap - 1);
    }
    return false;
}

static void map_insert(Map* m, int32_t key, int32_t value) {
    if (m->cap == 0 || (m->len + 1) * 4 >= m->cap * 3) {
        reserve(m, (m->len + 1) * 2);
    }
    size_t i = (size_t)(hash32(key) & (m->cap - 1));
    while (m->entries[i].occupied) {
        if (m->entries[i].key == key) {
            m->entries[i].value = value;
            return;
        }
        i = (i + 1) & (m->cap - 1);
    }
    m->entries[i].occupied = true;
    m->entries[i].key = key;
    m->entries[i].value = value;
    m->len++;
}

int main(void) {
    Map m = {0};
    for (int32_t i = 0; i < 1000000; i++) {
        int32_t key = i % 10000;
        int32_t old = 0;
        map_get(&m, key, &old);
        map_insert(&m, key, old + 1);
    }
    int32_t out = 0;
    map_get(&m, 42, &out);
    printf("%d\n", out);
    free(m.entries);
    return 0;
}
