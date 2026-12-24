// M65 fixture: loopback TCP, one thread, by mode. Each mode prints one line per step with the call's return
// and errno name, never an address, a port or an absolute descriptor (ports differ per run, and a guest under
// retrace holds one more descriptor than native). Every blocking wait has a timeout, and `alarm` ends a run
// that stalls, so a regression fails rather than hangs.
//
//   tcp_dyn selfpair   listen on 127.0.0.1:0, a non-blocking connect, accept, "ping", read, shutdown, EOF
//   tcp_dyn kq1        one kqueue, EV_CLEAR|EV_RECEIPT on the listener and both ends: each event
//   tcp_dyn refused    a closed port: non-blocking connect, kevent (both filters EV_EOF), SO_ERROR; blocking connect
//   tcp_dyn addrinuse  two binds to one address: the second is EADDRINUSE
//   tcp_dyn wildcard4  a 0.0.0.0 listener: connects to 127.0.0.1, 0.0.0.0, [::] and [::ffff:127.0.0.1]
//   tcp_dyn wildcard6  a [::] listener: the same four, and ::1
//   tcp_dyn v6         a [::1] listener: connects to ::1, [::] and 127.0.0.1
//   tcp_dyn rst        close an end holding 4 unread bytes: the peer's read is ECONNRESET, then 0, then EPIPE
//   tcp_dyn dropped    connect, then close the listener without accepting: what the client reads
//   tcp_dyn peek       MSG_PEEK, a plain recv, a zero-length recv
//   tcp_dyn sigpipe    write after the peer closed, SIGPIPE at its default: the second write ends the process (141)
//   tcp_dyn sigpipe_nosig  the same with SO_NOSIGPIPE: the second write is EPIPE and the exit is 0
//   tcp_dyn writev     writev with 1, 2 and 3 entries on one end, readv back on the other
//   tcp_dyn fill       a non-blocking end: one 1 MiB write (short), then writes until EAGAIN
//   tcp_dyn fillv      the same with one 3-span writev (300000 bytes of a pattern) cut inside its last span, read back and checked
//   tcp_dyn setbuf     setsockopt(SO_SNDBUF) on an in-program end (a wall under retrace)
//   tcp_dyn kqreset    EV_CLEAR knotes on an end whose peer closed, then a write that resets it: each event
//   tcp_dyn backlog    listen(1), two connects: the second finds the queue full (a wall under retrace)
//   tcp_dyn udpbind    bind of a datagram socket (a wall under retrace)
//   tcp_dyn unixbind   bind of a Unix-domain socket path (a wall under retrace)
//   tcp_dyn blocking   a server thread's blocking accept waits for the client thread's connect; hello and its echo
//   tcp_dyn timeo      SO_RCVTIMEO and SO_SNDTIMEO (argv[2] seconds, default 1): a recv with nothing sent, a send with no reader
//   tcp_dyn bigwrite   a blocking write of 2 * 262144 + 12345 bytes of a pattern, read in 7000-byte chunks by a thread
//   tcp_dyn closewake  a thread parked in a blocking read returns 0 when its peer closes
//   tcp_dyn dupclose   closing one dup of the peer's end is not end of file; the other dup's write wakes the reader
//   tcp_dyn accepttimeo  SO_RCVTIMEO 1 s on a listener, a blocking accept with no client: native waits for the alarm (142)
//   tcp_dyn shutrd     the client writes 5 bytes and shuts its write side; the server thread's blocking reads see 5, then 0
//   tcp_dyn shutwake   a server thread parked in a blocking read is woken by the client's shutdown(SHUT_WR): 0
//   tcp_dyn ownshutrd  a blocking read on an end after its own shutdown(SHUT_RD), with nothing sent and with bytes sent
//   tcp_dyn pretimeo   SO_RCVTIMEO set before connect applies to the connected end: recv is EAGAIN after the timeout
//   tcp_dyn shutrdclose   an end holding 5 unread bytes shuts its read side and closes: the bytes are discarded, so its peer sees a FIN, not a reset
//   tcp_dyn shutrdwrclose the same with SHUT_RDWR (the shape of a proxy's refusal)
//   tcp_dyn shutrdlate    a write that reaches an end which shut its read side (still open) resets the writer: ECONNRESET, 0, EPIPE
//   tcp_dyn shutclosewake a thread parked in a blocking read returns 0 when its peer shuts down both ways and closes with bytes held
//   tcp_dyn shutrdbig  a blocking write of 1 MiB to an end whose peer shut its read side, SIGPIPE ignored: its return and errno
//   tcp_dyn shutrdbigv the same through one writev of three entries
//   tcp_dyn shutrdbignb  a non-blocking write of 1 MiB to such an end: what the model takes (not compared with native)
//   tcp_dyn shutrdbignbv the same through one writev of three entries
//   tcp_dyn shutrdreply  the end that shut its read side writes back to the writer it reset: what each call answers
//   tcp_dyn shutrdinflight  262144 bytes written, then the receiver shuts its read side before the host has delivered them all
//   tcp_dyn parksig    a handled SIGUSR1 to a thread parked in recv (a wall under retrace)
//   tcp_dyn rstown     the program's own client resets (SO_LINGER 0) before its accept: the accept's address, ECONNRESET, then 0
// Modes with a peer outside the program take the path of tcp_peer_dyn as argv[2]; none of them sets `alarm`, which
// would be a deadline (the peer exits on its own timeout, and every run is bounded by its test). A timed peer counts its delay
// from the program's go, one byte on a pipe that is the peer's stdin, so that how long the program took to reach the call under test
// changes nothing (a loaded machine used to arrive after the peer had answered). Who sends the go:
//   - a row that ends at a wall decided before anything is waited for, or by a timer, has a thread that natively runs during the wait
//     (`worker_thread`, `timer_thread`): that thread sends it, after its line. Under retrace the thread never runs, no go is ever
//     sent, and the wall cannot be raced, however slowly the program arrives;
//   - every other row sends it from main just before the call, so the peer's delay counts from there.
//   tcp_dyn child <peer>      a blocking accept of the peer's connection with no other thread and no timer, a line each way, waitpid
//                             (here and in `childtimer` the peer is `lateconnect` and main sends its go just before the accept)
//   tcp_dyn childspin <peer>  the same with a non-blocking accept spin and a non-blocking read spin, as a test harness's driver
//   tcp_dyn childtimer <peer> the same while another thread sleeps 60 s (a wall under retrace: the clock runs while it waits)
//   tcp_dyn childreadtimer <peer>  the peer `slowsend`s "late" 1.5 s after the go; a thread sleeps 300 ms then prints `timer` while main reads
//                             (a wall under retrace: the clock runs while main waits on the peer)
//   tcp_dyn childreadrun <peer>    the same with a thread that prints `worker`, runnable when main reads (a wall under retrace: it could run)
//   tcp_dyn childreadtimeo <peer>  the same with a 3 s sleeper and SO_RCVTIMEO 200 ms on main's read: EAGAIN, as natively
//   tcp_dyn childread <peer>       the same with no other thread: main's blocking read gets "late" after the peer's wait
//   tcp_dyn childreadbefore <peer> the same with a 3 s sleeper: the peer's bytes come before its deadline, so the read goes on
//   tcp_dyn childreadvrun <peer>   childreadrun with readv (a wall under retrace)
//   tcp_dyn childwriterun <peer>   a full send buffer to a peer that does not read until 1.5 s after the go, a runnable worker, then a
//                             blocking write (a wall under retrace); the go is on the pipe, as the peer must not read the connection
//   tcp_dyn childreadclock <peer>  the same as childreadbefore, printing whether the clock moved at least 1 s across the read (it does)
//   tcp_dyn childreadvbefore <peer> childreadbefore with readv (the peer answers before the sleeper's deadline)
//   tcp_dyn childwaitall <peer>    the peer `twosend`s "lat", then "e\n" 1.5 s after the go; a thread prints `timer` at 300 ms while main's
//                             recv(MSG_WAITALL) of 5 bytes waits for all of them (a wall under retrace: the clock runs)
//   tcp_dyn childwaiteof <peer>    the peer `slowsend`s "late\n" and exits; a 3 s sleeper; recv(MSG_WAITALL) of 10 bytes returns the 5 at the peer's close
//   tcp_dyn childacceptread <peer> a thread waits in accept on a listener, main reads from the first peer's connection (bytes 1.5 s after the
//                             go), and a second peer connects to the listener 0.5 s after its go: natively the accept returns first (a wall
//                             under retrace)
//   tcp_dyn childacceptreadtimed <peer> the same with a 3 s sleeper, so a timer exists (a wall under retrace)
// The modes from childreadtimer to childacceptreadtimed also take `lag` as a third argument: the program then waits 2 s after it has
// accepted the peer's connection and before anything else, as a program slow to reach the call under test would. Nothing it prints
// changes.
//   tcp_dyn twoaccept         two threads blocked in accept on two listeners, no peer (waits for ever, natively and recorded)
//   tcp_dyn handoff           a listener passed to a child by a file action (a wall under retrace)
//   tcp_dyn kqout <peer>      a lone kevent with no timeout on a kqueue holding the accepted connection from the peer, which then
//                             sends its line: the event, the read, the reply
//   tcp_dyn kqwait <peer>     a lone kevent with no timeout on a kqueue holding the listener, a peer connecting: the event, then the
//                             accept, the peer's line and the reply
//   tcp_dyn pollwait <peer>   the same with poll(POLLIN) on the listener and timeout -1
//   tcp_dyn ctimeout <peer>   the peer serves; a non-blocking connect, poll(POLLOUT) for 5 s, a line out and back, waitpid
//   tcp_dyn rstqueued <peer>  the peer connects and resets before the program accepts: the accept's address, then a read (ECONNRESET)
//   tcp_dyn rstheld <peer>    the same, but the program's own connect to its listener comes first, so retrace takes the reset connection
//                             off the listener's queue before the program's two accepts (the reset one first, then its own)
//   tcp_dyn nolen             a non-blocking connect to 192.0.2.1 (another machine) whose sockaddr has sin_len 0, as Rust's std leaves it
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <spawn.h>
#include <sys/wait.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <time.h>
#include <mach/mach_time.h>
#include <sys/ioctl.h>
#include <sys/uio.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static const char *en(int e) {
    switch (e) {
    case 0: return "0";
    case EAGAIN: return "EAGAIN";
    case EINPROGRESS: return "EINPROGRESS";
    case ECONNRESET: return "ECONNRESET";
    case ECONNREFUSED: return "ECONNREFUSED";
    case EISCONN: return "EISCONN";
    case EPIPE: return "EPIPE";
    case EADDRINUSE: return "EADDRINUSE";
    case ENOTCONN: return "ENOTCONN";
    case EALREADY: return "EALREADY";
    case EINVAL: return "EINVAL";
    case EADDRNOTAVAIL: return "EADDRNOTAVAIL";
    case ETIMEDOUT: return "ETIMEDOUT";
    default: { static char b[8][16]; static int n; char *s = b[n++ & 7]; snprintf(s, 16, "E%d", e); return s; }
    }
}
#define SAY(...) do { printf(__VA_ARGS__); printf("\n"); } while (0)
#define RC(label, rc) do { long r_ = (long)(rc); int e_ = errno; \
    if (r_ < 0) printf("%s rc=-1 errno=%s\n", label, en(e_)); else printf("%s rc=%ld\n", label, r_); } while (0)

