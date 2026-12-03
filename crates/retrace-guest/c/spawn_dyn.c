// M63 t1: a recorded program starts a child process. The mode is argv[1]; the child appends `run` to the file
// named by $SPAWN_MARK, so a test can count how many times a child really ran (native runs and recordings add a
// line, replays add none). Every mode prints its result lines. The children inherit this program's stdio.
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <sys/event.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
extern char **environ;

static const char *MARK_ECHO = "echo run >> \"$SPAWN_MARK\"; ";

// Spawn `/bin/sh -c <MARK_ECHO><cmd>`. Returns posix_spawn's result; the pid in *pid.
static int sh(pid_t *pid, const char *cmd, const posix_spawnattr_t *at, const posix_spawn_file_actions_t *fa) {
    char full[512];
    snprintf(full, sizeof full, "%s%s", MARK_ECHO, cmd);
    char *argv[] = {"/bin/sh", "-c", full, NULL};
    return posix_spawn(pid, "/bin/sh", fa, at, argv, environ);
}

static off_t mark_size(void) {
    struct stat st;
    const char *m = getenv("SPAWN_MARK");
    return m && stat(m, &st) == 0 ? st.st_size : 0;
}

// Wait until the child has written its marker line (a real `stat` loop: forwarded on record, recorded). It lets
// `term` kill a child that has already started, so the count of marker lines does not depend on a race.
static void wait_mark(off_t before) {
    for (long i = 0; i < 40000000L && mark_size() < before + 4; i++) {}
}

static void report(int st) {
    if (WIFSIGNALED(st)) printf("signaled=%d\n", WTERMSIG(st));
    else printf("exit=%d\n", WEXITSTATUS(st));
}


// M63 t2: pipes between the parent and a child. Every end is FD_CLOEXEC, so a child holds only what its file
// actions dup2 for it, natively and under retrace alike.
static void mkpipe(int p[2]) {
    if (pipe(p)) { perror("pipe"); exit(1); }
    fcntl(p[0], F_SETFD, FD_CLOEXEC); fcntl(p[1], F_SETFD, FD_CLOEXEC);
}

// Spawn `cmd` with `out_w` as its stdout and, if >= 0, `in_r` as its stdin.
static int sh_pipes(pid_t *pid, const char *cmd, int in_r, int out_w) {
    posix_spawn_file_actions_t fa; posix_spawn_file_actions_init(&fa);
    if (in_r >= 0) posix_spawn_file_actions_adddup2(&fa, in_r, 0);
    posix_spawn_file_actions_adddup2(&fa, out_w, 1);
    return sh(pid, cmd, NULL, &fa);
}

// Read `fd` to EOF, a blocking read at a time, and print what came.
static void read_all_print(int fd) {
    char buf[4096]; ssize_t n; size_t total = 0;
    printf("got:");
    while ((n = read(fd, buf, sizeof buf)) > 0) { fwrite(buf, 1, n, stdout); total += n; }
    printf("[%zu bytes, n=%zd]\n", total, n);
}

static void set_nonblock(int fd) { fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK); }

// Read `fd` (O_NONBLOCK) to EOF, waiting with poll or select; returns the byte count.
static size_t drain(int fd, int use_select) {
    static char buf[65536]; size_t total = 0;
    for (;;) {
        if (use_select) {
            fd_set rs; FD_ZERO(&rs); FD_SET(fd, &rs);
            if (select(fd + 1, &rs, NULL, NULL, NULL) < 0) { perror("select"); exit(1); }
        } else {
            struct pollfd pf = {fd, POLLIN, 0};
            if (poll(&pf, 1, -1) < 0) { perror("poll"); exit(1); }
        }
        ssize_t n = read(fd, buf, sizeof buf);
        if (n > 0) total += n;
        else if (n == 0) return total;
        else if (errno != EAGAIN) { perror("read"); exit(1); }
    }
}

