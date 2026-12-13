// M66 fixture: a program that waits on another program, by mode. The other program is `tcp_peer_dyn` (its path is argv[2]); each mode
// prints only lines that are the same natively and under retrace, whichever of the two programs runs first, and a mode that ends at a
// wall says so in its row. No mode sets `alarm`, which would be a deadline: the peer ends on its own timeout, and every run is bounded by its test.
//
// The peer starts its action at the program's go: one byte on a pipe that is the peer's stdin, written just before the call under test, so that
// how long the program took to reach the call changes nothing (M65 task 10f). The peer's own lines come back on a pipe that is its stdout,
// and the program prints them after the peer has exited, at a fixed place.
//
//   outside_dyn ctlshape <peer>   thread B waits 60 s in pthread_cond_timedwait; main starts a `goexchange` peer, sends its go and blocks in
//                                 accept, sends the second go and blocks reading the peer's line, replies, signals B and joins (charpente's
//                                 `ctl` shape): two waits on the peer, one go each, so a recording holds exactly two wakes
//   outside_dyn exchange <peer>   a line each way with a `goexchange` peer: main accepts, reads "ping" and replies "ack ping"
//   outside_dyn killchild <peer>  main accepts a `goconnect` peer's line, reads it, then kills the peer with SIGKILL and reaps it
//   outside_dyn siblings <peer>   two peers that talk to each other, a `goserve` and a `goconnect`; main only starts them and reaps
//                                 (these three leave SIGPIPE at its default, so `record --children` records the peers it starts)
//   outside_dyn pumpread <peer>   main connects to a `goserve` peer; thread A blocks reading the connection while thread B, runnable, prints
//                                 and then sends the go that makes the peer write (realtime_resume's proxy pump)
//   outside_dyn fullwrite <peer>  a blocking write of 4 MiB to a `godrain` peer, with the go sent first
//   outside_dyn drainwrite <peer> the same with SIGPIPE at its default, so `record --children` records the `godrain` peer too, and with the
//                                 first byte of each 64 KiB block stamped with the block's number: the write goes in pieces, and the peer's
//                                 reads are bytes of them that a `last-write` can tell apart
//   outside_dyn twoaccept <peer>  two threads blocked in accept on one listener, two `goconnect` peers; the results print sorted
//   outside_dyn rcvtimeo <peer>   a 200 ms SO_RCVTIMEO read on a connection whose peer never sends
//   outside_dyn timeobefore <peer> the same with the timeout set before connect, then a read that waits for the peer's "hello"
//   outside_dyn peerclose <peer>  a `goclose` peer connects at the first go and closes at the second: a parked accept, then a parked read
//                                 that returns 0, so a recording holds exactly two wakes, the second with POLLHUP
//   outside_dyn waitallaccept <peer> accept, a recv(MSG_WAITALL) of 6 bytes, then a second accept that must park, each with its own peer
//   outside_dyn exitparked <peer> main exits 0 while thread A is parked reading a silent connection
//   outside_dyn sigparked <peer>  a handled SIGUSR1 to a thread parked reading a silent connection (a wall under retrace)
//   outside_dyn sendmsgfull <peer> a blocking sendmsg of 4 MiB to a `godrain` peer that has no go yet, so the host takes only part of it
//                                 (a wall under retrace); a thread sends the go 300 ms later, which natively lets it finish
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <mach/mach_time.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

#define SAY(...) do { printf(__VA_ARGS__); printf("\n"); fflush(stdout); } while (0)

static const char *en(int e) {
    switch (e) {
    case 0: return "0";
    case EAGAIN: return "EAGAIN";
    case EINTR: return "EINTR";
    case ECONNRESET: return "ECONNRESET";
    case EPIPE: return "EPIPE";
    default: { static char b[16]; snprintf(b, sizeof b, "E%d", e); return b; }
    }
}
#define RC(label, rc) do { long r_ = (long)(rc); int e_ = errno; \
    if (r_ < 0) printf("%s rc=-1 errno=%s\n", label, en(e_)); else printf("%s rc=%ld\n", label, r_); fflush(stdout); } while (0)

static void nap(int ms) { struct timespec t = { ms / 1000, (ms % 1000) * 1000000L }; nanosleep(&t, 0); }

static long now_ms(void) {
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    return (long)(mach_absolute_time() * tb.numer / tb.denom / 1000000);
}