static void nb(int fd) { fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK); }

static int wait_for(int fd, short ev, int ms) {
    struct pollfd p = { fd, ev, 0 };
    int n = poll(&p, 1, ms);
    return n > 0 ? p.revents : 0;
}

static void v4(struct sockaddr_in *a, const char *ip, int port) {
    memset(a, 0, sizeof *a);
    a->sin_len = sizeof *a;
    a->sin_family = AF_INET;
    a->sin_port = htons(port);
    inet_pton(AF_INET, ip, &a->sin_addr);
}
static void v6(struct sockaddr_in6 *a, const char *ip, int port) {
    memset(a, 0, sizeof *a);
    a->sin6_len = sizeof *a;
    a->sin6_family = AF_INET6;
    a->sin6_port = htons(port);
    inet_pton(AF_INET6, ip, &a->sin6_addr);
}

/// A listening socket on `ip:0` of `family`; its bound address (with the real port) goes to `*out`.
static int listener(int family, const char *ip, struct sockaddr_storage *out, int backlog) {
    int l = socket(family, SOCK_STREAM, 0);
    struct sockaddr_storage ss;
    socklen_t len;
    if (family == AF_INET) { v4((struct sockaddr_in *)&ss, ip, 0); len = sizeof(struct sockaddr_in); }
    else { v6((struct sockaddr_in6 *)&ss, ip, 0); len = sizeof(struct sockaddr_in6); }
    if (bind(l, (struct sockaddr *)&ss, len) != 0) { RC("bind", -1); exit(1); }
    len = sizeof *out;
    if (getsockname(l, (struct sockaddr *)out, &len) != 0) { RC("getsockname", -1); exit(1); }
    if (listen(l, backlog) != 0) { RC("listen", -1); exit(1); }
    return l;
}

static void setport(struct sockaddr_storage *a, int port) {
    if (a->ss_family == AF_INET) ((struct sockaddr_in *)a)->sin_port = port;
    else ((struct sockaddr_in6 *)a)->sin6_port = port;
}
static int portof(const struct sockaddr_storage *a) {
    return a->ss_family == AF_INET ? ((const struct sockaddr_in *)a)->sin_port : ((const struct sockaddr_in6 *)a)->sin6_port;
}
static const char *fam(const struct sockaddr_storage *a) { return a->ss_family == AF_INET ? "inet" : a->ss_family == AF_INET6 ? "inet6" : "?"; }

static const char *cls(const struct sockaddr_storage *a) {
    if (a->ss_family == AF_INET) {
        unsigned x = ntohl(((const struct sockaddr_in *)a)->sin_addr.s_addr);
        return x == 0x7f000001 ? "127.0.0.1" : x == 0 ? "0.0.0.0" : "other4";
    }
    const unsigned char *b = ((const struct sockaddr_in6 *)a)->sin6_addr.s6_addr;
    static const unsigned char lo[16] = { 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1 };
    static const unsigned char mapped[16] = { 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1 };
    static const unsigned char any[16] = { 0 };
    if (!memcmp(b, lo, 16)) return "::1";
    if (!memcmp(b, mapped, 16)) return "::ffff:127.0.0.1";
    if (!memcmp(b, any, 16)) return "::";
    return "other6";
}

/// A connected pair over a 127.0.0.1 listener: `*c` the client, `*s` the accepted end, both non-blocking.
static int pair(int *c, int *s) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    *c = socket(AF_INET, SOCK_STREAM, 0);
    nb(*c);
    int rc = connect(*c, (struct sockaddr *)&la, sizeof(struct sockaddr_in));
    RC("connect", rc);
    if (!(wait_for(l, POLLIN, 3000) & POLLIN)) { SAY("no connection pending"); exit(1); }
    *s = accept(l, 0, 0);
    if (*s < 0) { RC("accept", *s); exit(1); }
    SAY("accept ok");
    nb(*s);
    return l;
}

static void mode_selfpair(void) {
    int c, s;
    int l = pair(&c, &s);
    int rev = wait_for(c, POLLOUT, 3000);
    SAY("client poll out=%d", (rev & POLLOUT) != 0);
    RC("write", write(c, "ping", 4));
    rev = wait_for(s, POLLIN, 3000);
    SAY("server poll in=%d", (rev & POLLIN) != 0);
    char b[16] = { 0 };
    long n = read(s, b, sizeof b);
    SAY("read rc=%ld data=%.*s", n, (int)(n > 0 ? n : 0), b);
    RC("shutdown wr", shutdown(c, SHUT_WR));
    rev = wait_for(s, POLLIN, 3000);
    SAY("server poll in=%d hup=%d", (rev & POLLIN) != 0, (rev & POLLHUP) != 0);
    RC("read after fin", read(s, b, sizeof b));
    RC("client read", read(c, b, sizeof b));
    RC("close client", close(c));
    RC("close server", close(s));
    RC("close listener", close(l));
}

/// What kevent returns until it has been quiet for a while, as `[who filter eof data]`: the set of distinct events,
/// sorted, because native re-reports an edge when the peer's ACK frees buffer space and how many times depends on
/// timing. A write event's data prints >.
static int ids[3];
static const char *idn[3] = { "L", "C", "S" };
static void drain(int kq, int expect, const char *label) {
    struct kevent ev[8];
    struct { int who, filter, eof; long data; } got[32];
    int total = 0;
    for (int round = 0;; round++) {
        struct timespec ts = { 0, 150 * 1000 * 1000 };
        if (round == 0 && expect > 0) { ts.tv_sec = 3; ts.tv_nsec = 0; }
        int n = kevent(kq, 0, 0, ev, 8, &ts);
        if (n <= 0) break;
        for (int i = 0; i < n; i++) {
            int who = 0;
            for (int k = 0; k < 3; k++) if ((int)ev[i].ident == ids[k]) who = k;
            int eof = (ev[i].flags & EV_EOF) != 0;
            long data = ev[i].filter == EVFILT_WRITE ? (ev[i].data > 0) : (long)ev[i].data;
            int dup = 0;
            for (int j = 0; j < total; j++)
                if (got[j].who == who && got[j].filter == ev[i].filter && got[j].eof == eof && got[j].data == data) dup = 1;
            if (!dup && total < 32) { got[total].who = who; got[total].filter = ev[i].filter; got[total].eof = eof; got[total].data = data; total++; }
        }
    }
    for (int i = 0; i < total; i++) for (int j = i + 1; j < total; j++)
        if (got[j].who * 4 + (got[j].filter == EVFILT_READ ? 0 : 1) < got[i].who * 4 + (got[i].filter == EVFILT_READ ? 0 : 1)) {
            __typeof__(got[0]) t = got[i]; got[i] = got[j]; got[j] = t;
        }
    printf("%s: n=%d", label, total);
    for (int i = 0; i < total; i++)
        printf(" [%s %s eof=%d data=%s%ld]", idn[got[i].who], got[i].filter == EVFILT_READ ? "read" : "write",
               got[i].eof, got[i].filter == EVFILT_WRITE ? ">" : "", got[i].data);
    printf("\n");
}

static void reg(int kq, int fd, int filter, const char *label) {
    struct kevent ch, out[2];
    EV_SET(&ch, fd, filter, EV_ADD | EV_CLEAR | EV_RECEIPT, 0, 0, 0);
    int n = kevent(kq, &ch, 1, out, 2, 0);
    SAY("register %s: n=%d err=%ld", label, n, n > 0 ? (long)out[0].data : -1L);
}

