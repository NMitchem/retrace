// Windows for `slice::held`: small functions that format a number into `out`, called with the number made in different ways. clang
// compiles this twice (-O0 and -O2) and `capture.py` single-steps each case natively under lldb, recording the instruction word and
// the registers before every step, from the case function's first instruction until it returns.
#include <stdint.h>

char out[32];
const char LUT[200] =
    "00010203040506070809" "10111213141516171819" "20212223242526272829" "30313233343536373839" "40414243444546474849"
    "50515253545556575859" "60616263646566676869" "70717273747576777879" "80818283848586878889" "90919293949596979899";

// Each writes the digits of n ending at out + 20, last digit first, and returns where the text starts.
// By division by 10 with the remainder as `n % 10`, and as `n - q * 10` the way a hand-written formatter has it.
__attribute__((noinline)) char *utoa10(uint32_t n) { char *p = out + 20; do { *--p = (char)('0' + n % 10); n /= 10; } while (n); return p; }
__attribute__((noinline)) char *utoa10_sub(uint32_t n) {
    char *p = out + 20;
    do { uint32_t q = n / 10; *--p = (char)('0' + (n - q * 10)); n = q; } while (n);
    return p;
}
// By division by 100 and a table of digit pairs, as the standard library's integer formatting has it.
__attribute__((noinline)) char *utoa100(uint32_t n) {
    char *p = out + 20;
    while (n >= 100) { uint32_t r = n % 100; n /= 100; p -= 2; p[0] = LUT[2 * r]; p[1] = LUT[2 * r + 1]; }
    if (n >= 10) { p -= 2; p[0] = LUT[2 * n]; p[1] = LUT[2 * n + 1]; } else { *--p = (char)('0' + n); }
    return p;
}
__attribute__((noinline)) char *utoa100_sub(uint32_t n) {
    char *p = out + 20;
    while (n >= 100) { uint32_t q = n / 100; uint32_t r = n - q * 100; n = q; p -= 2; p[0] = LUT[2 * r]; p[1] = LUT[2 * r + 1]; }
    if (n >= 10) { p -= 2; p[0] = LUT[2 * n]; p[1] = LUT[2 * n + 1]; } else { *--p = (char)('0' + n); }
    return p;
}
__attribute__((noinline)) char *utoa10_64(uint64_t n) { char *p = out + 20; do { *--p = (char)('0' + n % 10); n /= 10; } while (n); return p; }
// A signed number: the digits are those of its magnitude.
__attribute__((noinline)) char *itoa10(int32_t v) {
    uint32_t u = v < 0 ? 0u - (uint32_t)v : (uint32_t)v;
    char *p = utoa10(u);
    if (v < 0) *--p = '-';
    return p;
}
__attribute__((noinline)) int64_t widen(int32_t v) { return v; }

// The number is a constant in the code.
#define BY_CONST(F, N) __attribute__((noinline)) char *const_##F##_##N(void) { return F(N); }
// The number is read from memory that nothing wrote in the window.
#define BY_MEM(F, N) __attribute__((noinline)) char *mem_##F##_##N(void) { return F(mem_##N); }
volatile uint32_t mem_7 = 7, mem_57 = 57, mem_100 = 100, mem_10 = 10, mem_1 = 1, mem_201 = 201, mem_48 = 48, mem_53 = 53, mem_5243 = 5243;

#define ALL(M, F) M(F, 7) M(F, 57) M(F, 100) M(F, 10) M(F, 1) M(F, 201) M(F, 48) M(F, 53) M(F, 5243)
ALL(BY_CONST, utoa10) ALL(BY_CONST, utoa10_sub) ALL(BY_CONST, utoa100) ALL(BY_CONST, utoa100_sub)
ALL(BY_MEM, utoa10) ALL(BY_MEM, utoa100)

