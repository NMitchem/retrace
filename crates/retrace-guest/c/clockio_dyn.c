// M62 T1 fixture: a time-bounded I/O loop. Writes 4 KiB and fsyncs until 200 ms of mach_absolute_time
// have passed, then prints how many rounds it made. Under a synthetic clock that advances only per
// timebase read the loop runs millions of rounds; with each host call's duration added to the clock it
// runs about as many as natively. argv[1] is the scratch file's path; default $TMPDIR/clockio.<pid>.
#include <fcntl.h>
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    char path[1024];
    if (argc > 1) snprintf(path, sizeof path, "%s", argv[1]);
    else snprintf(path, sizeof path, "%s/clockio.%d", getenv("TMPDIR") ? getenv("TMPDIR") : "/tmp", (int)getpid());
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd < 0) { perror("open"); return 1; }
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    unsigned long long span = 200000000ULL * tb.denom / tb.numer;  // 200 ms in ticks
    static char buf[4096];
    unsigned long n = 0;
    unsigned long long start = mach_absolute_time();
    while (mach_absolute_time() - start < span) {
        if (write(fd, buf, sizeof buf) != (ssize_t)sizeof buf) { perror("write"); return 1; }
        fsync(fd);
        n++;
    }
    close(fd);
    unlink(path);
    printf("clockio n=%lu\n", n);
    return 0;
}
