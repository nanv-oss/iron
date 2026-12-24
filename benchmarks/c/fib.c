#include <stdint.h>
#include <stdio.h>

static int64_t fib(int32_t n) {
    return n < 2 ? (int64_t)n : fib(n - 1) + fib(n - 2);
}

int main(void) {
    int64_t total = 0;
    for (int32_t i = 0; i < 35; i++) {
        total += fib(i);
    }
    printf("%lld\n", (long long)total);
    return 0;
}