static void mode_kq1(void) {
    int kq = kqueue();
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    ids[0] = l;
    reg(kq, l, EVFILT_READ, "L read");
    int c = socket(AF_INET, SOCK_STREAM, 0);
    ids[1] = c;
    nb(c);
    RC("connect", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    wait_for(c, POLLOUT, 3000);
    reg(kq, c, EVFILT_READ, "C read");
    reg(kq, c, EVFILT_WRITE, "C write");
    drain(kq, 2, "after connect");
    int s = accept(l, 0, 0);
    ids[2] = s;
    SAY("accept ok=%d", s >= 0);
    nb(s);
    reg(kq, s, EVFILT_READ, "S read");
    reg(kq, s, EVFILT_WRITE, "S write");
    drain(kq, 1, "after accept");
    RC("write", write(c, "hi", 2));
    drain(kq, 1, "after write");
    char b[8];
    RC("read", read(s, b, sizeof b));
    RC("shutdown wr", shutdown(c, SHUT_WR));
    drain(kq, 2, "after shutdown");
    RC("close client", close(c));
    drain(kq, 0, "after close");
}

static void mode_refused(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 1);
    close(l);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    RC("connect", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    int kq = kqueue();
    struct kevent ch[2], ev[4];
    EV_SET(&ch[0], c, EVFILT_READ, EV_ADD, 0, 0, 0);
    EV_SET(&ch[1], c, EVFILT_WRITE, EV_ADD, 0, 0, 0);
    kevent(kq, ch, 2, 0, 0, 0);
    wait_for(c, POLLOUT, 3000);
    struct timespec ts = { 3, 0 };
    int n = kevent(kq, 0, 0, ev, 4, &ts);
    // Both filters, read then write.
    for (int i = 0; i < n; i++) for (int j = i + 1; j < n; j++)
        if (ev[j].filter > ev[i].filter) { struct kevent t = ev[i]; ev[i] = ev[j]; ev[j] = t; }
    SAY("kevent n=%d", n);
    for (int i = 0; i < n; i++)
        SAY("  %s eof=%d fflags=%s data=%ld", ev[i].filter == EVFILT_READ ? "read" : "write", (ev[i].flags & EV_EOF) != 0,
            en(ev[i].fflags), (long)ev[i].data);
    int err = -1;
    socklen_t el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    SAY("SO_ERROR=%s", en(err));
    err = -1;
    el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    SAY("SO_ERROR again=%s", en(err));
    char b[4];
    RC("read", read(c, b, sizeof b));
    RC("write", write(c, "x", 1));
    RC("connect again", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    close(c);
    int c2 = socket(AF_INET, SOCK_STREAM, 0);
    RC("blocking connect", connect(c2, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    RC("write", write(c2, "x", 1));
}

static void mode_addrinuse(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 4);
    int b = socket(AF_INET, SOCK_STREAM, 0);
    RC("bind second", bind(b, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    RC("close second", close(b));
    RC("close first", close(l));
    int d = socket(AF_INET, SOCK_STREAM, 0);
    RC("bind after close", bind(d, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
}

/// Connect a fresh `cf` socket to `ip` on the listener's port, non-blocking, settle, accept if it arrived.
static void try_connect(int l, const struct sockaddr_storage *la, int cf, const char *ip, const char *name) {
    struct sockaddr_storage t;
    socklen_t tl;
    if (cf == AF_INET) { v4((struct sockaddr_in *)&t, ip, 0); tl = sizeof(struct sockaddr_in); }
    else { v6((struct sockaddr_in6 *)&t, ip, 0); tl = sizeof(struct sockaddr_in6); }
    setport(&t, portof(la));
    int c = socket(cf, SOCK_STREAM, 0);
    nb(c);
    int rc = connect(c, (struct sockaddr *)&t, tl);
    printf("%s: connect rc=%d errno=%s", name, rc, en(rc < 0 ? errno : 0));
    wait_for(c, POLLOUT, 3000);
    int err = -1;
    socklen_t el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    printf(" so_error=%s", en(err));
    if (err != 0) {
        struct sockaddr_storage pn;
        socklen_t pl = sizeof pn;
        int pr = getpeername(c, (struct sockaddr *)&pn, &pl);
        printf(" peername=%s\n", pr == 0 ? "ok" : en(errno));
        close(c);
        return;
    }
    struct sockaddr_storage cn, pn, an;
    socklen_t cl = sizeof cn, pl = sizeof pn, al = sizeof an;
    getsockname(c, (struct sockaddr *)&cn, &cl);
    getpeername(c, (struct sockaddr *)&pn, &pl);
    printf(" client %s/%s peer %s/%s", fam(&cn), cls(&cn), fam(&pn), cls(&pn));
    if (!(wait_for(l, POLLIN, 3000) & POLLIN)) { printf(" no connection pending\n"); close(c); return; }
    int s = accept(l, (struct sockaddr *)&an, &al);
    struct sockaddr_storage sn, sp;
    socklen_t sl = sizeof sn, spl = sizeof sp;
    getsockname(s, (struct sockaddr *)&sn, &sl);
    getpeername(s, (struct sockaddr *)&sp, &spl);
    printf(" accepted %s/%s name %s/%s peer %s/%s same_port=%d same_peer=%d\n", fam(&an), cls(&an), fam(&sn), cls(&sn),
           fam(&sp), cls(&sp), portof(&sp) == portof(&cn), portof(&an) == portof(&cn));
    close(s);
    close(c);
}

static void mode_wildcard4(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "0.0.0.0", &la, 8);
    try_connect(l, &la, AF_INET, "127.0.0.1", "v4 to 127.0.0.1");
    try_connect(l, &la, AF_INET, "0.0.0.0", "v4 to 0.0.0.0");
    try_connect(l, &la, AF_INET6, "::", "v6 to ::");
    try_connect(l, &la, AF_INET6, "::ffff:127.0.0.1", "v6 to mapped");
}
static void mode_wildcard6(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET6, "::", &la, 8);
    try_connect(l, &la, AF_INET, "127.0.0.1", "v4 to 127.0.0.1");
    try_connect(l, &la, AF_INET, "0.0.0.0", "v4 to 0.0.0.0");
    try_connect(l, &la, AF_INET6, "::1", "v6 to ::1");
    try_connect(l, &la, AF_INET6, "::", "v6 to ::");
    try_connect(l, &la, AF_INET6, "::ffff:127.0.0.1", "v6 to mapped");
}
static void mode_v6(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET6, "::1", &la, 8);
    try_connect(l, &la, AF_INET6, "::1", "v6 to ::1");
    try_connect(l, &la, AF_INET6, "::", "v6 to ::");
    try_connect(l, &la, AF_INET, "127.0.0.1", "v4 to 127.0.0.1");
}

static void mode_rst(void) {
    int c, s;
    int l = pair(&c, &s);
    RC("write", write(c, "abcd", 4));
    wait_for(s, POLLIN, 3000);
    // `s` holds 4 unread bytes: closing it resets the peer.
    RC("close server", close(s));
    int rev = wait_for(c, POLLIN, 3000);
    SAY("client poll in=%d hup=%d", (rev & POLLIN) != 0, (rev & POLLHUP) != 0);
    char b[8];
    RC("read", read(c, b, sizeof b));
    RC("read again", read(c, b, sizeof b));
    RC("write", write(c, "x", 1));
    int err = -1;
    socklen_t el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    SAY("SO_ERROR=%s", en(err));
    close(c);
    close(l);
}

static void mode_dropped(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    RC("connect", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    wait_for(c, POLLOUT, 3000);
    RC("close listener", close(l));
    int rev = wait_for(c, POLLIN, 3000);
    SAY("client poll in=%d hup=%d", (rev & POLLIN) != 0, (rev & POLLHUP) != 0);
    char b[8];
    RC("read", read(c, b, sizeof b));
    RC("read again", read(c, b, sizeof b));
    RC("write", write(c, "x", 1));
    int err = -1;
    socklen_t el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    SAY("SO_ERROR=%s", en(err));
    close(c);
}

/// Static buffers: what the first receive wrote is still in memory at exit, where replay compares it.
static char peekbuf[16], peekbuf2[16], recvbuf[16];

static void mode_peek(void) {
    int c, s;
    int l = pair(&c, &s);
    RC("write", write(c, "hello", 5));
    wait_for(s, POLLIN, 3000);
    long n = recv(s, peekbuf, 3, MSG_PEEK);
    SAY("peek 3: rc=%ld data=%.*s", n, (int)(n > 0 ? n : 0), peekbuf);
    int avail = -1;
    ioctl(s, FIONREAD, &avail);
    SAY("fionread=%d", avail);
    n = recv(s, peekbuf2, 10, MSG_PEEK);
    SAY("peek 10: rc=%ld data=%.*s", n, (int)(n > 0 ? n : 0), peekbuf2);
    RC("recv zero", recv(s, recvbuf, 0, 0));
    n = recv(s, recvbuf, 16, 0);
    SAY("recv 16: rc=%ld data=%.*s", n, (int)(n > 0 ? n : 0), recvbuf);
    RC("peek empty", recv(s, recvbuf, 4, MSG_PEEK));
    RC("recv empty", recv(s, recvbuf, 4, 0));
    RC("recv zero empty", recv(s, recvbuf, 0, 0));
    close(c);
    close(s);
    close(l);
}

static void mode_backlog(void) {
    struct sockaddr_storage la;
    listener(AF_INET, "127.0.0.1", &la, 1);
    int c1 = socket(AF_INET, SOCK_STREAM, 0), c2 = socket(AF_INET, SOCK_STREAM, 0);
    nb(c1);
    nb(c2);
    SAY("first connect");
    RC("connect", connect(c1, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    SAY("second connect");
    RC("connect", connect(c2, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    SAY("after the second connect");
}

static void mode_udpbind(void) {
    int u = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in a;
    v4(&a, "127.0.0.1", 0);
    SAY("before the bind");
    RC("bind", bind(u, (struct sockaddr *)&a, sizeof a));
    SAY("after the bind");
}

static void mode_unixbind(void) {
    int u = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_un a;
    memset(&a, 0, sizeof a);
    a.sun_family = AF_UNIX;
    snprintf(a.sun_path, sizeof a.sun_path, "/tmp/tcp_dyn_unixbind_%d", (int)getpid());
    a.sun_len = sizeof a;
    SAY("before the bind");
    RC("bind", bind(u, (struct sockaddr *)&a, sizeof a));
    unlink(a.sun_path);
    SAY("after the bind");
}

/// Close the peer, write once (accepted: the peer is gone with nothing unread, so the kernel resets), wait until
/// the reset has landed (POLLHUP), then write again.
static void write_after_close(int nosig) {
    int c, s;
    int l = pair(&c, &s);
    signal(SIGPIPE, SIG_DFL);
    if (nosig) { int on = 1; RC("SO_NOSIGPIPE", setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &on, sizeof on)); }
    RC("close server", close(s));
    wait_for(c, POLLIN, 3000);
    RC("first write", write(c, "a", 1));
    for (int i = 0; i < 300; i++) { if (wait_for(c, POLLOUT, 10) & POLLHUP) break; }
    RC("second write", write(c, "b", 1));
    RC("third write", write(c, "c", 1));
    close(c);
    close(l);
}
static void mode_sigpipe(void) { write_after_close(0); }
static void mode_sigpipe_nosig(void) { write_after_close(1); }

static char wbuf[64], rbuf[64], rbuf2[64];
static void mode_writev(void) {
    int c, s;
    int l = pair(&c, &s);
    struct iovec v[3] = { { "alpha", 5 }, { "-beta", 5 }, { "-gamma", 6 } };
    for (int cnt = 1; cnt <= 3; cnt++) {
        long n = writev(c, v, cnt);
        SAY("writev %d rc=%ld", cnt, n);
        wait_for(s, POLLIN, 3000);
        usleep(20000);
        memset(wbuf, 0, sizeof wbuf);
        long r = read(s, wbuf, sizeof wbuf);
        SAY("read rc=%ld data=%.*s", r, (int)(r > 0 ? r : 0), wbuf);
    }
    long n = writev(c, v, 3);
    SAY("writev 3 rc=%ld", n);
    wait_for(s, POLLIN, 3000);
    usleep(20000);
    struct iovec rv[2] = { { rbuf, 7 }, { rbuf2, 32 } };
    long r = readv(s, rv, 2);
    SAY("readv rc=%ld a=%.7s b=%.*s", r, rbuf, (int)(r > 7 ? r - 7 : 0), rbuf2);
    RC("readv empty", readv(s, rv, 2));
    close(c);
    close(s);
    close(l);
}

static char big[1 << 20];
static void mode_fill(void) {
    int c, s;
    int l = pair(&c, &s);
    memset(big, 'f', sizeof big);
    long n = write(c, big, sizeof big);
    SAY("first write short: %s", n > 0 && n < (long)sizeof big ? "yes" : "no");
    int again = 0, ended = 0;
    for (int i = 0; i < 2000000; i++) {
        long m = write(c, big, 1000);
        if (m < 0) { ended = errno == EAGAIN; break; }
        if (m == 0) break;
        again++;
    }
    SAY("ends in EAGAIN: %s", ended ? "yes" : "no");
    close(c);
    close(s);
    close(l);
}

static unsigned char pat[300000], back[300000];
static void mode_fillv(void) {
    int c, s;
    int l = pair(&c, &s);
    for (int i = 0; i < (int)sizeof pat; i++) pat[i] = (unsigned char)(i % 251);
    struct iovec v[3] = { { pat, 100000 }, { pat + 100000, 100000 }, { pat + 200000, 100000 } };
    long n = writev(c, v, 3);
    SAY("first writev wrote: %s", n > 200000 ? "yes" : "no");
    long got = 0;
    for (int i = 0; i < 2000 && got < n; i++) {
        wait_for(s, POLLIN, 100);
        long r = read(s, back + got, sizeof back - got);
        if (r > 0) got += r;
    }
    int ok = got == n && memcmp(back, pat, n) == 0;
    SAY("pattern ok: %s", ok ? "yes" : "no");
    int ended = 0;
    for (int i = 0; i < 2000000; i++) {
        long m = writev(c, v, 2);
        if (m < 0) { ended = errno == EAGAIN; break; }
        if (m == 0) break;
    }
    SAY("ends in EAGAIN: %s", ended ? "yes" : "no");
    close(c);
    close(s);
    close(l);
}

static void mode_setbuf(void) {
    int c, s;
    int l = pair(&c, &s);
    int sz = 65536;
    SAY("before the setsockopt");
    RC("setsockopt SO_SNDBUF", setsockopt(c, SOL_SOCKET, SO_SNDBUF, &sz, sizeof sz));
    SAY("after the setsockopt");
    (void)l;
}

static void mode_kqreset(void) {
    int kq = kqueue();
    int c, s;
    int l = pair(&c, &s);
    ids[0] = l; ids[1] = c; ids[2] = s;
    reg(kq, c, EVFILT_READ, "C read");
    reg(kq, c, EVFILT_WRITE, "C write");
    drain(kq, 1, "registered");
    RC("close server", close(s));
    drain(kq, 1, "after close");
    RC("write", write(c, "a", 1));
    for (int i = 0; i < 300; i++) { if (wait_for(c, POLLOUT, 10) & POLLHUP) break; }
    drain(kq, 0, "after write");
    char b[4];
    RC("read", read(c, b, sizeof b));
    RC("read again", read(c, b, sizeof b));
    drain(kq, 0, "after reads");
    close(c);
    close(l);
}

/// A connected pair over a 127.0.0.1 listener with BLOCKING ends: the connect completes without an accept.
static int bpair(int *c, int *s) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    *c = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(*c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)) != 0) { RC("connect", -1); exit(1); }
    *s = accept(l, 0, 0);
    if (*s < 0) { RC("accept", -1); exit(1); }
    return l;
}

static void nap(int ms) { struct timespec t = { ms / 1000, (ms % 1000) * 1000000L }; nanosleep(&t, 0); }

static long now_ms(void) {
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    return (long)(mach_absolute_time() * tb.numer / tb.denom / 1000000);
}

// blocking: the server thread's accept comes first and waits; the client thread connects, writes and reads the echo.
static int g_l;
static struct sockaddr_storage g_la;
static void *blocking_server(void *arg) {
    (void)arg;
    int s = accept(g_l, 0, 0);
    if (s < 0) { RC("accept", s); return 0; }
    char b[16];
    long n = read(s, b, sizeof b);
    if (n > 0) SAY("server got %.*s", (int)n, b);
    else RC("server read", n);
    write(s, b, n > 0 ? n : 0);
    close(s);
    return 0;
}
char blocking_msg[16];
static void mode_blocking(void) {
    g_l = listener(AF_INET, "127.0.0.1", &g_la, 8);
    pthread_t t;
    pthread_create(&t, 0, blocking_server, 0);
    nap(100);
    // The message is built after the server thread parked in accept and before the connect that wakes it.
    const char *hello = "hello";
    for (int i = 0; i < 5; i++) blocking_msg[i] = hello[i];
    int c = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(c, (struct sockaddr *)&g_la, sizeof(struct sockaddr_in)) != 0) { RC("connect", -1); exit(1); }
    write(c, blocking_msg, 5);
    char b[16];
    long n = read(c, b, sizeof b);
    if (n > 0) SAY("client got %.*s", (int)n, b);
    else RC("client read", n);
    pthread_join(t, 0);
    close(c);
    close(g_l);
}

static void mode_timeo(int secs) {
    int c, s;
    int l = bpair(&c, &s);
    struct timeval tv = { secs, 0 };
    RC("setsockopt SO_RCVTIMEO", setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv));
    char b[16];
    long t0 = now_ms();
    RC("recv", recv(s, b, sizeof b, 0));
    long dt = now_ms() - t0;
    SAY("recv waited the timeout: %s", dt >= secs * 1000 - 100 && dt < secs * 1000 + 2000 ? "yes" : "no");
    RC("setsockopt SO_SNDTIMEO", setsockopt(c, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv));
    static char big[1 << 20];
    t0 = now_ms();
    long n = write(c, big, sizeof big);
    dt = now_ms() - t0;
    SAY("send moved some bytes: %s", n > 0 && n <= (long)sizeof big ? "yes" : "no");
    SAY("send ended by the timeout or by room: %s", n == (long)sizeof big || (dt >= secs * 1000 - 100 && dt < secs * 1000 + 2000) ? "yes" : "no");
    close(c);
    close(s);
    close(l);
}

#define BIGLEN (2 * 262144 + 12345)
static unsigned char bigpat(long i) { return (unsigned char)((i * 7 + 3) % 251); }
static void *bigreader(void *arg) {
    int s = *(int *)arg;
    static unsigned char buf[7000];
    long total = 0;
    int ok = 1;
    for (;;) {
        long n = read(s, buf, sizeof buf);
        if (n <= 0) break;
        for (long i = 0; i < n; i++) if (buf[i] != bigpat(total + i)) ok = 0;
        total += n;
    }
    SAY("server read %ld bytes, pattern ok: %s", total, ok ? "yes" : "no");
    return 0;
}
static void mode_bigwrite(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, bigreader, &s);
    static unsigned char out[BIGLEN];
    for (long i = 0; i < BIGLEN; i++) out[i] = bigpat(i);
    long n = write(c, out, BIGLEN);
    close(c);
    pthread_join(t, 0);
    SAY("client wrote %ld bytes", n);
    close(s);
    close(l);
}

// bigwritev: the same bytes as bigwrite through one writev of three entries, so the pieces cut inside entries.
static void mode_bigwritev(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, bigreader, &s);
    static unsigned char out[BIGLEN];
    for (long i = 0; i < BIGLEN; i++) out[i] = bigpat(i);
    struct iovec v[3] = { { out, 200000 }, { out + 200000, 200000 }, { out + 400000, BIGLEN - 400000 } };
    long n = writev(c, v, 3);
    close(c);
    pthread_join(t, 0);
    SAY("client wrote %ld bytes", n);
    close(s);
    close(l);
}

// closemid: the reader takes a little of a blocking write and closes with the rest unread.
static void *closing_reader(void *arg) {
    int s = *(int *)arg;
    char b[7000];
    nap(100);
    long n = read(s, b, sizeof b);
    SAY("reader read some: %s", n > 0 ? "yes" : "no");
    close(s);
    return 0;
}
static void mode_closemid(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, closing_reader, &s);
    static unsigned char out[16 << 20];
    for (long i = 0; i < (long)sizeof out; i++) out[i] = bigpat(i);
    // Larger than any buffer native grows (measured up to about 5 MB), so the write waits for its reader on both.
    long n = write(c, out, sizeof out);
    int e = errno;
    RC("write", n < 0 ? n : 0);
    SAY("write moved everything: %s", n == (long)sizeof out ? "yes" : "no");
    (void)e;
    pthread_join(t, 0);
    long m = write(c, "x", 1);
    RC("write after", m);
    close(c);
    close(l);
}