/// A listening socket on 127.0.0.1:0; `*port` is the one it got (host order).
static int listener(int *port) {
    int l = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a;
    memset(&a, 0, sizeof a);
    a.sin_len = sizeof a;
    a.sin_family = AF_INET;
    inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
    if (bind(l, (struct sockaddr *)&a, sizeof a) != 0) { RC("bind", -1); exit(1); }
    socklen_t len = sizeof a;
    getsockname(l, (struct sockaddr *)&a, &len);
    if (listen(l, 8) != 0) { RC("listen", -1); exit(1); }
    *port = ntohs(a.sin_port);
    return l;
}

/// A peer the program started: its pid, the write end of the pipe that is its stdin (the go), and the read end of the one that is its stdout.
struct peer { pid_t pid; int go; int out; };

/// Start `path mode arg1 [arg2]`. The peer's stdin is a new pipe (the go) and its stdout another (what it prints).
static struct peer spawn_peer(const char *path, const char *mode, const char *arg1, const char *arg2) {
    int gofd[2], outfd[2];
    if (pipe(gofd) != 0 || pipe(outfd) != 0) { RC("pipe", -1); exit(1); }
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    posix_spawn_file_actions_adddup2(&fa, gofd[0], 0);
    posix_spawn_file_actions_adddup2(&fa, outfd[1], 1);
    posix_spawn_file_actions_addclose(&fa, gofd[0]);
    posix_spawn_file_actions_addclose(&fa, gofd[1]);
    posix_spawn_file_actions_addclose(&fa, outfd[0]);
    posix_spawn_file_actions_addclose(&fa, outfd[1]);
    char *av[5] = { (char *)path, (char *)mode, (char *)arg1, (char *)arg2, 0 };
    pid_t pid = 0;
    int rc = posix_spawn(&pid, path, &fa, 0, av, environ);
    if (rc != 0) { SAY("posix_spawn rc=%d", rc); exit(1); }
    close(gofd[0]);
    close(outfd[1]);
    struct peer p = { pid, gofd[1], outfd[0] };
    return p;
}
static void go_now(struct peer *p) {
    if (write(p->go, "g", 1) != 1) SAY("go write failed");
}
/// A line the peer printed (the port of a `goserve`), read before it exits.
static int peer_port(struct peer *p) {
    char b[16] = { 0 };
    int n = 0;
    while (n < 15) {
        char c;
        if (read(p->out, &c, 1) != 1) break;
        if (c == '\n') break;
        b[n++] = c;
    }
    return atoi(b);
}
/// Wait for the peer and print what it said and how it ended.
static void reap(struct peer *p, const char *label) {
    int st = 0;
    pid_t r = waitpid(p->pid, &st, 0);
    char buf[512];
    int n = 0;
    long k;
    while (n < (int)sizeof buf - 1 && (k = read(p->out, buf + n, sizeof buf - 1 - n)) > 0) n += (int)k;
    buf[n] = 0;
    if (n > 0 && buf[n - 1] == '\n') buf[n - 1] = 0;
    SAY("%s %s exit=%d said: %s", label, r == p->pid ? "ended" : "lost", WIFEXITED(st) ? WEXITSTATUS(st) : -1, buf);
}

static int connect_to(int port) {
    int c = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a;
    memset(&a, 0, sizeof a);
    a.sin_len = sizeof a;
    a.sin_family = AF_INET;
    a.sin_port = htons(port);
    inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
    if (connect(c, (struct sockaddr *)&a, sizeof a) != 0) { RC("connect", -1); exit(1); }
    return c;
}

static int readline(int fd, char *buf, int cap) {
    int n = 0;
    while (n < cap - 1) {
        char c;
        if (read(fd, &c, 1) != 1) break;
        if (c == '\n') break;
        buf[n++] = c;
    }
    buf[n] = 0;
    return n;
}

