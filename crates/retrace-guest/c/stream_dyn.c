// M65 D9 fixture: bytes that cross a stream inside the program, or come from outside it. A writer thread builds a
// message in a heap buffer, a table lookup sets one byte, and a send moves it; the reader (main) receives it into its
// own buffer and prints `buf=<address>`, so a test can ask `last-write <buf+4> 1` and expect the send, then the store.
// The marked lines (COPY, STORE, SEND, SENDP for a pipe, and STOREB, STOREB2, SENDB in bigtcp) are the lines a test looks for; keep their text and move nothing between them.
// `alarm` ends a stalled run.
//
//   stream_dyn tcp                 a TCP connection inside the program: the writer connects and sends 16 bytes
//   stream_dyn pair                a socketpair: the writer sends 16 bytes
//   stream_dyn pipe                a pipe: the writer writes 16 bytes
//   stream_dyn outside <peer>      the program listens, starts <peer> (tcp_peer_dyn) to connect and send 16 bytes, reads them
//   stream_dyn relay               thread A sends 16 bytes on one connection, thread B receives them and sends the same
//                                  buffer on a second, and main reads them (SENDR is B's send)
//   stream_dyn bigtcp              the writer sends 300000 bytes in one blocking send, more than the connection holds, so
//                                  it parks and moves in pieces; the reader reads it all
#include <arpa/inet.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

#define BIG 300000

static int g_mode;      // 0 tcp, 1 pair, 2 pipe, 3 bigtcp, 4 relay
static int g_port;
static int g_port2;     // relay: the second connection's listener
static int g_l1;        // relay: the first connection's listener
static int g_wfd;       // the writer's descriptor for pair and pipe
// The reader's buffer is a global, so its bytes are still there (and nothing else reuses them) when the run ends.
static unsigned char g_buf[64];
static unsigned char g_relay[64];   // relay: the middle thread's buffer, received into and sent from

static unsigned char pick(int i) {
    static const unsigned char table[16] = { 0x41, 0x52, 0x63, 0x74, 0x85, 0x96, 0xa7, 0xb8, 0xc9, 0xda, 0xeb, 0xfc, 0x0d, 0x1e, 0x2f, 0x30 };
    return table[i & 15];
}

static void addr(struct sockaddr_in *a, int port) {
    memset(a, 0, sizeof *a);
    a->sin_len = sizeof *a;
    a->sin_family = AF_INET;
    a->sin_port = htons(port);
    inet_pton(AF_INET, "127.0.0.1", &a->sin_addr);
}

static void *writer(void *arg) {
    (void)arg;
    int fd = g_wfd;
    if (g_mode == 0 || g_mode == 3 || g_mode == 4) {
        struct sockaddr_in a;
        addr(&a, g_port);
        fd = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(fd, (struct sockaddr *)&a, sizeof a) != 0) { printf("connect failed\n"); exit(1); }
    }
    if (g_mode == 3) {
        unsigned char *big = malloc(BIG);
        memset(big, 'a', BIG);
        big[100000] = pick(3);   /* STOREB2 */
        big[280000] = pick(7);   /* STOREB */
        long n = send(fd, big, BIG, 0);   /* SENDB */
        printf("sent %ld\n", n);
        return 0;
    }
    unsigned char *msg = malloc(16);
    memcpy(msg, "HDR:", 4);   /* COPY */
    msg[4] = pick(7);   /* STORE */
    memset(msg + 5, 'x', 11);
    long n;
    if (g_mode == 2) n = write(fd, msg, 16);   /* SENDP */
    else n = send(fd, msg, 16, 0);   /* SEND */
    if (n != 16) printf("short send %ld\n", n);
    return 0;
}

static int listener(int *port) {
    int l = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a;
    addr(&a, 0);
    if (bind(l, (struct sockaddr *)&a, sizeof a) != 0 || listen(l, 4) != 0) { printf("listen failed\n"); exit(1); }
    socklen_t len = sizeof a;
    getsockname(l, (struct sockaddr *)&a, &len);
    *port = ntohs(a.sin_port);
    return l;
}

static void readn(int fd, unsigned char *buf, long want) {
    long got = 0;
    while (got < want) {
        long r = read(fd, buf + got, want - got);
        if (r <= 0) break;
        got += r;
    }
}