static void *reader_of(void *arg) {
    int fd = *(int *)arg;
    char b[8];
    long n = read(fd, b, sizeof b);
    SAY("read %ld", n);
    return 0;
}
static void mode_closewake(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, reader_of, &c);
    nap(100);
    close(s);
    pthread_join(t, 0);
    close(c);
    close(l);
}
static void mode_dupclose(void) {
    int c, s;
    int l = bpair(&c, &s);
    int d = dup(s);
    pthread_t t;
    pthread_create(&t, 0, reader_of, &c);
    nap(100);
    close(s);
    nap(100);
    SAY("one copy closed");
    write(d, "x", 1);
    pthread_join(t, 0);
    close(d);
    close(c);
    close(l);
}

static void *shut_server(void *arg) {
    int s = *(int *)arg;
    char b[64];
    long n, total = 0;
    while ((n = read(s, b, sizeof b)) > 0) total += n;
    SAY("server read %ld then %ld", total, n);
    write(s, "ok", 2);
    close(s);
    return 0;
}
static void mode_shutrd(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, shut_server, &s);
    RC("write", write(c, "hello", 5));
    RC("shutdown SHUT_WR", shutdown(c, SHUT_WR));
    char b[8] = {0};
    long n = read(c, b, sizeof b);
    SAY("client read %ld %.*s", n, (int)(n > 0 ? n : 0), b);
    pthread_join(t, 0);
    close(c);
    close(l);
}
static void mode_shutwake(void) {
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, shut_server, &s);
    nap(100);
    SAY("shutting down");
    RC("shutdown SHUT_WR", shutdown(c, SHUT_WR));
    char b[8] = {0};
    long n = read(c, b, sizeof b);
    SAY("client read %ld %.*s", n, (int)(n > 0 ? n : 0), b);
    n = read(c, b, sizeof b);
    SAY("client read again %ld", n);
    pthread_join(t, 0);
    close(c);
    close(l);
}
static void mode_ownshutrd(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    char b[8];
    RC("read after own SHUT_RD", read(s, b, sizeof b));
    RC("write from the peer", write(c, "abc", 3));
    RC("read after bytes", read(s, b, sizeof b));
    RC("recv MSG_WAITALL", recv(s, b, sizeof b, MSG_WAITALL));
    close(c);
    close(s);
    close(l);
}
static void mode_pretimeo(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    struct timeval tv = { 0, 300000 };
    RC("setsockopt SO_RCVTIMEO", setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv));
    if (connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)) != 0) { RC("connect", -1); exit(1); }
    int s = accept(l, 0, 0);
    char b[4];
    long t0 = now_ms();
    RC("recv", recv(c, b, sizeof b, 0));
    long dt = now_ms() - t0;
    SAY("recv waited the timeout: %s", dt >= 200 && dt < 2000 ? "yes" : "no");
    close(c);
    close(s);
    close(l);
}

