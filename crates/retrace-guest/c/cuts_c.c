// M67: numbers that C cuts, for the modes of rs/cuts.rs whose names begin with `c_`. Built twice: `-g -O0`, and `-g -O2` with `-DFAST`, where the names end in 2.
#include <arpa/inet.h>
#include <stdint.h>
#ifdef FAST
#define F(name) name##2
#else
#define F(name) name##0
#endif

void F(c_byte)(int8_t *p, int x, int y) { *p = x + y; } // CBYTE

// A port in network order, as a socket's address has it: `htons` and `ntohs` of the SDK turn the two bytes by `x << 8 | x >> 8` where the compiler does not optimise.
struct c_addr { uint16_t family, port; uint32_t ip; };
uint16_t F(c_next)(const uint16_t *p) { return *p + 1; } // CNEXT
uint16_t F(c_plus)(const uint16_t *p) { return p[0] + p[1]; } // CPLUS
uint16_t F(c_size)(const uint32_t *p) { return p[0] + p[1]; } // CSIZE
void F(c_fill)(struct c_addr *a, uint16_t port) { a->port = htons(port); } // CFILL
uint16_t F(c_port)(const struct c_addr *a) { return ntohs(a->port); }
uint16_t F(c_raw)(const struct c_addr *a) { return a->port; }

struct c_bits { unsigned a : 5, b : 6, c : 9, d : 12; };
void F(c_bits)(struct c_bits *s, unsigned x, unsigned y) { s->b = x + y; } // CBITS
unsigned F(c_bit6)(const struct c_bits *s) { return s->b; } // CBIT6

// A size of 12 bits below another member, which an optimising compiler multiplies in its word.
struct c_sized { unsigned id : 12, len : 20; };
void F(c_triple)(struct c_sized *s) { s->id *= 3; } // CTRIPLE
unsigned F(c_id)(const struct c_sized *s) { return s->id; } // CID
void F(c_sizes)(struct c_sized *s, const unsigned *v) { s->id = v[0]; s->len = v[1]; }
unsigned F(c_after)(const struct c_sized *s) { return (s->id + 1) & 0xfff; } // CAFTER
void F(c_triplec)(struct c_bits *s) { s->c *= 3; } // CTRIPLEC
unsigned F(c_c)(const struct c_bits *s) { return s->c; } // CC

// A member above another one and below a third, with a factor that is not known when it is compiled: the compiler shifts all that lies above it down with it and multiplies that.
struct c_mid { uint32_t kind : 8, id : 12, len : 12; };
void F(c_midtimes)(struct c_mid *s, uint32_t n) { s->id *= n; } // CMIDTIMES
uint32_t F(c_midid)(const struct c_mid *s) { return s->id; }
uint32_t F(c_midread)(const struct c_mid *s, uint32_t n) { return s->id * n & 0xfff; } // CMIDREAD
// The same in 8 bytes, of which the compiler multiplies 4: they end above the member, and below the end of the word.
struct c_big { uint64_t kind : 26, id : 12, len : 26; };
uint32_t F(c_bigread)(const struct c_big *s, uint32_t n) { return s->id * n & 0xfff; } // CBIGREAD
// A narrow member that a wider one is added to.
struct c_wide { uint32_t kind : 12, id : 8, len : 12; };
void F(c_wideput)(struct c_wide *s, uint32_t id, uint32_t len) {
    s->id = id;
    s->len = len;
}
void F(c_widesum)(struct c_wide *s) { s->id = s->id * 5 + s->kind; } // CWIDESUM
uint32_t F(c_wideid)(const struct c_wide *s) { return s->id; }
// No type has 24 bits.
struct c_frame { uint32_t len : 24, type : 8; };
uint32_t F(c_next24)(const struct c_frame *s) { return (s->len + 1) & 0xffffff; } // CNEXT24

// A struct of three in one register: the compiler clears what lies above it before it hands it on.
struct c_three { uint16_t a, b, c; };
__attribute__((noinline)) struct c_three F(c_with)(const uint16_t *v) { return (struct c_three){9, v[0] + v[1], 4}; } // CWITH
__attribute__((noinline)) uint8_t F(c_upper)(struct c_three d) { return d.b >> 8; } // CUPPER
unsigned F(c_passes)(const uint16_t *v) { return F(c_upper)(F(c_with)(v)); } // CPASSES
// The same byte twice, first with the member above it, which is not what is returned. In C the compiler would read it once.
__attribute__((noinline)) uint8_t F(c_both)(struct c_three d, uint32_t *rest) {
    uint64_t all = 0;
    uint32_t above, b;
    __builtin_memcpy(&all, &d, sizeof d);
    __asm__("lsr %x0, %x1, #24" : "=r"(above) : "r"(all)); // CREST
    *rest = above;
    __asm__("ubfx %w0, %w1, #24, #8" : "=r"(b) : "r"(all)); // CTAKE
    return b;
}
unsigned F(c_passboth)(const uint16_t *v, uint32_t *rest) { return F(c_both)(F(c_with)(v), rest); } // CPASSBOTH
