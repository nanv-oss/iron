#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    size_t cap = 0;
    size_t len = 0;
    int32_t* values = NULL;
    int64_t seed = 12345;
    for (int i = 0; i < 10000; i++) {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        if (len + 1 > cap) {
            size_t new_cap = cap ? cap * 2 : 4;
            values = realloc(values, new_cap * sizeof(int32_t));
            cap = new_cap;
        }
        values[len++] = (int32_t)seed;
    }
    size_t n = len;
    for (size_t i = 1; i < n; i++) {
        int32_t key = values[i];
        size_t j = i;
        while (j > 0 && values[j - 1] > key) {
            values[j] = values[j - 1];
            j -= 1;
        }
        values[j] = key;
    }
    printf("%d %d\n", values[0], values[n - 1]);
    free(values);
    return 0;
}
