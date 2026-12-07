// M64: Hypervisor.framework services an EL1 `hvc #0` as an SMCCC call when the low 32 bits of x0 are in
// 0xC100_0000..=0xC1FF_FFFF, replacing x0 with 0xffffffff. A syscall whose first argument is a pointer in
// that window (a 16 KiB MAP_FIXED page at 0x3C1000000: the 4 GiB page-zero rules out 0xC1000000 itself, and
// HVF looks at the low 32 bits only) used to reach retrace with x0 = -1: access() answered EFAULT and
// sigaltstack() likewise. Natively both succeed. One line per call: `<call>=<ret> errno=<errno or 0>`.
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

int main(void) {
    void *want = (void *)0x3C1000000ull;
    char *p = mmap(want, 0x4000, PROT_READ | PROT_WRITE, MAP_FIXED | MAP_PRIVATE | MAP_ANON, -1, 0);
    if (p != want) { printf("mmap failed errno=%d\n", errno); return 1; }
    p[0] = '/'; p[1] = 0;
    errno = 0;
    int r = access(p, F_OK);
    int e = r ? errno : 0;
    printf("access=%d errno=%d\n", r, e);
    // A valid stack_t at p (overwrites the path, which is no longer needed).
    stack_t ss; ss.ss_sp = p + 0x1000; ss.ss_size = 0x8000; ss.ss_flags = 0;
    memcpy(p, &ss, sizeof ss);
    errno = 0;
    r = sigaltstack((stack_t *)p, NULL);
    e = r ? errno : 0;
    printf("sigaltstack=%d errno=%d\n", r, e);
    return 0;
}
