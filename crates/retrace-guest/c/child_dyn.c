// M63b: a program a child recorder records, one mode per argument. It prints a line first, so a test can
// compare output with a native run, then ends the way the mode says: exit 3, abort() (SIGABRT), or a store to
// an unmapped page (SIGSEGV).
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "exit3";
    printf("child %s\n", mode);
    fflush(stdout);
    if (!strcmp(mode, "abort")) abort();
    if (!strcmp(mode, "segv")) { *(volatile int *)0x10 = 1; }
    return 3;
}
