// M65 fixture: the peer program of `tcp_dyn`'s child modes, a process outside the program under test. It prints
// nothing unless it fails (`serve` prints its port and `rstconnect` prints `done`, each on a pipe the program reads), so a parent's
// stdout is the same however the two interleave; its exit code is the result.
// `alarm` ends it, so a stalled parent never leaves it behind.
//
// The timed modes (`slowsend`, `slowdrain`, `twosend`, `holdconnect`) count their delay from the program's go: one byte on stdin, which the
// program writes on a pipe at the call under test (see tcp_dyn.c). A delay counted from the peer's own start would make what a row
// shows depend on how long the program took to reach the call (a loaded machine reached it after the peer had already answered).
// Stdin at EOF means the program is gone, and the peer ends (exit 4) without sending.
//
//   tcp_peer_dyn connect <port>   connect to 127.0.0.1:<port>, send "hello\n", read the reply line, exit 0 if it is "hi\n"
//   tcp_peer_dyn lateconnect <port>  read the go, sleep 1.5 s, then as `connect`: the program's accept is waiting by then (tcp_dyn's
//                                 `child` and `childtimer`)
//   tcp_peer_dyn send <port>      connect to 127.0.0.1:<port>, send the 16 bytes "0123456789abcdef", exit 0 (stream_dyn's `outside` mode)
//   tcp_peer_dyn slowsend <port>  connect to 127.0.0.1:<port>, read the go, sleep 1.5 s, send "late\n", exit 0 (tcp_dyn's `childread*` modes)
//   tcp_peer_dyn slowdrain <port> connect to 127.0.0.1:<port>, read the go, sleep 1.5 s, read until the other end closes, exit 0 (tcp_dyn's `childwriterun`)
//   tcp_peer_dyn twosend <port>   connect to 127.0.0.1:<port>, send "lat", read the go, sleep 1.5 s, send "e\n", exit 0 (tcp_dyn's `childwaitall`)
//   tcp_peer_dyn holdconnect <port>  read the go, sleep 0.5 s, connect to 127.0.0.1:<port>, read until the other end closes, exit 0
//                                 (tcp_dyn's `childacceptread*`)
//   tcp_peer_dyn serve            listen on 127.0.0.1:0, print the port and a newline, accept one, echo one line, exit 0
//   M66: the modes below start their action only after the program's go (one byte on stdin), and print on a pipe the program reads, so that
//   what a row shows never depends on how the two programs interleave. `goconnect`, `goexchange`, `goclose` and `goserve` act 250 ms after
//   each go, so that a program that blocks right after sending it is already waiting when the peer answers (a row that counts the
//   program's wakes sends one go per step it counts, so the count is fixed by construction):
//   tcp_peer_dyn goconnect <port> <line>  read the go, connect to 127.0.0.1:<port>, send "<line>\n", read one line and print it, exit 0
//   tcp_peer_dyn goexchange <port> <line>  read the go, connect to 127.0.0.1:<port>, read a second go, send "<line>\n", read one line and
//                                 print it, exit 0 (the connect and the line are two steps the program can wait on one at a time)
//   tcp_peer_dyn goserve          listen on 127.0.0.1:0, print the port and a newline, accept one, read the go, send "hello\n", read one line, exit 0
//   tcp_peer_dyn godrain <port> <n>  connect to 127.0.0.1:<port>, read the go, read up to <n> bytes (until the other end closes), print
//                                 "drained <count> bytes sum <sum>", exit 0
//   tcp_peer_dyn gosend <port> <n> <tail>  connect to 127.0.0.1:<port>, read the go, send <n> bytes (byte i is (i * 31 + 7) & 255) 250 ms
//                                 after it, then <tail>: "close" closes at once, "hold" reads until the program closes, "reset" waits 300 ms and
//                                 resets the connection (SO_LINGER 0); print "sent <n> bytes", exit 0
//   tcp_peer_dyn detach <mode> <args>...  start `<mode> <args>...` as a grandchild of the caller and exit 0 at once (the stdin and stdout pipes
//                                 go to the grandchild): a peer the caller started and that is not its child
//   tcp_peer_dyn goclose <port>   read the go, connect to 127.0.0.1:<port>, read a second go, close, exit 0
//   tcp_peer_dyn goheld <port> <line>  read the go, connect to 127.0.0.1:<port>, send "<line>\n", print "connected" (so the program knows the
//                                 connection is queued on its listener), then read until the program closes it, exit 0
//   tcp_peer_dyn rstconnect <port> connect to 127.0.0.1:<port> and close at once with SO_LINGER 0, which resets the connection; wait 300 ms
//                                 for the reset to reach the listener's side, print "done\n", exit 0 (tcp_dyn's `rstqueued` and `rstheld`)
#include <arpa/inet.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static int readline(int fd, char *buf, int cap) {
    int n = 0;
    while (n < cap - 1) {
        char c;
        if (read(fd, &c, 1) != 1) break;
        buf[n++] = c;
        if (c == '\n') break;
    }
    buf[n] = 0;
    return n;
}

