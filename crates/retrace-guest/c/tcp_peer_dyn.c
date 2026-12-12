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
//   tcp_peer_dyn send <port>      connect to 127.0.0.1:<port>, send the 16 bytes "0123456789abcdef", exit 0 (stream_dyn's `outside` mode)
//   tcp_peer_dyn slowsend <port>  connect to 127.0.0.1:<port>, read the go, sleep 1.5 s, send "late\n", exit 0 (tcp_dyn's `childread*` modes)
//   tcp_peer_dyn slowdrain <port> connect to 127.0.0.1:<port>, read the go, sleep 1.5 s, read until the other end closes, exit 0 (tcp_dyn's `childwriterun`)
//   tcp_peer_dyn twosend <port>   connect to 127.0.0.1:<port>, send "lat", read the go, sleep 1.5 s, send "e\n", exit 0 (tcp_dyn's `childwaitall`)
//   tcp_peer_dyn holdconnect <port>  read the go, sleep 0.5 s, connect to 127.0.0.1:<port>, read until the other end closes, exit 0
//                                 (tcp_dyn's `childacceptread*`)
//   tcp_peer_dyn serve            listen on 127.0.0.1:0, print the port and a newline, accept one, echo one line, exit 0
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

int main(int argc, char **argv) {
    alarm(30);
    if (argc >= 3 && !strcmp(argv[1], "connect")) {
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
