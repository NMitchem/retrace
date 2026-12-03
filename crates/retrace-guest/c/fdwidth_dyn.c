// M63: a descriptor operand is an `int`: only the low 32 bits of its register name the descriptor, and the upper
// half is whatever the caller left there (Rust packs two descriptors into one register). Each call below goes
// through a raw `svc` with garbage in the upper half of the descriptor register, on a pipe and on a regular file:
// the call must act on the real descriptor, the model of that descriptor (open, closed, reused) must follow it,
// and a descriptor number closed this way must be free for the next `open` to take. argv[1] is a file path.
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define G 0xdead00000000UL

// A BSD syscall by number: the result, or -errno.
static long raw(long num, long a, long b, long c) {
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x16 __asm__("x16") = num;
    long err;
    __asm__ volatile("cmp xzr, xzr\n\tsvc #0x80\n\tcset %1, cs"
                     : "+r"(x0), "=r"(err) : "r"(x1), "r"(x2), "r"(x16) : "memory", "cc");
    return err ? -x0 : x0;
}
#define RD(fd, buf, n) raw(3, (long)((unsigned long)(fd) | G), (long)(buf), (n))
#define WR(fd, buf, n) raw(4, (long)((unsigned long)(fd) | G), (long)(buf), (n))
#define CL(fd) raw(6, (long)((unsigned long)(fd) | G), 0, 0)
#define GETFL(fd) raw(92, (long)((unsigned long)(fd) | G), 3, 0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    char buf[16] = {0};
    int p[2];
    if (pipe(p)) return 1;
    printf("pipe write=%ld\n", WR(p[1], "abc", 3));
    printf("pipe getfl read end=%ld write end=%ld\n", GETFL(p[0]) & 3, GETFL(p[1]) & 3);
    printf("pipe read=%ld %.3s\n", RD(p[0], buf, 16), buf);
    printf("pipe close write=%ld\n", CL(p[1]));
    printf("pipe read after the write end closed=%ld\n", RD(p[0], buf, 16)); // EOF, not a wait
    printf("pipe write on the closed end=%ld\n", WR(p[1], "x", 1));          // EBADF
    printf("pipe close read=%ld\n", CL(p[0]));
    int f = open(argv[1], O_RDWR | O_CREAT | O_TRUNC, 0600);
    printf("a closed number is reused: %d\n", f == p[0]); // the lowest free descriptor is the read end's number
    printf("file getfl=%ld\n", GETFL(f) & 3);
    printf("file write=%ld\n", WR(f, "hello", 5));
    printf("file close=%ld\n", CL(f));
    printf("file read after close=%ld\n", RD(f, buf, 16)); // EBADF
    int g = open(argv[1], O_RDONLY);
    printf("file reopened on the same number: %d\n", g == f);
    printf("file read=%ld %.5s\n", RD(g, buf, 16), buf);
    printf("file close=%ld\n", CL(g));
    // Descriptor-valued scalars are ints too: dup2's target slot and F_DUPFD's minimum, with garbage above them.
    int h = open(argv[1], O_RDONLY);
    printf("dup2 to a slot with garbage above it=%ld\n", raw(90, (long)((unsigned long)h | G), (long)(20UL | G), 0));
    printf("read through the dup=%ld %.5s\n", RD(20, buf, 16), buf);
    printf("F_DUPFD with a minimum with garbage above it=%ld\n", raw(92, (long)((unsigned long)h | G), 0, (long)(30UL | G)));
    printf("close the dups=%ld %ld %ld\n", CL(20), CL(30), CL(h));
    return 0;
}
