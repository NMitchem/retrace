// M48 §3h: the guest-kqueue fixture (K1). Every mode prints what it observed, and kq_e2e compares
// that with this binary's NATIVE output, so a line holds only what native and retrace both
// determine: counts, filters, flags, fflags, data, udata, and booleans. It never holds a raw pipe fd
// or a time. stdout is line-buffered, so a line reaches the trace as it is printed, and a refused
// mode's missing "bad done" is a fact, not a buffer that was never flushed.
//
// argv[1] selects the mode:
//   probe      libuv's uv__kqueue_runtime_detection, byte for byte (M47 node.entry.txt; walls.md §1
//              row 1). An EVFILT_USER add and its NOTE_TRIGGER go in one call whose event list is
//              the change list, on a throwaway kqueue that is then closed. The next kqueue() reuses
//              the fd and must start empty.
//   wake       main blocks in kevent with no timeout. A second thread triggers its EVFILT_USER
//              knote in uv_async_send's shape (one change, no event list).
//   timeout    main waits 5 ms with nothing to wake it, while a second thread makes three calls and
//              exits. Only the clock can end the wait.
//   tryselect  libuv's uv__stream_try_select (walls.md §1): EVFILT_READ, EV_ADD|EV_ENABLE on fd 1,
//              one event, a 1 ns timeout, on the only thread. With stdout a pipe, native answers 0.
//   pipe       main waits on a pipe's read end, and a second thread writes 5 bytes. Then the write
//              end's room, and EOF once the write end is closed.
//   oneshot    an EV_ONESHOT knote is delivered once, and a second poll finds nothing.
//   wakereceipt  mio's Waker::wake. Main blocks in kevent on an EVFILT_USER knote; a second thread
//              triggers it with the change list as its own event list and EV_RECEIPT set
//              (`kevent(kq, &t, 1, &t, 1, NULL)`). The call is made beside a blocked waiter and is
//              answered by its receipt alone: it scans nothing and takes no event.
//   registerreceipt  mio's register. Main blocks on a kqueue that holds nothing; a second thread
//              registers a pipe's read end with EV_ADD|EV_CLEAR|EV_RECEIPT through one buffer as both
//              lists, then writes 5 bytes, which wakes main with the read event.
//   scanwhileblocked  wakereceipt's setup, but the second thread's call carries no EV_RECEIPT and a
//              {0, 0} timeout: it looks for events while main is blocked on the kqueue. Which thread
//              takes the event is not something retrace models, so this mode is never compared with
//              native: retrace refuses it. (Natively the scanner took it every time measured, and
//              main's 2 s wait is there so a native run ends.)
//   bad filter an EVFILT_TIMER change on a guest kqueue: retrace refuses it by value.
//   bad notkq  kevent on fd 1, which is not a kqueue: retrace refuses it by value.
#include <mach/mach_time.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/event.h>
#include <unistd.h>

// F6: the timebase is 24 MHz, so 5 ms is 120000 ticks.
#define FIVE_MS_TICKS 120000ULL

static int kq;
static int p[2];

static void show(const char *what, int n, const struct kevent *e) {
    printf("%s n=%d", what, n);
    for (int i = 0; i < n; i++)
        printf(" [ident=%#lx filter=%d flags=%#x fflags=%#x data=%#lx udata=%#lx]",
               (unsigned long)e[i].ident, e[i].filter, e[i].flags, e[i].fflags, (long)e[i].data,
               (unsigned long)(uintptr_t)e[i].udata);
    printf("\n");
}

static void *trigger(void *arg) {
    (void)arg;
    struct kevent t;
    EV_SET(&t, 7, EVFILT_USER, 0, NOTE_TRIGGER | NOTE_FFCOPY | 5, 9, (void *)0x5678);
    kevent(kq, &t, 1, NULL, 0, NULL);
    return NULL;
}

static void *busy(void *arg) {
    (void)arg;
    for (int i = 0; i < 3; i++) (void)getppid();
    return NULL;
}

static void *writer(void *arg) {
    (void)arg;
    write(p[1], "hello", 5);
    return NULL;
}

// What the second thread's own call returned. Under retrace a new thread runs only once main blocks,
// so main is always blocked in kevent when the call is made; the thread stores its answer here and
// main prints it after pthread_join, so the output is the same natively, where the order can vary.
static int rc_n;
static struct kevent rc_ev;

