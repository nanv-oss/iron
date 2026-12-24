/* Fatal errors. */

#include "ironrt.h"

#include <stdio.h>
#include <stdlib.h>

void iron_panic(IronStr message) {
    fputs("panic: ", stderr);
    if (message.len > 0) {
        fwrite(message.data, 1, message.len, stderr);
    }
    fputc('\n', stderr);
    fflush(stderr);
    abort();
}