// An end holding bytes it never read discards them at its own shutdown of the read side, so the close that follows
// is a FIN and not a reset (measured on macOS 27.2). `how` is SHUT_RD or SHUT_RDWR.
static void shut_then_close(int how) {
    int c, s;
    int l = bpair(&c, &s);
    RC("write", write(c, "hello", 5));
    SAY("server readable: %d", (wait_for(s, POLLIN, 3000) & POLLIN) != 0);
    RC("shutdown", shutdown(s, how));
    int n = -1;
    ioctl(s, FIONREAD, &n);
    SAY("server FIONREAD %d", n);
    char b[8];
    RC("server read", read(s, b, sizeof b));
    RC("close server", close(s));
    // The FIN has landed once the client is readable; only then does a POLLOUT-only poll answer without a race.
    SAY("client readable: %d", (wait_for(c, POLLIN, 3000) & POLLIN) != 0);
    struct pollfd p = { c, POLLOUT, 0 };
    poll(&p, 1, 0);
    SAY("client POLLOUT-only hup=%d", (p.revents & POLLHUP) != 0);
    RC("client read", read(c, b, sizeof b));
    RC("client read again", read(c, b, sizeof b));
    close(c);
    close(l);
}
static void mode_shutrdclose(void) { shut_then_close(SHUT_RD); }
static void mode_shutrdwrclose(void) { shut_then_close(SHUT_RDWR); }

// A write that reaches an end which shut its read side resets the writer, though that end is still open: the
// write returns its count, then the writer reads ECONNRESET once and 0, and its next write is EPIPE (measured).
static void mode_shutrdlate(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    RC("write", write(c, "again", 5));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    RC("client read again", read(c, b, sizeof b));
    RC("client send", send(c, "x", 1, MSG_NOSIGNAL));
    RC("server read", read(s, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// The accepting thread waits for the bytes, then shuts the accepted end both ways and closes it while the main
// thread is parked in its read: the wake is a FIN (0), as natively.
static void *shut_acceptor(void *arg) {
    (void)arg;
    int s = accept(g_l, 0, 0);
    if (s < 0) { RC("accept", s); return 0; }
    wait_for(s, POLLIN, 3000);
    nap(100);
    RC("shutdown SHUT_RDWR", shutdown(s, SHUT_RDWR));
    RC("close accepted", close(s));
    return 0;
}
static void mode_shutclosewake(void) {
    g_l = listener(AF_INET, "127.0.0.1", &g_la, 8);
    pthread_t t;
    pthread_create(&t, 0, shut_acceptor, 0);
    nap(100);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(c, (struct sockaddr *)&g_la, sizeof(struct sockaddr_in)) != 0) { RC("connect", -1); exit(1); }
    RC("write", write(c, "hello", 5));
    char b[8];
    // The woken read's line is printed after the join: main wakes at the acceptor's shutdown and would otherwise print
    // from another core while the acceptor prints its two lines, so native's order was a race. Its errno goes with it.
    long n = read(c, b, sizeof b);
    int e = errno;
    pthread_join(t, 0);
    errno = e;
    RC("read", n);
    close(c);
    close(g_l);
}

static void mode_accepttimeo(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    struct timeval tv = { 1, 0 };
    RC("setsockopt SO_RCVTIMEO", setsockopt(l, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv));
    alarm(3);
    // Natively SO_RCVTIMEO does not end an accept: nothing connects, and the alarm ends the process (exit 142).
    RC("accept", accept(l, 0, 0));
    SAY("accept returned");
}

static void on_usr1(int sig) { (void)sig; }
static void *parked_recv(void *arg) {
    int fd = *(int *)arg;
    char b[8];
    long n = recv(fd, b, sizeof b, 0);
    SAY("recv rc=%ld errno=%s", n, en(errno));
    return 0;
}
static void mode_parksig(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_usr1;
    sigaction(SIGUSR1, &sa, 0);
    int c, s;
    int l = bpair(&c, &s);
    pthread_t t;
    pthread_create(&t, 0, parked_recv, &c);
    nap(100);
    SAY("before the signal");
    pthread_kill(t, SIGUSR1);
    pthread_join(t, 0);
    close(c);
    close(s);
    close(l);
}


// ---- M65 task 7: a peer outside the program ----

extern char **environ;

/// Start `argv[0]` with `argv` and no descriptor but the standard three (plus what `fa` adds); its pid.
static pid_t spawn_with(char *const argv[], posix_spawn_file_actions_t *fa) {
    pid_t pid = 0;
    int rc = posix_spawn(&pid, argv[0], fa, 0, argv, environ);
    if (rc != 0) { SAY("posix_spawn rc=%d", rc); exit(1); }
    return pid;
}
static pid_t spawn_peer_connect(const char *peer, int port) {
    char p[16];
    snprintf(p, sizeof p, "%d", port);
    char *const av[] = { (char *)peer, "connect", p, 0 };
    return spawn_with(av, 0);
}

static void reap(pid_t pid) {
    int st = 0;
    pid_t r = waitpid(pid, &st, 0);
    SAY("waitpid %s exit=%d", r == pid ? "ok" : "failed", WIFEXITED(st) ? WEXITSTATUS(st) : -1);
}

// M65 task 10f: a timed peer counts its delay from the program's go. `spawn_go_peer` starts `peer <mode> <port>` with the read end of
// a new pipe as its stdin and gives the write end back in `*go`; `go_now(*go)` is the one byte, written at the call under test (see
// "Who sends the go" in the header). The pipe, not the connection, carries it so that a peer which must not read the connection
// (`childwriterun`'s) is started the same way as the rest.
static pid_t spawn_go_peer(const char *peer, const char *mode, int port, int *go) {
    int pfd[2];
    if (pipe(pfd) != 0) { RC("pipe", -1); exit(1); }
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, pfd[0], 0);
    posix_spawn_file_actions_addclose(&fa, pfd[0]);
    posix_spawn_file_actions_addclose(&fa, pfd[1]);
    char p[16];
    snprintf(p, sizeof p, "%d", port);
    char *const av[] = { (char *)peer, (char *)mode, p, 0 };
    pid_t pid = spawn_with(av, &fa);
    close(pfd[0]);
    *go = pfd[1];
    return pid;
}
static void go_now(int go) {
    if (write(go, "g", 1) != 1) SAY("go write failed");
}
// The `lag` argument: a program that takes longer than the peer's 1.5 s to get from the accept to the call under test.
static int g_lag;
static void lag_here(void) { if (g_lag) nap(2000); }

/// `spin` selects a non-blocking accept and read loop (no sleep) over the blocking calls.
static void *sleeper(void *arg) { (void)arg; sleep(60); return 0; }

// `late`: the peer connects 1.5 s after a go sent just before the accept, so that the accept waits for the connection and is woken by it.
// A peer that connects as soon as it starts can be there before the accept, which then does not wait at all.
static void outside_server(int spin, int timer, const char *peer, int stop_before_read, int late) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    pthread_t t;
    if (timer) { pthread_create(&t, 0, sleeper, 0); pthread_detach(t); }
    if (spin) nb(l);
    int go = -1;
    pid_t pid = late ? spawn_go_peer(peer, "lateconnect", ntohs(portof(&la)), &go) : spawn_peer_connect(peer, ntohs(portof(&la)));
    int c = -1;
    if (spin) {
        for (long i = 0; i < 20000000 && c < 0; i++) c = accept(l, 0, 0);
    } else {
        if (late) go_now(go);
        c = accept(l, 0, 0);
    }
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accept ok");
    if (stop_before_read) {
        int kq = kqueue();
        struct kevent ev, out;
        EV_SET(&ev, c, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
        SAY("before the kevent");
        RC("kevent", kevent(kq, &ev, 1, 0, 0, 0));
        // The peer sends "hello\n" (6 bytes) as it connects: the wait has nothing else to run and no timer, so natively it returns
        // when the line arrives.
        RC("kevent wait", kevent(kq, 0, 0, &out, 1, 0));
        SAY("event: READ eof=%d data=%ld", (out.flags & EV_EOF) != 0, (long)out.data);
    }
    if (spin) nb(c);
    char b[32];
    int n = 0;
    for (long i = 0; i < 20000000 && n < 6; i++) {
        long r = read(c, b + n, sizeof b - n);
        if (r > 0) n += r;
        else if (r == 0 || (errno != EAGAIN)) break;
    }
    SAY("read %d bytes: %.*s", n, n > 0 ? n - 1 : 0, b);
    RC("write", write(c, "hi\n", 3));
    reap(pid);
    RC("close", close(c));
    RC("close listener", close(l));
}

static void mode_child(const char *peer) { outside_server(0, 0, peer, 0, 1); }
static void mode_childspin(const char *peer) { outside_server(1, 0, peer, 0, 0); }
static void mode_childtimer(const char *peer) { outside_server(0, 1, peer, 0, 1); }
static void mode_kqout(const char *peer) { outside_server(0, 0, peer, 1, 0); }

static void *accepter(void *arg) {
    int l = *(int *)arg;
    int c = accept(l, 0, 0);
    RC("thread accept", c);
    return 0;
}
static void mode_twoaccept(void) {
    struct sockaddr_storage a1, a2;
    int l1 = listener(AF_INET, "127.0.0.1", &a1, 8);
    int l2 = listener(AF_INET, "127.0.0.1", &a2, 8);
    pthread_t t;
    pthread_create(&t, 0, accepter, &l2);
    SAY("before the accepts");
    int c = accept(l1, 0, 0);
    RC("main accept", c);
}

static void mode_handoff(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, l, 7);
    char *const av[] = { "/usr/bin/true", 0 };
    SAY("before the spawn");
    pid_t pid = spawn_with(av, &fa);
    reap(pid);
}

