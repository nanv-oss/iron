#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    size_t n = 1000000;
    bool* composite = calloc(n, sizeof(bool));
    size_t count = 0;
    for (size_t p = 2; p < n; p++) {
        if (!composite[p]) {
            count++;
            for (size_t m = p * p; m < n; m += p) {
                composite[m] = true;
            }
        }
    }
    printf("%zu\n", count);
    free(composite);
    return 0;
}
