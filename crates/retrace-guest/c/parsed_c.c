// M67: numbers of a text in C, and members of a bitfield, built `-g -O2`. For the modes of rs/parsed.rs that call them.
#include <stdio.h>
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

/// Two members in one word. A shift that keeps only `id` pushes `len` out of the register, and nothing in the code says that they are two numbers.
struct seg { unsigned id : 12, len : 20; };

void segs(struct seg *of) {
    of[0] = (struct seg){7, 1000003};
    of[1] = (struct seg){300, 1000003};
    of[2] = (struct seg){9, 1000003};
}

unsigned segkey(const struct seg *s, unsigned x) {
    return s->id << 20 | x; // SEGKEY
}

unsigned segtop(const struct seg *s, unsigned x) {
    return s->id << 20; // SEGTOP
}

/// The shift and the cut are one instruction, and 12 bits moved up by 4 are 16.
unsigned segshort(const struct seg *s, unsigned x) {
    return (unsigned short)(s->id << 4); // SEGSHORT
}

/// A sum needs no more than the lowest bits, so the compiler adds to the whole word.
unsigned segsum(const struct seg *s, unsigned x) {
    return (s->id << 20) + x; // SEGSUM
}

unsigned segnext(struct seg *s, unsigned x) {
    return ++s->id; // SEGNEXT
}

unsigned seglonger(struct seg *s, unsigned x) {
    return ++s->len; // SEGLONGER
}

/// Up by as many places as it lies above the bottom, which only takes a mask.
unsigned segplace(struct seg *s, unsigned x) {
    return s->len << 12; // SEGPLACE
}

/// Two members where they lie: a sum of the words, and a mask after it.
unsigned pagesum(const struct seg *s, const struct seg *t) {
    return (s->len + t->len) << 12; // PAGESUM
}

/// A shift that loses bits of the member too.
unsigned segshift(struct seg *s, unsigned x) {
    return s->id << 22; // SEGSHIFT
}

/// The program puts the members together itself.
void segput(struct seg *s, unsigned id, unsigned len) {
    *s = (struct seg){id, len};
}

/// One member of three is cleared in its place, which takes no number out.
struct seg3 { unsigned id : 12, len : 18, last : 2; };

void lastclear(struct seg3 *s) {
    s->last = 0;
}

void idclear(struct seg3 *s) {
    s->id = 0;
}

unsigned lenup(const struct seg3 *s, unsigned x) {
    return (unsigned)s->len << 14; // LENUP
}

struct px { unsigned short r : 5, g : 6, b : 5; };

void pxput(struct px *p, unsigned r, unsigned g, unsigned b) {
    *p = (struct px){r, g, b};
}

struct px pxof(unsigned r, unsigned g, unsigned b) {
    return (struct px){r, g, b};
}

/// In a register over a system call, which saves all 8 bytes of that.
void pxkeep(struct px p, struct px *to) {
    puts("-");
    *to = p;
}

unsigned red(const struct px *p) {
    return (unsigned char)(p->r << 5); // RED
}

/// A header as a network has it, turned in its place.
void segturn(unsigned *word) {
    *word = __builtin_bswap32(*word);
}

/// The neighbour can be all ones.
int segsigned(const struct seg *s) {
    return (int)(s->id << 20); // SEGSIGNED
}

/// The same instructions for a number that is all of its word.
unsigned ahead(const unsigned *n, unsigned x) {
    return (n[0] + 1) % 16; // AHEAD
}

static const struct seg SEGS[] = {{7, 1000003}, {300, 1000003}, {9, 1000003}};

unsigned segat(unsigned at, unsigned x) {
    return SEGS[at].id << 20 | x; // SEGAT
}

/// A product in one byte, and one in two with 1 added, are one instruction each too.
unsigned u8dbl(unsigned n) {
    return (unsigned char)((unsigned char)n * 2); // U8DBL
}

unsigned u16dblinc(unsigned n) {
    return (unsigned short)((unsigned short)n * 2 + 1); // U16DBLINC
}

/// The same instruction puts one number beside another.
unsigned nibbles(unsigned a, unsigned b) {
    return (a & 15) << 4 | (b & 15); // NIBBLES
}

/// Both from memory.
unsigned packed(const unsigned *n, unsigned x) {
    return (unsigned char)(n[0] << 4 | (n[1] & 15)); // PACKED
}

static const unsigned long long RING[32] = {11, 12, 13, 14, 15, 16, 17, 18, 45, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42};

/// An index that a mask left, and that is multiplied by 8 for the address.
unsigned ring(unsigned n) {
    return (unsigned)RING[n & 31] * 3; // RING
}
