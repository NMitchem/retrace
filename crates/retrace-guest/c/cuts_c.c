// M67: numbers that C cuts, for the modes of rs/cuts.rs whose names begin with `c_`. Built twice: `-g -O0`, and `-g -O2` with `-DFAST`, where the names end in 2.
#include <arpa/inet.h>
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>
#ifdef FAST
#define F(name) name##2
#else
#define F(name) name##0
#endif

void F(c_byte)(int8_t *p, int x, int y) { *p = x + y; } // CBYTE

uint32_t F(c_addback)(uint32_t x) { return x + 1000; } // CADDBACK

// A sum that waits over a system call before its lowest byte is stored. `getpid` asks the kernel only once.
void F(c_waitcut)(uint8_t *out, const uint32_t *v) {
    uint32_t t = v[0] + v[1] + 29; // CWAITSUM
    getppid();
    *out = t; // CWAITCUT
}

// The mask is after a system call, and what it cuts waited over it in a register.
unsigned F(c_bare)(unsigned x) {
    write(1, ".\n", 2);
    return x & 0xff; // CBARE
}

// The blocks of 4096 bytes that a sum fills, 7707 of 73243: one line calculates them and cuts them, and optimised code shifts between the two.
uint32_t F(c_blocks)(const uint64_t *n) { return (uint16_t)((n[0] + n[1] + 4095) / 4096); } // CBLOCKS
// The same with the division and the cut on the next line: 19914 of 85450.
uint32_t F(c_blocknext)(const uint64_t *n) {
    uint64_t all = n[0] + n[1] + 8191; // CBLOCKSUM
    return (uint16_t)(all / 8192); // CBLOCKCUT
}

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
// A member that has a sign: the lowest 12 bits of 32468 are -300.
struct c_low { int32_t low : 12, high : 20; };
int64_t F(c_twelve)(const struct c_low *n) {
    int32_t made = n->low;
    return made + 1L; // CTWELVE
}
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

