// A thread that spins while the thread it waits for cannot run (M52 §3j, Task 7's fixture). Main spins on a flag a
// created thread would set. Natively the thread runs in parallel and the program exits 0 at once. Under a
// cooperative single-vCPU scheduler the child never runs, because main's spin reaches no landmark: that is the
// documented threads limit, and retrace's stall line names it.
//
// M64 modes (argv[1]); each creates the setter thread first, so a thread is ready while main runs:
//   callspin  - the same spin, through a noinline function: the pc visits more than one address.
//   compute   - N steps of an LCG, then prints it: long work that does leave its loop.
//   memcount  - counts a static to N in memory with identical loop-head registers every pass: only memory moves.
//   regcount  - spins on the flag with a register counter: registers never repeat, so it is never proven.
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
static volatile int flag;
static void *setter(void *a) { flag = 1; return 0; }
// `sleeper` (final-review I3): the child sleeps an hour before it sets the flag, so it is timed-blocked, not
// ready (main's own usleep(1000) is what lets it start and block). It only wakes in a settle that main's spin never reaches; the line must still name it.
static void *sleeping_setter(void *a) { sleep(3600); flag = 1; return 0; }

// M64: a fixed computation on a small local array; the same registers and memory at each return.
static __attribute__((noinline)) unsigned spin_step(void) {
    volatile unsigned a[4] = {1, 2, 3, 4};
    unsigned s = 0;
    for (int i = 0; i < 4; i++) s += a[i] * (unsigned)(i + 1);
    return s;
}

// M64: N for `compute` and `memcount`, chosen so the native run takes 5 to 8 s at -O0 on this Mac.
#define COMPUTE_N 6300000000ULL
#define MEMCOUNT_N 23000000000UL
static volatile unsigned long counter;

int main(int argc, char **argv) {
    pthread_t t;
    const char *mode = argc > 1 ? argv[1] : "";
    int sleeper = !strcmp(mode, "sleeper");
    pthread_create(&t, 0, sleeper ? sleeping_setter : setter, 0);
    // The child only runs once main blocks; a short sleep lets it start and block in its own sleep.
    if (sleeper) usleep(1000);
    if (!strcmp(mode, "callspin")) {
        while (!flag) spin_step();
    } else if (!strcmp(mode, "compute")) {
        unsigned long long x = 1;
        for (unsigned long long i = 0; i < COMPUTE_N; i++) x = x * 6364136223846793005ULL + 1442695040888963407ULL;
        printf("compute %llx\n", x);
    } else if (!strcmp(mode, "memcount")) {
        volatile unsigned long *c = &counter;
        unsigned long n = MEMCOUNT_N;
        __asm__ volatile(
            "1:\n"
            "ldr x11, [%0]\n"
            "add x11, x11, #1\n"
            "str x11, [%0]\n"
            "cmp x11, %1\n"
            "mov x11, xzr\n"
            "b.lo 1b\n"
            : : "r"(c), "r"(n) : "x11", "cc", "memory");
        printf("memcount %lu\n", counter);
    } else if (!strcmp(mode, "regcount")) {
        volatile int *f = &flag;
        unsigned long counter_reg = 0;
        __asm__ volatile(
            "1:\n"
            "ldr w9, [%1]\n"
            "add %0, %0, #1\n"
            "cbz w9, 1b\n"
            : "+r"(counter_reg) : "r"(f) : "x9", "memory");
    } else {
        while (!flag) { /* spin: no syscall, no landmark */ }
    }
    pthread_join(t, 0);
    printf("stall_dyn done\n");
    return 0;
}