static void mode_listener_wait(const char *peer, int use_poll) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    pid_t pid = spawn_peer_connect(peer, ntohs(portof(&la)));
    SAY("before the wait");
    if (use_poll) {
        struct pollfd p = { l, POLLIN, 0 };
        RC("poll", poll(&p, 1, -1));
    } else {
        int kq = kqueue();
        struct kevent ev, out;
        EV_SET(&ev, l, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
        RC("kevent add", kevent(kq, &ev, 1, 0, 0, 0));
        RC("kevent wait", kevent(kq, 0, 0, &out, 1, 0));
        SAY("event: READ eof=%d data=%ld", (out.flags & EV_EOF) != 0, (long)out.data);
    }
    int c = accept(l, 0, 0);
    // The peer sends "hello\n" and waits for a line back.
    SAY("accept %s", c >= 0 ? "ok" : "failed");
    char b[32];
    long n = read(c, b, sizeof b);
    SAY("read %ld bytes", n);
    RC("write", write(c, "hi\n", 3));
    reap(pid);
}

/// Start `peer rstconnect <port>` with its stdout on a pipe; `*rfd` is the read end. The peer prints `done` once it has reset its connection and waited
/// for the reset to reach the listener's side, and the program's blocking read of it is how the program waits for that on the host.
static pid_t spawn_rst_peer(const char *peer, int port, int *rfd) {
    int pfd[2];
    if (pipe(pfd) != 0) { RC("pipe", -1); exit(1); }
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, pfd[1], 1);
    posix_spawn_file_actions_addclose(&fa, pfd[0]);
    posix_spawn_file_actions_addclose(&fa, pfd[1]);
    char p[16];
    snprintf(p, sizeof p, "%d", port);
    char *const av[] = { (char *)peer, "rstconnect", p, 0 };
    pid_t pid = spawn_with(av, &fa);
    close(pfd[1]);
    *rfd = pfd[0];
    return pid;
}
static void wait_peer_done(int rfd) {
    char b[8] = { 0 };
    long n = read(rfd, b, 5);
    SAY("the peer is done: %s", n == 5 && !memcmp(b, "done\n", 5) ? "yes" : "no");
}
/// An accept with an address buffer: its line carries the address's length, family and class, never the port.
static int accept_say(const char *label, int l) {
    struct sockaddr_storage pa;
    socklen_t pl = sizeof pa;
    memset(&pa, 0, sizeof pa);
    int c = accept(l, (struct sockaddr *)&pa, &pl);
    if (c < 0) { RC(label, c); exit(1); }
    SAY("%s ok len=%d fam=%s ip=%s", label, (int)pl, fam(&pa), cls(&pa));
    return c;
}

/// M66: a connection from a program outside this one that was reset before the program accepted it. The host still queues it, and
/// natively the accept returns it with the peer's address, `getpeername` of it fails with EINVAL, and a read is ECONNRESET.
static void mode_rstqueued(const char *peer) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    int rfd;
    pid_t pid = spawn_rst_peer(peer, ntohs(portof(&la)), &rfd);
    wait_peer_done(rfd);
    int c = accept_say("accept", l);
    char b[8];
    RC("read", read(c, b, sizeof b));
    reap(pid);
    close(c);
    close(l);
}

/// M66: the same, but the program connects to its own listener first. That connect is where retrace takes the reset connection off the
/// listener's queue (to find the program's own), so it is named there; the program's first accept then returns the reset one.
static void mode_rstheld(const char *peer) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    int rfd;
    pid_t pid = spawn_rst_peer(peer, ntohs(portof(&la)), &rfd);
    wait_peer_done(rfd);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    RC("connect", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    int a1 = accept_say("accept 1", l);
    int a2 = accept_say("accept 2", l);
    reap(pid);
    close(a1);
    close(a2);
    close(c);
    close(l);
}

/// 0.5.1: the program's own client connects to its own listener and closes with SO_LINGER 0 before the program accepts. The host resets
/// the connection while it waits in the queue; natively the accept still returns it with the client's address, `getpeername` of it
/// fails with EINVAL, and its first read is ECONNRESET, then 0 (measured on macOS 27.2). Retrace took this connection off the host's
/// queue at the connect, so its accept must not ask the host for a name the reset took away.
static void mode_rstown(void) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    RC("connect", connect(c, (struct sockaddr *)&la, sizeof(struct sockaddr_in)));
    SAY("client writable=%d", (wait_for(c, POLLOUT, 3000) & POLLOUT) != 0);
    struct linger lg = { 1, 0 };
    RC("linger", setsockopt(c, SOL_SOCKET, SO_LINGER, &lg, sizeof lg));
    RC("close client", close(c));
    usleep(100000);
    int s = accept_say("accept", l);
    wait_for(s, POLLIN, 3000);
    char b[8];
    RC("read", read(s, b, sizeof b));
    RC("read again", read(s, b, sizeof b));
    close(s);
    close(l);
}

/// M66: a non-blocking connect to another machine (TEST-NET-1) with `sin_len` 0, which is how Rust's std builds the address. The connect is
/// in progress when it returns, and the host cannot name its peer yet, so retrace takes the peer from the address the program passed.
static void mode_nolen(void) {
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    struct sockaddr_in a;
    v4(&a, "192.0.2.1", 9);
    a.sin_len = 0;
    RC("connect", connect(c, (struct sockaddr *)&a, sizeof a));
    close(c);
}

