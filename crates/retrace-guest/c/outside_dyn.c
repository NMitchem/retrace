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
//   outside_dyn pollsleep <peer>  charpente's `switchover` wait: a `gosend` peer that is no child of the program (started through `detach`, which is
//                                 reaped at once) sends 100 bytes 250 ms after the go; the program polls its connection with a non-blocking read and a
//                                 100 ms sleep, for at most 3 s on its own clock, and prints "reply: 100 bytes" or "timeout"
//   outside_dyn pollaccept <peer> the listener's side: a non-blocking `accept` polled with 100 ms sleeps for at most 3 s on the program's own clock,
//                                 for a `goconnect` client that is no child (started through `detach`) and connects 250 ms after the go; prints
//                                 "connected" (then the client's line and the peer's reply) or "timeout"
//   outside_dyn waitallaccept <peer> accept, a recv(MSG_WAITALL) of 6 bytes, then a second accept that must park, each with its own peer
//   outside_dyn waitall4m <peer>  a recv(MSG_WAITALL) of 4 MiB (more than the host's receive buffer) from a `gosend` peer that sends 4 MiB and closes;
//                                 `waitall8m` the same with 8 MiB; `waitallshort` asks for 4 MiB and the peer closes after 1 MiB; `waitallthread` is
//                                 `waitall4m` with a second thread that ticks every 20 ms while the read waits; `waitalltimeo` asks for 4 MiB with
//                                 a 700 ms SO_RCVTIMEO, and the peer sends 1 MiB and holds; `waitallsmall` asks for 4096 bytes (a length the buffer
//                                 holds), the peer sends 100 and holds, and the 700 ms timeout leaves the 100 bytes in the socket;
//                                 `waitallreset` asks for 4 MiB and the peer sends 1 MiB and then resets the connection: the call returns the
//                                 bytes it had, and the next read is the reset's ECONNRESET; `waitallfrom` is `waitall4m` through
//                                 `recvfrom` with an address and its length, which the kernel writes in windows of their own
//   outside_dyn writevbad <peer>  a blocking writev on a full connection whose second entry is unreachable; a thread sends the peer's go
//                                 300 ms into the wait. `writevbadroom` is the same on a connection with room
//   outside_dyn entrywake <peer> thread A parks reading a connection while main computes without blocking and the peer answers meanwhile;
//                                 main then blocks in a join, where the wake is taken at the entry of the scheduling decision, with a third
//                                 thread runnable
//   outside_dyn exitparked <peer> main exits 0 while thread A is parked reading a silent connection
//   outside_dyn sigparked <peer>  a handled SIGUSR1 to a thread parked reading a silent connection (a wall under retrace)
//   outside_dyn sendmsgfull <peer> a blocking sendmsg of 4 MiB to a `godrain` peer that has no go yet, so the host takes only part of it
//                                 (a wall under retrace); a thread sends the go 300 ms later, which natively lets it finish
//   outside_dyn kqmio <peer>      mio's shape: EV_CLEAR|EV_RECEIPT on an outside listener, then on each of two connections it accepts from
//                                 `goconnect` peers, a blocking kevent for each step while thread B waits 60 s in a timed wait. Each
//                                 step prints the set of events it waited for, sorted (the order within one return is the kernel's
//                                 activation order, which no row may hard-code)
//   outside_dyn kqclose <peer>    two accepted connections watched for WRITE (EV_CLEAR), one event of room: the second's event is drained
//                                 by record and not delivered; closing that connection drops its knote, so a timed kevent finds none
//   outside_dyn kqmixed <peer>    a listener with an outside client (`goheld`) queued first and then an in-program client: the
//                                 listener's data counts both, and both accept in arrival order
//   outside_dyn kqmixed2 <peer>   the same with the in-program client first
//   outside_dyn kqreuse <peer>    two accepted `goheld` connections watched for READ (EV_CLEAR), one event of room: the second's event is
//                                 drained by record and not delivered; closing that connection and accepting a new one that takes its
//                                 number, registered for READ, must show none of the old connection's event (a held event of a closed end)
//   outside_dyn kqoneshot <peer>  EV_ONESHOT on a listener whose only client is in the program (a wall under retrace)
//   outside_dyn pollmixed <peer>  a connection to a `goserve` peer and an in-program pipe in one poll set: a 5 s wait that the peer's write
//                                 ends, a poll that waits nothing, a 5 s wait that a thread's write to the pipe ends (the connection is
//                                 not ready), and a 200 ms timeout
//   outside_dyn pollchild <peer>  the `goserve` peer's stdout pipe (a pipe a child holds) and the connection in one poll set with no
//                                 timeout, while thread B, which prints and then sends the go the peer waits for, is the only thread that can run
//   outside_dyn pollstdin <peer>  the program's standard input and a connection to a `goserve` peer in one poll set (the run decides what stdin
//                                 is: `/dev/null` is ready at once, a pipe nothing writes to waits for the peer's line)
//   outside_dyn selectfile <peer> a regular file (read and write sets) and the connection in one select
//   outside_dyn selectmixed <peer> pollmixed's steps through select, and a write set
//   outside_dyn selectbad <peer>  select over a listener and a descriptor that is not open (EBADF), the listener being a descriptor the host
//                                 answers: the call fails after record has looked at the host
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <mach/mach_time.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <sys/event.h>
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

