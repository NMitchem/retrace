// Shared file mappings (crates/retrace-box/src/shared.rs): what a program reads through one after the file changes, and what reaches the file when it stores through one.
// Usage: sharedmap_dyn <mode> <file>. Every mode makes the file itself. sharedmap_e2e runs each natively and under retrace and compares.
#include <arpa/inet.h>
#include <pthread.h>
#include <fcntl.h>
#include <glob.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <poll.h>
#include <sys/event.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/uio.h>
#include <sys/select.h>
#include <sched.h>
#include <sys/random.h>
#include <sys/time.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

#define PG 16384
extern char **environ;

static void die(const char *what) { perror(what); exit(2); }

static int make(const char *path, size_t len) {
    int fd = open(path, O_RDWR | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) die("open");
    static char a[PG];
    memset(a, 'a', sizeof a);
    for (size_t at = 0; at < len; at += PG)
        if (write(fd, a, len - at < PG ? len - at : PG) < 0) die("write");
    return fd;
}

static char *map(int fd, size_t len, int prot, int flags) {
    char *p = mmap(0, len, prot, flags, fd, 0);
    if (p == MAP_FAILED) die("mmap");
    return p;
}

// Long enough for another process to write, with no call of this program in it.
static void spin(void) { volatile unsigned long x = 0; for (unsigned long i = 0; i < 200000000UL; i++) x += i; }

static void *sleeper(void *a) { usleep(400000); return a; }

static pid_t spawn(char *self, const char *mode, const char *file, const char *arg, int in) {
    pid_t pid;
    char *av[] = {self, (char *)mode, (char *)file, (char *)arg, 0};
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    if (in >= 0) posix_spawn_file_actions_adddup2(&fa, in, 0);
    if (posix_spawn(&pid, self, &fa, 0, av, environ)) die("spawn");
    return pid;
}

static void wait_for(pid_t pid) {
    int st = 0;
    if (waitpid(pid, &st, 0) != pid || st) die("child");
}

static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;

// Two bytes, printable: a zero shows as '0'.
static void show(const char *what, const char *p) {
    printf("%s=%c%c\n", what, p[0] ? p[0] : '0', p[1] ? p[1] : '0');
    fflush(stdout);
}