// The number is the result of arithmetic on operands that are variables (so they are constants in the window, and not folded).
__attribute__((noinline)) char *sub_2_1_utoa10(void) { volatile uint32_t a = 2, b = 1; return utoa10(a - b); }
__attribute__((noinline)) char *sub_101_100_utoa10(void) { volatile uint32_t a = 101, b = 100; return utoa10(a - b); }
__attribute__((noinline)) char *sub_200_100_utoa100(void) { volatile uint32_t a = 200, b = 100; return utoa100(a - b); }
__attribute__((noinline)) char *sub_200_100_utoa10(void) { volatile uint32_t a = 200, b = 100; return utoa10(a - b); }
__attribute__((noinline)) char *sub_11_1_utoa10_sub(void) { volatile uint32_t a = 11, b = 1; return utoa10_sub(a - b); }
__attribute__((noinline)) char *sub_2_1_utoa100(void) { volatile uint32_t a = 2, b = 1; return utoa100(a - b); }
__attribute__((noinline)) char *add_sub_add(void) { volatile uint32_t a = 3, b = 1; return utoa10((a - b) + b); }
// `& 0xffff` and a sign extension on the way.
__attribute__((noinline)) char *mask_sext(void) {
    volatile uint32_t a = 200, b = 1;
    uint32_t x = a + b;
    x &= 0xffff;
    return utoa10_64((uint64_t)widen((int32_t)x));
}
// A number that is never whole in a register: two halves written apart and read as one.
__attribute__((noinline)) char *halves(void) {
    union { struct { volatile uint32_t lo, hi; } s; uint64_t w; } u;
    u.s.lo = 7; u.s.hi = 1;
    return utoa10_64(u.w);
}
// A number made by arithmetic with a comparison's answer in it. At -O0 the answer is a `cset` into a register that an `add` takes in; at -O2
// it is a `cinc`, and the answer is a select that reads its operand. `flag_plain` has no comparison: the same sum of two loaded values.
volatile uint32_t mem_x = 5, mem_y = 1, mem_b = 1;
__attribute__((noinline)) char *flag_var(void) { uint32_t x = mem_x, y = mem_y; uint32_t f = (y != 0); return utoa10(x - 1 + f); }
__attribute__((noinline)) char *flag_plain(void) { uint32_t x = mem_x, y = mem_y; return utoa10(x - 1 + y); }
// A ceiling division: the number of 4096-byte pages that 1 byte takes.
__attribute__((noinline)) char *pages_var(void) { uint32_t b = mem_b; uint32_t f = (b % 4096 != 0); return utoa10(b / 4096 + f); }
// A number that is negative on the way: 1 - 6.
__attribute__((noinline)) char *neg_1_6(void) { volatile int32_t a = 1, b = 6; return itoa10(a - b); }

typedef char *(*fn)(void);
struct entry { const char *name; fn f; };
#define C_(F, N) { "const_" #F "_" #N, const_##F##_##N },
#define M_(F, N) { "mem_" #F "_" #N, mem_##F##_##N },
#define CALL(M, F) M(F, 7) M(F, 57) M(F, 100) M(F, 10) M(F, 1) M(F, 201) M(F, 48) M(F, 53) M(F, 5243)
#define S_(N) { #N, N },
const struct entry cases[] = {
    CALL(C_, utoa10) CALL(C_, utoa10_sub) CALL(C_, utoa100) CALL(C_, utoa100_sub) CALL(M_, utoa10) CALL(M_, utoa100)
    S_(sub_2_1_utoa10) S_(sub_101_100_utoa10) S_(sub_200_100_utoa100) S_(sub_200_100_utoa10) S_(sub_11_1_utoa10_sub) S_(sub_2_1_utoa100)
    S_(add_sub_add) S_(mask_sext) S_(halves) S_(neg_1_6) S_(flag_var) S_(flag_plain) S_(pages_var)
    { 0, 0 },
};

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    for (const struct entry *e = cases; e->name; e++) {
        const char *a = argv[1], *b = e->name;
        while (*a && *a == *b) { a++; b++; }
        if (!*a && !*b) { e->f(); return 0; }
    }
    return 1;
}