// ---- exchange, killchild, siblings: the debugger's rows (a recorded peer is a program of its own, and one that inherits an ignored signal is not recorded) ----
static void mode_exchange(const char *peer) {
    signal(SIGPIPE, SIG_DFL);
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "goexchange", ps, "ping");
    go_now(&p);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    go_now(&p);
    char line[64];
    readline(c, line, sizeof line);
    SAY("read: %s", line);
    char reply[96];
    int n = snprintf(reply, sizeof reply, "ack %s\n", line);
    RC("reply", write(c, reply, n));
    reap(&p, "peer");
    close(c);
    close(l);
}
static void mode_killchild(const char *peer) {
    signal(SIGPIPE, SIG_DFL);
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "goconnect", ps, "alive");
    go_now(&p);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    char line[64];
    readline(c, line, sizeof line);
    SAY("read: %s", line);
    RC("kill", kill(p.pid, SIGKILL));
    int st = 0;
    pid_t r = waitpid(p.pid, &st, 0);
    SAY("peer %s signal=%d", r == p.pid ? "ended" : "lost", WIFSIGNALED(st) ? WTERMSIG(st) : 0);
    close(c);
    close(l);
}
static void mode_siblings(const char *peer) {
    signal(SIGPIPE, SIG_DFL);
    struct peer server = spawn_peer(peer, "goserve", 0, 0);
    int port = peer_port(&server);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer client = spawn_peer(peer, "goconnect", ps, "ping");
    go_now(&server);
    go_now(&client);
    reap(&client, "client");
    reap(&server, "server");
}

// ---- ctlshape ----
static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_cv = PTHREAD_COND_INITIALIZER;
static int g_flag;
static void *cv_waiter(void *arg) {
    (void)arg;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += 60;
    pthread_mutex_lock(&g_mu);
    int r = 0;
    while (!g_flag && r == 0) r = pthread_cond_timedwait(&g_cv, &g_mu, &ts);
    pthread_mutex_unlock(&g_mu);
    SAY("b woke: %s", g_flag ? "signalled" : "timed out");
    return 0;
}
static void mode_ctlshape(const char *peer) {
    int port;
    int l = listener(&port);
    pthread_t b;
    pthread_create(&b, 0, cv_waiter, 0);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "goexchange", ps, "ping");
    go_now(&p);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    go_now(&p);
    char line[64];
    readline(c, line, sizeof line);
    SAY("read: %s", line);
    char reply[96];
    int n = snprintf(reply, sizeof reply, "ack %s\n", line);
    RC("reply", write(c, reply, n));
    pthread_mutex_lock(&g_mu);
    g_flag = 1;
    pthread_cond_signal(&g_cv);
    pthread_mutex_unlock(&g_mu);
    pthread_join(b, 0);
    reap(&p, "peer");
    close(c);
    close(l);
}

// ---- pumpread ----
static int g_conn;
static struct peer *g_peer;
// The one cell thread B writes before it sends the go (a debugger watches it: a store from before the wake that thread A's read waits for).
// Not static, so its symbol is in the image's table.
volatile long g_pump_cell;
static void *pump_reader(void *arg) {
    (void)arg;
    char b[32];
    long n = read(g_conn, b, sizeof b);
    if (n > 0) SAY("A read %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("A read", n);
    return 0;
}
static void *pump_runner(void *arg) {
    (void)arg;
    g_pump_cell = 0x5eed;
    SAY("B ran");
    go_now(g_peer);
    return 0;
}
static void mode_pumpread(const char *peer) {
    struct peer p = spawn_peer(peer, "goserve", 0, 0);
    g_peer = &p;
    int port = peer_port(&p);
    g_conn = connect_to(port);
    SAY("connected");
    pthread_t a, b;
    pthread_create(&a, 0, pump_reader, 0);
    pthread_create(&b, 0, pump_runner, 0);
    pthread_join(a, 0);
    pthread_join(b, 0);
    RC("bye", write(g_conn, "bye\n", 4));
    reap(&p, "peer");
    close(g_conn);
}

// ---- fullwrite ----
#define BIG (4 << 20)
static unsigned char g_big[BIG];
static int g_stamp;
// The pattern has period 256, so it is written once and copied by doubling: a byte loop over 4 MiB is seconds of guest time on a loaded machine,
// and the stall line ("has run 20 s without blocking") must not be what a row measures.
static void fill_big(void) {
    for (long i = 0; i < 256; i++) g_big[i] = (unsigned char)(i * 31 + 7);
    for (long n = 256; n < BIG; n *= 2) memcpy(g_big + n, g_big, n);
    // `drainwrite`: the first byte of each 64 KiB block is the block's number, so no two blocks are alike at their first byte and the last
    // read to change a byte there is the read of that block (a `last-write` skips a write that leaves the value it found).
    if (g_stamp) for (long i = 0; i < BIG; i += 65536) g_big[i] = (unsigned char)(i / 65536 + 1);
}
static void mode_fullwrite(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16], ns[16];
    snprintf(ps, sizeof ps, "%d", port);
    snprintf(ns, sizeof ns, "%d", BIG);
    struct peer p = spawn_peer(peer, "godrain", ps, ns);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    fill_big();
    go_now(&p);
    RC("write", write(c, g_big, BIG));
    close(c);
    reap(&p, "peer");
    close(l);
}
static void mode_drainwrite(const char *peer) {
    signal(SIGPIPE, SIG_DFL);
    g_stamp = 1;
    mode_fullwrite(peer);
}

