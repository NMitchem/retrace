// M67: three fields in one word, two of them in the same bytes. Built `-g -O0`, for the modes `kind`, `crossed`, `eighth`, `nextkind` and `block` of rs/fields.rs.
#include <stdint.h>

struct Header { uint32_t version : 4, kind : 8, length : 20; };

uint32_t kind_of(const uint32_t *length) {
    struct Header h;
    h.version = 1;       // VERSION
    h.kind = 5;          // KIND
    h.length = *length;  // LENGTH
    return h.kind;
}

void fill(struct Header *h, const uint32_t *length) {
    h->version = 1;
    h->kind = 5;
    h->length = *length;
}

uint32_t kind_in(const struct Header *h) {
    return h->kind;
}

uint32_t eighth_of(const uint32_t *n) {
    return *n >> 3; // EIGHTH
}

uint32_t next_kind(const uint32_t *length) {
    struct Header h;
    h.version = 3;
    h.kind = 1;          // ONEKIND
    h.length = *length;
    return h.kind + 1;   // NEXTKIND
}

struct Block { struct Header h; uint32_t rest[3]; };

uint32_t kind_after_a_copy(const struct Block *from) {
    struct Block b = *from; // 16 bytes, by one register
    return b.h.kind + 1;
}

uint32_t rest_after_a_copy(const struct Block *from) {
    struct Block b = *from;
    return b.rest[0] + 1;   // REST
}
