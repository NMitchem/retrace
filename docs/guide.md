# Guide

This guide runs retrace on 2 small Rust crates, each with 1 failing test. You'll record them, find the line that
wrote each bad value, then ask the same questions in lldb. Every command is listed at the end. The crates and
`crashy.c` are installed with retrace, under `$(brew --prefix)/share/retrace/examples`.

## Contents

- [The loop: record, summarise, find the writer](#the-loop)
- [Recording every test as it runs](#recording-every-test-as-it-runs)
- [Reading what `explain` says](#reading-what-explain-says)
- [Debugging the same way in lldb](#debugging-the-same-way-in-lldb)
- [Commands and exit codes](#commands-and-exit-codes)
- [Telling your agent about retrace](#telling-your-agent-about-retrace)


## The loop

The example is `ledger`, a small Rust crate that Homebrew installs beside retrace. One of its tests
deposits 500, settles 400 and expects 100 to be left. It gets 99. Copy the crate somewhere writable:

```sh
cp -R "$(brew --prefix)/share/retrace/examples/ledger" . && cd ledger
```

### Record

```sh
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace record" RETRACE_DIR="$PWD/target/retrace" cargo test --no-fail-fast
```

The runner variable makes cargo start each test binary under `retrace record`. `RETRACE_DIR` is where
the recordings go. It's absolute so that in a workspace, where cargo runs each member's tests in that
member's directory, every member records into the root's `target/`. `--no-fail-fast` keeps cargo going
after the first failing test binary, so every binary is recorded. Set these in the environment, not in
`.cargo/config.toml`, where the runner would also apply to `cargo run`. The output, abridged
(`/Users/you/ledger` stands for your copy, here and below):

```
     Running unittests src/lib.rs (target/debug/deps/ledger-844be10fb1d57b0c)

running 3 tests
test tests::deposits_add_up ... ok
test tests::settling_four_hundred_leaves_the_rest ... FAILED
test tests::small_settlement_is_exact ... ok
...
thread 'tests::settling_four_hundred_leaves_the_rest' (1048578) panicked at src/lib.rs:63:9:
assertion `left == right` failed
  left: 99
 right: 100
...
retrace: saved the recording to /Users/you/ledger/target/retrace/ledger-844be10fb1d57b0c.retrace
error: test failed, to rerun pass `--lib`
     Running tests/flow.rs (target/debug/deps/flow-b3e1a684154f3fc3)
...
retrace: saved the recording to /Users/you/ledger/target/retrace/flow-b3e1a684154f3fc3.retrace
...
error: 1 target failed:
    `--lib`
```

Each test binary gets its own recording, named after the binary, hash included. The failing test's
recording is the one saved under its `Running` line. cargo exits as it would without retrace, 101 here.
Doctests are recorded too, all as `rust_out.retrace`, each overwriting the last, with no saved line. A
test filter (`cargo test <name>`) still records every test binary.

A program records the same way: `retrace record ./prog arg1 arg2` writes `prog.retrace` (into
`$RETRACE_DIR` when that's set), and the program's output and exit status are its own.

Your hashes, addresses and positions may differ from the ones shown here, so use the ones your own
run prints: two recordings of the same test can put the failure at different positions. One recording
answers the same question the same way every time.

### What happened?

```sh
retrace debug target/retrace/ledger-844be10fb1d57b0c.retrace
```

On its own, `retrace debug <trace>` summarises the recording: how the program ended, each Rust panic
with its position, thread and backtrace, the operands of a failing `assert_eq!`, and the last lines of
the program's output (abridged):

```
> summary
program: /Users/you/ledger/target/debug/deps/ledger-844be10fb1d57b0c
ended: exited with 101
panic on thread 2 at (462, 12447)
  #0 0x100077ba8 in __rustc::rust_panic+0x0
  ...
  #8 0x100001198 in ledger::tests::settling_four_hundred_leaves_the_rest+0x14c at /Users/you/ledger/src/lib.rs:63
  #9 0x100001e5c in ledger::tests::settling_four_hundred_leaves_the_rest::{{closure}}+0x18 at /Users/you/ledger/src/lib.rs:56
  ...
  assert_eq! left operand at 0x304125c0, right at 0x10007e3a0
stdout (last 20 lines):
  ...
  thread 'tests::settling_four_hundred_leaves_the_rest' (1048578) panicked at src/lib.rs:63:9:
  assertion `left == right` failed
    left: 99
   right: 100
  ...
threads:
  * thread 0: Runnable
    thread 1: Exited(0)
    thread 2: Exited(0)
    thread 3: Exited(0)
```

Frame #8 is the failing assertion, `src/lib.rs` line 63. File paths are absolute, so an agent can open
them as printed. `(462, 12447)` is the panic's position in the recording: event 462, then 12447
instructions into it. The line under the backtrace gives the addresses of the `assert_eq!`'s two
sides. `left` is `l.balance`, the value that came out wrong. libtest prints a failing test's message
on stdout, so it shows up in the stdout tail.

`thread 2` is retrace's own index: 0 is the program's main thread, then threads in the order they were
created. It isn't the `(1048578)` in libtest's message, which is Rust's `ThreadId`, and lldb's
`thread #N` numbers threads its own way.

### Who wrote it?

Go to the panic and ask for the last write to `l.balance`. It's an `i64`, so the length is 8:

```sh
retrace debug target/retrace/ledger-844be10fb1d57b0c.retrace --script 'goto 462 12447; last-write 0x304125c0 8'
```

`--script` runs debugger commands in order, separated by `;`. `last-write` runs backwards from the
cursor to the last instruction that wrote that memory, and prints it with the backtrace at that point
(abridged):

```
> goto 462 12447
at (462, 12447) pc=0x100077ba8 thread=2  in __rustc::rust_panic
> last-write 0x304125c0 8
last write to 0x304125c0 (8 bytes): store at 0x100001ab4 in ledger::fees::charge+0x78 at /Users/you/ledger/src/fees.rs:14 on thread 2, (462, 2575)
#0 0x100001ab4 in ledger::fees::charge+0x78 at /Users/you/ledger/src/fees.rs:14
#1 0x100000d0c in ledger::Ledger::settle+0x1c at /Users/you/ledger/src/lib.rs:25
#2 0x100001088 in ledger::tests::settling_four_hundred_leaves_the_rest+0x3c at /Users/you/ledger/src/lib.rs:59
#3 0x100001e5c in ledger::tests::settling_four_hundred_leaves_the_rest::{{closure}}+0x18 at /Users/you/ledger/src/lib.rs:56
...
```

The store is in `fees::charge`, `src/fees.rs` line 14, on thread 2, the thread the test ran on. It was
called from the test's `settle(400)` on line 59. `fee_for` charges a fee of 1 unless
`amount < FREE_LIMIT`, so a settlement of exactly 400 pays one, while the comment on `FREE_LIMIT` says
settlements up to and including 400 are free. The fix is `amount <= FREE_LIMIT`.

`last-write` leaves the cursor on the write it found, so a second `last-write 0x304125c0 8` in the same
script finds the write before that one, the `deposit(500)`. When the kernel wrote the memory (a `read`
into a buffer, say), `last-write` names the system call instead of a store.

### A byte that came across a connection

A failure at the edge usually shows on one side and is caused on the other: a client asserts on bytes a server
sent. When the bytes a `read`, `recv` or `readv` wrote came from a pipe, a socket pair or a TCP connection whose
other end is inside the program, `last-write` doesn't stop at the read. It names the send that wrote the byte and
carries on from the bytes in the sender's buffer, to the store that filled them:

```
> last-write 0x100008008 1
last write to 0x100008008: syscall read (3) on thread 0, (435, 0)
received from sendto (133) on thread 1, (430, 0): sent from 0x61504 at /Users/you/stream.c:72
last write to 0x61504 (1 bytes): store at 0x100000d90 in _writer+0x188 at /Users/you/stream.c:68 on thread 1, (429, 1103)
#0 0x100000d90 in _writer+0x188 at /Users/you/stream.c:68
```

The second line is the send, with the line of the sender's call, and the third is the sender's own last write,
found as `last-write` finds any: here the line that put the byte in the buffer. `sent.position` is the position
after the send call, and `goto` it shows the sender's thread just after the call returned, with the sender's line
in `bt`. A send larger than the connection holds moves in pieces and waits for the reader between them. A byte
in one of the earlier pieces reports the position of the wait: `goto` there shows the sender blocked in the send
(`threads` lists it as `Blocked(SockSend ...)`) and another thread running, and `bt <thread>` still names the
sender's line. If the bytes asked for came from more than one send, the first
byte is the one followed, and the output says so. A byte that came from another program stops at the read and
names the connection, the byte's offset in what that program sent, and that program's recording:
`it came from another program over 127.0.0.1:5000 <-> 127.0.0.1:50321, byte 4 of what it sent; its recording is
/tmp/t.bin.child-4172.retrace`. The recording is looked for among the run's own: the root's (`X.retrace`) and
every child's beside it (`X.child-<pid>.retrace`, a child's children included), so a program that talks to one of
its siblings finds the sibling's. A recording is named only if it holds the other end of the connection and sent that
byte on it. The line ends `; that program was not recorded` when no recording of the run does (the program ran
without `--children`, its recording is not beside this one, or its recording does not hold that byte), and
`; more than one recording holds that connection: <path>, <path>` when a port was reused within the run and two
recordings carried the byte; retrace names them all and picks none. Record with `retrace record --children` so that
a program yours starts, if it is one of its own binaries, is recorded beside it. A pipe a child holds has no
connection, so it says `it came from outside the program (fd 5)`. A byte retrace has no send for, such as a
file's, is named by its system call, as before.

With `--json` the object's `kind` is `received`. Its `syscall` is still the read, and `position` is the
read's. `sent` holds the send: `syscall` (`number`, `name`), `thread`, `position`, `function`, `file`, `line`
and `source_address`, and `whole` is `false` if only the first byte was followed. `sender_last_write` is the
whole object an ordinary `last-write` makes for the sender's buffer, `kind` and `frames` included. A byte from
another program keeps `kind` `syscall` and gains `received`: `outside` (true), `fd`, `conn` (`local` and `peer`,
as `127.0.0.1:5000` or `[::1]:5000`; null for a pipe a child holds), `offset` and `recording`, the path of the
one recording that holds the other end and sent the byte, or null when there is none or more than one. With more than one,
`candidates` lists their paths. `explain` prints the same sentence under the read it names. Each address is the one the program that read the byte
saw: a server that listens on an IPv6 socket and accepts an IPv4 client sees `[::ffff:127.0.0.1]:5000`, where the
client's recording names the same connection `127.0.0.1:5000`, and the two are still found to be one connection.

`explain` crosses the connection as one more step. The `retrace:` lines name the read, then `received from
sendto (133) on thread 1`, then the sender's lines: the store that copied the bytes into the send buffer, and
where the value was made if it was copied on from somewhere. If the other end is in a program that was recorded, `explain` goes on inside that program's recording
([Reading what `explain` says](#reading-what-explain-says)). In `--json` the crossings are `origin.via`, one entry for each connection, and `origin.last_write` is the
last writer found beyond them; its `whole` is `false` if it wrote only some of the bits that were followed.

The length is the size of the left side's type, which the assert line or the field's declaration
gives: 1 for `u8`, `i8` or `bool`, 2 for `u16` or `i16`, 4 for `u32`, `i32`, `f32` or `char`, and 8 for
`u64`, `i64`, `usize`, `isize`, `f64`, a reference or a pointer. retrace refuses a length other than 1,
2, 4 or 8 (`watch len must be 1, 2, 4, or 8`), and an address that isn't a multiple of the length
(`watch address 0x… must be 4-byte aligned`), with exit 5. A length larger than the value also watches
the bytes beside it, so it can report a write to a neighbour. A larger value, such as a `u128` or a
struct, can't be watched whole: print the address of one of its fields with `{:p}` and watch that.

If the program crashes instead of panicking, the summary's `ended:` line names the signal and the
fault address, and the next lines say where it stopped: the thread, the position and the backtrace.
`summary` leaves the cursor at the end of the recording, which for a crash is the faulting
instruction, so a `last-write` after it in the same script starts from there.

### A recording that stopped or was killed

A recording has no ending when the program stopped at a wall, when its process or retrace was killed, or when the
program that started the process killed it, or ended while it was still running. `retrace debug`, `retrace gdbserver`
and `retrace lldb` open it like any other and run it to its last record. In `summary`, the `ended:` line then has one of
these forms, in place of `exited with <code>` and `killed by <signal>`:

```
ended: killed by the program that started it (t.bin.child-60062.retrace at landmark 433)
ended: stopped at a wall: <the wall>
ended: it stops without an ending: its process was killed, or its recorder stopped
ended: it stops without an ending: the program that started it (orders.4242.retrace) ended without killing it or collecting its exit
```

The first is a child its program killed: under `record --children` the child's recording is kept beside the parent's,
and the parent's summary lists the child in nearly the same words (the last two without their leading `it`). The second
is a program that stopped at a wall `retrace replay` meets itself too (the deadlock wall, for one), with the line
`retrace record` printed. The third is a recorder that stopped of its own bug, or at a wall only `retrace record` meets
(`chroot`, for one), which can't be told from a process killed from outside. The fourth is such a recording of a child
whose parent's program ended without killing it or collecting its exit, as when a failing test never stops its server:
`retrace test` ends the server and keeps its recording up to there. With `--json` the summary has an `ended` object in
place of `ending`: `{"kind": "killed", "parent": …, "at": …, "landmark": …}`, `{"kind": "wall", "line": …}` or
`{"kind": "stopped", "landmark": …}`, the last with a `parent` in the fourth case.

A position past the last record is not an error. `continue`, a step into it and a `goto` beyond it stop at the last
record and print `the recording ends here: <how>`, with the same words as `ended:`, and under lldb the stop reason is
the same line. Going backward from there works as in any recording. A recording with no ending has no final memory
to compare, so `replay` checks only the events it meets. What a killed process's recording can lack is the call it
was in when it died and, in a narrow window, a send that the other program had already read
([Incomplete recordings](walls.md#incomplete-recordings)).

### The same answers as JSON

Add `--json` and each command prints one JSON object on one line. The text is still there, in the
`output` array, and the answer is also in fields:

```sh
retrace debug target/retrace/ledger-844be10fb1d57b0c.retrace --json
retrace debug target/retrace/ledger-844be10fb1d57b0c.retrace --json --script 'goto 462 12447; last-write 0x304125c0 8'
```

From the summary's object and from `last-write`'s (excerpts):

```json
"panics":[{"position":[462,12447],"thread":2,"frames":[…],"assert":{"left":"0x304125c0","right":"0x10007e3a0"}}]
"position":[462,2575],"thread":2,"pc":"0x100001ab4","function":"ledger::fees::charge","offset":120,"file":"/Users/you/ledger/src/fees.rs","line":14,"found":true,"kind":"store","value_before":"f401000000000000","value_after":"6300000000000000"
```

`function` is the readable name alone, and `offset` is how far into it the instruction is (the text's
`+0x78`). In an optimised build, where a function of your program was inlined into another, `function`, `file`
and `line` are the inlined one's, `inlined_into` names the function that holds the instruction, `offset` is null,
and the text has no `+0x…`. `bt` gives one frame for that instruction, not one for each function. `kind` is `store` for an instruction, `syscall` for a kernel write, `another_program` for bytes of a shared file mapping that another process changed (`syscall` then names the call after which the program saw them, which did not write them), and `received` for a read of bytes
that came across a connection inside the program (below). Bytes from another program over a connection keep `syscall`, with
`received` beside it. `value_before` and
`value_after` are the watched bytes in memory order, in hex. Apple Silicon is little-endian, so
`f401000000000000` is 500 and `6300000000000000` is 99. A command that fails prints
`{"command":…,"ok":false,"error":"…"}` and retrace exits 5.

Where one instruction of an optimised build wrote the watched bytes and others beside them, the line may be a
neighbour's. The answer then has `line_shared: true` and `store`, the `address` and `size` of everything that
instruction wrote.

### Which thread?

`inventory`, the second example Homebrew installs, receives a delivery on a worker thread. Its test
expects 32 items on the shelf and gets 28. From the directory that holds your `ledger` copy, copy it,
record it with the same recipe, and read its summary:

```sh
cp -R "$(brew --prefix)/share/retrace/examples/inventory" . && cd inventory
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace record" RETRACE_DIR="$PWD/target/retrace" cargo test --no-fail-fast
retrace debug target/retrace/inventory-b1201d35949b6a76.retrace
```

The summary puts the panic on thread 1 at `(493, 10749)`, with the left operand at `0x302065c4`. The
count is a `u32`, so ask about 4 bytes:

```sh
retrace debug target/retrace/inventory-b1201d35949b6a76.retrace --script 'goto 493 10749; last-write 0x302065c4 4'
```

```
> goto 493 10749
at (493, 10749) pc=0x10007c72c thread=1  in __rustc::rust_panic
> last-write 0x302065c4 4
last write to 0x302065c4 (4 bytes): store at 0x10000534c in inventory::restock::add+0x9c at /Users/you/inventory/src/restock.rs:6 on thread 4, (488, 1797)
#0 0x10000534c in inventory::restock::add+0x9c at /Users/you/inventory/src/restock.rs:6
#1 0x100000944 in inventory::Shelf::receive::{{closure}}::{{closure}}+0x24 at /Users/you/inventory/src/lib.rs:20
...
```

The test failed on thread 1, but thread 4 wrote the count. That's the thread `Shelf::receive`
spawns: frame #1 is its closure, at `lib.rs` line 20, and the store is in `restock::add`,
`src/restock.rs` line 6. There `CASE` is 10, while its comment says a case holds 12.

### A value no assertion names

`assert_eq!` hands the summary the addresses of its two sides. For any other value, print its address
from the test with `{:p}` and record again. The address it prints is the address in that recording:

```rust
eprintln!("balance at {:p}", &l.balance);
```

libtest shows a failing test's output with its failure. The example crate has this line behind an
environment variable: recorded with `LEDGER_SHOW_ADDR=1` set, its failure output starts with
`balance at 0x304125c0`, and `last-write 0x304125c0 8` from the panic finds the same store in
`fees::charge`. Without a position to `goto`, `break rust_panic; continue` stops at the first panic.

## Recording every test as it runs

`retrace record` as cargo's runner keeps a recording of every test binary, passing or not. `retrace test` keeps
only the ones that matter:

```sh
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace test" cargo test
```

A passing test binary leaves nothing. A failing one keeps its recording and prints `retrace:` lines under its
failure: the panic, the program's own frame with its file and line, and for an `assert_eq!` on a primitive value
the last write to the left operand, with its function, file and line, thread, the value after the write and its
callers. An `ask:` line gives the command to go further, and names the recording. Explaining has 60 s by the clock,
not counting time the Mac sleeps (`RETRACE_EXPLAIN_SECS`): past 5 s one line says retrace is still looking, and at
the limit the lines it has are printed with `no explanation within 60 s`. Where that was a run of several tests,
the line names a failing one to run by itself. Started by hand, `retrace debug <trace> --script explain` has no
time limit. A failing test that compares a number or a string and doesn't calculate for long usually takes a few
seconds to explain; [a long computation takes longer](limits.md#where-it-stops). If the left operand is a getter's
result or was moved, explain follows it to the field or the copy's source and names the store that wrote that. If
the operand is a string (a response body asserted as a `&str` or `String`), explain follows its first byte that
differs from the other side, and names that byte's index in a `left is a string` line. If it is a struct, a tuple,
an enum or a `Vec`, explain names the first place where the two sides differ (`it differs from right at
left.rows[2].at: 67, where right has 72`; `place` in the operand's JSON) and follows that. If one side is longer, it
follows the length, and if one is `None` or another variant, what made it that. The copies the program's own
code made along the way are listed as `copied by`, in the order the chase met them, with the connections it
crossed. A dependency's copies are not, and one made with `to_string()` can be missing. In `--json` they are
`origin.copies` and the byte is `string` in the operand. Where the value was computed, `explain` goes on to what it
was computed from ([Reading what `explain` says](#reading-what-explain-says)).

Then retrace runs the binary again natively and prints one of two lines. `retrace: a native run fails too
(exit <n>)` means the failure is real. `retrace: a native run passed; this failure happened only under
recording (…): the recording is kept` means it isn't: the run's exit status is the native run's, 0, so that
line is the only sign of the failure.

A test of a command-line tool often fails in a child: it runs the crate's own binary and checks what comes back.
`retrace test` records that binary too, as a trace of its own beside the test's (`<test>.child-<pid>.retrace`).
It does so by running the test again. The first run records the parent only. If a test binary fails and its run
started one of the program's own binaries, retrace runs up to three of the failing tests again, by name and with
your options kept, with their children recorded:

```
retrace: running the failing tests again with their child processes recorded: <test>, <test>
retrace: failed again: <test>; the recording kept has its child processes
```

The second line names the tests that failed again. A test that failed the first time and passed the second is
named after them: `failed again: panic (<test> passed this time); …`.

If the test fails again with a child recorded, that recording is kept. If it doesn't, the first run's recording
is kept and a line says why: the rerun passed (a test that fails only after other tests, or a flaky one), it
started none of the program's own binaries, or no recording of its child processes could be kept. A passing suite
costs nothing more, and the exit status and the native confirmation run are the same. `RETRACE_CHILDREN=1` records
children in every run, with no second run,
and `RETRACE_CHILDREN=0` never records them. The failure output names the child: `retrace: child <pid>
(<program>) panicked at <file>:<line>: <message>`, or how it exited or which signal killed it and what it wrote
to stderr, then an `ask:` line with the `retrace debug` command for the child's trace. When the wrong value came
from a child through a pipe, explain says it was read from a file or pipe and lists the recorded children the
same way. When the panicking thread started some of the children, explain lists those (three at most), and one
line counts the others: the other threads' children that ended badly, or, after a read, all of them: `and 2 more
children of other threads: retrace debug <trace>`. `retrace debug` on the test's trace lists all its children
under `children` (`--json`: an array with each child's pid, the parent's thread that started it, trace, ending
and panics). Debug the child's trace like any other.

Recordings go to `$RETRACE_DIR`, else `<target>/retrace/` beside cargo's profile directories, else
`$TMPDIR/retrace/`. The newest 8 in a directory are kept, and older ones go while the directory's recordings,
each with its child processes' traces, total more than 4 GiB. Nothing under 10 minutes old is deleted, and
neither is the recording just kept.

Some programs can't be recorded. These are the ones that look up host names, the ones that need a GUI, a thread
that spins while others wait (it ends the recording once retrace can see the loop never ends, checked from 20 s
on), a run past `RETRACE_TEST_BUDGET` (300 s by default, by the clock), and a disk with under 2 GiB free. Each runs natively after one line,
`retrace: not recorded (<reason>)…`. A test that was part-way through runs again natively, so anything it
writes to disk happens twice. A project's own cargo runner is honoured: `retrace test` runs the binary through
it, unrecorded, and says so in one line.

The Claude Code plugin sets the runner variable for each session unless `RETRACE_AMBIENT=0` is set, and tells
the agent. `RETRACE_AMBIENT=0` turns that off; in a shell, unset the variable. The same questions work on a kept
recording: `retrace debug <trace> --script explain` prints the explanation again.

## Reading what `explain` says

`retrace debug <trace> --script explain` starts at the value an `assert_eq!` saw and goes back: through copies,
through the arithmetic that made it, through texts it was parsed from, and across a connection into another
program's recording. Each step starts a new `retrace:` line and may have more under it, newest first.

Here a test compares a status with 200 and gets 201. The status was sent as text by a second copy of the program.
Both were recorded with `retrace record --children` (abridged):

```
retrace:   left: 201
retrace:   right: 200
retrace:   in shop::main at src/shop.rs:23
retrace:   copied by shop::main at src/shop.rs:20 on thread 0, (431, 830)
retrace:   last write: syscall recvfrom on thread 0, (431, 0)
retrace:   it came from another program over 127.0.0.1:51086 <-> 127.0.0.1:51087, byte 2 of what it sent; its recording is t.shop.bin.child-47543.retrace
retrace:   in that recording: sent by sendto (133) on thread 0, (427, 0) at src/shop.rs:9
retrace:   201 was written as text in <u32>::_fmt, called from shop::serve at src/shop.rs:9
retrace:   last write: shop::serve at src/shop.rs:7 on thread 0, (422, 3129)
retrace:     value after: 201 (before: 200)
retrace:   201 was computed from 200, the value the assert expected, parsed from the text "200" (3 bytes at 0x10004912f), at src/shop.rs:7
retrace:     in shop::serve on thread 0, (422, 3122)
retrace:   ask: retrace debug t.shop.bin.child-47543.retrace --script 'goto 422 3122; bt'
```

Line 7 of the other program is `status += 1;`.

Check a number named as `the low bytes of N` against the source: the line and the numbers that went in can be
trusted more. In an optimised build the line needs checking too
([what `explain` can't tell you](limits.md#what-explain-cant-tell-you)).

**What to do with an answer.** Open the lines it names and check them against what you expect there. The last
`ask:` line takes you to the step it ended on. An answer can be incomplete, and in a few cases wrong
([what `explain` can't tell you](limits.md#what-explain-cant-tell-you)). Build without optimisation where you
can: an optimised build gets far less.

### What the sentences mean

**"was computed from"** lists what went into a number. A number parsed from text is named with its text, and one
written into the code is called a constant, with its function and, without optimisation, mostly its line. A number
from a `const` or `static` table, or from a list written as `&[10, 20, 30]`, gets no line:

```
retrace:   528 was computed from 2 values at src/avg.rs:3:
retrace:     3000, parsed from the text "3000" (4 bytes at 0x10007ddc8)
retrace:     7, parsed from the text "7" (1 byte at 0x10007d90a)
```

The line is `total / n + 100`. A constant that the code adds is often left out of the list, so the listed values
needn't add up to the result. At most 8 are shown, then `and N more`. A list can also say `, and constants in
the code`. `N was computed at LINE`, with no list, means that something that isn't listed went into the number or
decided it, such as how often a loop ran. `from constants in the code` is said only where nothing else went in, and
`from numbers in a text of the code` where the numbers came from a text written into the program.

The address beside a number is where the program read it. That can be long before the position under the list,
which is the place of the calculation. The number may have been copied since then and its old memory freed or used
again, so `x` at that position can show something else there. `last-write <address> <size>`, repeated from that
position, goes back to the write of the number; that can take several.

**"the low byte of", "bits 20 to 31 of"**: normally the program had the longer number and kept only those bits of
it ([not always](limits.md#numbers)), by a
cast such as `as u16`, a mask, a shorter field or a shift. Bit 0 is the lowest. Of a 16-byte number the bits are
counted within its upper or lower 8 bytes: `(id >> 76) & 0xf` of a `u128` is shown from bit 12.

```
retrace:   4464 is the low 2 bytes of 70000, the value the assert expected, at casts/src/lib.rs:13
retrace:   3337 is bits 20 to 31 of 3500000000 at gatec/c/sizes.c:8
```

A line named for a cut is the line that cut the number. In an optimised build it can also be the line where the
number was parsed, or where the result is used next. Many cuts get no line.

**"cut before or when F:L ran"**: the number had been cut by the time that line ran, on that line or earlier in the
run (in the caller, for one). retrace can't tell which. It isn't "above this line in the file". In JSON the line
is in `cut_before_or_when`, not in `lines`.

```
retrace:   6464 is the low 2 bytes of 72000, the value the assert expected, cut before or when gate10/src/lib.rs:159 ran
```

**"a longer value"**: the number is part of something wider, and retrace can't tell that the wider thing was one
number. In a compiled program two small fields side by side look like one big number, so it mostly doesn't name
one. Optimised builds say this much more often.

```
retrace:   176 is the low byte of a longer value
retrace:   176 is the low byte of a longer value, computed in shift::shifted at src/shift.rs:5 on thread 1, (436, 3106)
retrace:   could not follow it further: 176 may have been a number of its own in a longer value
```

Where an optimised build loads only some bytes of a number, an operand can be listed as `the low 4 bytes of N`,
or with `which may be part of a longer value` (`may_be_part` in JSON).

**"the 4 bytes at 0x60f30 (19660840 as one number)"**: the code read these bytes at once. They can be one number,
or several small ones side by side.

**Two readings.** `4294967293 (-3 as i32)` is one set of bytes, read without and with a sign, given where the
compiled program doesn't show which the type has. A byte can be `200 (-56 as i8)` in the same way.

**"value after: 5 in bits 0 to 2 (before: 0)"**: the store wrote a longer value, and 5 is those bits of it, counted
from the lowest. The memory holds the longer value. In `explain`'s JSON that step has `bits` (first and last),
`bits_after` and `bits_before`, and no `value_after` or `value_before`.

**"near FILE:LINE"**: the code is optimised, so the line can be a neighbouring statement's, or the call of a
function that was inlined. A function of your own that was inlined is named with its own name and line; a function
of the standard library or of a dependency that was inlined into yours is told by the line of the call.

**"could not follow it further"** gives the reason. What is above that line stands.

| The reason | What it means |
|---|---|
| `it came from`, or `may have come from`, an instruction retrace does not follow | The known steps don't add up to the value, so nothing is claimed. |
| `may have been a number of its own in a longer value` | retrace can't tell the value from its neighbours. |
| `it was computed in floating point` | Floating point isn't followed. |
| `it was decided by a comparison`, `by which branches ran` | An `if` or a `match` chose the value. No calculation made it. |
| `it is an address on the stack` | A pointer, not a number. |
| `the value came from before the last system call` | It was made before the stretch that was searched. |
| `it was written in parts` | Several stores made it, of bytes that weren't side by side before. |
| `the store does not cover the value` | The last write changed only a part of the value, or other bytes beside it. |
| `it was computed more than 8 times`, `copied more than 64 times`, `crossed from one program to another more than 8 times` | The chain is longer than retrace goes. |
| `it was computed in too many steps`, `too far into the run` | The search would cost too much: a long loop changed the value, or it lies late in a long run. |

`explain` follows how a value was calculated and copied, not why it was chosen. A comparison, a `match` or an index
that picked the wrong number is not named as the cause.

**In `--json`** the answer is one object, and for an `assert_eq!` the chase is in `panics[].operand.origin`:

- `steps` is what is told after the first writes, in the order of the text, which goes back in time. Each has a
  `kind`: `crossing` (into another program), `computed`, `parsed`, `formatted`, `constant`, `table` or `part` (some
  bits of a longer number). All but `crossing` have `position`, `thread` and `lines` (`file`, `line`, and `near` in
  optimised code), and most have the `value`; a `parsed` step has the `text`. A `computed` step has `inputs`, the
  numbers that went in: `unlisted: true` with empty `inputs` where the numbers aren't listed, and
  `unlisted_constants: true` where constants of the code went in that aren't listed. An input that is a number
  written in the code has its `function` and no line, even where the text gives the line; a script that needs the
  line reads the text. A `part` step can have `cut_before_or_when`, which isn't in `lines`.
- A `crossing` has `read`, the read that got the bytes, and `sent`, the send in the other program's recording, each
  with its own `position`. The crossing's `recording` is the sender's; `read` has a `recording` of its own unless
  it's in the file you opened.
- In a `last_write` that wrote a longer value, `bits` are the ones that were followed (first and last), and
  `bits_before` and `bits_after`, strings that hold a decimal number, can stand in place of `value_before` and `value_after`. A `part`
  step can have `bits` too, where they aren't the lowest bytes.
- `stopped` is the reason the chase ended, and `stopped_at` the place, where the reason has one.
- **After a crossing, `origin.last_write` is in another recording**, the one its `recording` field names, and so is
  any step, copy or `stopped_at` that has a `recording` field. Open that file before you `goto` their `position`.
  `operand.last_write` stays in the recording you opened.

## Debugging the same way in lldb

To read variables, open the same recording in lldb. `retrace lldb` serves the recording to lldb and
starts it. Everything after `--` goes to lldb, and `--batch` runs the `-o`
commands in order, then quits. These are the ledger's two questions asked of lldb:

```sh
retrace lldb target/retrace/ledger-844be10fb1d57b0c.retrace -- --batch -o 'breakpoint set -n rust_panic' -o 'process continue' -o 'bt 12'
retrace lldb target/retrace/ledger-844be10fb1d57b0c.retrace -- --batch -o 'breakpoint set -n rust_panic' -o 'process continue' -o 'watchpoint set expression -w write -s 8 -- 0x304125c0' -o 'process continue -R' -o 'bt 4'
```

In the first backtrace, the `core::panicking::assert_failed` frame shows `left=0x00000000304125c0`.
The second stops at the same store and shows the arguments' values (abridged):

```
(lldb) process continue -R
* thread #2, stop reason = watchpoint 1
      frame #0: 0x0000000100001ab4 ledger-844be10fb1d57b0c`ledger::fees::charge::hb1eb88357e6affd1(balance=0x00000000304125c0, amount=400) at fees.rs:14:5
   11
   12  	pub(crate) fn charge(balance: &mut i64, amount: i64) {
   13  	    let fee = fee_for(amount);
-> 14  	    *balance -= amount + fee;
   15  	}
```

lldb prints a file's base name rather than its path, numbers threads its own way, and has no Rust
language plugin, so it shows Rust variables only in part. In a C program built with `-g`,
`frame variable` shows a frame's locals.

The same questions work in an interactive lldb session.
[`crashy.c`](../crates/retrace-guest/c/crashy.c) overruns an array into the pointer stored next to it,
then dereferences that pointer. Record it once (the recording exits 139, the crash's SIGSEGV) and open it in lldb:

```sh
$ cp "$(brew --prefix)/share/retrace/examples/crashy.c" .
$ clang -o crashy crashy.c
$ retrace record ./crashy
retrace: the program was killed by SIGSEGV (fault at 0x4000dead0000, pc 0x1000005c4 in _main+0xcc)
retrace: saved the recording to crashy.retrace
$ retrace lldb crashy.retrace
```

Then, in lldb (`0x1000080b0` is `&g.ptr`):

```
(lldb) process continue
Process 1 stopped
* thread #1, stop reason = EXC_BAD_ACCESS (code=1, address=0x4000dead0000)
    frame #0: 0x00000001000005c4 crashy`main + 204
crashy`main:
->  0x1000005c4 <+204>: str    x8, [x9]
(lldb) watchpoint set expression -w write -s 8 -- 0x1000080b0
Watchpoint created: Watchpoint 1: addr = 0x1000080b0 size = 8 state = enabled type = w
(lldb) process continue -R
Watchpoint 1 hit:
old value: 70372480057344
new value: 4295000208
Process 1 stopped
* thread #1, stop reason = watchpoint 1
    frame #0: 0x000000010000059c crashy`main + 164
crashy`main:
->  0x10000059c <+164>: str    x8, [x9, x10, lsl #3]
(lldb) rsi
Process 1 stopped
* thread #1, stop reason = trace
    frame #0: 0x0000000100000598 crashy`main + 160
crashy`main:
->  0x100000598 <+160>: movk   x8, #0x4000, lsl #32
```

lldb runs to the crash, goes back to the `str` that wrote the bad pointer, then steps back one more
instruction. The `lldb_e2e` test drives this session, and the same one on CPython crashing inside a
script.

Run in batch mode, the session needs `-k` for everything after the crash, and stdin should be `/dev/null`: after a crash stop, lldb otherwise waits for input on stdin. Once the program stops on a
crash, lldb drops the remaining `-o` commands and exits 0 without saying so, while commands given with
`-k` run:

```sh
retrace lldb crashy.retrace -- --batch -o 'process continue' -k 'bt' -k 'watchpoint set expression -w write -s 8 -- 0x1000080b0' -k 'process continue -R' -k 'bt'
```

`lldbbatch_e2e` runs this, and checks that an `-o` command after the crash is dropped. Built with `-g`
(`clang -g -o crashy crashy.c`, which also writes `crashy.dSYM` beside it), the same stops name source
lines instead of instructions: the crash at `crashy.c:31` and the store at `crashy.c:30`. The test checks
both, with `crashy.c` compiled as C and as C++.

## Commands and exit codes

| Command | What it does |
|---|---|
| `retrace record [--children] [-o <trace>] <program> [<args...>]` | record a program. The trace is `-o`'s name, else `$RETRACE_DIR/<basename>.retrace` when `RETRACE_DIR` is set, else `<basename>.retrace` in the working directory. `--children` also records the program's own child binaries, each as `<trace stem>.child-<pid>.retrace` beside it |
| `retrace replay <trace>` | replay the recording and check it against what was recorded. It exits 3 on a divergence |
| `retrace debug <trace>` | summarise the recording: how it ended (for a crash or a signal, with the thread, position and backtrace where it stopped; for a recording with no ending, how it stops), each Rust panic with its position, thread and backtrace, a failing `assert_eq!`'s operand addresses, the last lines of the program's stdout and stderr, and the threads |
| `retrace debug <trace> [--json] --script '<cmds>'` | run the debugger commands below, separated by `;`, in order. `--json` prints one JSON object per command, one per line |
| `retrace lldb <trace> [--exe <path>] [-- <lldb args...>]` | serve the recording and open lldb on it, with `rsi` (step back one instruction) loaded |
| `retrace gdbserver <trace> [--port <n>] [--exe <path>]` | serve the recording to an lldb you start yourself |

The debugger's commands, for `--script`:

| Command | What it does |
|---|---|
| `summary` | what `retrace debug <trace>` prints. It leaves the cursor at the end of the recording |
| `explain <addr> [<len>\|<type>]` | explain the number at `addr`, as it is at the cursor, as `explain` does for a failed assert: what wrote it and what it was made of. 1, 2, 4 or 8 bytes (8 if omitted), or its type: `explain 0x304125c0 i64` |
| `last-write <addr> [<len>]` | from the cursor, run back to the last write to `len` bytes at `addr` (1, 2, 4 or 8, and 8 if omitted) and print the writer: a store with its function, file and line, thread, position and backtrace, or the system call that wrote it. The cursor moves to the write, so another `last-write` finds the one before. When the bytes came through a pipe, socket pair or TCP connection inside the program, it also names the send and the sender's last write, and when they came from another program, the connection and that program's recording (see "A byte that came across a connection"). If nothing wrote it since the program started or since an exec, it says so and the cursor stays. At the start of the recording it searches back from the end. In a C or C++ program built with `-g`, `addr` can be a global variable or a field or element of one (`app.insert`, `table[3]`), and its size is the length |
| `bt [<thread>]` | the backtrace of the current thread or of another, a blocked one included, with file and line where the debug info has them |
| `goto <n> <k>` | move to position `(n, k)`, as `summary`, `where` and `last-write` print it |
| `where` | the cursor's position, pc, thread and function |
| `continue`, `reverse-continue` | run forward or backward to the next breakpoint, watch hit or end. A hit going forward can print its position as `(n, +?)`; the next line, `resolved (n, k)`, has the whole one, for `goto`. The cursor is already there |
| `stepi [<n>]`, `reverse-stepi [<n>]` | step instructions forward or backward |
| `break <addr or name>`, `delete <addr or name>` | set or clear a breakpoint, at most six. Names are readable: `break rust_panic`. The last parts of a name are enough: `break restock::add` finds `inventory::restock::add`, and if several functions fit, the error lists their addresses. Give two parts for a short name, since `add` alone is read as a hex address. A C function has an underscore in front: `break _main` |
| `watch <addr> [<len>] [thread <n>]`, `unwatch <addr>` | stop on writes to memory. There are four watch slots, and `last-write` uses one |
| `threads`, `regs [<thread>]`, `x <addr> <len>` | the threads and their states, registers, memory |

Every command ends in one of these exit statuses, except `retrace lldb` once lldb has started: it
then exits with lldb's own status, which under `--batch` is 0 even when a crash stop made lldb drop
the remaining `-o` commands.

| Status | Meaning |
|---|---|
| the program's own | the program ran to its end (under `cargo test`, cargo's own status: 101 when a test fails) |
| 128 + signal | the program died of a signal, as it would natively: 139 for SIGSEGV, 134 for SIGABRT |
| 2 | bad input: arguments, an unreadable or unwritable file, not an arm64 Mach-O or not a recording, no hypervisor entitlement |
| 3 | the replay diverged from its recording, which is a bug in retrace |
| 4 | a wall: `retrace: unsupported: …` on `record`, or `retrace: incomplete recording: …` on `replay` |
| 5 | a debugger error: a `debug` command that failed (`DEBUG ERROR: …`) or a `gdbserver` error |
| 70 | a bug in retrace: the `retrace: internal error` banner |

The line retrace prints decides which, never the status alone, since a program may exit 4 on its own.
A wall prints the program's output so far, then one line that names what the program did and links
its section of [`docs/walls.md`](walls.md):

```
retrace: unsupported: chroot (syscall 61) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#syscalls
```

The limit is retrace's, and the program hasn't failed: debug it some other way, or change it so it
doesn't make that call under test. Under `cargo test` the line shows in cargo's output, followed by
cargo's `process didn't exit successfully: … (exit status: 4)`, and the recording is still saved. A
call that retrace answers with an error the program can handle, such as `fork` under `retrace record`, isn't a
wall: it prints `retrace: refused: <call>, returned <error> to the program` and the recording goes on. A message
to a system service retrace doesn't host is refused too, with no line unless `RETRACE_VERBOSE=1` is set. A
recording that ends at a wall replays up to the wall, and `retrace debug`, `retrace lldb` and
`retrace gdbserver` open it and run to its last record
([above](#a-recording-that-stopped-or-was-killed)). To report a wall or a bug, record the program again with
`RETRACE_TRACE=1` set, which logs every trap.


## Telling your agent about retrace

In Claude Code, the skill installs as a plugin:

```sh
claude plugin marketplace add NMitchem/retrace
claude plugin install retrace@retrace
```

Inside a session the same two steps are `/plugin marketplace add NMitchem/retrace` and
`/plugin install retrace@retrace`. The skill is also a plain file, which Homebrew installs at
`$(brew --prefix)/share/retrace/skills/retrace/SKILL.md`: copy it into `~/.claude/skills/retrace/`, or
hand it to any other agent.

For an `AGENTS.md` or `CLAUDE.md`, these lines tell an agent that retrace is there and when to use it:


```markdown
retrace records a failing Rust, C or C++ program or test on an Apple Silicon Mac, once, and replays it exactly, so you can ask the recording which instruction last wrote a value, from which line and on which thread.
Reach for it when a value is wrong and the code that set it isn't obvious, or a crash happens long after its cause. Skip it for logic errors a rerun will solve, Python or JavaScript bugs, a bug inside a child process that isn't one of the program's own binaries (only those are recorded, and only under `retrace record --children`, or under `retrace test`, which runs a failing test again to record them), and programs that look up host names (`curl` included) or need a GUI.
Record: `CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace record" RETRACE_DIR="$PWD/target/retrace" cargo test --no-fail-fast`, or `retrace record ./prog`. Then `retrace debug <trace>` says how the run ended, with each panic's backtrace, and `retrace debug <trace> --script 'goto <n> <k>; last-write <address> 8'` finds the last write to a value, and `retrace debug <trace> --script explain` traces the value a failed `assert_eq!` saw back to what made it (check the lines it names). Add `--json` for JSON.
The full recipe is the retrace skill (`claude plugin install retrace@retrace`), also installed at `$(brew --prefix)/share/retrace/skills/retrace/SKILL.md`.
```