static void *wake_receipt(void *arg) {
    (void)arg;
    struct kevent t;
    EV_SET(&t, 7, EVFILT_USER, EV_ADD | EV_RECEIPT, NOTE_TRIGGER, 0, (void *)0x1234);
    rc_n = kevent(kq, &t, 1, &t, 1, NULL);
    rc_ev = t;
    return NULL;
}

static void *register_then_write(void *arg) {
    (void)arg;
    struct kevent c;
    EV_SET(&c, p[0], EVFILT_READ, EV_ADD | EV_CLEAR | EV_RECEIPT, 0, 0, (void *)0xabc);
    rc_n = kevent(kq, &c, 1, &c, 1, NULL);
    rc_ev = c;
    write(p[1], "hello", 5);
    return NULL;
}

static void *scan_for_events(void *arg) {
    (void)arg;
    struct kevent t;
    EV_SET(&t, 7, EVFILT_USER, 0, NOTE_TRIGGER, 0, (void *)0x1234);
    rc_n = kevent(kq, &t, 1, &t, 1, &(struct timespec){0, 0});
    rc_ev = t;
    return NULL;
}

static int mode_probe(void) {
    kq = kqueue();
    struct kevent ch[2];
    EV_SET(&ch[0], 0x1e7e7711, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, 0);
    EV_SET(&ch[1], 0x1e7e7711, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0);
    int n = kevent(kq, ch, 2, ch, 1, &(struct timespec){0, 0});
    show("detect", n, ch);
    show("slot1", 1, &ch[1]);
    int first = kq;
    close(kq);
    kq = kqueue();
    struct kevent ev;
    n = kevent(kq, NULL, 0, &ev, 1, &(struct timespec){0, 0});
    printf("reused=%d n=%d\n", kq == first, n);
    return 0;
}

static int mode_wake(void) {
    kq = kqueue();
    struct kevent ev;
    EV_SET(&ev, 7, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, (void *)0x1234);
    kevent(kq, &ev, 1, NULL, 0, NULL);
    pthread_t t;
    pthread_create(&t, NULL, trigger, NULL);
    // Under retrace this always blocks: the new thread runs only once main does.
    int n = kevent(kq, NULL, 0, &ev, 1, NULL);
    show("wake", n, &ev);
    pthread_join(t, NULL);
    return 0;
}

static int mode_timeout(void) {
    kq = kqueue();
    struct kevent ev;
    EV_SET(&ev, 7, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, 0);
    kevent(kq, &ev, 1, NULL, 0, NULL);
    pthread_t t;
    pthread_create(&t, NULL, busy, NULL);
    uint64_t t0 = mach_absolute_time();
    int n = kevent(kq, NULL, 0, &ev, 1, &(struct timespec){0, 5000000});
    uint64_t waited = mach_absolute_time() - t0;
    printf("timeout n=%d waited=%d\n", n, waited >= FIVE_MS_TICKS);
    pthread_join(t, NULL);
    return 0;
}

static int mode_tryselect(void) {
    kq = kqueue();
    struct kevent ch, ev;
    EV_SET(&ch, 1, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, 0);
    uint64_t t0 = mach_absolute_time();
    int n = kevent(kq, &ch, 1, &ev, 1, &(struct timespec){0, 1});
    uint64_t waited = mach_absolute_time() - t0;
    printf("tryselect n=%d waited=%d\n", n, waited >= FIVE_MS_TICKS);
    close(kq);
    return 0;
}

static int mode_pipe(void) {
    pipe(p);
    kq = kqueue();
    struct kevent ev;
    EV_SET(&ev, p[0], EVFILT_READ, EV_ADD, 0, 0, (void *)0xabc);
    kevent(kq, &ev, 1, NULL, 0, NULL);
    pthread_t t;
    pthread_create(&t, NULL, writer, NULL);
    int n = kevent(kq, NULL, 0, &ev, 1, NULL);
    ev.ident = ev.ident == (uintptr_t)p[0]; // an fd number is the host's choice; which end it is is not
    show("readable", n, &ev);
    char buf[16];
    printf("read=%zd\n", read(p[0], buf, sizeof buf));
    pthread_join(t, NULL);
    EV_SET(&ev, p[1], EVFILT_WRITE, EV_ADD, 0, 0, 0);
    n = kevent(kq, &ev, 1, &ev, 1, &(struct timespec){0, 0});
    ev.ident = ev.ident == (uintptr_t)p[1];
    show("writable", n, &ev);
    close(p[1]);
    n = kevent(kq, NULL, 0, &ev, 1, &(struct timespec){0, 0});
    ev.ident = ev.ident == (uintptr_t)p[0];
    show("eof", n, &ev);
    return 0;
}

