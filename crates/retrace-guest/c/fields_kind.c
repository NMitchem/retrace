// M67: three fields in one word, two of them in the same bytes. Built `-g -O0`, for the modes `kind`, `crossed`, `eighth`, `nextkind`, `block`, `risen` and `added` of rs/fields.rs.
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
    h->version = 1;      // FILLVERSION
    h->kind = 5;         // FILLKIND
    h->length = *length; // FILLLENGTH
}

uint32_t kind_in(const struct Header *h) {
    return h->kind; // KINDIN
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
    return b.h.kind + 1;    // COPIEDKIND
}

uint32_t rest_after_a_copy(const struct Block *from) {
    struct Block b = *from;
    return b.rest[0] + 1;   // REST
}

__attribute__((noinline)) struct Header made(const uint32_t *v) {
    struct Header h;
    h.version = 1;
    h.length = v[1];
    h.kind = v[0];       // SET
    return h;
}

__attribute__((noinline)) struct Header raised(struct Header h) {
    h.kind += 3;         // RISEN
    return h;
}

__attribute__((noinline)) uint32_t eight_times(struct Header h) {
    return h.kind * 8;   // TIMES
}

uint32_t risen_kind(const uint32_t *v) {
    return eight_times(raised(made(v)));
}

uint32_t version_and_kind(const struct Header *h) {
    return h->version + h->kind; // ADDED
}