static void mode_ctimeout(const char *peer) {
    int pfd[2];
    if (pipe(pfd) != 0) { RC("pipe", -1); exit(1); }
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, pfd[1], 1);
    posix_spawn_file_actions_addclose(&fa, pfd[0]);
    posix_spawn_file_actions_addclose(&fa, pfd[1]);
    char *const av[] = { (char *)peer, "serve", 0 };
    pid_t pid = spawn_with(av, &fa);
    close(pfd[1]);
    char line[16];
    int n = 0;
    while (n < 15) {
        char ch;
        if (read(pfd[0], &ch, 1) != 1 || ch == '\n') break;
        line[n++] = ch;
    }
    line[n] = 0;
    SAY("the peer serves");
    int c = socket(AF_INET, SOCK_STREAM, 0);
    nb(c);
    struct sockaddr_in a;
    v4(&a, "127.0.0.1", atoi(line));
    RC("connect", connect(c, (struct sockaddr *)&a, sizeof a));
    int rev = wait_for(c, POLLOUT, 5000);
    SAY("poll out=%d", (rev & POLLOUT) != 0);
    int err = -1;
    socklen_t el = sizeof err;
    getsockopt(c, SOL_SOCKET, SO_ERROR, &err, &el);
    SAY("SO_ERROR=%d", err);
    RC("write", write(c, "ping\n", 5));
    rev = wait_for(c, POLLIN, 5000);
    SAY("poll in=%d", (rev & POLLIN) != 0);
    char b[16] = { 0 };
    long r = read(c, b, sizeof b);
    SAY("read rc=%ld data=%.*s", r, (int)(r > 1 ? r - 1 : 0), b);
    reap(pid);
    close(c);
}


// ---- M65 task 10d: a blocking read on a connection from a peer outside the program ----
// The peer is `tcp_peer_dyn slowsend`: it connects at once and sends "late\n" 1.5 s after the program's go (see `spawn_go_peer`).
// Every mode here is quiet (no `alarm`): an alarm is a guest deadline, and these modes are about which deadlines exist.

/// A listener, the peer started as `mode`, and the accepted connection from it; the peer's pid goes to `*pid` and its go pipe's
/// write end to `*go`.
static int slow_peer_as(const char *peer, const char *mode, pid_t *pid, int *go) {
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    *pid = spawn_go_peer(peer, mode, ntohs(portof(&la)), go);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accept ok");
    lag_here();
    return c;
}
static int slow_peer(const char *peer, pid_t *pid, int *go) { return slow_peer_as(peer, "slowsend", pid, go); }
static void late_read(int c) {
    char b[32];
    long n = read(c, b, sizeof b);
    if (n > 0) SAY("read %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("read", n);
}
// These two threads send the peer's go (`arg` is the go pipe's write end) after printing: see "Who sends the go" above.
static void *timer_thread(void *arg) { nap(300); SAY("timer"); go_now(*(int *)arg); return 0; }
static void *worker_thread(void *arg) { SAY("worker"); go_now(*(int *)arg); return 0; }
static void *long_sleeper(void *arg) { (void)arg; nap(3000); return 0; }

// Another thread's timer is due 300 ms from now, the peer's bytes 1.5 s: natively `timer` prints first. The sleeper is
// asleep with its deadline (main's 10 ms nap lets it block) when main reads, so it is the clock that runs.
static void mode_childreadtimer(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, timer_thread, &go);
    nap(10);
    SAY("before the read");
    late_read(c);
    pthread_join(t, 0);
    reap(pid);
}
// A thread that has not run yet when main reads: natively it prints first, while main waits.
static void mode_childreadrun(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, worker_thread, &go);
    late_read(c);
    pthread_join(t, 0);
    reap(pid);
}
// The read's own timeout (200 ms) comes before the sleeper's 3 s and before the peer's bytes: EAGAIN, natively.
static void mode_childreadtimeo(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, long_sleeper, 0);
    nap(10);
    struct timeval tv = { 0, 200000 };
    RC("setsockopt SO_RCVTIMEO", setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv));
    go_now(go);
    late_read(c);
    pthread_join(t, 0);
    reap(pid);
}
// Nothing else runs and no timer exists: only the peer ends the wait.
static void mode_childread(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    go_now(go);
    late_read(c);
    reap(pid);
}

// The peer's bytes (1.5 s) come before the sleeper's deadline (3 s): the read's wait on the host ends first, so it goes on as natively.
static void mode_childreadbefore(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, long_sleeper, 0);
    nap(10);
    go_now(go);
    late_read(c);
    pthread_join(t, 0);
    reap(pid);
}
// childreadrun with `readv`, which record handles in the iovec arm.
static void mode_childreadvrun(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, worker_thread, &go);
    char b[32];
    struct iovec v = { b, sizeof b };
    long n = readv(c, &v, 1);
    if (n > 0) SAY("readv %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("readv", n);
    pthread_join(t, 0);
    reap(pid);
}
// The write side: the peer never reads, so non-blocking writes fill the buffer and a blocking write waits for room. The go is on
// the pipe because the peer must not read the connection; the worker sends it, so the peer starts reading (`slowdrain`, which
// frees the room the write waits for) only after the wait has begun. The program closes its end so that the peer's drain ends.
static void mode_childwriterun(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer_as(peer, "slowdrain", &pid, &go);
    static char big[65536];
    long r;
    int on = 1, off = 0;
    ioctl(c, FIONBIO, &on);
    // The first EAGAIN is not a full buffer: the host's send buffer makes room again as the bytes in it reach the peer's, and grows
    // while it does. The writes go on, 20 ms apart, until two rounds in a row take nothing; the state is then steady, so the blocking
    // write meets a full buffer however long the program takes to get there.
    int full = 0, quiet = 0;
    while (quiet < 2) {
        long moved = 0;
        while ((r = write(c, big, sizeof big)) > 0) moved += r;
        full = r < 0 && errno == EAGAIN;
        quiet = moved ? 0 : quiet + 1;
        nap(20);
    }
    SAY("send buffer full: %s", full ? "yes" : "no");
    ioctl(c, FIONBIO, &off);
    pthread_t t;
    pthread_create(&t, 0, worker_thread, &go);
    RC("write", write(c, big, sizeof big));
    pthread_join(t, 0);
    close(c);
    reap(pid);
}