static int mode_oneshot(void) {
    kq = kqueue();
    struct kevent ch[2], ev;
    EV_SET(&ch[0], 7, EVFILT_USER, EV_ADD | EV_ONESHOT, 0, 0, 0);
    EV_SET(&ch[1], 7, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0);
    int n = kevent(kq, ch, 2, &ev, 1, &(struct timespec){0, 0});
    show("oneshot", n, &ev);
    n = kevent(kq, NULL, 0, &ev, 1, &(struct timespec){0, 0});
    printf("again n=%d\n", n);
    return 0;
}

// Main registers an EVFILT_USER knote and blocks on it (for `wait`, or with no timeout if it is NULL), and
// the second thread runs `second`.
static int user_knote_blocked(void *(*second)(void *), const char *then, const struct timespec *wait) {
    kq = kqueue();
    struct kevent ev;
    EV_SET(&ev, 7, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, (void *)0x1234);
    kevent(kq, &ev, 1, NULL, 0, NULL);
    printf("%s start\n", then);
    pthread_t t;
    pthread_create(&t, NULL, second, NULL);
    int n = kevent(kq, NULL, 0, &ev, 1, wait);
    show("wake", n, &ev);
    pthread_join(t, NULL);
    show(then, rc_n, &rc_ev);
    return 0;
}

static int mode_wakereceipt(void) { return user_knote_blocked(wake_receipt, "receipt", NULL); }

// Natively the second thread's own scan takes the trigger and main would wait for ever, so main's wait ends.
static int mode_scanwhileblocked(void) {
    return user_knote_blocked(scan_for_events, "scan", &(struct timespec){2, 0});
}

static int mode_registerreceipt(void) {
    pipe(p);
    kq = kqueue();
    pthread_t t;
    pthread_create(&t, NULL, register_then_write, NULL);
    struct kevent ev;
    int n = kevent(kq, NULL, 0, &ev, 1, NULL);
    ev.ident = ev.ident == (uintptr_t)p[0]; // an fd number is the host's choice; which end it is is not
    show("readable", n, &ev);
    pthread_join(t, NULL);
    rc_ev.ident = rc_ev.ident == (uintptr_t)p[0];
    show("receipt", rc_n, &rc_ev);
    return 0;
}

static int mode_bad(const char *what) {
    kq = kqueue();
    struct kevent ev;
    if (!strcmp(what, "notkq")) {
        EV_SET(&ev, 7, EVFILT_USER, EV_ADD, 0, 0, 0);
        printf("notkq n=%d\n", kevent(1, &ev, 1, NULL, 0, NULL));
    } else {
        EV_SET(&ev, 1, EVFILT_TIMER, EV_ADD | EV_ONESHOT, 0, 1000, 0);
        printf("filter n=%d\n", kevent(kq, &ev, 1, NULL, 0, NULL));
    }
    printf("bad done\n");
    return 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    const char *mode = argc > 1 ? argv[1] : "probe";
    if (!strcmp(mode, "probe")) return mode_probe();
    if (!strcmp(mode, "wake")) return mode_wake();
    if (!strcmp(mode, "timeout")) return mode_timeout();
    if (!strcmp(mode, "tryselect")) return mode_tryselect();
    if (!strcmp(mode, "pipe")) return mode_pipe();
    if (!strcmp(mode, "oneshot")) return mode_oneshot();
    if (!strcmp(mode, "wakereceipt")) return mode_wakereceipt();
    if (!strcmp(mode, "registerreceipt")) return mode_registerreceipt();
    if (!strcmp(mode, "scanwhileblocked")) return mode_scanwhileblocked();
    if (!strcmp(mode, "bad")) return mode_bad(argc > 2 ? argv[2] : "filter");
    fprintf(stderr, "kq_dyn: unknown mode %s\n", mode);
    return 2;
}
