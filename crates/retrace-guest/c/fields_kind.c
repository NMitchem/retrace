// M67: three fields in one word, two of them in the same bytes. Built `-g -O0`, for the mode `kind` of rs/fields.rs.
#include <stdint.h>

struct Header { uint32_t version : 4, kind : 8, length : 20; };

uint32_t kind_of(const uint32_t *length) {
    struct Header h;
    h.version = 1;       // VERSION
    h.kind = 5;          // KIND
    h.length = *length;  // LENGTH
    return h.kind;
}
