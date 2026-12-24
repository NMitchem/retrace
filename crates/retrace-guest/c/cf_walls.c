// M50 (spec §3f): one guest for every newcomer-reachable wall cleanfail_e2e pins. argv[1] picks the
// mode. Each mode prints "cf: <mode>" and flushes BEFORE it reaches its wall, so a test can assert
// that the output a program printed before a wall is printed ahead of retrace's line. Natively,
// `pause` and `deadlock` hang forever, `amx` runs on, and `unblock` dies by a signal;
// cleanfail_e2e never runs this natively. The "returned" line is what a mode prints if retrace ever
// lets it past its wall.
#include <mach/clock.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <netinet/in.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <sys/socket.h>
#include <unistd.h>

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t never = PTHREAD_COND_INITIALIZER;

static void *chroot_worker(void *arg) { (void)arg; chroot("/nonexistent-cf"); return NULL; }

// `deadlock`: waits on a condition nothing signals, while main joins it. Natively a hang.
static void *forever(void *arg) {
    (void)arg;
    pthread_mutex_lock(&lock);
    for (;;) pthread_cond_wait(&never, &lock);
    return NULL;
}

// `wait_*`: the program waits on another program, which says nothing, so the recorder waits with it until the test stops it. `wait_accept` in `accept`, `wait_recv`
// in `recv` on a connection it accepted, `wait_kevent` and `wait_poll` on its listener, `wait_join` in a `pthread_join` of a thread that sits in `accept`.
// `deadlock_listening` is `deadlock` with a listener open that no thread waits on: that stays a deadlock.
static int listening(void) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = {.sin_len = sizeof a, .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    socklen_t len = sizeof a;
    if (s < 0 || bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 4) || getsockname(s, (struct sockaddr *)&a, &len)) exit(3);
    printf("port %d\n", ntohs(a.sin_port));
    fflush(stdout);
    return s;
}

static void *acceptor(void *arg) { accept(*(int *)arg, 0, 0); return NULL; }

static void waits(const char *mode) {
    static int s;
    // Something for `last-write` to find from the end of the recording.
    static volatile long mark;
    mark = 1;
    mark = 2;
    printf("at=%p\n", (void *)&mark);
    s = listening();
    char c;
    if (!strcmp(mode, "wait_accept")) accept(s, 0, 0);
    if (!strcmp(mode, "wait_recv")) recv(accept(s, 0, 0), &c, 1, 0);
    if (!strcmp(mode, "wait_kevent")) {
        int k = kqueue();
        struct kevent e;
        EV_SET(&e, s, EVFILT_READ, EV_ADD, 0, 0, 0);
        kevent(k, &e, 1, &e, 1, 0);
    }
    if (!strcmp(mode, "wait_poll")) { struct pollfd q = {s, POLLIN, 0}; poll(&q, 1, -1); }
    if (!strcmp(mode, "wait_join")) {
        pthread_t t;
        pthread_create(&t, 0, acceptor, &s);
        pthread_join(t, 0);
    }
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "";
    printf("cf: %s\n", mode);
    fflush(stdout);
    if (!strcmp(mode, "chroot")) {
        chroot("/nonexistent-cf");
    } else if (!strcmp(mode, "threadchroot")) {
        pthread_t t;
        pthread_create(&t, NULL, chroot_worker, NULL);
        pthread_join(t, NULL);
    } else if (!strncmp(mode, "wait_", 5)) {
        waits(mode);
    } else if (!strcmp(mode, "pause")) {
        pause();
    } else if (!strcmp(mode, "socketpair")) {
        int sv[2];
        socketpair(AF_UNIX, SOCK_DGRAM, 0, sv);  // M55: a stream pair is modelled; a datagram pair is the wall
    } else if (!strcmp(mode, "pollfile")) {
        // M53 t4 (C1): poll on a regular file is outside the pipe model, refused by value.
        struct pollfd f = {open("/etc/hosts", O_RDONLY), POLLIN, 0};
        poll(&f, 1, 0);
    } else if (!strcmp(mode, "clocksleep")) {
        clock_serv_t clk;
        host_get_clock_service(mach_host_self(), SYSTEM_CLOCK, &clk);
        clock_sleep_trap(clk, TIME_RELATIVE, 0, 1000, NULL);
    } else if (!strcmp(mode, "waituntil")) {
        mach_wait_until(mach_absolute_time() + 1000);
    } else if (!strcmp(mode, "amx")) {
        // The x86_64 build is cleanfail_e2e's thin-x86_64 row, refused at load, so it only has to
        // compile: `.inst` is an ARM directive and clang rejects it for that target.
#if defined(__aarch64__)
        __asm__ volatile(".inst 0x00201220"); // AMX: native runs it, HVF does not (M51 R6)
#else
        __asm__ volatile("nop");
#endif
    } else if (!strcmp(mode, "iomain")) {
        mach_port_t port;
        host_get_io_main(mach_host_self(), &port);
    } else if (!strcmp(mode, "deadlock") || !strcmp(mode, "deadlock_listening")) {
        if (mode[8]) listening();
        pthread_t t;
        pthread_create(&t, NULL, forever, NULL);
        pthread_join(t, NULL);
    } else if (!strcmp(mode, "unblock")) {
        sigset_t s;
        sigemptyset(&s);
        sigaddset(&s, SIGUSR1);
        sigprocmask(SIG_BLOCK, &s, NULL);
        raise(SIGUSR1);
        sigprocmask(SIG_UNBLOCK, &s, NULL);
    } else {
        printf("cf: unknown mode\n");
        return 2;
    }
    printf("cf: %s returned\n", mode);
    return 0;
}
