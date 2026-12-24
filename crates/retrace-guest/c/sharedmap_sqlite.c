// Homebrew SQLite over mmap_size and WAL, the cases that gave "database disk image is malformed" or a stale sum in 0.5.1. Compiled by sharedmap_e2e where the library is
// installed. Usage (in an empty directory): sharedmap_sqlite <delete|wal|deletetwo|waltwo> <rows> [mm]
// or <child_true|child_insert|child_read|child_read2> <rows>: a WAL database held open while a child runs that leaves it alone, inserts a row, or only reads it (once or twice).
#include <sqlite3.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
static void q(sqlite3 *d, const char *sql, int show) {
  sqlite3_stmt *s; if (sqlite3_prepare_v2(d, sql, -1, &s, 0)) { printf("ERR %s;", sqlite3_errmsg(d)); return; }
  int r; while ((r = sqlite3_step(s)) == SQLITE_ROW) if (show) for (int i = 0; i < sqlite3_column_count(s); i++) printf("%s ", sqlite3_column_text(s, i));
  if (r != SQLITE_DONE) printf("ERR %s;", sqlite3_errmsg(d)); sqlite3_finalize(s);
}
static sqlite3 *db(void) { sqlite3 *d; if (sqlite3_open("t.db", &d)) exit(2); return d; }
// `two_p N big|five` and `two_q N`: two programs that write one database in WAL mode, neither the other's child (the test starts both). `p` sets the database up and says so
// with a file; each then inserts N rows and writes down how many inserts succeeded, and leaves without closing, so nothing is checkpointed. `big` first makes a WAL so
// large that its -shm passes 128 KiB; `five` leaves everything at its default, with four more databases open beside this one.
static void run(sqlite3 *d, const char *sql) { char *e = 0; if (sqlite3_exec(d, sql, 0, 0, &e)) { printf("ERR %s;", e); exit(2); } }
static int two(int p, int n, const char *form) {
    struct stat st;
    sqlite3 *d, *other;
    if (!p) while (stat("t.go", &st)) usleep(1000);
    d = db();
    sqlite3_busy_timeout(d, 60000);
    if (p && !strcmp(form, "five")) {
        for (int i = 0; i < 4; i++) {
            char o[32];
            snprintf(o, sizeof o, "o%d.db", i);
            if (sqlite3_open(o, &other)) exit(2);
            run(other, "pragma journal_mode=wal");
            run(other, "create table x(a)");
        }
        run(d, "pragma journal_mode=wal");
        run(d, "create table t(who text, n int)");
        fclose(fopen("t.go", "w"));
    } else if (p) {
        run(d, "pragma page_size=512");
        run(d, "pragma journal_mode=wal");
        run(d, "pragma synchronous=off");
        run(d, "pragma wal_autocheckpoint=0");
        run(d, "create table t(who text, n int)");
        run(d, "create table fill(b blob)");
        run(d, "begin; with recursive x(i) as (select 1 union all select i+1 from x where i<18000) insert into fill select randomblob(480) from x; commit");
        fclose(fopen("t.go", "w"));
    } else if (stat("o0.db", &st)) {
        run(d, "pragma synchronous=off");
        run(d, "pragma wal_autocheckpoint=0");
    }
    int f = open(p ? "t.p" : "t.q", O_RDWR | O_CREAT, 0644), k;
    char sql[100];
    for (int i = 0; i < n; i++) {
        snprintf(sql, sizeof sql, "insert into t values('%s',%d)", p ? "p" : "q", i);
        run(d, sql);
        k = i + 1;
        pwrite(f, &k, 4, 0);
        if (!p) usleep(300);
    }
    printf("done\n");
    fflush(stdout);
    _exit(0);
}

int main(int c, char **v) {
    if (!strncmp(v[1], "two_", 4)) return two(v[1][4] == 'p', atoi(v[2]), c > 3 ? v[3] : "");
  const char *m = v[1]; int rows = atoi(v[2]); int mm = c > 3;
  sqlite3 *a = db();
  // A rollback journal and mmap_size, the database larger than what is compared at every call, held open while a child inserts.
  if (!strcmp(m, "rollback_big")) {
    q(a, "pragma mmap_size=268435456", 0);
    q(a, "create table t(k integer primary key, v blob)", 0);
    q(a, "with recursive n(i) as (select 1 union all select i+1 from n where i<200) insert into t select i, zeroblob(3000) from n", 0);
    q(a, "select count(*) from t", 1); fflush(stdout);
    if (system("/opt/homebrew/opt/sqlite/bin/sqlite3 t.db 'insert into t values(201,1),(202,1),(203,1)'")) printf("ERR child;");
    q(a, "select count(*) from t", 1); q(a, "insert into t(v) values('parent')", 0);
    q(a, "select count(*) from t", 1); q(a, "pragma integrity_check", 1);
    printf("\n"); sqlite3_close(a); return 0;
  }
  if (!strncmp(m, "child", 5)) {
    q(a, "pragma journal_mode=wal", 1); q(a, "create table t(k integer primary key)", 0); q(a, "insert into t values(1),(2),(3)", 0);
    fflush(stdout);
    const char *child = !strcmp(m, "child_insert") ? "/opt/homebrew/opt/sqlite/bin/sqlite3 t.db 'insert into t values(4)'"
      : !strncmp(m, "child_read", 10) ? "/opt/homebrew/opt/sqlite/bin/sqlite3 t.db 'select count(*) from t' >/dev/null" : "true";
    for (int i = 0; i < (strcmp(m, "child_read2") ? 1 : 2); i++) { fflush(stdout); if (system(child)) printf("ERR child;"); }
    q(a, "select count(*) from t", 1); q(a, "pragma integrity_check", 1);
    printf("\n"); sqlite3_close(a); return 0;
  }
  q(a, strstr(m, "wal") ? "pragma journal_mode=wal" : "pragma journal_mode=delete", 1);
  if (mm) q(a, "pragma mmap_size=268435456", 1);
  if (strstr(m, "nockpt")) q(a, "pragma wal_autocheckpoint=0", 0);
  q(a, "create table t(k integer primary key, v blob)", 0);
  sqlite3 *b = strstr(m, "two") ? db() : 0;
  if (b && mm) q(b, "pragma mmap_size=268435456", 0);
  char sql[300]; snprintf(sql, sizeof sql, "with recursive n(i) as (select 1 union all select i+1 from n where i<%d) insert into t select i, randomblob(3000) from n", rows);
  q(a, sql, 0);
  if (b) q(b, "select count(*), sum(length(v)) from t", 1);
  q(a, "update t set v=zeroblob(10) where k%2=0", 0);
  if (b) q(b, "select sum(length(v)) from t", 1);
  q(a, "pragma wal_checkpoint(truncate)", 1);
  q(a, "update t set v=zeroblob(20) where k%3=0", 0);
  q(b ? b : a, "select count(*), sum(length(v)) from t", 1);
  q(b ? b : a, "pragma integrity_check", 1);
  printf("\n");
  if (!strstr(m, "noclose")) { if (b) sqlite3_close(b); sqlite3_close(a); }
  return 0;
}