// ---- twoaccept ----
static char g_got[2][32];
static void *acceptor(void *arg) {
    int idx = *(int *)arg;
    int l = *((int *)arg + 1);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("thread accept", c); return 0; }
    char line[32];
    readline(c, line, sizeof line);
    snprintf(g_got[idx], sizeof g_got[idx], "%s", line);
    char reply[48];
    int n = snprintf(reply, sizeof reply, "ok %s\n", line);
    if (write(c, reply, n) != n) SAY("reply failed");
    close(c);
    return 0;
}
static void mode_twoaccept(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    int args[2][2] = { { 0, l }, { 1, l } };
    pthread_t t[2];
    for (int i = 0; i < 2; i++) pthread_create(&t[i], 0, acceptor, args[i]);
    struct peer p1 = spawn_peer(peer, "goconnect", ps, "one");
    struct peer p2 = spawn_peer(peer, "goconnect", ps, "two");
    nap(100);
    go_now(&p1);
    go_now(&p2);
    pthread_join(t[0], 0);
    pthread_join(t[1], 0);
    const char *a = g_got[0], *b = g_got[1];
    if (strcmp(a, b) > 0) { const char *x = a; a = b; b = x; }
    SAY("accepted: %s", a);
    SAY("accepted: %s", b);
    reap(&p1, "peer one");
    reap(&p2, "peer two");
    close(l);
}

// ---- rcvtimeo ----
static void rcv_timeout(int c, int ms) {
    struct timeval tv = { ms / 1000, (ms % 1000) * 1000 };
    RC("setsockopt SO_RCVTIMEO", setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv));
}
static void mode_rcvtimeo(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "godrain", ps, "1");
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    rcv_timeout(c, 200);
    go_now(&p);
    char b[8];
    long t0 = now_ms();
    long n = read(c, b, sizeof b);
    long waited = now_ms() - t0;
    RC("read", n);
    SAY("waited at least 150 ms: %s", waited >= 150 ? "yes" : "no");
    close(c);
    reap(&p, "peer");
    close(l);
}

// ---- timeobefore ----
static void mode_timeobefore(const char *peer) {
    struct peer p = spawn_peer(peer, "goserve", 0, 0);
    int port = peer_port(&p);
    int c = socket(AF_INET, SOCK_STREAM, 0);
    rcv_timeout(c, 200);
    struct sockaddr_in a;
    memset(&a, 0, sizeof a);
    a.sin_len = sizeof a;
    a.sin_family = AF_INET;
    a.sin_port = htons(port);
    inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
    RC("connect", connect(c, (struct sockaddr *)&a, sizeof a));
    char b[16];
    long t0 = now_ms();
    long n = read(c, b, sizeof b);
    long waited = now_ms() - t0;
    RC("read", n);
    SAY("waited at least 150 ms: %s", waited >= 150 ? "yes" : "no");
    rcv_timeout(c, 0);
    go_now(&p);
    n = read(c, b, sizeof b);
    if (n > 0) SAY("then read %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("then read", n);
    RC("bye", write(c, "bye\n", 4));
    close(c);
    reap(&p, "peer");
}

// ---- peerclose ----
static void mode_peerclose(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "goclose", ps, 0);
    go_now(&p);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    go_now(&p);
    char b[8];
    RC("read", read(c, b, sizeof b));
    reap(&p, "peer");
    close(c);
    close(l);
}

