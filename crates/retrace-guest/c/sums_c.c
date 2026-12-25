// M67: sums of a number and of members of a bitfield, for the modes `sum_..` of rs/parsed.rs. Built `-g -O0` for `parsed` and `-g -O2` for `parsed_o`: only optimised code adds to the word
// that a member lies in. `n` is 45, 7, 8, 1000, 70021 and 0, from a file.

#include <stdio.h>

unsigned sum_up7(const unsigned *n, unsigned x) { return (n[0] + 7) & ~7u; } // UP7
unsigned sum_up8(const unsigned *n, unsigned x) { return (n[0] + 8) & ~7u; } // UP8
unsigned sum_up16(const unsigned *n, unsigned x) { return (n[0] + 16) & ~15u; } // UP16
unsigned sum_by15(const unsigned *n, unsigned x) { return (n[0] + 15) / 16; } // BY15
unsigned sum_by8(const unsigned *n, unsigned x) { return (n[0] + 8) / 8; } // BY8
unsigned sum_dn1(const unsigned *n, unsigned x) { return (n[0] - 1) & ~7u; } // DN1
unsigned sum_dn7(const unsigned *n, unsigned x) { return n[0] & ~7u; } // DN7
unsigned sum_dn8(const unsigned *n, unsigned x) { return (n[0] - 8) & ~7u; } // DN8
unsigned sum_dbl(const unsigned *n, unsigned x) { return (n[0] + n[0]) & ~7u; } // DBL
unsigned sum_upm7(const unsigned *n, unsigned x) { return (n[0] + n[1]) & ~7u; } // UPM7
unsigned sum_upm8(const unsigned *n, unsigned x) { return (n[0] + n[2]) & ~7u; } // UPM8
unsigned sum_shm7(const unsigned *n, unsigned x) { return (n[0] + n[1]) >> 3; } // SHM7
unsigned sum_shm8(const unsigned *n, unsigned x) { return (n[0] + n[2]) >> 3; } // SHM8
unsigned sum_mmn(const unsigned *n, unsigned x) { return (n[3] - n[0]) & ~7u; } // MMN
unsigned sum_selfs(const unsigned *n, unsigned x) { return (n[0] + (n[0] >> 3)) & ~7u; } // SELFS
unsigned sum_mul3(const unsigned *n, unsigned x) { return n[0] * 3 / 8; } // MUL3
unsigned sum_mul24(const unsigned *n, unsigned x) { return n[0] * 24 / 16; } // MUL24
unsigned sum_neg(const unsigned *n, unsigned x) { return -n[0] & ~7u; } // NEG
unsigned sum_neg3(const unsigned *n, unsigned x) { return -n[0] >> 3; } // NEG3
unsigned sum_xor(const unsigned *n, unsigned x) { return ((n[0] ^ 7) + 8) >> 3; } // XOR
unsigned sum_pgup(const unsigned *n, unsigned x) { return (n[4] + 0xfff) >> 12; } // PGUP
unsigned sum_pgnx(const unsigned *n, unsigned x) { return (n[4] + 0x1000) >> 12; } // PGNX
unsigned sum_pgmk(const unsigned *n, unsigned x) { return (n[4] + 0x1000) & ~0xfffu; } // PGMK
unsigned sum_two(const unsigned *n, unsigned x) { return ((n[0] + 3) * 5) >> 2; } // TWO
unsigned sum_sub(const unsigned *n, unsigned x) { return (n[0] + 8 - n[1]) & ~7u; } // SUB
unsigned sum_add0(const unsigned *n, unsigned x) { return (n[0] + n[5]) & ~7u; } // ADD0
unsigned sum_carry(const unsigned *n, unsigned x) { return (n[0] + n[0] + 1) >> 1; } // CARRY
unsigned sum_avg(const unsigned *n, unsigned x) { return (n[0] + n[1]) / 2; } // AVG
unsigned sum_shl(const unsigned *n, unsigned x) { return ((n[0] << 1) + 2) & ~3u; } // SHL
unsigned sum_hi(const unsigned *n, unsigned x) { return (n[4] + 1) >> 16; } // HI

/// Every bit of a number that fits is all of it, whatever the mask can clear.
unsigned nextin12(const unsigned *n) { return (n[0] + 1) & 0xfff; } // NEXTIN12

/// 300 and 1000003 in the word 4096012588, which is no number of the program's.
struct seg { unsigned id : 12, len : 20; };

unsigned sum_len1(const struct seg *s, unsigned x) { return s->len + 1; } // LEN1
unsigned sum_lenm(const struct seg *s, unsigned x) { return s->len + x; } // LENM
unsigned sum_lend(const struct seg *s, unsigned x) { return s->len - 1; } // LEND
unsigned sum_len3(const struct seg *s, unsigned x) { return s->len * 3; } // LEN3
unsigned sum_lenid(const struct seg *s, unsigned x) { return s->len + s->id; } // LENID
unsigned sum_lens(const struct seg *s, unsigned x) { return (s->len + 1) << 12; } // LENS
unsigned sum_lenand(const struct seg *s, unsigned x) { return (s->len + 1) & ~7u; } // LENAND
unsigned sum_len8(const struct seg *s, unsigned x) { return (s->len + 8) & ~7u; } // LEN8
unsigned sum_half(const struct seg *s, unsigned x) { return s->len / 2; } // HALF
unsigned sum_halfu(const struct seg *s, unsigned x) { return (s->len + 1) / 2; } // HALFU
unsigned sum_lenby(const struct seg *s, unsigned x) { return ((s->len + x) & ~7u) + s->id; } // LENBY
unsigned sum_lenpp(const struct seg *s, unsigned x) { struct seg *q = (struct seg *)s; q->len++; return q->len << 12; } // LENPP

/// The sum of two members in a register over a system call: optimised code adds the words.
unsigned sum_idsum(const struct seg *s, unsigned x) {
    unsigned sum = s[0].id + s[1].id;
    puts("-");
    return sum << 20; // IDSUM
}

/// A short struct in a register over a system call, which saves all 8 bytes of that.
struct px { unsigned short r : 5, g : 6, b : 5; };

static __attribute__((noinline)) unsigned px27(struct px p) {
    puts("-");
    return (unsigned)p.r << 27; // PX27
}

unsigned sum_px27(const struct px *p, unsigned x) { return px27(*p); }

/// A member up to where it lies, which only takes the mask that rounds a number down.
struct kind { unsigned kind : 3, len : 29; };

unsigned sum_len3up(const struct kind *s, unsigned x) { return s->len << 3; } // LEN3UP

/// The member of another word, which a mask can leave in its place there. The program has the word again after that.
void segadd(struct seg *s, const struct seg *t) { s->len += t->len; }