static void on_chld(int s) { (void)s; }
static void *napper(void *a) { (void)a; sleep(30); return NULL; }

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "echo";
    pid_t pid = 0;
    int st = 0, rc;
    if (!strcmp(mode, "echo")) {
        printf("parent: spawning\n"); fflush(stdout);
        rc = sh(&pid, "echo child says hi", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "exit3")) {
        rc = sh(&pid, "exit 3", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "term")) {
        off_t before = mark_size();
        rc = sh(&pid, "exec sleep 30", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        wait_mark(before);
        printf("kill=%d\n", kill(pid, SIGTERM)); fflush(stdout);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "enoent")) {
        char *a[] = {"/nonexistent", NULL};
        rc = posix_spawn(&pid, "/nonexistent", NULL, NULL, a, environ);
        printf("spawn errno=%d\n", rc);
    } else if (!strcmp(mode, "sigdefault")) {
        // SIGPIPE is ignored in retrace's own process; the child must start with the default, as natively.
        rc = sh(&pid, "kill -PIPE $$; echo survived", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "sigign")) {
        signal(SIGINT, SIG_IGN);
        rc = sh(&pid, "kill -INT $$; echo survived", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "fds")) {
        rc = sh(&pid, "ls /dev/fd", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "closed1")) {
        close(1);
        char *a[] = {"/bin/echo", "x", NULL};
        rc = posix_spawn(&pid, "/bin/echo", NULL, NULL, a, environ);
        if (rc) { fprintf(stderr, "closed1 spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0);
        fprintf(stderr, "closed1 status=%d\n", WIFEXITED(st) ? WEXITSTATUS(st) : -1);
    } else if (!strcmp(mode, "sigchld")) {
        struct sigaction sa; memset(&sa, 0, sizeof sa); sa.sa_handler = on_chld;
        sigaction(SIGCHLD, &sa, NULL);
        printf("parent: spawning\n"); fflush(stdout);
        rc = sh(&pid, "exit 0", NULL, NULL);
        printf("spawn rc=%d\n", rc);
    } else if (!strcmp(mode, "pgroup")) {
        posix_spawnattr_t at; posix_spawnattr_init(&at);
        posix_spawnattr_setflags(&at, POSIX_SPAWN_SETPGROUP); posix_spawnattr_setpgroup(&at, 0);
        rc = sh(&pid, "exit 0", &at, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "partial")) {
        // A partial line written straight to fd 1 before the spawn: the child's line must follow it.
        if (write(1, "before ", 7) != 7) return 1;
        char *a[] = {"/bin/echo", "child", NULL};
        rc = posix_spawn(&pid, "/bin/echo", NULL, NULL, a, environ);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "redirect")) {
        // fd 1 is a file ($SPAWN_OUT), not the console: the child inherits it with no actions.
        int f = open(getenv("SPAWN_OUT"), O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (f < 0 || dup2(f, 1) < 0) return 1;
        close(f);
        char *a[] = {"/bin/echo", "redirected", NULL};
        rc = posix_spawn(&pid, "/bin/echo", NULL, NULL, a, environ);
        if (rc) { fprintf(stderr, "spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0);
        fprintf(stderr, "redirect status=%d\n", WIFEXITED(st) ? WEXITSTATUS(st) : -1);
    } else if (!strcmp(mode, "sigchld_ign")) {
        signal(SIGCHLD, SIG_IGN);
        printf("parent: spawning\n"); fflush(stdout);
        rc = sh(&pid, "exit 0", NULL, NULL);
        printf("spawn rc=%d\n", rc);
    } else if (!strcmp(mode, "reaped_kill")) {
        rc = sh(&pid, "exit 0", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
        printf("killing a reaped child\n"); fflush(stdout);
        printf("kill=%d\n", kill(pid, SIGTERM));
    } else if (!strcmp(mode, "pipe")) {
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "echo child line", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        read_all_print(p[0]);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "big") || !strcmp(mode, "select")) {
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "head -c 300000 /dev/zero", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        set_nonblock(p[0]);
        printf("read=%zu\n", drain(p[0], !strcmp(mode, "select")));
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "stdin")) {
        int in[2], out[2]; mkpipe(in); mkpipe(out);
        rc = sh_pipes(&pid, "cat", in[0], out[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(in[0]); close(out[1]);
        if (write(in[1], "ping\n", 5) != 5) return 1;
        close(in[1]);
        read_all_print(out[0]);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "kevent")) {
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "echo child line", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        printf("parent: registering\n"); fflush(stdout);
        int kq = kqueue();
        struct kevent ev; EV_SET(&ev, p[0], EVFILT_READ, EV_ADD, 0, 0, NULL);
        printf("kevent=%d\n", kevent(kq, &ev, 1, NULL, 0, NULL));
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "sockchild")) {
        int sv[2];
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv)) return 1;
        fcntl(sv[0], F_SETFD, FD_CLOEXEC); fcntl(sv[1], F_SETFD, FD_CLOEXEC);
        printf("parent: spawning\n"); fflush(stdout);
        rc = sh_pipes(&pid, "echo child line", -1, sv[1]);
        printf("spawn rc=%d\n", rc);
    } else if (!strcmp(mode, "kqwatch")) {
        int p[2]; mkpipe(p);
        int kq = kqueue();
        struct kevent ev; EV_SET(&ev, p[0], EVFILT_READ, EV_ADD, 0, 0, NULL);
        printf("kevent=%d\n", kevent(kq, &ev, 1, NULL, 0, NULL)); fflush(stdout);
        rc = sh_pipes(&pid, "echo child line", -1, p[1]);
        printf("spawn rc=%d\n", rc);
    } else if (!strcmp(mode, "mixed")) {
        // An external pipe (the child's) and an ordinary guest pipe (this program's own) in one poll set.
        int p[2], q[2]; mkpipe(p); mkpipe(q);
        rc = sh_pipes(&pid, "sleep 1; echo child line", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        if (write(q[1], "own\n", 4) != 4) return 1;
        struct pollfd pf[3] = {{p[0], POLLIN, 0}, {q[0], POLLIN, 0}, {77, POLLIN, 0}};
        int n = poll(pf, 3, -1);
        printf("n=%d p=%#x q=%#x closed=%#x\n", n, pf[0].revents, pf[1].revents, pf[2].revents);
        char b[16]; ssize_t r = read(q[0], b, sizeof b); printf("own read=%zd\n", r);
        pf[2].fd = -1;
        n = poll(pf, 3, -1);
        printf("n=%d p=%#x q=%#x\n", n, pf[0].revents, pf[1].revents);
        read_all_print(p[0]);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "pollto")) {
        // The child holds the write end for a second: a 100 ms poll expires with nothing ready.
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "sleep 1", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        struct pollfd pf = {p[0], POLLIN, 0};
        int n = poll(&pf, 1, 100);
        printf("n=%d revents=%#x\n", n, pf.revents);
        read_all_print(p[0]);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "kqpoll")) {
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "sleep 1", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        int kq = kqueue();
        struct pollfd pf[2] = {{p[0], POLLIN, 0}, {kq, POLLIN, 0}};
        printf("parent: polling\n"); fflush(stdout);
        printf("n=%d\n", poll(pf, 2, 100));
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "chld_late")) {
        // M63 final C1: a SIGCHLD handler installed AFTER the spawn (wait-timeout's order), while the child runs.
        off_t before = mark_size();
        rc = sh(&pid, "sleep 1", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        wait_mark(before); // the child has started, so the marker count does not depend on a race
        printf("parent: installing the handler\n"); fflush(stdout);
        struct sigaction sa; memset(&sa, 0, sizeof sa); sa.sa_handler = on_chld;
        sigaction(SIGCHLD, &sa, NULL);
        printf("handler installed\n");
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "trywait")) {
        // M63 final I1: a WNOHANG + usleep loop with a 5 s deadline around a child that takes 1 s. A guest sleep
        // takes no host time on its own, so retrace sleeps the host while a child is live. The poll count that
        // prints depends on timing, so the test asserts only that it finished.
        off_t before = mark_size();
        rc = sh(&pid, "sleep 1", NULL, NULL);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        wait_mark(before);
        int i;
        for (i = 0; i < 50; i++) {
            if (waitpid(pid, &st, WNOHANG) == pid) { printf("done after polls, exit=%d\n", WEXITSTATUS(st)); return 0; }
            usleep(100000);
        }
        printf("TIMEOUT: killing the child\n");
        kill(pid, SIGKILL); waitpid(pid, &st, 0);
        return 1;
    } else if (!strcmp(mode, "stallwait")) {
        // M63 final I2: main waits for a child while another thread sleeps on a timeout, so a watch that counted
        // the wait as running would call it a stall. The child takes $SPAWN_SECS seconds (default 4).
        pthread_t t; pthread_create(&t, NULL, napper, NULL);
        usleep(1000); // let the napper reach its sleep
        const char *secs = getenv("SPAWN_SECS");
        char *a[] = {"/bin/sleep", (char *)(secs ? secs : "4"), NULL};
        rc = posix_spawn(&pid, "/bin/sleep", NULL, NULL, a, environ);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "stallpoll")) {
        // As stallwait, but main waits in a poll on the pipe the child holds (the forwarded external poll).
        pthread_t t; pthread_create(&t, NULL, napper, NULL);
        usleep(1000);
        int p[2]; mkpipe(p);
        rc = sh_pipes(&pid, "sleep 4; echo done", -1, p[1]);
        if (rc) { printf("spawn errno=%d\n", rc); return 1; }
        close(p[1]);
        struct pollfd pf = {p[0], POLLIN, 0};
        int n = poll(&pf, 1, -1);
        printf("n=%d\n", n);
        waitpid(pid, &st, 0); report(st);
    } else if (!strcmp(mode, "fork")) {
        // M63 F1: fork. Plain record answers EAGAIN (M47); under `retrace test` the recording ends at a wall.
        printf("parent: forking\n"); fflush(stdout);
        pid = fork();
        if (pid == 0) _exit(0);
        printf("fork=%d\n", pid < 0 ? -1 : 1);
        if (pid > 0) waitpid(pid, &st, 0);
    } else if (!strcmp(mode, "swap")) {
        // M63 final M5: stdout and stderr swapped (a dup2 dance), then a child that writes to each.
        int tmp = dup(1);
        dup2(2, 1); dup2(tmp, 2); close(tmp);
        char *a[] = {"/bin/sh", "-c", "echo out; echo err >&2", NULL};
        rc = posix_spawn(&pid, "/bin/sh", NULL, NULL, a, environ);
        if (rc) return 1;
        waitpid(pid, &st, 0);
        return WEXITSTATUS(st);
    } else if (!strncmp(mode, "sib", 3)) {
        // M63b: a program that sits beside this one ($SPAWN_SIB), which `record --children` records as a child
        // unless the spawn is one the rule refuses: sib3 gives it descriptor 3 (dup2), sibclose1 closes this
        // program's stdout first, sibcloseact adds a close action for 1, sibsig ignores SIGINT, sibpg asks for
        // its own process group. The result goes to stderr, since stdout may be closed.
        const char *sib = getenv("SPAWN_SIB");
        if (!sib) return 2;
        posix_spawn_file_actions_t fa; posix_spawn_file_actions_init(&fa);
        posix_spawnattr_t at; posix_spawnattr_init(&at);
        if (!strcmp(mode, "sib3")) {
            int z = open("/dev/null", O_RDONLY | O_CLOEXEC);
            if (z < 0) return 1;
            posix_spawn_file_actions_adddup2(&fa, z, 3);
        } else if (!strcmp(mode, "sibclose1")) {
            close(1);
        } else if (!strcmp(mode, "sibcloseact")) {
            posix_spawn_file_actions_addclose(&fa, 1);
        } else if (!strcmp(mode, "sibsig")) {
            signal(SIGINT, SIG_IGN);
        } else if (!strcmp(mode, "sibpg")) {
            posix_spawnattr_setflags(&at, POSIX_SPAWN_SETPGROUP); posix_spawnattr_setpgroup(&at, 0);
        }
        char *a[] = {(char *)sib, "exit3", NULL};
        rc = posix_spawn(&pid, sib, &fa, &at, a, environ);
        if (rc) { fprintf(stderr, "spawn errno=%d\n", rc); return 1; }
        waitpid(pid, &st, 0);
        if (WIFSIGNALED(st)) fprintf(stderr, "signaled=%d\n", WTERMSIG(st));
        else fprintf(stderr, "exit=%d\n", WEXITSTATUS(st));
    } else { fprintf(stderr, "spawn_dyn: unknown mode %s\n", mode); return 2; }
    return 0;
}
