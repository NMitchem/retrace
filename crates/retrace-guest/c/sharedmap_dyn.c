// Shared file mappings (crates/retrace-box/src/shared.rs): what a program reads through one after the file changes, and what reaches the file when it stores through one.
// Usage: sharedmap_dyn <mode> <file>. Every mode makes the file itself. sharedmap_e2e runs each natively and under retrace and compares.
#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <poll.h>
#include <sys/event.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/uio.h>
#include <sys/wait.h>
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

// Two bytes, printable: a zero shows as '0'.
static void show(const char *what, const char *p) {
    printf("%s=%c%c\n", what, p[0] ? p[0] : '0', p[1] ? p[1] : '0');
    fflush(stdout);
}

int main(int argc, char **argv) {
    const char *mode = argv[1], *path = argv[2];
    int rw = PROT_READ | PROT_WRITE;
    if (!strcmp(mode, "child")) return 0;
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
    if (!strcmp(mode, "spawn_harmless") || !strcmp(mode, "spawn_writes") || !strcmp(mode, "spawn_big")) {
        size_t len = !strcmp(mode, "spawn_big") ? 512 * PG : PG;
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