int main(int argc, char **argv) {
    const char *mode = argv[1], *path = argv[2];
    int rw = PROT_READ | PROT_WRITE;
    if (!strcmp(mode, "child")) return 0;
    // A child that stores through a mapping of its own; `child_store_tell` then says so on standard output and lives until a byte arrives.
    if (!strncmp(mode, "child_store", 11)) {
        int w = open(path, O_RDWR);
        struct stat st;
        char g;
        if (w < 0 || fstat(w, &st)) die("child open");
        map(w, st.st_size, rw, MAP_SHARED)[5] = 'N';
        if (mode[11] && (write(1, "x", 1) != 1 || read(0, &g, 1) != 1)) die("child tell");
        return 0;
    }
    // A child with a slot of its own, 8 bytes beside the program's: it counts in it and looks whether each number is still there a little later.
    if (!strcmp(mode, "child_slot")) {
        int w = open(path, O_RDWR), lost = 0;
        volatile long *p = (volatile long *)map(w, PG, rw, MAP_SHARED);
        for (long i = 1; i <= 2000; i++) { p[1] = i; usleep(200); if (p[1] != i) lost++; }
        return lost != 0;
    }
    // Started beside the program: takes the lock when the program gives it up, and reads the file at once, then ten times more.
    if (!strcmp(mode, "reader_beside")) {
        char lock[1024], ans[1024], g = '?';
        struct stat st;
        snprintf(lock, sizeof lock, "%s.lock", path);
        snprintf(ans, sizeof ans, "%s.ans", path);
        while (stat(lock, &st)) usleep(1000);
        int w = open(lock, O_RDWR);
        usleep(20000);
        struct flock l = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
        if (fcntl(w, F_SETLKW, &l)) die("lock");
        int fd = open(path, O_RDONLY);
        FILE *f = fopen(ans, "w");
        for (int i = 0; i < 11; i++) {
            if (i) usleep(100000);
            if (pread(fd, &g, 1, 5) != 1) die("read");
            fputc(g, f);
        }
        fclose(f);
        return 0;
    }
    // Started beside the program, reading what it stores with no lock: `reader_counter` must see a 64-bit number whole, 0 or -1; `reader_header` must never see a
    // count before the entry it counts. Each says it is ready with a file and ends when the program makes another, writing how often it was wrong.
    if (!strcmp(mode, "reader_counter") || !strcmp(mode, "reader_header") || !strcmp(mode, "reader_up") || !strcmp(mode, "reader_down")) {
        char ready[1024], done[1024], ans[1024];
        struct stat st;
        snprintf(ready, sizeof ready, "%s.ready", path);
        snprintf(done, sizeof done, "%s.done", path);
        snprintf(ans, sizeof ans, "%s.ans", path);
        while (stat(path, &st) || st.st_size < 2 * PG) usleep(1000);
        int w = open(path, O_RDWR);
        unsigned long *p = (unsigned long *)map(w, 2 * PG, PROT_READ, MAP_SHARED);
        // Not before the program's own zeros are in the file.
        while (__atomic_load_n(p, __ATOMIC_ACQUIRE) == 0x6161616161616161UL) usleep(100);
        close(open(ready, O_RDWR | O_CREAT, 0644));
        long wrong = 0, looks = 0;
        while (looks < 100000 || stat(done, &st))
            for (int i = 0; i < 1000; i++, looks++) {
                unsigned long h = __atomic_load_n(p, __ATOMIC_ACQUIRE);
                if (mode[7] == 'c') wrong += h != 0 && h != ~0UL;
                else {
                    // Where the count and the entries lie: `header` on 2 pages, `up` on one with the count first, `down` with the count behind the entries.
                    unsigned long count = __atomic_load_n(p + (mode[7] == 'd' ? 2000 : 0), __ATOMIC_ACQUIRE);
                    wrong += __atomic_load_n(p + (mode[7] == 'h' ? PG / 8 : mode[7] == 'u' ? 64 : 0) + count % 1000, __ATOMIC_ACQUIRE) < count;
                }
            }
        FILE *f = fopen(ans, "w");
        fprintf(f, "%ld", wrong);
        fclose(f);
        return 0;
    }
    // Started beside the program: stores a number and then, behind it in the file, the flag that says so, with no lock and a short pause, until told to end.
    if (!strncmp(mode, "writer_flag", 11)) {
        char done[1024];
        struct stat st;
        snprintf(done, sizeof done, "%s.done", path);
        int w;
        if (mode[11]) while ((w = shm_open("/retrace-flag", O_RDWR)) < 0 || fstat(w, &st) || st.st_size < PG) { close(w); usleep(1000); }
        else { while (stat(path, &st) || st.st_size < PG) usleep(1000); w = open(path, O_RDWR); }
        unsigned long *p = (unsigned long *)map(w, PG, rw, MAP_SHARED);
        for (unsigned long k = 1; (k & 0x3ff) || stat(done, &st); k++) {
            __atomic_store_n(p, k, __ATOMIC_RELEASE);
            __atomic_store_n(p + PG / 16, k, __ATOMIC_RELEASE);
            usleep(20);
        }
        if (mode[11]) shm_unlink("/retrace-flag");
        return 0;
    }
    // Started beside the program: stores through a mapping of its own under a lock, then says so with a file.
    if (!strcmp(mode, "store_locked")) {
        char side[1024];
        struct stat st;
        snprintf(side, sizeof side, "%s.side", path);
        int w = open(path, O_RDWR);
        if (w < 0 || fstat(w, &st)) die("open");
        char *p = map(w, st.st_size, rw, MAP_SHARED);
        if (flock(w, LOCK_EX)) die("lock");
        p[5] = 'N';
        flock(w, LOCK_UN);
        close(open(side, O_CREAT | O_RDWR, 0644));
        // Alive a while longer: a process that ends moves the file's time, which would show the store by another way.
        sleep(3);
        return 0;
    }
    // Started beside the program: once the program's first number is in the file, and it has gone on to its next, puts all ones into the lower half, and looks a second
    // later whether the number is still whole: the first one's upper half over what it put.
    if (!strcmp(mode, "takes_a_half")) {
        struct stat st;
        while (stat(path, &st) || st.st_size < PG) usleep(1000);
        int w = open(path, O_RDWR);
        uint32_t *q = (uint32_t *)(map(w, PG, rw, MAP_SHARED) + 512);
        while (__atomic_load_n(q + 1, __ATOMIC_ACQUIRE) != 1) usleep(1000);
        usleep(50000);
        __atomic_exchange_n(q, 0xffffffffu, __ATOMIC_ACQ_REL);
        sleep(3);
        uint32_t high = __atomic_load_n(q + 1, __ATOMIC_ACQUIRE), low = __atomic_load_n(q, __ATOMIC_ACQUIRE);
        printf("%s\n", low == 0xffffffffu && high == 1 ? "kept" : "mixed");
        return 0;
    }
    // Writes each byte it reads from standard input to byte 5 of the file, until a 'q'.
    if (!strcmp(mode, "child_each")) {
        int w = open(path, O_RDWR);
        char g;
        while (read(0, &g, 1) == 1 && g != 'q')
            if (pwrite(w, &g, 1, 5) != 1) die("child write");
        return 0;
    }
    // Children that write 200 ms in: a byte, or one more than what is there. `child_go` and `child_reader` first wait for a byte on standard input.
    if (!strcmp(mode, "child_set") || !strcmp(mode, "child_inc") || !strcmp(mode, "child_go")) {
        char c = 'N', g;
        if (!strcmp(mode, "child_go")) { if (read(0, &g, 1) != 1) die("go"); } else usleep(200000);
        int w = open(path, O_RDWR);
        if (!strcmp(mode, "child_inc")) { if (pread(w, &c, 1, 5) != 1) die("child read"); c++; }
        if (w < 0 || pwrite(w, &c, 1, 5) != 1) die("child write");
        return 0;
    }
    if (!strcmp(mode, "child_reader")) {
        char g, c = 0, out[1100];
        if (read(0, &g, 1) != 1) die("go");
        snprintf(out, sizeof out, "%s.seen", path);
        int r = open(path, O_RDONLY), w = open(out, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (pread(r, &c, 1, 5) != 1 || write(w, &c, 1) != 1) die("reader");
        return 0;
    }
    // Makes the file longer, with an 'N' in the fourth page or with nothing in it.
    if (!strcmp(mode, "child_grow")) {
        int w = open(path, O_RDWR);
        if (ftruncate(w, 4 * PG) || (argv[3][0] == 'w' && pwrite(w, "N", 1, 3 * PG + 5) != 1)) die("grow");
        return 0;
    }
    if (!strcmp(mode, "child_shm")) {
        int o = shm_open(path, O_RDWR, 0);
        if (o < 0) die("child shm_open");
        char *q = map(o, PG, rw, MAP_SHARED);
        if (argc <= 3) q[5] = q[5] == 'a' ? 'N' : 'X';
        shm_unlink(path);   // here: retrace has no model of `shm_unlink`
        return 0;
    }
    // Stores through a mapping of its own, which moves no time on the file.
    if (!strcmp(mode, "child_map")) {
        int w = open(path, O_RDWR);
        char *q = map(w, 16 * PG, rw, MAP_SHARED);
        memcpy(q + 100, "CH", 2);
        return 0;
    }
    // Waits for '1' in the shared page, counts, and answers '2'.
    if (!strcmp(mode, "child_flag")) {
        int w = open(path, O_RDWR);
        volatile char *q = map(w, PG, rw, MAP_SHARED);
        for (int i = 0; i < 20000 && q[0] != '1'; i++) usleep(500);
        q[5]++;
        q[0] = '2';
        return 0;
    }
    // Writes the file and says so over the connection, after a pause that lets the reader block first.
    if (!strcmp(mode, "child_tell")) {
        struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_port = htons(atoi(argv[3])), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        int s = socket(AF_INET, SOCK_STREAM, 0), w = open(path, O_WRONLY);
        if (connect(s, (struct sockaddr *)&a, sizeof a)) die("connect");
        usleep(300000);
        if (w < 0 || pwrite(w, "CH", 2, 100) != 2) die("child write");
        if (send(s, "g", 1, 0) != 1) die("send");
        return 0;
    }
    // Another process that changes the file. With a fourth argument it first waits (10 s at most) until the parent's 'G' is at offset 200.
    if (!strcmp(mode, "child_write")) {
        int w = open(path, O_RDWR);
        char go = 0;
        for (int i = 0; argc > 3 && go != 'G' && i < 10000; i++, usleep(1000))
            if (pread(w, &go, 1, 200) != 1) die("wait");
        if (w < 0 || pwrite(w, "CH", 2, 100) != 2) die("child write");
        return 0;
    }

    // The file changes under a mapping.
    if (!strcmp(mode, "pwrite") || !strcmp(mode, "write2") || !strcmp(mode, "writev") || !strcmp(mode, "pwritev")) {
        int fd = make(path, 2 * PG);
        char *p = map(fd, 2 * PG, PROT_READ, MAP_SHARED);
        int w = open(path, O_WRONLY);
        struct iovec iov[2] = {{"X", 1}, {"Y", 1}};
        if (!strcmp(mode, "pwrite") && pwrite(fd, "XY", 2, PG + 5) != 2) die("pwrite");
        if (!strcmp(mode, "write2") && (lseek(w, PG + 5, SEEK_SET) < 0 || write(w, "XY", 2) != 2)) die("write");
        if (!strcmp(mode, "writev") && (lseek(w, PG + 5, SEEK_SET) < 0 || writev(w, iov, 2) != 2)) die("writev");
        if (!strcmp(mode, "pwritev") && pwritev(w, iov, 2, PG + 5) != 2) die("pwritev");
        show("seen", p + PG + 5);
        return 0;
    }
    // For the debugger: where the mapped byte is that the pwrite changes.
    if (!strcmp(mode, "where")) {
        int fd = make(path, PG);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        printf("at=%p\n", (void *)p);
        fflush(stdout);
        if (pwrite(fd, "XY", 2, 5) != 2) die("pwrite");
        show("seen", p + 5);
        return 0;
    }
    if (!strcmp(mode, "grow")) {
        int fd = make(path, 100);
        char *p = map(fd, 3 * PG, PROT_READ, MAP_SHARED);
        if (ftruncate(fd, 3 * PG) || pwrite(fd, "XY", 2, 2 * PG + 5) != 2) die("grow");
        show("seen", p + 2 * PG + 5);
        show("old", p + 10);
        return 0;
    }
    if (!strcmp(mode, "shrink") || !strcmp(mode, "truncate")) {
        int fd = make(path, 2 * PG);
        char *p = map(fd, 2 * PG, PROT_READ, MAP_SHARED);
        if (!strcmp(mode, "shrink") ? ftruncate(fd, 4) : truncate(path, 4)) die("shrink");
        show("kept", p + 2);
        show("cut", p + 100);
        if (ftruncate(fd, 2 * PG)) die("regrow");
        show("regrown", p + PG + 5);
        return 0;
    }
    if (!strcmp(mode, "otrunc")) {
        int fd = make(path, PG);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        int w = open(path, O_WRONLY | O_TRUNC);
        if (w < 0) die("O_TRUNC");
        // Natively the page is gone until the file has bytes again (SIGBUS), so write first.
        if (write(w, "XY", 2) != 2) die("write");
        show("new", p);
        show("cut", p + 100);
        return 0;
    }
    if (!strcmp(mode, "tworeaders")) {
        int fd = make(path, PG), fd2 = open(path, O_RDWR);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED), *q = map(fd2, PG, PROT_READ, MAP_SHARED);
        if (pwrite(fd, "XY", 2, 5) != 2) die("pwrite");
        show("first", p + 5);
        show("second", q + 5);
        return 0;
    }

    // Stores through a mapping, and who sees them.
    if (!strncmp(mode, "store_", 6)) {
        int fd = make(path, 3 * PG);
        char *p = map(fd, 3 * PG, rw, MAP_SHARED);
        memcpy(p + 5, "XY", 2);
        memcpy(p + 2 * PG + 5, "ZW", 2);
        const char *how = mode + 6;
        char b[3] = {0};
        if (!strcmp(how, "read")) {
            if (lseek(fd, 5, SEEK_SET) < 0 || read(fd, b, 2) != 2) die("read");
            show("read", b);
            if (pread(fd, b, 2, 2 * PG + 5) != 2) die("pread");
            show("pread", b);
            struct iovec iov = {b, 2};
            memcpy(p + 100, "QR", 2);
            if (preadv(fd, &iov, 1, 100) != 2) die("preadv");
            show("preadv", b);
        } else if (!strcmp(how, "msync")) {
            if (msync(p, 3 * PG, MS_SYNC)) die("msync");
            _exit(0);
        } else if (!strcmp(how, "munmap")) {
            if (munmap(p, 3 * PG)) die("munmap");
            if (pread(fd, b, 2, 5) != 2) die("pread");
            show("after", b);
        } else if (!strcmp(how, "partial")) {
            if (munmap(p, PG)) die("munmap");
            memcpy(p + 2 * PG + 100, "QR", 2);
        } else if (!strcmp(how, "unlink")) {
            if (unlink(path) || munmap(p, 3 * PG)) die("unlink");
            printf("unlinked\n");
        } else if (!strcmp(how, "private")) {
            char *q = map(fd, PG, PROT_READ, MAP_PRIVATE);
            show("private", q + 5);
        } else if (!strcmp(how, "crash")) {
            printf("crashing\n");
            fflush(stdout);
            *(volatile int *)0 = 1;
        } else if (!strcmp(how, "abort")) {
            printf("aborting\n");
            fflush(stdout);
            abort();
        } else if (!strcmp(how, "kill")) {
            raise(SIGKILL);
        } else if (!strcmp(how, "exec")) {
            char *av[] = {argv[0], "child", (char *)path, 0};
            execv(argv[0], av);
            die("execv");
        } else if (!strcmp(how, "exit")) {
            printf("stored\n");
        }
        return 0;
    }
    // The ways a run ends, with a mapping too large to be written at every syscall and no call between the store and the end.
    if (!strncmp(mode, "end_", 4)) {
        int fd = make(path, 16 * PG);
        char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        const char *how = mode + 4;
        char *av[] = {argv[0], "child", (char *)path, 0};
        memcpy(p + 9 * PG + 5, "XY", 2);
        if (!strcmp(how, "exit")) _exit(0);
        if (!strcmp(how, "exec")) { execv(argv[0], av); die("execv"); }
        if (!strcmp(how, "crash")) *(volatile int *)0 = 1;
        if (!strcmp(how, "abort")) abort();
        if (!strcmp(how, "kill")) raise(SIGKILL);
        if (!strcmp(how, "wall")) chroot("/");
        return 4;
    }
    if (!strcmp(mode, "mprotect")) {
        int fd = make(path, PG);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        if (mprotect(p, PG, rw)) die("mprotect");
        memcpy(p + 5, "XY", 2);
        return 0;
    }
    if (!strcmp(mode, "pasteof")) {
        int fd = make(path, 10);
        char *p = map(fd, 2 * PG, rw, MAP_SHARED);
        memcpy(p + 5, "XY", 2);
        memcpy(p + 200, "PQ", 2);   // past the end, in the last page: never reaches the file
        if (msync(p, PG, MS_SYNC)) die("msync");
        return 0;
    }
    if (!strcmp(mode, "otherfile")) {
        int fd = make(path, PG);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        char other[1024];
        snprintf(other, sizeof other, "%s.other", path);
        int o = make(other, PG);
        if (pwrite(o, "XY", 2, 5) != 2) die("pwrite");
        show("seen", p + 5);
        unlink(other);
        return 0;
    }

    // Children and other processes. A child that leaves the file alone is harmless; one that changes it, started while the file was mapped or before, is not.
    if (!strcmp(mode, "spawn_harmless") || !strcmp(mode, "spawn_writes") || !strcmp(mode, "spawn_big") || !strcmp(mode, "spawn_rwbig")) {
        size_t len = !strcmp(mode, "spawn_big") ? 1088 * PG : !strcmp(mode, "spawn_rwbig") ? 16 * PG : PG;
        int fd = make(path, len);
        char *p = map(fd, len, rw, MAP_SHARED);
        memcpy(p + 5, "XY", 2);
        printf("first=%c\n", p[0]);
        fflush(stdout);
        pid_t pid;
        char *av[] = {argv[0], !strcmp(mode, "spawn_writes") ? "child_write" : "child", (char *)path, 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        int st = 0;
        waitpid(pid, &st, 0);
        printf("child=%d\n", WEXITSTATUS(st));
        show("seen", p + 100);
        memcpy(p + 200, "ZW", 2);
        return 0;
    }
    // Told over a socket that the file was written: the memory must show it, straight after the receive, after a lock, or after the poll that said so.
    if (!strncmp(mode, "told_", 5)) {
        int fd = make(path, PG), l = socket(AF_INET, SOCK_STREAM, 0);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        socklen_t n = sizeof a;
        if (bind(l, (struct sockaddr *)&a, sizeof a) || listen(l, 1) || getsockname(l, (struct sockaddr *)&a, &n)) die("listen");
        char port[8];
        snprintf(port, sizeof port, "%d", ntohs(a.sin_port));
        pid_t pid;
        char *av[] = {argv[0], "child_tell", (char *)path, port, 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        int c = accept(l, 0, 0);
        if (c < 0) die("accept");
        char g;
        if (strstr(mode, "poll")) {
            struct pollfd pf = {c, POLLIN, 0};
            if (poll(&pf, 1, -1) != 1) die("poll");
        } else if (recv(c, &g, 1, strstr(mode, "waitall") ? MSG_WAITALL : 0) != 1) die("recv");
        if (strstr(mode, "locks")) {
            struct flock k = {.l_type = F_RDLCK, .l_whence = SEEK_SET, .l_len = 1};
            if (fcntl(fd, F_SETLK, &k)) die("lock");
        }
        char seen[3] = {p[100], p[101], 0};
        show("seen", seen);
        waitpid(pid, 0, 0);
        return 0;
    }
    if (!strcmp(mode, "big_child_store")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        p[5] = 'P';
        wait_for(spawn(argv[0], "child_map", path, 0, -1));
        show("seen", (char[]){p[100], p[101]});
        return 0;
    }
    // Both processes store, or one stores where the other writes: what native does cannot be known, or depends on time passing.
    if (!strcmp(mode, "spin_same")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        pid_t c = spawn(argv[0], "child_set", path, 0, -1);
        p[5] = 'P';
        for (volatile unsigned long i = 0; i < 2000000000ul; i++) {}
        wait_for(c);
        show("seen", (char[]){p[5], '.'});
        return 0;
    }
    if (!strcmp(mode, "sleep_inc") || !strcmp(mode, "cond_inc")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        p[5] = '0';
        pid_t c = spawn(argv[0], "child_inc", path, 0, -1);
        if (!strcmp(mode, "sleep_inc")) sleep(1);
        else {
            struct timespec t = {1, 0};
            pthread_mutex_lock(&mu);
            pthread_cond_timedwait_relative_np(&cv, &mu, &t);
            pthread_mutex_unlock(&mu);
        }
        p[5]++;
        wait_for(c);
        show("count", (char[]){p[5], '.'});
        return 0;
    }
    if (!strcmp(mode, "sleep_exit") || !strcmp(mode, "sleep_print")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        spawn(argv[0], "child_set", path, 0, -1);
        sleep(1);
        if (!strcmp(mode, "sleep_exit")) _exit(p[5] == 'N' ? 0 : 7);
        show("seen", (char[]){p[5], '.'});
        return 0;
    }
    // A large mapping: the program stores, then tells a running process, which writes the same byte, or reads it.
    if (!strcmp(mode, "big_over") || !strcmp(mode, "tell_reader")) {
        int pp[2], fd = make(path, 16 * PG);
        if (pipe(pp)) die("pipe");
        pid_t c = spawn(argv[0], !strcmp(mode, "big_over") ? "child_go" : "child_reader", path, 0, pp[0]);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        p[5] = 'P';
        if (write(pp[1], "g", 1) != 1) die("tell");
        wait_for(c);
        if (!strcmp(mode, "tell_reader")) {
            char in[1100], got = 0;
            snprintf(in, sizeof in, "%s.seen", path);
            if (read(open(in, O_RDONLY), &got, 1) != 1) die("seen");
            show("reader", (char[]){got, '.'});
            unlink(in);
        }
        return 0;
    }
    // Another process makes the file longer.
    if (!strcmp(mode, "grow_read") || !strcmp(mode, "grow_store")) {
        int fd = make(path, 100);
        volatile char *p = map(fd, 4 * PG, rw, MAP_SHARED);
        wait_for(spawn(argv[0], "child_grow", path, !strcmp(mode, "grow_read") ? "w" : "z", -1));
        if (!strcmp(mode, "grow_store")) p[3 * PG + 5] = 'P';
        char b = 0;
        if (pread(fd, &b, 1, 3 * PG + 5) != 1) die("pread");
        show("read", (char[]){b ? b : '0', p[3 * PG + 5] ? p[3 * PG + 5] : '0'});
        return 0;
    }
    if (!strcmp(mode, "punch_small") || !strcmp(mode, "punch_big")) {
        size_t len = !strcmp(mode, "punch_big") ? 16 * PG : PG;
        int fd = make(path, len);
        char *p = map(fd, len, PROT_READ, MAP_SHARED);
        fpunchhole_t h = {0, 0, 0, PG};
        if (fcntl(fd, F_PUNCHHOLE, &h)) die("punch");
        show("seen", p + 5);
        return 0;
    }
    // Growing a mapping as `self.map = MmapMut::map_mut(&file)?` does: the new one is made before the old one goes.
    if (!strcmp(mode, "remap")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        p[5] = 'N';
        if (ftruncate(fd, 2 * PG)) die("grow");
        volatile char *q = map(fd, 2 * PG, rw, MAP_SHARED);
        if (munmap((void *)p, PG)) die("munmap");
        q[PG + 5] = 'M';
        show("seen", (char[]){q[5], q[PG + 5]});
        return 0;
    }
    // Two mappings, the overlapping part of one unmapped before it is made writable.
    if (!strcmp(mode, "false_clash")) {
        int fd = make(path, 2 * PG);
        char *p = map(fd, 2 * PG, PROT_READ, MAP_SHARED), *q = map(fd, PG, PROT_READ, MAP_SHARED);
        if (munmap(p, PG) || mprotect(q, PG, rw)) die("unmap");
        q[5] = 'P';
        show("seen", q + 5);
        return 0;
    }
    // Standard output is the mapped file.
    if (!strcmp(mode, "stdout_mapped")) {
        int fd = open(path, O_RDWR);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        if (write(1, "N", 1) != 1) die("write");
        fprintf(stderr, "seen=%c\n", p[0] ? p[0] : '0');
        return 0;
    }
    // Shared memory objects. `path` only makes the name unlike another run's.
    if (!strcmp(mode, "shm_two") || !strcmp(mode, "shm_child")) {
        char name[32];
        snprintf(name, sizeof name, "/rtsm.%d", getpid());
        int o = shm_open(name, O_RDWR | O_CREAT | O_EXCL, 0600);
        if (o < 0 || ftruncate(o, PG)) die("shm_open");
        volatile char *p = map(o, PG, rw, MAP_SHARED);
        p[5] = 'a';
        if (!strcmp(mode, "shm_two")) {
            wait_for(spawn(argv[0], "child_shm", name, "unlink", -1));
            volatile char *q = map(o, PG, rw, MAP_SHARED);
            q[5] = 'N';
        } else wait_for(spawn(argv[0], "child_shm", name, 0, -1));
        show("seen", (char[]){p[5], '.'});
        return 0;
    }
    // A request and its answer through the shared page, with sleeps between the looks.
    if (!strcmp(mode, "handover")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        p[5] = '0';
        pid_t c = spawn(argv[0], "child_flag", path, 0, -1);
        p[0] = '1';
        for (int i = 0; i < 20000 && p[0] != '2'; i++) usleep(500);
        p[5]++;
        wait_for(c);
        show("count", (char[]){p[5], '.'});
        return 0;
    }
    // A server that stores what it is sent and answers, ended from outside.
    if (!strcmp(mode, "server")) {
        int fd = make(path, 16 * PG), l = socket(AF_INET, SOCK_STREAM, 0);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        socklen_t n = sizeof a;
        if (bind(l, (struct sockaddr *)&a, sizeof a) || listen(l, 1) || getsockname(l, (struct sockaddr *)&a, &n)) die("listen");
        printf("%d\n", ntohs(a.sin_port));
        fflush(stdout);
        for (;;) {
            int s = accept(l, 0, 0);
            char k;
            if (s < 0) die("accept");
            if (read(s, &k, 1) == 1) {
                p[5] = k;
                if (write(s, "ok\n", 3) != 3) die("answer");
            }
            close(s);
        }
    }
    // For the debugger: a byte that another process's write changes, seen at wait4.
    if (!strcmp(mode, "where_child")) {
        int fd = make(path, PG);
        char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        printf("at=%p\n", (void *)(p + 96));
        fflush(stdout);
        pid_t pid;
        char *av[] = {argv[0], "child_write", (char *)path, 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        int st = 0;
        waitpid(pid, &st, 0);
        show("seen", p + 100);
        return 0;
    }
    // Waiting for another process's write with one call that could synchronise with it between the looks: each must bring the bytes in.
    if (!strncmp(mode, "sync_", 5)) {
        int fd = make(path, PG), kq = kqueue();
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        pid_t pid;
        char *av[] = {argv[0], "child_write", (char *)path, 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        struct timespec ms = {0, 1000000};
        struct kevent ev;
        while (p[100] != 'C') {
            if (!strcmp(mode, "sync_flock") && (flock(fd, LOCK_SH) || flock(fd, LOCK_UN))) die("flock");
            if (!strcmp(mode, "sync_poll") && poll(0, 0, 1) < 0) die("poll");
            if (!strcmp(mode, "sync_kevent") && kevent(kq, 0, 0, &ev, 1, &ms) < 0) die("kevent");
        }
        printf("seen\n");
        return 0;
    }
    // A program that watches the memory for another's write between sleeps, with no call that would synchronise with the writer.
    // Another process's write is pending at each of these calls in turn: what the mapping holds straight after it.
    if (!strcmp(mode, "every_call")) {
        int pp[2], data[2], fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        if (pipe(pp) || pipe(data)) die("pipe");
        pid_t c = spawn(argv[0], "child_each", path, 0, pp[0]);
        int kq = kqueue();
        char next = 'A', buf[256], got;
        struct iovec v = {buf, 2};
        struct stat st;
        struct timeval tv = {0, 0};
        struct timespec ts = {0, 0}, ms = {0, 1000000};
        sigset_t set;
        sigemptyset(&set);
#define CALL(name, call) do { char g = next++; if (write(pp[1], &g, 1) != 1) die("go"); spin(); long r = (long)(call); got = p[5]; \
        printf("%s=%c%s\n", name, got, r == -1 ? " err" : ""); fflush(stdout); } while (0)
        CALL("getppid", getppid());
        CALL("getentropy", getentropy(buf, 16));
        CALL("fstat", fstat(fd, &st));
        CALL("readlink", readlink("/var", buf, sizeof buf));
        CALL("getcwd", getcwd(buf, sizeof buf) ? 0 : -1);
        if (write(data[1], "0123456789", 10) != 10) die("data");
        CALL("read", read(data[0], buf, 2));
        CALL("readv", readv(data[0], &v, 1));
        CALL("preadv", preadv(fd, &v, 1, 100));
        CALL("pwritev", pwritev(fd, &v, 1, 200));
        CALL("preadv-errno", preadv(-1, &v, 1, 0));
        CALL("readv-errno", readv(-1, &v, 1));
        CALL("pwritev-errno", pwritev(-1, &v, 1, 0));
        CALL("writev-errno", writev(-1, &v, 1));
        CALL("writev-console", writev(1, &(struct iovec){"w\n", 2}, 1));
        CALL("write-console", write(1, "x\n", 2));
        CALL("close", close(dup(fd)));
        CALL("mmap", mmap(0, PG, rw, MAP_PRIVATE | MAP_ANON, -1, 0) == MAP_FAILED ? -1 : 0);
        CALL("sigprocmask", sigprocmask(SIG_BLOCK, &set, 0));
        CALL("poll", poll(&(struct pollfd){data[0], POLLIN, 0}, 1, 0));
        CALL("select", select(0, 0, 0, 0, &tv));
        CALL("kevent", kevent(kq, 0, 0, 0, 0, &ts));
        CALL("nanosleep", nanosleep(&ms, 0));
        CALL("gettimeofday", gettimeofday(&tv, 0));
        CALL("flock", flock(fd, LOCK_SH));
        CALL("sched_yield", sched_yield());
        pid_t c2;
        char *av[] = {argv[0], "child", (char *)path, 0};
        CALL("posix_spawn", posix_spawn(&c2, argv[0], 0, 0, av, environ) ? -1 : 0);
        waitpid(c2, 0, 0);
        // And while the program only touches memory it has not touched before.
        char *fresh = mmap(0, 2000 * PG, rw, MAP_PRIVATE | MAP_ANON, -1, 0);
        char g = next++;
        if (write(pp[1], &g, 1) != 1) die("go");
        spin();
        for (int i = 0; i < 2000; i++) fresh[i * PG] = 1;
        getppid();
        printf("faults=%c\n", p[5]);
        fflush(stdout);
        if (write(pp[1], "q", 1) != 1) die("quit");
        wait_for(c);
        return 0;
    }
    // Another process changes one byte three times, and the program never looks: only the recording's own check does.
    if (!strcmp(mode, "steps")) {
        int pp[2], fd = make(path, PG);
        map(fd, PG, PROT_READ, MAP_SHARED);
        if (pipe(pp)) die("pipe");
        pid_t c = spawn(argv[0], "child_each", path, 0, pp[0]);
        for (const char *g = "ABC"; *g; g++) {
            if (write(pp[1], g, 1) != 1) die("go");
            spin();
            getppid();
        }
        if (write(pp[1], "q", 1) != 1) die("quit");
        wait_for(c);
        return 0;
    }
    // A worker sleeps while another process writes, and main waits for the worker.
    if (!strcmp(mode, "worker_sleeps")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        pid_t c = spawn(argv[0], "child_set", path, 0, -1);
        pthread_t t;
        if (pthread_create(&t, 0, sleeper, 0) || pthread_join(t, 0)) die("thread");
        show("seen", (char[]){p[5], '.'});
        wait_for(c);
        return 0;
    }
    // A flag another program sets, watched between sleeps with a budget of 500 of them. No child: the test starts the writer beside the recorder.
    if (!strcmp(mode, "flag_from_outside")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        printf("waiting\n");
        fflush(stdout);
        int i = 0;
        while (i < 500 && p[100] != 'C') { usleep(10000); i++; }
        printf("%s\n", i < 500 ? "seen" : "timed out");
        return 0;
    }
    // The program stores and then gives up a lock, which tells the other program that the byte is there.
    if (!strcmp(mode, "unlock_big")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        char lock[1024], tmp[1024];
        snprintf(lock, sizeof lock, "%s.lock", path);
        snprintf(tmp, sizeof tmp, "%s.t", path);
        int w = open(tmp, O_RDWR | O_CREAT, 0644);
        struct flock l = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
        if (fcntl(w, F_SETLK, &l) || rename(tmp, lock)) die("lock");
        spin();
        getppid();
        p[5] = 'N';
        l.l_type = F_UNLCK;
        if (fcntl(w, F_SETLK, &l)) die("unlock");
        sleep(1);
        return 0;
    }
    // A child stores through a mapping of its own, under a large mapping the program only reads; the file is 100 ms old when the child starts.
    if (!strcmp(mode, "ro_big_old") || !strcmp(mode, "ro_big_old_live")) {
        int fd = make(path, 16 * PG), a[2], b[2];
        volatile char *p = map(fd, 16 * PG, PROT_READ, MAP_SHARED);
        char g;
        if (pipe(a) || pipe(b)) die("pipe");
        usleep(100000);
        spin();
        for (int i = 0; i < 5; i++) getppid();
        printf("before %c\n", p[5]);
        fflush(stdout);
        if (strstr(mode, "live")) {
            char *av[] = {argv[0], "child_store_tell", (char *)path, 0};
            posix_spawn_file_actions_t fa;
            posix_spawn_file_actions_init(&fa);
            posix_spawn_file_actions_adddup2(&fa, b[0], 0);
            posix_spawn_file_actions_adddup2(&fa, a[1], 1);
            pid_t c;
            if (posix_spawn(&c, argv[0], &fa, 0, av, environ) || read(a[0], &g, 1) != 1) die("spawn");
            printf("while it lives %c\n", p[5]);
            if (write(b[1], "x", 1) != 1) die("tell");
            wait_for(c);
        } else {
            wait_for(spawn(argv[0], "child_store", path, 0, -1));
        }
        printf("after %c\n", p[5]);
        return 0;
    }
    // A hole punched in a large mapped file beside a store that is not out yet.
    if (!strcmp(mode, "punch_own")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        getppid();
        p[5] = 'N';
        fpunchhole_t h = {.fp_offset = 4 * PG, .fp_length = PG};
        if (fcntl(fd, F_PUNCHHOLE, &h)) die("punch");
        printf("%c %d\n", p[5], p[4 * PG + 5]);
        return 0;
    }
    // Two processes count in neighbouring 8-byte slots of one page: nobody loses anything.
    if (!strcmp(mode, "slots")) {
        int fd = make(path, PG), st;
        volatile long *p = (volatile long *)map(fd, PG, rw, MAP_SHARED);
        pid_t c = spawn(argv[0], "child_slot", path, 0, -1);
        long n = 0;
        while (waitpid(c, &st, WNOHANG) == 0) p[0] = ++n;
        printf("child %d, own %s\n", WEXITSTATUS(st), p[0] == n ? "kept" : "lost");
        p[0] = 7;
        return 0;
    }
    // Stores that another program reads with no lock: a 64-bit number that is only ever 0 or -1; and entries, each written before the count at the start that says it is
    // there.
    if (!strcmp(mode, "counter") || !strcmp(mode, "header") || !strcmp(mode, "up") || !strcmp(mode, "down")) {
        int fd = make(path, 2 * PG);
        unsigned long *p = (unsigned long *)map(fd, 2 * PG, rw, MAP_SHARED);
        memset(p, 0, 2 * PG);
        msync(p, 2 * PG, MS_SYNC);
        char ready[1024], done[1024];
        struct stat st;
        snprintf(ready, sizeof ready, "%s.ready", path);
        snprintf(done, sizeof done, "%s.done", path);
        while (stat(ready, &st)) usleep(1000);
        for (unsigned long k = 1; k <= 20000; k++) {
            if (mode[0] == 'c') __atomic_store_n(p, k & 1 ? ~0UL : 0UL, __ATOMIC_RELEASE);
            else {
                __atomic_store_n(p + (mode[0] == 'h' ? PG / 8 : mode[0] == 'u' ? 64 : 0) + k % 1000, k, __ATOMIC_RELEASE);
                __atomic_store_n(p + (mode[0] == 'd' ? 2000 : 0), k, __ATOMIC_RELEASE);
            }
            getppid();
        }
        close(open(done, O_RDWR | O_CREAT, 0644));
        return 0;
    }
    // Reads another program's flag and then the number it stands for, which natively is never older than the flag.
    if (!strncmp(mode, "reads_flag", 10)) {
        unsigned long *p;
        if (mode[10]) {
            // A shared memory object is followed when it is mapped writable. The writer takes its name away.
            int fd = shm_open("/retrace-flag", O_RDWR | O_CREAT, 0600);
            if (fd < 0) die("shm_open");
            (void)!ftruncate(fd, PG);
            p = (unsigned long *)map(fd, PG, rw, MAP_SHARED);
        } else p = (unsigned long *)map(make(path, PG), PG, PROT_READ, MAP_SHARED);
        long wrong = 0, moved = 0;
        unsigned long last = 0;
        for (int i = 0; i < 20000; i++) {
            getppid();
            unsigned long flag = __atomic_load_n(p + PG / 16, __ATOMIC_ACQUIRE);
            if (flag < 0x6161616161616161UL) { wrong += __atomic_load_n(p, __ATOMIC_ACQUIRE) < flag; moved += flag != last; last = flag; }
        }
        char done[1024];
        snprintf(done, sizeof done, "%s.done", path);
        close(open(done, O_RDWR | O_CREAT, 0644));
        printf("older %ld%s\n", wrong, moved > 100 ? "" : " (the flag hardly moved)");
        return 0;
    }
    // A number both of whose halves change, at byte 512: 1 and 1, then 2 and 2. Between the second store and the next system call another program changes the lower half.
    if (!strcmp(mode, "half")) {
        int fd = make(path, PG);
        uint64_t *q = (uint64_t *)(map(fd, PG, rw, MAP_SHARED) + 512);
        __atomic_store_n(q, 1UL << 32 | 1, __ATOMIC_RELEASE);
        getppid();
        __atomic_store_n(q, 2UL << 32 | 2, __ATOMIC_RELEASE);
        for (int i = 0; i < 4; i++) spin();
        getppid();
        return 0;
    }
    // A store and then a name taken away, which another program waits for: the store is in the file by then. The test looks.
    if (!strcmp(mode, "tell_unlink")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        char side[1024];
        snprintf(side, sizeof side, "%s.side", path);
        getppid();
        close(open(side, O_CREAT | O_EXCL | O_RDWR, 0644));
        printf("ready\n");
        fflush(stdout);
        spin();
        // The store and the unlink follow straight on a call, so no write-out is due by time.
        getppid();
        p[5] = 'N';
        unlink(side);
        sleep(2);
        return 0;
    }
    // Another program stores under a lock (`store_locked`), and this one takes a lock and reads: a shared one over a mapping it only reads, or a lock file of its own.
    if (!strcmp(mode, "take_flock") || !strcmp(mode, "take_excl")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, mode[5] == 'f' ? PROT_READ : rw, MAP_SHARED);
        char side[1024];
        struct stat st;
        snprintf(side, sizeof side, "%s.side", path);
        getppid();
        printf("ready\n");
        fflush(stdout);
        while (stat(side, &st)) usleep(10000);
        if (mode[5] == 'f') {
            if (flock(fd, LOCK_SH)) die("lock");
        } else {
            strcat(side, ".mine");
            if (open(side, O_CREAT | O_EXCL | O_RDWR, 0644) < 0) die("excl");
        }
        printf("seen=%c\n", p[5]);
        return 0;
    }
    // A child's store under a small read-only mapping, beside a large one of a file that only the system can write.
    if (!strcmp(mode, "ro_beside_system_file")) {
        glob_t g;
        if (glob("/usr/share/icu/*.dat", 0, 0, &g) || !g.gl_pathc) die("icu");
        struct stat st;
        int big = open(g.gl_pathv[0], O_RDONLY);
        if (big < 0 || fstat(big, &st)) die("icu open");
        map(big, st.st_size, PROT_READ, MAP_SHARED);
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, PROT_READ, MAP_SHARED);
        usleep(100000);
        for (int i = 0; i < 5; i++) getppid();
        printf("before %c\n", p[5]);
        fflush(stdout);
        wait_for(spawn(argv[0], "child_store", path, 0, -1));
        printf("after %c\n", p[5]);
        return 0;
    }
    // A store into a large mapping, and then the program waits: by `sleep`, with `wait_stdin` in a read of standard input, with `wait_tty` in a read of
    // `/dev/tty`, as a password prompt does, with `wait_recv` in a `recv` on standard input (a socket), with `wait_waitall` in one that wants more than is there, or with
    // `wait_raw` in a read of a raw terminal that waits for a pause after the bytes. The test looks while it waits. The sleep before the store lets the last write-out age, so that the call after it writes
    // out and the store that follows is not due by time.
    if (!strcmp(mode, "wait_sleep") || !strcmp(mode, "wait_stdin") || !strcmp(mode, "wait_tty") || !strcmp(mode, "wait_recv") ||
        !strcmp(mode, "wait_waitall") || !strcmp(mode, "wait_raw")) {
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        char g[2];
        int in = 0;
        if (!strcmp(mode, "wait_tty") && (in = open("/dev/tty", O_RDWR)) < 0) die("tty");
        if (!strcmp(mode, "wait_raw")) {
            struct termios t;
            if (tcgetattr(0, &t)) die("tcgetattr");
            cfmakeraw(&t);
            t.c_cc[VMIN] = 10;
            t.c_cc[VTIME] = 80;
            if (tcsetattr(0, TCSANOW, &t)) die("tcsetattr");
        }
        printf("ready\n");
        fflush(stdout);
        usleep(300000);
        getppid();
        p[5] = 'N';
        if (!strcmp(mode, "wait_sleep")) sleep(8);
        else if (!strcmp(mode, "wait_recv")) { if (recv(0, g, 1, 0) != 1) die("recv"); }
        else if (!strcmp(mode, "wait_waitall")) { if (recv(0, g, 2, MSG_WAITALL) != 2) die("recv all"); }
        else if (!strcmp(mode, "wait_raw")) { if (read(0, g, 2) != 1) die("raw read"); }
        else if (read(in, g, 1) != 1) die("read");
        printf("done\n");
        return 0;
    }
    // The same, where one long wait is made of many short ones: a timer of 2 ms whose signal is ignored or masked (`argv[3]`) goes off and wakes nobody. 64 MiB, so
    // that one write-out takes longer than the timer's interval.
    if (!strcmp(mode, "wait_timer")) {
        int fd = make(path, 0);
        if (ftruncate(fd, 4096 * PG)) die("grow");
        volatile char *p = map(fd, 4096 * PG, rw, MAP_SHARED);
        struct itimerval every = {{0, 2000}, {0, 2000}};
        sigset_t alarms;
        sigemptyset(&alarms);
        sigaddset(&alarms, SIGALRM);
        if (!strcmp(argv[3], "ignored")) signal(SIGALRM, SIG_IGN);
        else if (sigprocmask(SIG_BLOCK, &alarms, 0)) die("mask");
        printf("ready\n");
        fflush(stdout);
        if (setitimer(ITIMER_REAL, &every, 0)) die("setitimer");
        usleep(300000);
        getppid();
        p[5] = 'N';
        sleep(8);
        printf("done\n");
        return 0;
    }
    // A wait in `poll` or `select` (`argv[3]`) on a pipe whose other end a grandchild holds, the child itself gone and reaped.
    if (!strcmp(mode, "wait_grand")) {
        int fd = make(path, 16 * PG), end[2];
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        char g;
        if (pipe(end)) die("pipe");
        posix_spawn_file_actions_t fa;
        posix_spawn_file_actions_init(&fa);
        posix_spawn_file_actions_adddup2(&fa, end[1], 1);
        posix_spawn_file_actions_addclose(&fa, end[0]);
        char *av[] = {"/bin/sh", "-c", "(/bin/sleep 8; echo x) & exit 0", 0};
        pid_t pid;
        if (posix_spawn(&pid, "/bin/sh", &fa, 0, av, environ)) die("spawn");
        close(end[1]);
        wait_for(pid);
        printf("ready\n");
        fflush(stdout);
        usleep(300000);
        getppid();
        p[5] = 'N';
        if (!strcmp(argv[3], "poll")) {
            struct pollfd q = {end[0], POLLIN};
            if (poll(&q, 1, 20000) != 1) die("poll");
        } else {
            fd_set set;
            FD_ZERO(&set);
            FD_SET(end[0], &set);
            struct timeval t = {20, 0};
            if (select(end[0] + 1, &set, 0, 0, &t) != 1) die("select");
        }
        if (read(end[0], &g, 1) != 1) die("read");
        printf("done\n");
        return 0;
    }
    // A store and then a sign to another program that the bytes are there, with no wait and no other call for a while after it: `argv[3]` says which, `argv[4]` is the
    // port, or the name of the shared memory object.
    if (!strcmp(mode, "sign")) {
        const char *how = argv[3];
        int fd = make(path, 16 * PG);
        volatile char *p = map(fd, 16 * PG, rw, MAP_SHARED);
        char side[1024];
        int mark = -1, s = -1, r = -1;
        struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        snprintf(side, sizeof side, "%s.%s", path, how);
        if (!strcmp(how, "ftruncate") && (mark = open(side, O_RDWR | O_CREAT, 0644)) < 0) die("mark");
        if (!strcmp(how, "connect") || !strcmp(how, "shutdown")) {
            a.sin_port = htons(atoi(argv[4]));
            s = socket(AF_INET, SOCK_STREAM, 0);
            if (s < 0 || (how[0] == 's' && connect(s, (struct sockaddr *)&a, sizeof a))) die("socket");
        }
        printf("ready\n");
        fflush(stdout);
        usleep(300000);
        getppid();
        p[5] = 'N';
        if (!strcmp(how, "ftruncate")) r = ftruncate(mark, 77);
        if (!strcmp(how, "connect")) r = connect(s, (struct sockaddr *)&a, sizeof a);
        if (!strcmp(how, "shutdown")) r = shutdown(s, SHUT_WR);
        if (!strcmp(how, "fifo")) r = open(side, O_WRONLY) < 0;
        if (!strcmp(how, "shm_open")) r = shm_open(argv[4], O_CREAT | O_RDWR, 0600) < 0;
        if (r) die(how);
        for (int i = 0; i < 10; i++) spin();
        printf("done\n");
        return 0;
    }
    if (!strcmp(mode, "polls_memory")) {
        int fd = make(path, PG);
        volatile char *p = map(fd, PG, rw, MAP_SHARED);
        pid_t pid;
        char *av[] = {argv[0], "child_write", (char *)path, 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        printf("waiting\n");
        fflush(stdout);
        while (p[100] != 'C') usleep(1000);
        printf("seen\n");
        return 0;
    }
    if (!strcmp(mode, "outside_writes")) {
        int fd = make(path, PG);
        pid_t pid;
        char *av[] = {argv[0], "child_write", (char *)path, "wait", 0};
        if (posix_spawn(&pid, argv[0], 0, 0, av, environ)) die("spawn");
        char *p = map(fd, PG, rw, MAP_SHARED);
        memcpy(p + 5, "XY", 2);
        printf("first=%c\n", p[0]);
        fflush(stdout);
        p[200] = 'G';
        int st = 0;
        waitpid(pid, &st, 0);
        printf("child=%d\n", WEXITSTATUS(st));
        show("seen", p + 100);
        return 0;
    }
    if (!strcmp(mode, "tworiters")) {
        int fd = make(path, PG), fd2 = open(path, O_RDWR);
        char *p = map(fd, PG, rw, MAP_SHARED);
        printf("first=%c\n", p[0]);
        fflush(stdout);
        char *q = map(fd2, PG, PROT_READ, MAP_SHARED);
        memcpy(p + 5, "XY", 2);
        show("second", q + 5);
        return 0;
    }
    return 3;
}
