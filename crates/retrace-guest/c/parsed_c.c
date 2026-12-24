// M67: numbers of a text in C, built `-g -O2`. For the modes `hist` and `below_c` of rs/parsed.rs.
#include <stdlib.h>

/// How many of its characters are a `1`: nothing is parsed here, and the count can be the digit whose count it is.
int hist(const char *text) {
    int of[4] = {0};
    for (const char *c = text; *c; c++) of[*c - '0']++; // HIST
    return of[1];
}

/// `atoi` reads a `long` and gives an `int`.
int below_c(const char *text) {
    return atoi(text) + 1; // BELOW_C
}
