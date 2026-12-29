// M67: a value that a comparison chose, built `-ggdb -O2`: a compile unit that is optimised and does not say so. For the mode `pick` of rs/fields.rs.
#include <stdint.h>

struct Picked { int64_t c, b, a; };

void pick(struct Picked *s, int64_t a, int64_t b, int64_t c) {
    s->c = c;                                   // BEFORE
    if (a > b) { s->b = b; } else { s->a = a; } // PICKED
}