// relay: receives what the writer sent on connection 1 into its own buffer, then sends that same buffer, with no copy,
// on connection 2 to main.
static void *relay(void *arg) {
    (void)arg;
    int c = accept(g_l1, 0, 0);
    memset(g_relay, 0, sizeof g_relay);
    readn(c, g_relay, 16);
    struct sockaddr_in a;
    addr(&a, g_port2);
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (connect(fd, (struct sockaddr *)&a, sizeof a) != 0) { printf("relay connect failed\n"); exit(1); }
    long n = send(fd, g_relay, 16, 0);   /* SENDR */
    if (n != 16) printf("short relay send %ld\n", n);
    return 0;
}

int main(int argc, char **argv) {
    const char *m = argc > 1 ? argv[1] : "tcp";
    // A timer is a deadline, and would end `outside`'s wait for the other process at a wall; the peer ends itself.
    if (strcmp(m, "outside")) alarm(20);
    pthread_t t;
    int rfd = -1;
    if (!strcmp(m, "tcp")) g_mode = 0;
    else if (!strcmp(m, "pair")) g_mode = 1;
    else if (!strcmp(m, "pipe")) g_mode = 2;
    else if (!strcmp(m, "bigtcp")) g_mode = 3;
    else if (!strcmp(m, "relay")) g_mode = 4;
    else if (!strcmp(m, "outside") && argc > 2) {
        int port;
        int l = listener(&port);
        char p[16];
        snprintf(p, sizeof p, "%d", port);
        char *const av[] = { argv[2], "send", p, 0 };
        pid_t pid = 0;
        if (posix_spawn(&pid, av[0], 0, 0, av, environ) != 0) { printf("spawn failed\n"); return 1; }
        int c = accept(l, 0, 0);
        memset(g_buf, 0, sizeof g_buf);
        readn(c, g_buf, 16);
        printf("buf=%p\ngot %d\n", (void *)g_buf, g_buf[4]);
        fflush(stdout);
        int st = 0;
        waitpid(pid, &st, 0);
        close(c);
        close(l);
        return 0;
    } else { printf("usage: stream_dyn tcp|pair|pipe|bigtcp|outside <peer>\n"); return 64; }

    if (g_mode == 4) {
        pthread_t tb;
        g_l1 = listener(&g_port);
        int l2 = listener(&g_port2);
        pthread_create(&tb, 0, relay, 0);
        pthread_create(&t, 0, writer, 0);
        rfd = accept(l2, 0, 0);
        close(l2);
        memset(g_buf, 0, sizeof g_buf);
        readn(rfd, g_buf, 16);
        printf("buf=%p\ngot %d\n", (void *)g_buf, g_buf[4]);
        fflush(stdout);
        pthread_join(t, 0);
        pthread_join(tb, 0);
        return 0;
    }
    if (g_mode == 0 || g_mode == 3) {
        int l = listener(&g_port);
        pthread_create(&t, 0, writer, 0);
        rfd = accept(l, 0, 0);
        close(l);
    } else if (g_mode == 1) {
        int sv[2];
        socketpair(AF_UNIX, SOCK_STREAM, 0, sv);
        g_wfd = sv[0];
        rfd = sv[1];
        // The reader would block for another thread to write, which retrace does not model on a socket pair or pipe:
        // the writer finishes first.
        pthread_create(&t, 0, writer, 0);
        pthread_join(t, 0);
    } else {
        int pf[2];
        pipe(pf);
        g_wfd = pf[1];
        rfd = pf[0];
        pthread_create(&t, 0, writer, 0);
        pthread_join(t, 0);
    }
    if (g_mode == 3) {
        unsigned char *buf = malloc(BIG);
        memset(buf, 0, BIG);
        readn(rfd, buf, BIG);
        printf("buf=%p\ngot %d\n", (void *)buf, buf[280000]);
    } else {
        memset(g_buf, 0, sizeof g_buf);
        readn(rfd, g_buf, 16);
        printf("buf=%p\ngot %d\n", (void *)g_buf, g_buf[4]);
    }
    fflush(stdout);
    if (g_mode == 0 || g_mode == 3) pthread_join(t, 0);
    return 0;
}