// ---- waitallaccept ----
// The first connection's `recv(MSG_WAITALL)` leaves nothing behind that a later accept by the same thread could be mistaken for: the
// second accept parks (its peer connects 250 ms after its go) and is woken by that connection.
static void mode_waitallaccept(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p1 = spawn_peer(peer, "goconnect", ps, "abcde");
    go_now(&p1);
    int c1 = accept(l, 0, 0);
    if (c1 < 0) { RC("accept", c1); exit(1); }
    SAY("accepted 1");
    char b[16];
    long n = recv(c1, b, 6, MSG_WAITALL);
    if (n > 0) SAY("recv %ld bytes: %.*s", n, (int)n - 1, b);
    else RC("recv", n);
    RC("reply", write(c1, "ok\n", 3));
    reap(&p1, "peer one");
    close(c1);
    struct peer p2 = spawn_peer(peer, "goconnect", ps, "xyz");
    go_now(&p2);
    int c2 = accept(l, 0, 0);
    if (c2 < 0) { RC("accept", c2); exit(1); }
    SAY("accepted 2");
    char line[16];
    readline(c2, line, sizeof line);
    SAY("read: %s", line);
    RC("reply", write(c2, "ok\n", 3));
    reap(&p2, "peer two");
    close(c2);
    close(l);
}

// ---- exitparked, sigparked ----
static int g_silent;
static void *silent_reader(void *arg) {
    (void)arg;
    char b[8];
    long n = read(g_silent, b, sizeof b);
    RC("A read", n);
    return 0;
}
static int silent_connection(const char *peer, struct peer *p) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    *p = spawn_peer(peer, "godrain", ps, "1");
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    return c;
}
static void mode_exitparked(const char *peer) {
    struct peer p;
    g_silent = silent_connection(peer, &p);
    pthread_t a;
    pthread_create(&a, 0, silent_reader, 0);
    nap(100);
    SAY("main exits");
    exit(0);
}
static void on_usr1(int sig) { (void)sig; }
static void mode_sigparked(const char *peer) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_usr1;
    sigaction(SIGUSR1, &sa, 0);
    struct peer p;
    g_silent = silent_connection(peer, &p);
    pthread_t a;
    pthread_create(&a, 0, silent_reader, 0);
    nap(100);
    SAY("before the signal");
    pthread_kill(a, SIGUSR1);
    pthread_join(a, 0);
    SAY("joined");
}

// ---- sendmsgfull ----
static struct peer *g_late;
static void *late_go(void *arg) { (void)arg; nap(300); go_now(g_late); return 0; }
static void mode_sendmsgfull(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16], ns[16];
    snprintf(ps, sizeof ps, "%d", port);
    snprintf(ns, sizeof ns, "%d", BIG);
    struct peer p = spawn_peer(peer, "godrain", ps, ns);
    g_late = &p;
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    fill_big();
    pthread_t t;
    pthread_create(&t, 0, late_go, 0);
    struct iovec iov = { g_big, BIG };
    struct msghdr m;
    memset(&m, 0, sizeof m);
    m.msg_iov = &iov;
    m.msg_iovlen = 1;
    RC("sendmsg", sendmsg(c, &m, 0));
    pthread_join(t, 0);
    close(c);
    reap(&p, "peer");
}

int main(int argc, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    if (argc < 3) { SAY("usage: outside_dyn <mode> <peer>"); return 2; }
    const char *m = argv[1], *peer = argv[2];
    if (!strcmp(m, "ctlshape")) mode_ctlshape(peer);
    else if (!strcmp(m, "exchange")) mode_exchange(peer);
    else if (!strcmp(m, "killchild")) mode_killchild(peer);
    else if (!strcmp(m, "siblings")) mode_siblings(peer);
    else if (!strcmp(m, "pumpread")) mode_pumpread(peer);
    else if (!strcmp(m, "fullwrite")) mode_fullwrite(peer);
    else if (!strcmp(m, "drainwrite")) mode_drainwrite(peer);
    else if (!strcmp(m, "twoaccept")) mode_twoaccept(peer);
    else if (!strcmp(m, "rcvtimeo")) mode_rcvtimeo(peer);
    else if (!strcmp(m, "timeobefore")) mode_timeobefore(peer);
    else if (!strcmp(m, "peerclose")) mode_peerclose(peer);
    else if (!strcmp(m, "waitallaccept")) mode_waitallaccept(peer);
    else if (!strcmp(m, "exitparked")) mode_exitparked(peer);
    else if (!strcmp(m, "sigparked")) mode_sigparked(peer);
    else if (!strcmp(m, "sendmsgfull")) mode_sendmsgfull(peer);
    else { SAY("unknown mode %s", m); return 2; }
    return 0;
}
