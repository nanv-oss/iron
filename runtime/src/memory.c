/* Allocation helpers. */

#include "ironrt.h"

#include <stdlib.h>
#include <string.h>

#ifdef IRON_TRACK_ALLOC

/* Leak-check build: every allocation carries a header so the runtime can
   report outstanding allocations at process exit. Enable with
   `ironc --leak-check` or by defining IRON_TRACK_ALLOC. */

#include <stdio.h>
#if defined(_MSC_VER)
#include <intrin.h>
#endif

typedef struct IronAllocHeader {
    size_t size;
    size_t magic;
} IronAllocHeader;

#define IRON_ALLOC_MAGIC ((size_t)0x1A2B3C4D5E6F7788ULL)

static volatile long long g_live_allocs = 0;
static volatile long long g_live_bytes = 0;

static void iron_live_add(volatile long long* counter, long long delta) {
#if defined(_MSC_VER)
    _InterlockedExchangeAdd64(counter, delta);
#else
    __atomic_fetch_add(counter, delta, __ATOMIC_RELAXED);
#endif
}

static long long iron_live_read(volatile long long* counter) {
#if defined(_MSC_VER)
    return _InterlockedExchangeAdd64(counter, 0);
#else
    return __atomic_load_n(counter, __ATOMIC_RELAXED);
#endif
}

static void iron_alloc_report(void) {
    long long allocs = iron_live_read(&g_live_allocs);
    long long bytes = iron_live_read(&g_live_bytes);
    if (allocs != 0) {
        fprintf(stderr, "ironrt: leak check failed: %lld allocation(s), %lld byte(s) still live\n",
                allocs, bytes);
    } else if (getenv("IRON_LEAK_VERBOSE") != NULL) {
        fprintf(stderr, "ironrt: leak check passed: no live allocations\n");
    }
}

static void iron_alloc_register(void) {
    static volatile long long registered = 0;
    long long previous;
#if defined(_MSC_VER)
    previous = _InterlockedExchange64(&registered, 1);
#else
    previous = __atomic_exchange_n(&registered, 1, __ATOMIC_SEQ_CST);
#endif
    if (previous == 0) {
        atexit(iron_alloc_report);
    }
}

void* iron_alloc(size_t size) {
    if (size == 0) {
        size = 1;
    }
    IronAllocHeader* header = (IronAllocHeader*)malloc(sizeof(IronAllocHeader) + size);
    if (header == NULL) {
        iron_panic(iron_str_cstr("out of memory"));
    }
    header->size = size;
    header->magic = IRON_ALLOC_MAGIC;
    iron_live_add(&g_live_allocs, 1);
    iron_live_add(&g_live_bytes, (long long)size);
    iron_alloc_register();
    return (void*)(header + 1);
}

void* iron_realloc(void* ptr, size_t size) {
    if (ptr == NULL) {
        return iron_alloc(size);
    }
    if (size == 0) {
        size = 1;
    }
    IronAllocHeader* old_header = ((IronAllocHeader*)ptr) - 1;
    if (old_header->magic != IRON_ALLOC_MAGIC) {
        iron_panic(iron_str_cstr("invalid realloc pointer"));
    }
    iron_live_add(&g_live_bytes, -(long long)old_header->size);
    IronAllocHeader* header =
        (IronAllocHeader*)realloc(old_header, sizeof(IronAllocHeader) + size);
    if (header == NULL) {
        iron_panic(iron_str_cstr("out of memory"));
    }
    header->size = size;
    header->magic = IRON_ALLOC_MAGIC;
    iron_live_add(&g_live_bytes, (long long)size);
    return (void*)(header + 1);
}

void iron_free(void* ptr) {
    if (ptr == NULL) {
        return;
    }
    IronAllocHeader* header = ((IronAllocHeader*)ptr) - 1;
    if (header->magic != IRON_ALLOC_MAGIC) {
        iron_panic(iron_str_cstr("double free or invalid free"));
    }
    header->magic = 0;
    iron_live_add(&g_live_allocs, -1);
    iron_live_add(&g_live_bytes, -(long long)header->size);
    free(header);
}

#else /* !IRON_TRACK_ALLOC */

void* iron_alloc(size_t size) {
    void* ptr = malloc(size == 0 ? 1 : size);
    if (ptr == NULL) {
        iron_panic(iron_str_cstr("out of memory"));
    }
    return ptr;
}

void* iron_realloc(void* ptr, size_t size) {
    void* out = realloc(ptr, size == 0 ? 1 : size);
    if (out == NULL) {
        iron_panic(iron_str_cstr("out of memory"));
    }
    return out;
}

void iron_free(void* ptr) {
    free(ptr);
}

#endif /* IRON_TRACK_ALLOC */

void iron_vec_reserve(void** data, size_t* cap, size_t elem_size, size_t min_cap) {
    if (*cap >= min_cap) {
        return;
    }
    size_t new_cap = *cap == 0 ? 4 : *cap;
    while (new_cap < min_cap) {
        if (new_cap > ((size_t)-1) / 2) {
            new_cap = min_cap;
            break;
        }
        new_cap *= 2;
    }
    *data = iron_realloc(*data, new_cap * elem_size);
    *cap = new_cap;
}
