// M64: a final memory snapshot larger than 4 GiB. Maps 4.25 GiB of anonymous memory and writes one byte into
// every 16 KiB page, so retrace backs all of it and the terminal Snapshot's body passes 2^32 bytes.
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>

int main(void) {
    size_t len = (size_t)4 * 1024 * 1024 * 1024 + 256 * 1024 * 1024;
    volatile char *p = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
    if (p == MAP_FAILED) { puts("mmap failed"); return 1; }
    size_t pages = 0;
    for (size_t off = 0; off < len; off += 16384) { p[off] = (char)(off >> 14 | 1); pages++; }
    printf("touched %zu\n", pages);
    return 0;
}
