// M64: Quarantine's getinfo_fd (0x52) and setinfo_fd (0x53) through __mac_syscall, probed the way
// the native probes q52.c / q53.c / q52hi.c did. One line per probe.
//   qtn_dyn getinfo <plain> <quarantined>
//   qtn_dyn setinfo <file>
//   qtn_dyn kq
//   qtn_dyn fcopyfile <src> <dst>
//   qtn_dyn ffsctl <file>     (an IOC_VOID command copyfile never makes: refused)
#include <copyfile.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <sys/mman.h>
#include <unistd.h>
int ffsctl(int, unsigned long, void *, unsigned int);
int __mac_syscall(const char *policy, int call, void *arg);
struct get_arg { long fd; size_t *lenp; char *buf; };
struct set_arg { long fd; size_t len; const char *buf; };

static void show(const char *buf, int n) {
    printf(" buf=\"");
    for (int i = 0; i < n && i < 80; i++) putchar(buf[i] ? buf[i] : '|');
    printf("\"");
}
static void get(const char *what, long fd, size_t len0, int nullbuf) {
    char buf[0x200]; memset(buf, 0xAA, sizeof buf);
    size_t len = len0;
    struct get_arg a = { fd, &len, nullbuf ? NULL : buf };
    errno = 0;
    int r = __mac_syscall("Quarantine", 0x52, &a);
    int e = errno;
    int n = 0; while (n < (int)sizeof buf && (unsigned char)buf[n] != 0xAA) n++;
    printf("%s r=%d errno=%d len=%#zx->%#zx", what, r, e, len0, len);
    show(buf, n);
    printf("\n");
}
static void set(const char *what, long fd, const char *buf, size_t len) {
    struct set_arg a = { fd, len, buf };
    errno = 0;
    int r = __mac_syscall("Quarantine", 0x53, &a);
    printf("%s r=%d errno=%d\n", what, r, errno);
}
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    const char *mode = argv[1];
    if (!strcmp(mode, "getinfo") && argc >= 4) {
        int plain = open(argv[2], O_RDONLY), q = open(argv[3], O_RDONLY), dir = open(".", O_RDONLY);
        int p[2]; pipe(p);
        get("plain", plain, 0x180, 0);
        get("quarantined", q, 0x180, 0);
        get("short4", q, 4, 0);
        get("directory", dir, 0x180, 0);
        get("pipe", p[0], 0x180, 0);
        get("fd99", 99, 0x180, 0);
        get("fd-1", -1, 0x180, 0);
        get("hibits", (long)(((unsigned long)0xdead << 32) | (unsigned)q), 0x180, 0);
        get("nullbuf-plain", plain, 0x180, 1);
        get("nullbuf-quarantined", q, 0x180, 1);
        // straddle: a buffer whose label crosses a 16 KiB page boundary inside a 32 KiB mapping
        char *m = mmap(NULL, 0x8000, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
        if (m == MAP_FAILED) { perror("mmap"); return 1; }
        char *b = m + 0x4000 - 8;
        size_t len = 0x180;
        struct get_arg a = { q, &len, b };
        errno = 0;
        int r = __mac_syscall("Quarantine", 0x52, &a);
        int e = errno;
        printf("straddle r=%d errno=%d len=%#x->%#zx", r, e, 0x180, len);
        int n = (r == 0 && len < 0x200) ? (int)len : 0;
        show(b, n);
        printf("\n");
    } else if (!strcmp(mode, "setinfo") && argc >= 3) {
        int f = open(argv[2], O_RDONLY);
        int p[2]; pipe(p);
        static const char label[] = "q/0081;674e1c00;retrace-test;";
        set("label", f, label, sizeof label);
        set("pipe", p[0], label, sizeof label);
        set("fd99", 99, label, sizeof label);
        set("hibits", (long)(((unsigned long)0xdead << 32) | (unsigned)f), label, sizeof label);
        set("hello", f, "hello", 6);
        set("nullbuf", f, NULL, sizeof label);
        set("len0", f, label, 0);
    } else if (!strcmp(mode, "kq")) {
        int kq = kqueue();
        get("kqueue", kq, 0x180, 0);
    } else if (!strcmp(mode, "ffsctl") && argc >= 3) {
        int f = open(argv[2], O_RDONLY);
        // _IO('A', 99) = 0x20004163, IOC_VOID: data is a value (0), not a pointer.
        long r = ffsctl(f, 0x20004163UL, (void *)0, 0u);
        printf("ffsctl r=%ld errno=%d\n", r, errno);
    } else if (!strcmp(mode, "fcopyfile") && argc >= 4) {
        int s = open(argv[2], O_RDONLY), d = open(argv[3], O_WRONLY);
        int r = fcopyfile(s, d, NULL, COPYFILE_ALL);
        printf("fcopyfile r=%d\n", r);
        close(s); close(d);
        FILE *f = fopen(argv[3], "r");
        char buf[256] = {0};
        size_t n = f ? fread(buf, 1, sizeof buf - 1, f) : 0;
        printf("dst=%zu:%s", n, buf);
        if (f) fclose(f);
    } else return 2;
    return 0;
}
