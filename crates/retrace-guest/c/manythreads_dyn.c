// M64: 1100 threads created and joined one at a time (so thread ids pass 0x3ff), with a handled
// signal on thread 1050 and an uncontended os_unfair_lock on thread 1060.
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <os/lock.h>

static volatile sig_atomic_t handled;
static os_unfair_lock lk = OS_UNFAIR_LOCK_INIT;
static int locked_ok;

static void on_usr1(int s) { (void)s; handled++; }

static void *body(void *arg) {
    long i = (long)arg;
    if (i == 1050) pthread_kill(pthread_self(), SIGUSR1);
    if (i == 1060) {
        os_unfair_lock_lock(&lk);
        os_unfair_lock_assert_owner(&lk);
        os_unfair_lock_unlock(&lk);
        locked_ok = 1;
    }
    return 0;
}

int main(void) {
    signal(SIGUSR1, on_usr1);
    for (long i = 1; i <= 1100; i++) {
        pthread_t t;
        if (pthread_create(&t, 0, body, (void *)i)) return 1;
        pthread_join(t, 0);
    }
    printf("threads 1100 handled %d lock %s\n", (int)handled, locked_ok ? "ok" : "bad");
    return 0;
}