// A blocking write larger than the buffers to an end whose peer shut its read side (still open): what native answers
// is the assertion. SIGPIPE is ignored in `main`.
static void mode_shutrdbig(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    static char big[1 << 20];
    memset(big, 'x', sizeof big);
    RC("write", write(c, big, sizeof big));
    RC("write again", write(c, "x", 1));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// M66 (R-BW1): shutrdbig through one writev of three entries, so the piece the recorder writes first cuts inside an entry.
static void mode_shutrdbigv(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    static char big[1 << 20];
    memset(big, 'x', sizeof big);
    struct iovec v[3] = { { big, 300000 }, { big + 300000, 300000 }, { big + 600000, sizeof big - 600000 } };
    RC("writev", writev(c, v, 3));
    RC("write again", write(c, "x", 1));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// M66 (R-BW1): a non-blocking write of 1 MiB to an end whose peer shut its read side. The model takes its 262144 bytes of room and
// resets the writer; natively the count is whatever the host's buffer took, so this row is pinned by value and not compared with native.
static void mode_shutrdbignb(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    int on = 1;
    ioctl(c, FIONBIO, &on);
    static char big[1 << 20];
    memset(big, 'x', sizeof big);
    long n = write(c, big, sizeof big);
    SAY("write took bytes: %s", n > 0 ? "yes" : "no");
    nap(50);
    RC("write again", write(c, "x", 1));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// M66 (R-BW1): the same through one writev of three entries.
static void mode_shutrdbignbv(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    int on = 1;
    ioctl(c, FIONBIO, &on);
    static char big[1 << 20];
    memset(big, 'x', sizeof big);
    struct iovec v[3] = { { big, 300000 }, { big + 300000, 300000 }, { big + 600000, sizeof big - 600000 } };
    long n = writev(c, v, 3);
    SAY("writev took bytes: %s", n > 0 ? "yes" : "no");
    nap(50);
    RC("write again", write(c, "x", 1));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// Task 10e (measured: the review's probe). The end that shut its read side (`s`) resets the writer (`c`) when `c`'s bytes
// reach it; then `s` writes back to `c`, and `c` reads.
static void mode_shutrdreply(void) {
    int c, s;
    int l = bpair(&c, &s);
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    RC("write", write(c, "hello", 5));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    RC("client read again", read(c, b, sizeof b));
    RC("server write", write(s, "reply", 5));
    RC("client read after", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// 262144 bytes (the model's whole capacity) are written and the receiver shuts its read side at once, while the host still holds
// part of them in the writer's buffer. The model says they had all arrived and were discarded, so the writer is not reset by them;
// the recorder waits for them before it forwards the shutdown. Natively this races (the late bytes reset the writer after the
// shutdown), so the row pins retrace's lines and is not compared with native. An unreaped child makes the nap real host time under
// retrace, so bytes that were still on their way would have landed by the send.
static void mode_shutrdinflight(void) {
    int c, s;
    int l = bpair(&c, &s);
    static char big[262144];
    memset(big, 'x', sizeof big);
    char *const av[] = { "/usr/bin/true", 0 };
    spawn_with(av, 0);
    RC("write", write(c, big, sizeof big));
    RC("shutdown SHUT_RD", shutdown(s, SHUT_RD));
    nap(300);
    RC("client send", send(c, "x", 1, MSG_NOSIGNAL));
    char b[8];
    RC("client read", read(c, b, sizeof b));
    RC("client read again", read(c, b, sizeof b));
    close(c);
    close(s);
    close(l);
}

// ---- M65 task 10e: the outside read's wait is on the program's clock, and a listener's thread is not forgotten ----

// The same as childreadbefore, with the clock read around the read: the peer's 1.5 s of waiting is time the program lived through.
static void mode_childreadclock(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, long_sleeper, 0);
    nap(10);
    long t0 = now_ms();
    go_now(go);
    late_read(c);
    long dt = now_ms() - t0;
    SAY("the clock moved at least 1 s across the read: %s", dt >= 1000 ? "yes" : "no");
    pthread_join(t, 0);
    reap(pid);
}
// childreadbefore with readv, whose record arm is not the generic one. The stall watch (RETRACE_STALL_SECS=1 in the test) must
// treat the host wait as blocking in both.
static void mode_childreadvbefore(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, long_sleeper, 0);
    nap(10);
    char b[32];
    struct iovec v = { b, sizeof b };
    go_now(go);
    long n = readv(c, &v, 1);
    if (n > 0) SAY("readv %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("readv", n);
    pthread_join(t, 0);
    reap(pid);
}
// `recv(MSG_WAITALL)` of `want` bytes: what it returns, as `late_read` prints it.
static void waitall_read(int c, int want) {
    char b[32];
    long n = recv(c, b, want, MSG_WAITALL);
    if (n > 0) SAY("recv %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("recv", n);
}
// 3 of the 5 bytes are there when main reads, the rest 1.5 s after the go (the timer thread's), and a timer is due at 300 ms.
// Natively `timer` prints first.
static void mode_childwaitall(const char *peer) {
    pid_t pid;
    int go;
    struct sockaddr_storage la;
    int l = listener(AF_INET, "127.0.0.1", &la, 8);
    pid = spawn_go_peer(peer, "twosend", ntohs(portof(&la)), &go);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accept ok");
    lag_here();
    pthread_t t;
    pthread_create(&t, 0, timer_thread, &go);
    nap(10);
    SAY("before the read");
    waitall_read(c, 5);
    pthread_join(t, 0);
    reap(pid);
}
// The peer sends 5 bytes and exits: a recv(MSG_WAITALL) of 10 returns the 5 at its close, not at a length it will never reach.
static void mode_childwaiteof(const char *peer) {
    pid_t pid;
    int go;
    int c = slow_peer(peer, &pid, &go);
    pthread_t t;
    pthread_create(&t, 0, long_sleeper, 0);
    nap(10);
    go_now(go);
    waitall_read(c, 10);
    pthread_join(t, 0);
    reap(pid);
}

// A thread waits in accept on `g_lo`, and a second peer connects to it 0.5 s after its go; main reads from the first peer's
// connection, whose bytes come 1.5 s after its go. Both goes are written just before the read. Natively the accept returns first,
// then the read.
static int g_lo;
static void *accept_thread(void *arg) {
    (void)arg;
    int c = accept(g_lo, 0, 0);
    if (c < 0) { RC("thread accept", c); return 0; }
    SAY("thread accept ok");
    close(c);
    return 0;
}
static void accept_beside_read(const char *peer, int timed) {
    struct sockaddr_storage la;
    g_lo = listener(AF_INET, "127.0.0.1", &la, 8);
    int port = ntohs(portof(&la));
    int go_a, go_b;
    pid_t a = spawn_go_peer(peer, "slowsend", port, &go_a);
    int c = accept(g_lo, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accept ok");
    lag_here();
    pid_t b = spawn_go_peer(peer, "holdconnect", port, &go_b);
    pthread_t t, sleeper;
    pthread_create(&t, 0, accept_thread, 0);
    if (timed) pthread_create(&sleeper, 0, long_sleeper, 0);
    nap(10);
    SAY("before the read");
    go_now(go_a);
    go_now(go_b);
    late_read(c);
    pthread_join(t, 0);
    if (timed) pthread_join(sleeper, 0);
    reap(a);
    reap(b);
}
static void mode_childacceptread(const char *peer) { accept_beside_read(peer, 0); }
static void mode_childacceptreadtimed(const char *peer) { accept_beside_read(peer, 1); }

int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IONBF, 0);
    signal(SIGPIPE, SIG_IGN);
    if (argc < 2) { SAY("usage: tcp_dyn <mode>"); return 2; }
    const char *m = argv[1];
    // A mode that waits on a peer outside the program must have no timer (see the header), so no alarm.
    static const char *const quiet[] = { "child", "childspin", "twoaccept", "kqout", "ctimeout", "kqwait", "pollwait",
        "childreadtimer", "childreadrun", "childreadtimeo", "childread", "childreadbefore", "childreadvrun",
        "childwriterun", "childreadclock", "childreadvbefore", "childwaitall", "childwaiteof", "childacceptread",
        "childacceptreadtimed", "rstqueued", "rstheld" };
    int alarmed = 1;
    for (unsigned i = 0; i < sizeof quiet / sizeof *quiet; i++) if (!strcmp(m, quiet[i])) alarmed = 0;
    if (alarmed) alarm(60);
    const char *peer = argc > 2 ? argv[2] : "";
    g_lag = argc > 3 && !strcmp(argv[3], "lag");
    if (!strcmp(m, "selfpair")) mode_selfpair();
    else if (!strcmp(m, "kq1")) mode_kq1();
    else if (!strcmp(m, "refused")) mode_refused();
    else if (!strcmp(m, "addrinuse")) mode_addrinuse();
    else if (!strcmp(m, "wildcard4")) mode_wildcard4();
    else if (!strcmp(m, "wildcard6")) mode_wildcard6();
    else if (!strcmp(m, "v6")) mode_v6();
    else if (!strcmp(m, "rst")) mode_rst();
    else if (!strcmp(m, "dropped")) mode_dropped();
    else if (!strcmp(m, "peek")) mode_peek();
    else if (!strcmp(m, "sigpipe")) mode_sigpipe();
    else if (!strcmp(m, "sigpipe_nosig")) mode_sigpipe_nosig();
    else if (!strcmp(m, "writev")) mode_writev();
    else if (!strcmp(m, "fill")) mode_fill();
    else if (!strcmp(m, "fillv")) mode_fillv();
    else if (!strcmp(m, "setbuf")) mode_setbuf();
    else if (!strcmp(m, "kqreset")) mode_kqreset();
    else if (!strcmp(m, "backlog")) mode_backlog();
    else if (!strcmp(m, "udpbind")) mode_udpbind();
    else if (!strcmp(m, "unixbind")) mode_unixbind();
    else if (!strcmp(m, "blocking")) mode_blocking();
    else if (!strcmp(m, "timeo")) mode_timeo(argc > 2 ? atoi(argv[2]) : 1);
    else if (!strcmp(m, "bigwrite")) mode_bigwrite();
    else if (!strcmp(m, "bigwritev")) mode_bigwritev();
    else if (!strcmp(m, "closemid")) mode_closemid();
    else if (!strcmp(m, "closewake")) mode_closewake();
    else if (!strcmp(m, "dupclose")) mode_dupclose();
    else if (!strcmp(m, "shutrd")) mode_shutrd();
    else if (!strcmp(m, "shutwake")) mode_shutwake();
    else if (!strcmp(m, "ownshutrd")) mode_ownshutrd();
    else if (!strcmp(m, "pretimeo")) mode_pretimeo();
    else if (!strcmp(m, "shutrdclose")) mode_shutrdclose();
    else if (!strcmp(m, "shutrdwrclose")) mode_shutrdwrclose();
    else if (!strcmp(m, "shutrdlate")) mode_shutrdlate();
    else if (!strcmp(m, "shutclosewake")) mode_shutclosewake();
    else if (!strcmp(m, "accepttimeo")) mode_accepttimeo();
    else if (!strcmp(m, "parksig")) mode_parksig();
    else if (!strcmp(m, "child")) mode_child(peer);
    else if (!strcmp(m, "childspin")) mode_childspin(peer);
    else if (!strcmp(m, "childtimer")) mode_childtimer(peer);
    else if (!strcmp(m, "childreadtimer")) mode_childreadtimer(peer);
    else if (!strcmp(m, "childreadrun")) mode_childreadrun(peer);
    else if (!strcmp(m, "childreadtimeo")) mode_childreadtimeo(peer);
    else if (!strcmp(m, "childread")) mode_childread(peer);
    else if (!strcmp(m, "childreadbefore")) mode_childreadbefore(peer);
    else if (!strcmp(m, "childreadvrun")) mode_childreadvrun(peer);
    else if (!strcmp(m, "childwriterun")) mode_childwriterun(peer);
    else if (!strcmp(m, "shutrdbig")) mode_shutrdbig();
    else if (!strcmp(m, "shutrdbigv")) mode_shutrdbigv();
    else if (!strcmp(m, "shutrdbignb")) mode_shutrdbignb();
    else if (!strcmp(m, "shutrdbignbv")) mode_shutrdbignbv();
    else if (!strcmp(m, "shutrdreply")) mode_shutrdreply();
    else if (!strcmp(m, "shutrdinflight")) mode_shutrdinflight();
    else if (!strcmp(m, "childreadclock")) mode_childreadclock(peer);
    else if (!strcmp(m, "childreadvbefore")) mode_childreadvbefore(peer);
    else if (!strcmp(m, "childwaitall")) mode_childwaitall(peer);
    else if (!strcmp(m, "childwaiteof")) mode_childwaiteof(peer);
    else if (!strcmp(m, "childacceptread")) mode_childacceptread(peer);
    else if (!strcmp(m, "childacceptreadtimed")) mode_childacceptreadtimed(peer);
    else if (!strcmp(m, "twoaccept")) mode_twoaccept();
    else if (!strcmp(m, "handoff")) mode_handoff();
    else if (!strcmp(m, "kqout")) mode_kqout(peer);
    else if (!strcmp(m, "ctimeout")) mode_ctimeout(peer);
    else if (!strcmp(m, "rstqueued")) mode_rstqueued(peer);
    else if (!strcmp(m, "rstheld")) mode_rstheld(peer);
    else if (!strcmp(m, "rstown")) mode_rstown();
    else if (!strcmp(m, "nolen")) mode_nolen();
    else if (!strcmp(m, "kqwait")) mode_listener_wait(peer, 0);
    else if (!strcmp(m, "pollwait")) mode_listener_wait(peer, 1);
    else { SAY("unknown mode %s", m); return 2; }
    return 0;
}