/// The program's go: one byte on stdin. False when stdin is at EOF, that is, the program that should have sent it is gone.
static int await_go(void) {
    char c;
    return read(0, &c, 1) == 1;
}

/// What a go-timed mode waits after the go before it acts (see the header).
static void go_delay(void) {
    struct timespec t = { 0, 250000000L };
    nanosleep(&t, 0);
}

int main(int argc, char **argv) {
    // M66: `detach <mode> <args>...` runs `<mode> <args>...` as a grandchild of whoever started it and exits at once, so the starter can reap
    // its child and be left with a peer that is no child of its own (charpente's node is one: a program started it, not the program under test).
    // The grandchild keeps this process's stdin and stdout, so the go and the lines go through the same pipes.
    if (argc >= 3 && !strcmp(argv[1], "detach")) {
        pid_t k = fork();
        if (k < 0) return 7;
        if (k == 0) { argv[1] = argv[0]; execv(argv[0], argv + 1); _exit(8); }
        return 0;
    }
    alarm(30);
    int late = argc >= 3 && !strcmp(argv[1], "lateconnect");
    if (late || (argc >= 3 && !strcmp(argv[1], "connect"))) {
        if (late) {
            if (!await_go()) return 4;
            struct timespec t = { 1, 500000000L };
            nanosleep(&t, 0);
        }
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (write(s, "hello\n", 6) != 6) return 3;
        char buf[64];
        readline(s, buf, sizeof buf);
        return strcmp(buf, "hi\n") ? 4 : 0;
    }
    if (argc >= 3 && !strcmp(argv[1], "send")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        return write(s, "0123456789abcdef", 16) == 16 ? 0 : 3;
    }
    if (argc >= 3 && !strcmp(argv[1], "slowsend")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 4;
        struct timespec t = { 1, 500000000L };
        nanosleep(&t, 0);
        return write(s, "late\n", 5) == 5 ? 0 : 3;
    }
    if (argc >= 3 && !strcmp(argv[1], "slowdrain")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 4;
        struct timespec t = { 1, 500000000L };
        nanosleep(&t, 0);
        char buf[65536];
        while (read(s, buf, sizeof buf) > 0) {}
        return 0;
    }
    if (argc >= 3 && !strcmp(argv[1], "twosend")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (write(s, "lat", 3) != 3) return 3;
        if (!await_go()) return 4;
        struct timespec t = { 1, 500000000L };
        nanosleep(&t, 0);
        return write(s, "e\n", 2) == 2 ? 0 : 3;
    }
    if (argc >= 3 && !strcmp(argv[1], "holdconnect")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        if (!await_go()) return 4;
        struct timespec t = { 0, 500000000L };
        nanosleep(&t, 0);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        char c;
        while (read(s, &c, 1) > 0) {}
        return 0;
    }
    if (argc >= 3 && !strcmp(argv[1], "rstconnect")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        struct linger lg = { 1, 0 };
        if (setsockopt(s, SOL_SOCKET, SO_LINGER, &lg, sizeof lg) != 0) return 3;
        close(s);
        struct timespec t = { 0, 300000000L };
        nanosleep(&t, 0);
        printf("done\n");
        fflush(stdout);
        return 0;
    }
    if (argc >= 4 && !strcmp(argv[1], "goconnect")) {
        if (!await_go()) return 4;
        go_delay();
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        char out[256];
        int n = snprintf(out, sizeof out, "%s\n", argv[3]);
        if (write(s, out, n) != n) return 3;
        char buf[256];
        if (readline(s, buf, sizeof buf) == 0) return 5;
        fputs(buf, stdout);
        fflush(stdout);
        return 0;
    }
    if (argc >= 4 && !strcmp(argv[1], "goexchange")) {
        if (!await_go()) return 4;
        go_delay();
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 6;
        go_delay();
        char out[256];
        int n = snprintf(out, sizeof out, "%s\n", argv[3]);
        if (write(s, out, n) != n) return 3; /* GOEXCHANGE SEND */
        char buf[256];
        if (readline(s, buf, sizeof buf) == 0) return 5;
        fputs(buf, stdout);
        fflush(stdout);
        return 0;
    }
    if (argc >= 4 && !strcmp(argv[1], "godrain")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        long want = atol(argv[3]);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 4;
        static unsigned char buf[65536];
        long count = 0;
        unsigned long sum = 0;
        while (count < want) {
            long n = read(s, buf, sizeof buf < (unsigned long)(want - count) ? sizeof buf : (unsigned long)(want - count));
            if (n <= 0) break;
            for (long i = 0; i < n; i++) sum += buf[i];
            count += n;
        }
        printf("drained %ld bytes sum %lu\n", count, sum);
        fflush(stdout);
        return 0;
    }
    if (argc >= 5 && !strcmp(argv[1], "gosend")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        long want = atol(argv[3]);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 4;
        go_delay();
        static unsigned char buf[65536];
        long sent = 0;
        while (sent < want) {
            long chunk = sizeof buf < (unsigned long)(want - sent) ? (long)sizeof buf : want - sent;
            for (long i = 0; i < chunk; i++) buf[i] = (unsigned char)((sent + i) * 31 + 7);
            long n = write(s, buf, chunk);
            if (n <= 0) return 3;
            // A short write is the rest of this chunk, sent from where it ended.
            long done = n;
            while (done < chunk) {
                n = write(s, buf + done, chunk - done);
                if (n <= 0) return 3;
                done += n;
            }
            sent += chunk;
        }
        printf("sent %ld bytes\n", sent);
        fflush(stdout);
        if (!strcmp(argv[4], "hold")) {
            char sink[64];
            while (read(s, sink, sizeof sink) > 0) {}
        } else if (!strcmp(argv[4], "reset")) {
            struct timespec t = { 0, 300000000L };
            nanosleep(&t, 0);
            struct linger lg = { 1, 0 };
            setsockopt(s, SOL_SOCKET, SO_LINGER, &lg, sizeof lg);
        }
        return 0;
    }
    if (argc >= 4 && !strcmp(argv[1], "goheld")) {
        if (!await_go()) return 4;
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        char out[256];
        int n = snprintf(out, sizeof out, "%s\n", argv[3]);
        if (write(s, out, n) != n) return 3;
        printf("connected\n");
        fflush(stdout);
        char buf[64];
        while (read(s, buf, sizeof buf) > 0) {}
        return 0;
    }
    if (argc >= 3 && !strcmp(argv[1], "goclose")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        a.sin_port = htons(atoi(argv[2]));
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int s;
        if (!await_go()) return 4;
        go_delay();
        s = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        if (!await_go()) return 6;
        go_delay();
        close(s);
        return 0;
    }
    if (argc >= 2 && !strcmp(argv[1], "goserve")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int l = socket(AF_INET, SOCK_STREAM, 0);
        if (bind(l, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        socklen_t len = sizeof a;
        getsockname(l, (struct sockaddr *)&a, &len);
        if (listen(l, 4) != 0) return 3;
        printf("%d\n", ntohs(a.sin_port));
        fflush(stdout);
        int c = accept(l, 0, 0);
        if (c < 0) return 4;
        if (!await_go()) return 6;
        go_delay();
        if (write(c, "hello\n", 6) != 6) return 5;
        char buf[64];
        readline(c, buf, sizeof buf);
        return 0;
    }
    if (argc >= 2 && !strcmp(argv[1], "serve")) {
        struct sockaddr_in a;
        memset(&a, 0, sizeof a);
        a.sin_len = sizeof a;
        a.sin_family = AF_INET;
        inet_pton(AF_INET, "127.0.0.1", &a.sin_addr);
        int l = socket(AF_INET, SOCK_STREAM, 0);
        if (bind(l, (struct sockaddr *)&a, sizeof a) != 0) return 2;
        socklen_t len = sizeof a;
        getsockname(l, (struct sockaddr *)&a, &len);
        if (listen(l, 4) != 0) return 3;
        printf("%d\n", ntohs(a.sin_port));
        fflush(stdout);
        int c = accept(l, 0, 0);
        if (c < 0) return 4;
        char buf[64];
        int n = readline(c, buf, sizeof buf);
        if (write(c, buf, n) != n) return 5;
        return 0;
    }
    return 64;
}