/// Start `path mode arg1 [arg2 [arg3]]`. The peer's stdin is a new pipe (the go) and its stdout another (what it prints).
static struct peer spawn_peer5(const char *path, const char *mode, const char *arg1, const char *arg2, const char *arg3, const char *arg4, const char *arg5) {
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
    char *av[8] = { (char *)path, (char *)mode, (char *)arg1, (char *)arg2, (char *)arg3, (char *)arg4, (char *)arg5, 0 };
    pid_t pid = 0;
    int rc = posix_spawn(&pid, path, &fa, 0, av, environ);
    if (rc != 0) { SAY("posix_spawn rc=%d", rc); exit(1); }
    close(gofd[0]);
    close(outfd[1]);
    struct peer p = { pid, gofd[1], outfd[0] };
    return p;
}
static struct peer spawn_peer3(const char *path, const char *mode, const char *arg1, const char *arg2, const char *arg3) {
    return spawn_peer5(path, mode, arg1, arg2, arg3, 0, 0);
}
static struct peer spawn_peer(const char *path, const char *mode, const char *arg1, const char *arg2) {
    return spawn_peer3(path, mode, arg1, arg2, 0);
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

// ---- waitall*: a recv(MSG_WAITALL) for more bytes than the host's receive buffer holds ----
// A `gosend` peer sends `send` bytes 250 ms after the go and then closes (`close`) or holds the connection (`hold`). The program asks for
// `want` bytes with MSG_WAITALL on an accepted connection. Natively (measured, macOS 27.2): for a length above the receive buffer the call copies
// bytes as they come and returns the whole length, or the count so far when the peer closes or `SO_RCVTIMEO` runs out; for a length the buffer
// can hold it takes nothing until the whole length is there, so a timeout is EAGAIN and the bytes stay for the next read.
static volatile int g_wa_stop;
static volatile long g_wa_ticks;
static void *wa_ticker(void *arg) {
    (void)arg;
    while (!g_wa_stop) { nap(20); g_wa_ticks++; }
    return 0;
}
static unsigned char g_wa[8 << 20];
/// Do the first `n` bytes of `b` follow the peer's pattern (byte i is (i * 31 + 7) & 255, period 256)?
static int pattern_ok(const unsigned char *b, long n) {
    unsigned char pat[256];
    for (int i = 0; i < 256; i++) pat[i] = (unsigned char)(i * 31 + 7);
    for (long i = 0; i < n; i += 256) {
        long k = n - i < 256 ? n - i : 256;
        if (memcmp(b + i, pat, (size_t)k) != 0) return 0;
    }
    return 1;
}
static void waitall_run(const char *peer, long want, long send, const char *tail, int timeo_ms, int ticker, int small_after, int from) {
    int port;
    int l = listener(&port);
    char ps[16], ns[16];
    snprintf(ps, sizeof ps, "%d", port);
    snprintf(ns, sizeof ns, "%ld", send);
    struct peer p = spawn_peer3(peer, "gosend", ps, ns, tail);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    if (timeo_ms) rcv_timeout(c, timeo_ms);
    pthread_t b;
    if (ticker) pthread_create(&b, 0, wa_ticker, 0);
    go_now(&p);
    long n;
    if (from) {
        // `recvfrom` with an address: the kernel also writes the length (0 on a connected stream socket), in a window of its own.
        struct sockaddr_storage sa;
        socklen_t salen = sizeof sa;
        memset(&sa, 0xa5, sizeof sa);
        n = recvfrom(c, g_wa, (size_t)want, MSG_WAITALL, (struct sockaddr *)&sa, &salen);
        RC("recvfrom", n);
        SAY("salen=%u", (unsigned)salen);
    } else {
        n = recv(c, g_wa, (size_t)want, MSG_WAITALL);
        RC("recv", n);
    }
    if (ticker) {
        g_wa_stop = 1;
        pthread_join(b, 0);
        SAY("the other thread ticked at least 3 times while the read waited: %s", g_wa_ticks >= 3 ? "yes" : "no");
    }
    if (n > 0) SAY("the %ld bytes follow the peer's pattern: %s", n, pattern_ok(g_wa, n) ? "yes" : "no");
    if (small_after) {
        // A length the receive buffer can hold takes nothing until it is all there: the bytes the timeout left are still in the socket.
        memset(g_wa, 0, 16);
        long m = recv(c, g_wa, 16, 0);
        RC("then recv", m);
        if (m > 0) SAY("the %ld bytes follow the peer's pattern: %s", m, pattern_ok(g_wa, m) ? "yes" : "no");
    } else {
        // The peer closed: end-of-file. The peer holds: this read waits out the timeout again.
        RC("then recv", recv(c, g_wa, 16, 0));
    }
    close(c);
    reap(&p, "peer");
    close(l);
}
static void mode_waitall4m(const char *peer) { waitall_run(peer, 4 << 20, 4 << 20, "close", 0, 0, 0, 0); }
static void mode_waitall8m(const char *peer) { waitall_run(peer, 8 << 20, 8 << 20, "close", 0, 0, 0, 0); }
static void mode_waitallshort(const char *peer) { waitall_run(peer, 4 << 20, 1 << 20, "close", 0, 0, 0, 0); }
static void mode_waitallthread(const char *peer) { waitall_run(peer, 4 << 20, 4 << 20, "close", 0, 1, 0, 0); }
static void mode_waitalltimeo(const char *peer) { waitall_run(peer, 4 << 20, 1 << 20, "hold", 700, 0, 0, 0); }
static void mode_waitallsmall(const char *peer) { waitall_run(peer, 4096, 100, "hold", 700, 0, 1, 0); }
static void mode_waitallreset(const char *peer) { waitall_run(peer, 4 << 20, 1 << 20, "reset", 0, 0, 0, 0); }
static void mode_waitallfrom(const char *peer) { waitall_run(peer, 4 << 20, 4 << 20, "close", 0, 0, 0, 1); }

// ---- writevbad, writevbadroom ----
// A blocking `writev` whose second entry is an unreachable pointer, on a connection whose socket is full (`writevbad`) or has room
// (`writevbadroom`). Measured natively (macOS 27.2), in both: the call answers EFAULT at once, never waiting for room, and the kernel has queued
// the first entry's 65536 bytes (a thread sends the peer's go 300 ms in, which a call that waited would be measured by).
static struct peer *g_wv_peer;
static void *wv_go_later(void *arg) { (void)arg; nap(300); go_now(g_wv_peer); return 0; }
static void mode_writevbad(const char *peer, int fill) {
    int port;
    int l = listener(&port);
    char ps[16], ns[16];
    snprintf(ps, sizeof ps, "%d", port);
    snprintf(ns, sizeof ns, "%d", 1 << 30);
    struct peer p = spawn_peer(peer, "godrain", ps, ns);
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    fill_big();
    long filled = 0;
    if (fill) {
        fcntl(c, F_SETFL, O_NONBLOCK);
        // Smaller writes as the room shrinks, so that the last byte of room goes in a few calls, not thousands (each is a trap).
        for (long sz = 65536; sz >= 1; sz /= 4) {
            for (;;) {
                ssize_t n = write(c, g_big, sz);
                if (n < 0) { if (errno != EAGAIN) { RC("fill", -1); exit(1); } break; }
                filled += n;
                if (filled > BIG) { SAY("the socket never filled"); exit(1); }
            }
        }
        fcntl(c, F_SETFL, 0);
        SAY("the socket is full: %s", filled > 0 ? "yes" : "no");
    }
    g_wv_peer = &p;
    pthread_t t;
    pthread_create(&t, 0, wv_go_later, 0);
    struct iovec iov[2] = { { g_big, 65536 }, { (void *)16, 4096 } };
    long t0 = now_ms();
    ssize_t n = writev(c, iov, 2);
    RC("writev", n);
    SAY("writev waited at least 200 ms: %s", now_ms() - t0 >= 200 ? "yes" : "no");
    pthread_join(t, 0);
    close(c);
    char buf[128] = { 0 };
    int got = 0;
    ssize_t k;
    while (got < (int)sizeof buf - 1 && (k = read(p.out, buf + got, sizeof buf - 1 - got)) > 0) got += (int)k;
    int st = 0;
    waitpid(p.pid, &st, 0);
    long drained = -1;
    sscanf(buf, "drained %ld bytes", &drained);
    SAY("peer ended exit=%d and drained %ld bytes past the fill", WIFEXITED(st) ? WEXITSTATUS(st) : -1, drained - filled);
    close(l);
}

// ---- entrywake ----
// The wake a multi-threaded runtime takes most: thread A parks reading a connection while main computes without blocking, and the peer
// answers during the compute. Main sends the go, computes in chunks until the peer has said it wrote (its stdout, a pipe a child holds,
// polled without waiting), and only then blocks, in `pthread_join` of A. Natively A reads the moment the peer writes. Under retrace the
// answer is looked at when a thread blocks, which is main's join, before any idle wait: the wake is taken at the entry of that scheduling
// decision (`WakeAt::Entry`) and costs the program no time. A third thread that has never run is runnable at that moment, so where the wake
// is taken decides who runs next.
static volatile unsigned long g_sink;
static void compute_chunk(void) {
    unsigned long x = g_sink;
    for (long i = 0; i < 200000; i++) x = x * 6364136223846793005UL + 1442695040888963407UL;
    g_sink = x;
}
static long g_a_read, g_a_ms;
static char g_a_buf[16];
static void *entry_reader(void *arg) {
    (void)arg;
    long t0 = now_ms();
    g_a_read = read(g_conn, g_a_buf, sizeof g_a_buf);
    g_a_ms = now_ms() - t0;
    return 0;
}
static void *entry_noop(void *arg) { (void)arg; return 0; }
static void mode_entrywake(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer3(peer, "gosend", ps, "6", "hold");
    g_conn = accept(l, 0, 0);
    if (g_conn < 0) { RC("accept", g_conn); exit(1); }
    SAY("accepted");
    pthread_t a, c;
    pthread_create(&a, 0, entry_reader, 0);
    nap(100);
    go_now(&p);
    pthread_create(&c, 0, entry_noop, 0);
    for (int spins = 0;; spins++) {
        compute_chunk();
        struct pollfd pf = { p.out, POLLIN, 0 };
        if (poll(&pf, 1, 0) > 0) break;
        if (spins > 200000) { SAY("the peer never wrote"); exit(1); }
    }
    pthread_join(a, 0);
    pthread_join(c, 0);
    SAY("A read %ld bytes", g_a_read);
    SAY("A waited less than 2 s: %s", g_a_ms < 2000 ? "yes" : "no");
    close(g_conn);
    reap(&p, "peer");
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

// ---- kqueue modes ----
// Events are printed as a set, sorted, by name (a descriptor number differs between a native run and a run under retrace). A READ event
// carries its exact `data` (a byte count, or a listener's pending connections: 1 and 100 bytes are exact in every run, T0-kq); a WRITE
// event only whether it is above 0 (the send buffer's room is the host's own number).
static const char *g_names[16];
static int g_namefd[16];
static int g_nnames;
static void name_fd(int fd, const char *n) { g_namefd[g_nnames] = fd; g_names[g_nnames++] = n; }
static const char *fd_name(int fd) {
    for (int i = 0; i < g_nnames; i++) if (g_namefd[i] == fd) return g_names[i];
    return "?";
}
static void describe(const struct kevent *e, char *line, size_t cap) {
    const char *f = e->filter == EVFILT_READ ? "READ" : e->filter == EVFILT_WRITE ? "WRITE" : "OTHER";
    if (e->filter == EVFILT_WRITE) snprintf(line, cap, "%s %s eof=%d data%s", fd_name((int)e->ident), f, (e->flags & EV_EOF) != 0, e->data > 0 ? ">0" : "=0");
    else snprintf(line, cap, "%s %s eof=%d data=%ld", fd_name((int)e->ident), f, (e->flags & EV_EOF) != 0, (long)e->data);
}
static char g_ev[16][96];
static int g_nev;
static int g_only_read;
static void ev_note(const struct kevent *e) {
    if (g_only_read && e->filter != EVFILT_READ) return;
    char line[96];
    describe(e, line, sizeof line);
    for (int i = 0; i < g_nev; i++) if (!strcmp(g_ev[i], line)) return;
    if (g_nev < 16) snprintf(g_ev[g_nev++], sizeof g_ev[0], "%s", line);
}
static int ev_has(const char *line) {
    for (int i = 0; i < g_nev; i++) if (!strcmp(g_ev[i], line)) return 1;
    return 0;
}
static int cmp_lines(const void *a, const void *b) { return strcmp((const char *)a, (const char *)b); }
static void ev_flush(const char *label) {
    qsort(g_ev, g_nev, sizeof g_ev[0], cmp_lines);
    for (int i = 0; i < g_nev; i++) SAY("%s: %s", label, g_ev[i]);
    g_nev = 0;
}
/// Block in kevent with no timeout, collecting events, until every line of `want` has been seen; then print what was seen, sorted.
static void ev_wait(int kq, const char *label, const char *const *want, int nwant) {
    struct kevent out[8];
    for (;;) {
        int all = 1;
        for (int i = 0; i < nwant; i++) if (!ev_has(want[i])) all = 0;
        if (all) break;
        int n = kevent(kq, 0, 0, out, 8, 0);
        if (n < 0) { RC("kevent", n); exit(1); }
        for (int i = 0; i < n; i++) ev_note(&out[i]);
    }
    ev_flush(label);
}

// ---- kqmio ----
static void register_receipts(int kq, const char *label, int fd, int read, int write) {
    struct kevent ch[2], out[8];
    int n = 0;
    if (read) EV_SET(&ch[n++], fd, EVFILT_READ, EV_ADD | EV_CLEAR | EV_RECEIPT, 0, 0, 0);
    if (write) EV_SET(&ch[n++], fd, EVFILT_WRITE, EV_ADD | EV_CLEAR | EV_RECEIPT, 0, 0, 0);
    int r = kevent(kq, ch, n, out, 8, 0);
    int ok = r == n;
    for (int i = 0; i < r && i < n; i++) ok = ok && (out[i].flags & EV_ERROR) && out[i].data == 0;
    SAY("register %s: %d receipt(s), all clean: %s", label, r, ok ? "yes" : "no");
}
static void mode_kqmio(const char *peer) {
    int port;
    int l = listener(&port);
    pthread_t b;
    pthread_create(&b, 0, cv_waiter, 0);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p1 = spawn_peer(peer, "goconnect", ps, "one");
    struct peer p2 = spawn_peer(peer, "goconnect", ps, "two");
    int kq = kqueue();
    name_fd(l, "listener");
    register_receipts(kq, "listener", l, 1, 0);
    const char *listener_ev[] = { "listener READ eof=0 data=1" };
    go_now(&p1);
    ev_wait(kq, "step 1", listener_ev, 1);
    int c1 = accept(l, 0, 0);
    if (c1 < 0) { RC("accept", c1); exit(1); }
    name_fd(c1, "c1");
    register_receipts(kq, "c1", c1, 1, 1);
    const char *c1_ev[] = { "c1 READ eof=0 data=4", "c1 WRITE eof=0 data>0" };
    ev_wait(kq, "step 2", c1_ev, 2);
    go_now(&p2);
    ev_wait(kq, "step 3", listener_ev, 1);
    int c2 = accept(l, 0, 0);
    if (c2 < 0) { RC("accept", c2); exit(1); }
    name_fd(c2, "c2");
    register_receipts(kq, "c2", c2, 1, 0);
    const char *c2_ev[] = { "c2 READ eof=0 data=4" };
    ev_wait(kq, "step 4", c2_ev, 1);
    char line[16];
    readline(c1, line, sizeof line);
    SAY("c1 said: %s", line);
    readline(c2, line, sizeof line);
    SAY("c2 said: %s", line);
    RC("reply 1", write(c1, "ok one\n", 7));
    RC("reply 2", write(c2, "ok two\n", 7));
    // Each peer prints its reply and exits, which ends its connection: a READ edge with end-of-file and no bytes left.
    g_only_read = 1;
    const char *closed[] = { "c1 READ eof=1 data=0", "c2 READ eof=1 data=0" };
    ev_wait(kq, "step 5", closed, 2);
    g_only_read = 0;
    pthread_mutex_lock(&g_mu);
    g_flag = 1;
    pthread_cond_signal(&g_cv);
    pthread_mutex_unlock(&g_mu);
    pthread_join(b, 0);
    reap(&p1, "peer one");
    reap(&p2, "peer two");
    close(c1);
    close(c2);
    close(l);
}

// ---- kqclose ----
static void mode_kqclose(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p1 = spawn_peer(peer, "goconnect", ps, "one");
    struct peer p2 = spawn_peer(peer, "goconnect", ps, "two");
    go_now(&p1);
    int c1 = accept(l, 0, 0);
    go_now(&p2);
    int c2 = accept(l, 0, 0);
    if (c1 < 0 || c2 < 0) { SAY("accept failed"); exit(1); }
    SAY("accepted both");
    int kq = kqueue();
    name_fd(c1, "c1");
    name_fd(c2, "c2");
    struct kevent ch, out[8];
    EV_SET(&ch, c1, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register c1", kevent(kq, &ch, 1, 0, 0, 0));
    EV_SET(&ch, c2, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register c2", kevent(kq, &ch, 1, 0, 0, 0));
    // Both are writable now, and the call has room for one event: c1's, which was registered first.
    char line[96];
    int n = kevent(kq, 0, 0, out, 1, 0);
    if (n == 1) describe(&out[0], line, sizeof line); else snprintf(line, sizeof line, "-");
    SAY("first: %d event(s): %s", n, line);
    // c2's event is still pending in the kernel, and closing the descriptor drops its knote with it: no EV_DELETE, no event.
    close(c2);
    struct timespec ts = { 0, 200000000L };
    n = kevent(kq, 0, 0, out, 8, &ts);
    SAY("after closing c2: %d event(s)", n);
    close(c1);
    n = kevent(kq, 0, 0, out, 8, &ts);
    SAY("after closing c1: %d event(s)", n);
    reap(&p1, "peer one");
    reap(&p2, "peer two");
    close(l);
}

// ---- kqmixed, kqmixed2 ----
static void mixed(const char *peer, int outside_first) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer(peer, "goheld", ps, "outside");
    int kq = kqueue();
    name_fd(l, "listener");
    struct kevent ch, out[8];
    EV_SET(&ch, l, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register listener", kevent(kq, &ch, 1, 0, 0, 0));
    int mine = -1;
    char line[32];
    if (!outside_first) {
        mine = connect_to(port);
        RC("write", write(mine, "inproc\n", 7));
    }
    // The peer's line says its connection is queued on the listener.
    go_now(&p);
    readline(p.out, line, sizeof line);
    SAY("peer says: %s", line);
    if (outside_first) {
        mine = connect_to(port);
        RC("write", write(mine, "inproc\n", 7));
    }
    int n = kevent(kq, 0, 0, out, 8, 0);
    for (int i = 0; i < n; i++) { describe(&out[i], line, sizeof line); SAY("event: %s", line); }
    // The connections accept in the order they arrived.
    int a[2];
    for (int i = 0; i < 2; i++) {
        a[i] = accept(l, 0, 0);
        if (a[i] < 0) { RC("accept", a[i]); exit(1); }
        readline(a[i], line, sizeof line);
        SAY("accepted: %s", line);
    }
    close(a[0]);
    close(a[1]);
    close(mine);
    reap(&p, "peer");
    close(l);
}
static void mode_kqmixed(const char *peer) { mixed(peer, 1); }
static void mode_kqmixed2(const char *peer) { mixed(peer, 0); }

// ---- kqreuse ----
// T0-close's reuse variant: the second connection's READ event was drained and is waiting undelivered when its end is closed. The next
// connection takes the number and registers the same filter before any call looks again, so a held event kept by the number would be taken
// for the new connection's. It has no bytes yet (its peer sends only at the second go), so natively its first timed wait ends with none.
static void mode_kqreuse(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16], line[32];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p1 = spawn_peer(peer, "goheld", ps, "one");
    struct peer p2 = spawn_peer(peer, "goheld", ps, "two");
    struct peer p3 = spawn_peer(peer, "goexchange", ps, "three");
    // A `goheld` peer says "connected" once its line is written, so both connections are queued with their bytes, in this order.
    go_now(&p1);
    readline(p1.out, line, sizeof line);
    go_now(&p2);
    readline(p2.out, line, sizeof line);
    int c1 = accept(l, 0, 0);
    int c2 = accept(l, 0, 0);
    if (c1 < 0 || c2 < 0) { SAY("accept failed"); exit(1); }
    SAY("accepted both");
    int kq = kqueue();
    name_fd(c1, "c1");
    name_fd(c2, "c2");
    struct kevent ch, out[8];
    EV_SET(&ch, c1, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register c1", kevent(kq, &ch, 1, 0, 0, 0));
    EV_SET(&ch, c2, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register c2", kevent(kq, &ch, 1, 0, 0, 0));
    // Both have their four bytes, and the call has room for one event: c1's, which was registered first.
    int n = kevent(kq, 0, 0, out, 1, 0);
    if (n == 1) describe(&out[0], line, sizeof line); else snprintf(line, sizeof line, "-");
    SAY("first: %d event(s): %s", n, line);
    close(c2);
    go_now(&p3);
    int c3 = accept(l, 0, 0);
    if (c3 < 0) { RC("accept", c3); exit(1); }
    SAY("closed c2 and accepted a new connection: it took the number: %s", c3 == c2 ? "yes" : "no");
    g_nnames = 0;
    name_fd(c1, "c1");
    name_fd(c3, "c3");
    EV_SET(&ch, c3, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0);
    RC("register c3", kevent(kq, &ch, 1, 0, 0, 0));
    struct timespec ts = { 0, 200000000L };
    n = kevent(kq, 0, 0, out, 8, &ts);
    for (int i = 0; i < n; i++) { describe(&out[i], line, sizeof line); SAY("unexpected: %s", line); }
    SAY("after the reuse: %d event(s)", n);
    // Now its peer sends, and the new connection's own event arrives.
    go_now(&p3);
    const char *c3_ev[] = { "c3 READ eof=0 data=6" };
    ev_wait(kq, "c3's bytes", c3_ev, 1);
    readline(c3, line, sizeof line);
    SAY("c3 said: %s", line);
    RC("reply", write(c3, "ok three\n", 9));
    close(c1);
    close(c3);
    reap(&p1, "peer one");
    reap(&p2, "peer two");
    reap(&p3, "peer three");
    close(l);
}

// ---- kqoneshot ----
static void mode_kqoneshot(const char *peer) {
    (void)peer;
    int port;
    int l = listener(&port);
    int c = connect_to(port);
    SAY("the listener has an in-program client");
    int kq = kqueue();
    struct kevent ch, out[2];
    EV_SET(&ch, l, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, 0);
    RC("register one-shot", kevent(kq, &ch, 1, 0, 0, 0));
    int n = kevent(kq, 0, 0, out, 2, 0);
    SAY("one-shot: %d event(s)", n);
    close(c);
    close(l);
}

// ---- pollmixed, pollchild, selectmixed ----
static int g_wpipe;
/// After 100 ms, one byte into the in-program pipe: what ends a wait on the pipe while the connection beside it is silent.
static void *pipe_writer(void *arg) {
    (void)arg;
    nap(100);
    if (write(g_wpipe, "x", 1) != 1) SAY("pipe write failed");
    return 0;
}
static const char *yes_no(int v) { return v ? "yes" : "no"; }
/// A connection to a `goserve` peer, an in-program pipe, and the peer's line "hello" waiting for the go.
struct polled { struct peer p; int c; int q[2]; };
static struct polled polled_start(const char *peer) {
    struct polled s;
    s.p = spawn_peer(peer, "goserve", 0, 0);
    s.c = connect_to(peer_port(&s.p));
    if (pipe(s.q) != 0) { RC("pipe", -1); exit(1); }
    SAY("connected");
    return s;
}
static void polled_finish(struct polled *s) {
    RC("bye", write(s->c, "bye\n", 4));
    reap(&s->p, "peer");
    close(s->c);
}
static void mode_pollmixed(const char *peer) {
    struct polled s = polled_start(peer);
    go_now(&s.p);
    struct pollfd pf[2] = { { s.c, POLLIN, 0 }, { s.q[0], POLLIN, 0 } };
    int n = poll(pf, 2, 5000);
    SAY("poll: n=%d conn=%#x pipe=%#x", n, pf[0].revents, pf[1].revents);
    char line[32];
    readline(s.c, line, sizeof line);
    SAY("read: %s", line);
    n = poll(pf, 2, 0);
    SAY("poll with no wait: n=%d", n);
    g_wpipe = s.q[1];
    pthread_t t;
    pthread_create(&t, 0, pipe_writer, 0);
    n = poll(pf, 2, 5000);
    SAY("poll: n=%d conn=%#x pipe=%#x", n, pf[0].revents, pf[1].revents);
    pthread_join(t, 0);
    long t0 = now_ms();
    n = poll(pf, 1, 200);
    SAY("poll on the connection alone: n=%d, waited at least 150 ms: %s", n, yes_no(now_ms() - t0 >= 150));
    polled_finish(&s);
}
static struct peer *g_cpeer;
/// The one thread that can run while main waits in poll: it prints, then sends the go the peer's line waits for.
static void *child_worker(void *arg) {
    (void)arg;
    SAY("worker");
    go_now(g_cpeer);
    return 0;
}
static void mode_pollchild(const char *peer) {
    struct polled s = polled_start(peer);
    g_cpeer = &s.p;
    pthread_t t;
    pthread_create(&t, 0, child_worker, 0);
    struct pollfd pf[2] = { { s.p.out, POLLIN, 0 }, { s.c, POLLIN, 0 } };
    int n = poll(pf, 2, -1);
    SAY("poll: n=%d the child's pipe: %s, the connection: %s", n, pf[0].revents ? "ready" : "not ready", pf[1].revents ? "ready" : "not ready");
    pthread_join(t, 0);
    char line[32];
    readline(s.c, line, sizeof line);
    SAY("read: %s", line);
    polled_finish(&s);
}
// ---- pollstdin, selectfile: a descriptor the model holds nothing for beside a connection to another program ----
// The program's standard input (a console, `/dev/null` or a pipe its parent never writes, whichever the run gives it) or a regular file it
// opens, in a set with the connection, as every interactive client has. The host answers both: the connection's `goserve` peer writes 250 ms
// after the go, so a call whose other descriptor is ready at once returns before the peer speaks, and one whose other descriptor is quiet waits
// for it.
static void mode_pollstdin(const char *peer) {
    struct polled s = polled_start(peer);
    go_now(&s.p);
    struct pollfd pf[2] = { { 0, POLLIN, 0 }, { s.c, POLLIN, 0 } };
    int n = poll(pf, 2, 5000);
    SAY("poll: n=%d stdin=%#x conn=%#x", n, pf[0].revents, pf[1].revents);
    char line[32];
    readline(s.c, line, sizeof line);
    SAY("read: %s", line);
    polled_finish(&s);
}
static void mode_selectfile(const char *peer) {
    struct polled s = polled_start(peer);
    int f = open("/etc/hosts", O_RDONLY);
    go_now(&s.p);
    int nfds = (s.c > f ? s.c : f) + 1;
    fd_set r, w;
    FD_ZERO(&r); FD_ZERO(&w);
    FD_SET(f, &r); FD_SET(s.c, &r); FD_SET(f, &w);
    struct timeval tv = { 5, 0 };
    int n = select(nfds, &r, &w, 0, &tv);
    SAY("select: n=%d file read=%d write=%d conn=%d", n, FD_ISSET(f, &r) != 0, FD_ISSET(f, &w) != 0, FD_ISSET(s.c, &r) != 0);
    char line[32];
    readline(s.c, line, sizeof line);
    SAY("read: %s", line);
    close(f);
    polled_finish(&s);
}
static void mode_selectmixed(const char *peer) {
    struct polled s = polled_start(peer);
    go_now(&s.p);
    int nfds = (s.c > s.q[0] ? s.c : s.q[0]) + 1;
    fd_set r, w;
    FD_ZERO(&r); FD_SET(s.c, &r); FD_SET(s.q[0], &r);
    struct timeval tv = { 5, 0 };
    int n = select(nfds, &r, 0, 0, &tv);
    SAY("select: n=%d conn=%d pipe=%d", n, FD_ISSET(s.c, &r) != 0, FD_ISSET(s.q[0], &r) != 0);
    char line[32];
    readline(s.c, line, sizeof line);
    SAY("read: %s", line);
    FD_ZERO(&r); FD_SET(s.c, &r); FD_SET(s.q[0], &r);
    tv.tv_sec = 0; tv.tv_usec = 0;
    n = select(nfds, &r, 0, 0, &tv);
    SAY("select with no wait: n=%d", n);
    g_wpipe = s.q[1];
    pthread_t t;
    pthread_create(&t, 0, pipe_writer, 0);
    FD_ZERO(&r); FD_SET(s.c, &r); FD_SET(s.q[0], &r);
    tv.tv_sec = 5; tv.tv_usec = 0;
    n = select(nfds, &r, 0, 0, &tv);
    SAY("select: n=%d conn=%d pipe=%d", n, FD_ISSET(s.c, &r) != 0, FD_ISSET(s.q[0], &r) != 0);
    pthread_join(t, 0);
    FD_ZERO(&w); FD_SET(s.c, &w);
    tv.tv_sec = 0; tv.tv_usec = 0;
    n = select(s.c + 1, 0, &w, 0, &tv);
    SAY("select for writing: n=%d conn=%d", n, FD_ISSET(s.c, &w) != 0);
    FD_ZERO(&r); FD_SET(s.c, &r);
    tv.tv_sec = 0; tv.tv_usec = 200000;
    long t0 = now_ms();
    n = select(s.c + 1, &r, 0, 0, &tv);
    SAY("select on the connection alone: n=%d, waited at least 150 ms: %s", n, yes_no(now_ms() - t0 >= 150));
    polled_finish(&s);
}

// ---- selectbad ----
static void mode_selectbad(const char *peer) {
    (void)peer;
    int port;
    int l = listener(&port);
    fd_set r;
    FD_ZERO(&r);
    FD_SET(l, &r);
    FD_SET(l + 5, &r);
    struct timeval tv = { 0, 0 };
    errno = 0;
    int n = select(l + 6, &r, 0, 0, &tv);
    SAY("select: n=%d errno=%d", n, n < 0 ? errno : 0);
    close(l);
}

/// charpente's `switchover` wait: a non-blocking read of a connection to a program that is no child of this one (the peer is started through
/// `detach`, which exits at once and is reaped), then a sleep, again and again until a budget on the program's own clock runs out. Natively each
/// sleep takes its real time, so the peer's answer, 250 ms after the go, comes within the budget. Sleeping 100 ms keeps the loop short enough that a
/// recorder that let the clock jump without waiting would run the whole budget out before the peer answered.
static void mode_pollsleep(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    struct peer p = spawn_peer5(peer, "detach", "gosend", ps, "100", "close", 0);
    int st = 0;
    if (waitpid(p.pid, &st, 0) != p.pid || !WIFEXITED(st) || WEXITSTATUS(st) != 0) { SAY("the detaching process did not end cleanly"); exit(1); }
    int c = accept(l, 0, 0);
    if (c < 0) { RC("accept", c); exit(1); }
    SAY("accepted");
    int fl = fcntl(c, F_GETFL);
    if (fcntl(c, F_SETFL, fl | O_NONBLOCK) != 0) { RC("F_SETFL", -1); exit(1); }
    go_now(&p);
    long t0 = now_ms(), n;
    char buf[16384];
    for (;;) {
        n = recv(c, buf, sizeof buf, 0);
        if (n >= 0 || errno != EAGAIN) break;
        if (now_ms() - t0 >= 3000) break;
        usleep(100000);
    }
    if (n > 0) SAY("reply: %ld bytes", n);
    else if (n == 0) SAY("closed");
    else if (errno == EAGAIN) SAY("timeout");
    else SAY("error errno=%s", en(errno));
    char said[128];
    int k = 0;
    ssize_t r;
    while (k < (int)sizeof said - 1 && (r = read(p.out, said + k, sizeof said - 1 - k)) > 0) k += (int)r;
    said[k] = 0;
    if (k > 0 && said[k - 1] == '\n') said[k - 1] = 0;
    SAY("peer said: %s", said);
    close(c);
    close(l);
}

/// The listener's side of the same wait: a server that polls a non-blocking listener with `accept` and a sleep, for at most 3 s on its own
/// clock, for a client that is no child of the program (a `detach`ed `goconnect`, which connects 250 ms after the go). Until the client
/// connects the program holds a listener and nothing else that another program could answer through.
static void mode_pollaccept(const char *peer) {
    int port;
    int l = listener(&port);
    char ps[16];
    snprintf(ps, sizeof ps, "%d", port);
    int fl = fcntl(l, F_GETFL);
    if (fcntl(l, F_SETFL, fl | O_NONBLOCK) != 0) { RC("F_SETFL", -1); exit(1); }
    struct peer p = spawn_peer5(peer, "detach", "goconnect", ps, "hello", 0, 0);
    int st = 0;
    if (waitpid(p.pid, &st, 0) != p.pid || !WIFEXITED(st) || WEXITSTATUS(st) != 0) { SAY("the detaching process did not end cleanly"); exit(1); }
    go_now(&p);
    long t0 = now_ms();
    int c;
    for (;;) {
        c = accept(l, 0, 0);
        if (c >= 0 || errno != EAGAIN) break;
        if (now_ms() - t0 >= 3000) break;
        usleep(100000);
    }
    if (c < 0) {
        if (errno == EAGAIN) SAY("timeout"); else SAY("error errno=%s", en(errno));
        close(l);
        return;
    }
    SAY("connected");
    // The accepted end copies the listener's O_NONBLOCK: read the client's line with a blocking end.
    fl = fcntl(c, F_GETFL);
    fcntl(c, F_SETFL, fl & ~O_NONBLOCK);
    char line[64];
    readline(c, line, sizeof line);
    SAY("read: %s", line);
    RC("reply", write(c, "ack\n", 4));
    char said[128];
    int k = 0;
    ssize_t r;
    while (k < (int)sizeof said - 1 && (r = read(p.out, said + k, sizeof said - 1 - k)) > 0) k += (int)r;
    said[k] = 0;
    if (k > 0 && said[k - 1] == '\n') said[k - 1] = 0;
    SAY("peer said: %s", said);
    close(c);
    close(l);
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
    else if (!strcmp(m, "waitall4m")) mode_waitall4m(peer);
    else if (!strcmp(m, "waitallfrom")) mode_waitallfrom(peer);
    else if (!strcmp(m, "waitall8m")) mode_waitall8m(peer);
    else if (!strcmp(m, "waitallshort")) mode_waitallshort(peer);
    else if (!strcmp(m, "waitallthread")) mode_waitallthread(peer);
    else if (!strcmp(m, "waitalltimeo")) mode_waitalltimeo(peer);
    else if (!strcmp(m, "waitallsmall")) mode_waitallsmall(peer);
    else if (!strcmp(m, "waitallreset")) mode_waitallreset(peer);
    else if (!strcmp(m, "pollsleep")) mode_pollsleep(peer);
    else if (!strcmp(m, "pollaccept")) mode_pollaccept(peer);
    else if (!strcmp(m, "entrywake")) mode_entrywake(peer);
    else if (!strcmp(m, "writevbad")) mode_writevbad(peer, 1);
    else if (!strcmp(m, "writevbadroom")) mode_writevbad(peer, 0);
    else if (!strcmp(m, "exitparked")) mode_exitparked(peer);
    else if (!strcmp(m, "sigparked")) mode_sigparked(peer);
    else if (!strcmp(m, "sendmsgfull")) mode_sendmsgfull(peer);
    else if (!strcmp(m, "kqmio")) mode_kqmio(peer);
    else if (!strcmp(m, "kqclose")) mode_kqclose(peer);
    else if (!strcmp(m, "kqmixed")) mode_kqmixed(peer);
    else if (!strcmp(m, "kqmixed2")) mode_kqmixed2(peer);
    else if (!strcmp(m, "kqreuse")) mode_kqreuse(peer);
    else if (!strcmp(m, "kqoneshot")) mode_kqoneshot(peer);
    else if (!strcmp(m, "pollmixed")) mode_pollmixed(peer);
    else if (!strcmp(m, "pollchild")) mode_pollchild(peer);
    else if (!strcmp(m, "pollstdin")) mode_pollstdin(peer);
    else if (!strcmp(m, "selectfile")) mode_selectfile(peer);
    else if (!strcmp(m, "selectmixed")) mode_selectmixed(peer);
    else if (!strcmp(m, "selectbad")) mode_selectbad(peer);
    else { SAY("unknown mode %s", m); return 2; }
    return 0;
}
