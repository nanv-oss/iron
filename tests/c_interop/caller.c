#include <stdint.h>
#include <stdio.h>

/* Exported Iron functions (see examples/c_export.fe). */
int32_t iron_add(int32_t a, int32_t b);
int64_t iron_multiply(int64_t a, int64_t b);
int64_t iron_sum_to(int32_t n);

int main(void) {
    printf("iron_add(2, 3) = %d\n", iron_add(2, 3));
    printf("iron_multiply(6, 7) = %lld\n", (long long)iron_multiply(6, 7));
    printf("iron_sum_to(100) = %lld\n", (long long)iron_sum_to(100));
    return 0;
}
