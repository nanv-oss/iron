#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    size_t len = 0;
    size_t cap = 0;
    char* data = NULL;
    const char* chunk = "abcdefghij";
    size_t chunk_len = 10;
    for (int i = 0; i < 200000; i++) {
        size_t needed = len + chunk_len + 1;
        if (needed > cap) {
            size_t new_cap = cap ? cap : 16;
            while (new_cap < needed) {
                new_cap *= 2;
            }
            data = realloc(data, new_cap);
            cap = new_cap;
        }
        memcpy(data + len, chunk, chunk_len);
        len += chunk_len;
        data[len] = '\0';
    }
    printf("%zu\n", len);
    free(data);
    return 0;
}