// What comes along with a member. Optimised code calculates with all of a word that nothing asks the upper bits of (`mul w8, w9, w8` of `ldr w8`), or shifts a member down with all that lies
// above it. Where the calculated number is used whole once, it takes the member out first (`ubfx`, `and`). Each has a word of members and another number, and the modes are in `came!`.
struct c_half { uint32_t id : 16, len : 16; };
struct c_tag { uint32_t kind : 8, len : 24; };
struct c_nib { uint32_t kind : 4, id : 12, len : 16; };
uint32_t F(c_out);
// The product is used before the call and after it, so a register keeps it over that, and `puts` saves the register: 901.
uint32_t F(c_usedmid)(const struct c_nib *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CUSEDMIDMUL
    F(c_out) = t & 0xfff;
    puts("used");
    return (t + 1) & 0xfff; // CUSEDMID
}
uint32_t F(c_usedbig)(const struct c_big *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CUSEDBIGMUL
    F(c_out) = t & 0xfff;
    puts("used");
    return (t + 1) & 0xfff; // CUSEDBIG
}
uint32_t F(c_usedseg)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CUSEDSEGMUL
    F(c_out) = t & 0xfff;
    puts("used");
    return (t + 1) & 0xfff; // CUSEDSEG
}
// All of the product is used, so the member is taken out: 5 of 901.
uint32_t F(c_takenkept)(const struct c_nib *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CTAKENKEPTMUL
    F(c_out) = t;
    puts("taken");
    return (t + 1) & 0xf; // CTAKENKEPT
}
// Bits from the middle of a product: 238 of 6000, on another line, as a cast, and kept over a call.
uint32_t F(c_hashmid)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CHASHMIDMUL
    return t >> 3 & 0xff; // CHASHMID
}
uint32_t F(c_hashcast)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CHASHCASTMUL
    return (uint8_t)(t >> 3); // CHASHCAST
}
uint32_t F(c_hashkept)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CHASHKEPTMUL
    puts("hash");
    return t >> 3 & 0xff; // CHASHKEPT
}
// The register keeps it over a system call that saves no register, so the steps after that never saw it made.
uint32_t F(c_held)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CHELDMUL
    F(c_out) = t & 0xfff;
    write(1, "held\n", 5);
    return t >> 3 & 0xff; // CHELD
}
// What isn't a sum: the register has all of the word, turned over or moved, when the call saves it. 297, 704 and 12.
uint32_t F(c_eorkept)(const struct c_sized *s, const uint32_t *k) {
    uint32_t t = s->id ^ *k;
    puts("eor");
    return t & 0xfff; // CEORKEPT
}
uint32_t F(c_upkept)(const struct c_sized *s, const uint32_t *k) {
    uint32_t t = s->id << 4;
    puts("up");
    return t & 0xfff; // CUPKEPT
}
uint32_t F(c_shiftkept)(const struct c_mid *s, const uint32_t *k) {
    uint32_t t = s->id;
    puts("down");
    return t & 0xf; // CSHIFTKEPT
}
// The same where a register holds it over a system call that saves none.
uint32_t F(c_eorheld)(const struct c_sized *s, const uint32_t *k) {
    uint32_t t = s->id ^ *k;
    write(1, "held\n", 5);
    return t & 0xfff; // CEORHELD
}
uint32_t F(c_upheld)(const struct c_sized *s, const uint32_t *k) {
    uint32_t t = s->id << 4;
    write(1, "held\n", 5);
    return t & 0xfff; // CUPHELD
}
// The lowest bits of the product after the call, 1904 of 6000, and three of its bits as an index: entry 6.
uint32_t F(c_lowkept)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CLOWKEPTMUL
    puts("low");
    return t & 0xfff; // CLOWKEPT
}
static const uint16_t c_table[8] = {9111, 1117, 2221, 3331, 4441, 5551, 4321, 7771};
uint32_t F(c_tablekept)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CTABLEKEPTMUL
    puts("table");
    return c_table[t >> 3 & 7] + 1; // CTABLEKEPT
}
// The same shift of a whole number, which is still one: 704 of 4800.
uint32_t F(c_upword)(const uint32_t *m, const uint32_t *n) {
    uint32_t t = *m << 4; // CUPWORDUP
    puts("up");
    return t & 0xfff; // CUPWORD
}
// Four times a number that fits in a byte, and the lowest byte of that on another line: 144 of 400.
uint32_t F(c_quadbyte)(const uint32_t *m, const uint32_t *n) {
    uint32_t t = *m * 4; // CQUAD
    puts("quad");
    uint8_t c = (uint8_t)t; // CQUADBYTE
    return c;
}
// A `uint8_t` of 206 and 5 are 211, which another line takes for an `int8_t`: -45. The same of 406, which is -106 there.
int32_t F(c_minus)(const uint8_t *b) {
    uint32_t t = *b + 5; // CMINUS
    puts("minus");
    int8_t c = (int8_t)t; // CMINUSCUT
    return c;
}
int32_t F(c_minusover)(const uint8_t *b) {
    uint32_t t = *b + 200; // CMINUSOVER
    puts("minus");
    int8_t c = (int8_t)t; // CMINUSOVERCUT
    return c;
}
// A number that was made elsewhere, stored as an `int8_t` and read again, with no call between: -19 of 237.
int32_t F(c_signed)(int32_t n) {
    int8_t c = (int8_t)n; // CSIGNED
    return c;
}
uint32_t F(c_lowplus)(const uint32_t *n) { return (uint8_t)*n + 3; } // CLOWPLUS
int32_t F(c_intplus)(const int64_t *n) { return (int32_t)*n + 5; } // CINTPLUS
uint32_t F(c_upthree)(const uint32_t *m, const uint32_t *n) {
    uint32_t t = (*m << 4) + 3; // CUPTHREEUP
    F(c_out) = t;
    return t & 0xfff; // CUPTHREE
}
// Two numbers that are put into one register as a struct, and one of them taken out of it by another function: 300 of {300, 5}, 300 of {0, 300}, and 3 and 0 of {0, 3}.
// And of a bitfield whose upper member begins at bit 12: 300 of {0, 300}, and 300 and 44 of {44, 300}.
struct c_shorts { uint16_t a, b; };
struct c_bytes { uint8_t a, b; };
__attribute__((noinline)) uint32_t F(c_lowshort)(struct c_shorts s) { return s.a; } // CLOWSHORT
__attribute__((noinline)) uint32_t F(c_highshort)(struct c_shorts s) { return s.b; } // CHIGHSHORT
__attribute__((noinline)) uint32_t F(c_highbyte)(struct c_bytes s) { return s.b; } // CHIGHBYTE
__attribute__((noinline)) uint32_t F(c_lowbyte)(struct c_bytes s) { return s.a; } // CLOWBYTE
__attribute__((noinline)) uint32_t F(c_highbits)(struct c_sized s) { return s.len; } // CHIGHBITS
__attribute__((noinline)) uint32_t F(c_lowbits)(struct c_sized s) { return s.id; } // CLOWBITS
uint32_t F(c_pairlow)(const uint32_t *m, const uint32_t *n) { return F(c_lowshort)((struct c_shorts){*m, *n}); }
uint32_t F(c_pairhigh)(const uint32_t *m, const uint32_t *n) { return F(c_highshort)((struct c_shorts){0, *m}); }
uint32_t F(c_bytehigh)(const uint32_t *m, const uint32_t *n) { return F(c_highbyte)((struct c_bytes){0, *m}); }
uint32_t F(c_bytelow)(const uint32_t *m, const uint32_t *n) { return F(c_lowbyte)((struct c_bytes){0, *m}); }
uint32_t F(c_bitshigh)(const uint32_t *m, const uint32_t *n) { return F(c_highbits)((struct c_sized){0, *m}); }
uint32_t F(c_bitsboth)(const uint32_t *m, const uint32_t *n) { return F(c_highbits)((struct c_sized){44, *m}); }
uint32_t F(c_bitslow)(const uint32_t *m, const uint32_t *n) { return F(c_lowbits)((struct c_sized){44, *m}); }
// Members that are counted up in their word: 305 of 300 with one below it, 6 and 2 of 5 with one below it.
struct c_above { uint32_t kind : 8, id : 24; };
uint32_t F(c_belowadd)(const struct c_above *of, const uint32_t *n) { struct c_above *s = (struct c_above *)of; s->id += 5; return s->id & 0xffff; } // CBELOWADD
uint32_t F(c_hiadd)(const struct c_half *of, const uint32_t *n) { struct c_half *s = (struct c_half *)of; s->len += 1; return s->len; } // CHIADD
uint32_t F(c_hisub)(const struct c_half *of, const uint32_t *n) { struct c_half *s = (struct c_half *)of; s->len -= *n; return s->len; } // CHISUB
// Two stores of 2 bytes wrote the word that one load reads: 900.
struct c_half F(c_two);
uint32_t F(c_twostores)(const struct c_half *s, const uint32_t *n) {
    volatile uint16_t *to = (volatile uint16_t *)&F(c_two);
    to[0] = s->id;
    to[1] = s->len;
    puts("two");
    return F(c_two).id * *n & 0xffff; // CTWOSTORES
}
// Two members of one word multiplied with each other: 525 of 2100, which is 7 * 300.
uint32_t F(c_twomem)(const struct c_nib *s, const uint32_t *n) {
    uint32_t t = s->kind * s->id; // CTWOMEMMUL
    return t >> 2 & 0x3ff; // CTWOMEM
}
// An int of two bytes, below 0: 56 of -200, with 100 and 100.
uint32_t F(c_mix)(const uint8_t *a, const int8_t *b) {
    uint32_t t = *a - *b * 3; // CMIXLESS
    return t & 0xff; // CMIX
}
// A mask of bits in the middle, which leaves them where they are: 1904 of 6000.
uint32_t F(c_maskmid)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CMASKMIDMUL
    return t & 0xff0; // CMASKMID
}
// The same of two whole numbers, and of a member that was taken out: 238 of 6000, 1 and 4 of 900.
uint32_t F(c_hashword)(const uint32_t *m, const uint32_t *n) {
    uint32_t t = *m * *n; // CHASHWORDMUL
    return t >> 3 & 0xff; // CHASHWORD
}
uint32_t F(c_takenmid)(const struct c_nib *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CTAKENMIDMUL
    F(c_out) = t;
    return t >> 2 & 0xf; // CTAKENMID
}
uint32_t F(c_takenlow)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CTAKENLOWMUL
    F(c_out) = t;
    return t & 0xf; // CTAKENLOW
}
// A shift by a register, of a member in its word: 1200.
uint32_t F(c_shiftreg)(const struct c_sized *s, const uint32_t *by) { return (s->id << *by) & 0xfff; } // CSHIFTREG
// Members of 16 and of 8 bits, which a cast takes the numbers of: 900, 900, 309 and 150. And 132 of the 900 of a member that was taken out.
uint32_t F(c_halfmul)(const struct c_half *s, const uint32_t *n) { return (uint16_t)(s->id * *n); } // CHALFMUL
uint32_t F(c_half3)(const struct c_half *s, const uint32_t *n) { return (uint16_t)(s->id * 3); } // CHALF3
uint32_t F(c_halfsum)(const struct c_half *s, const struct c_half *t) { return (uint16_t)(s->id + t->id); } // CHALFSUM
uint32_t F(c_kind3)(const struct c_tag *t, const uint32_t *n) { return (uint8_t)(t->kind * 3); } // CKIND3
// A cast inside a sum, which optimised code leaves out where one instruction shifts and adds, or multiplies and adds.
uint32_t F(c_nibsum)(const uint32_t *b, const uint32_t *c) { return (uint8_t)(*b + (uint8_t)(*c << 4)); } // CNIBSUM
uint32_t F(c_cellof)(const uint32_t *y, const uint32_t *x) { return (uint16_t)((uint16_t)(*y * *y) + *x); } // CCELLOF
uint32_t F(c_takencast)(const struct c_sized *s, const uint32_t *n) {
    uint32_t t = s->id * *n; // CTAKENCASTMUL
    F(c_out) = t;
    return (uint8_t)t; // CTAKENCAST
}

unsigned F(c_plusb)(unsigned n)
{
    unsigned char b = n;
    return b + 1; // CPLUSB
}

// Two numbers that sscanf reads out of a text.
long F(c_meter)(const char *readings)
{
    long previous = 0, current = 0;
    sscanf(readings, "%ld %ld", &previous, &current);
    return previous - current; // CMETER
}
