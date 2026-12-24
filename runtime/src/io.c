/* Standard output helpers. */

#include "ironrt.h"

#include <stdio.h>

static void write_str(FILE* stream, IronStr s) {
    if (s.len > 0) {
        fwrite(s.data, 1, s.len, stream);
    }
}

void iron_print_str(IronStr s) {
    write_str(stdout, s);
}

void iron_println_str(IronStr s) {
    write_str(stdout, s);
    fputc('\n', stdout);
}

void iron_eprint_str(IronStr s) {
    write_str(stderr, s);
}

void iron_eprintln_str(IronStr s) {
    write_str(stderr, s);
    fputc('\n', stderr);
}
