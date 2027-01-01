# retrace

Time-travel debugging for Apple Silicon Macs.

retrace records one run of a program or a test suite. Then you, or your coding agent, ask the recording what
happened: how the run ended, which line wrote any value, on which thread, and how a wrong value was calculated.
Each question is one command, and the recording gives the same answer every time.

https://github.com/user-attachments/assets/d08d8c7b-f46d-4a16-896f-70bd3541ce7c

## Example: a crash inside SQLite

[`examples/visits.c`](examples/visits.c) is 25 lines of C that log 3 random visitors to an in-memory SQLite
database. About 1 run in 5, it crashes inside SQLite:

```c
struct { char last_visitor[16]; sqlite3_stmt *insert; int visits; } app;
...
memcpy(app.last_visitor, who, strlen(who) + 1);    // line 21
```

Every tool you'd reach for points at SQLite:

| Tool | What it tells you |
|---|---|
| Running it again | It passes 4 times in 5. |
| lldb | `EXC_BAD_ACCESS` inside `libsqlite3.dylib`, under your `sqlite3_bind_text` or `sqlite3_finalize`. |
| AddressSanitizer | `SEGV on unknown address` inside `libsqlite3.dylib`. No overflow found. |

retrace takes the other route: record until a run fails, then ask who wrote the bad pointer.

```console
$ clang -g -o visits visits.c -lsqlite3
$ while retrace record ./visits; do :; done
...
retrace: the program was killed by SIGSEGV (fault at 0x6f48207961727275, pc 0x186f08d20 in vdbeUnbind+0x20 (libsqlite3.dylib))

$ retrace debug visits.retrace --script 'last-write app.insert'
> last-write app.insert
at the start of the recording: searching back from its end
last write to 0x100008070 (8 bytes): store at 0x185555f08 in _platform_memmove+0x1a8 (libsystem_platform.dylib) on thread 0, (546, 13428)
#0 0x185555f08 in _platform_memmove+0x1a8 (libsystem_platform.dylib)
#1 0x100000630 in _main+0x100 at /Users/you/visits.c:21
#2 0x1804b8d7c in start+0x19fc (dyld)
```

`last-write` runs the recording backwards to the last instruction that wrote `app.insert`: a `memcpy` on line
21. The fault address is text. `urray Ho` is 8 bytes of "Grace Brewster Murray Hopper", the one name too long
for the 16-byte field. `last-write` finds `app.insert` by name because the program was built with `-g`.

The loop is cheap. A recorded run of `visits` takes 0.33 s, so at 1 crash in 5 it catches one in under 2
seconds, on average. Then the failing run stays on disk, and you can ask it anything, as often as you like.

## Example: a wrong status from a server

[`examples/orders`](examples/orders) is a small HTTP server in Rust and a test that starts it, posts one order and
expects status 200. The test gets 201, and all `cargo test` can say is `left: 201`, `right: 200`. The number was
made in the server, a different process from the test. Run the test under `retrace test`:

```console
$ cp -R "$(brew --prefix)/share/retrace/examples/orders" . && cd orders
$ CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace test" cargo test
...
retrace: panic on thread 1 at (466, 11645)
...
retrace:   left: 201
retrace:   right: 200
...
retrace:   it came from another program over 127.0.0.1:63200 <-> 127.0.0.1:63199, byte 11 of what it sent; its recording is /Users/you/orders/target/retrace/orders-3fb9e5b9f644a834.72644.child-72649.retrace
retrace:   in that recording: sent by sendto (133) on thread 0, (432, 0) at /Users/you/orders/src/main.rs:29
...
retrace:   201 was written as text in <u16 as core::fmt::Display>::fmt, called from orders::handle at /Users/you/orders/src/main.rs:28
retrace:   201 was computed from 200, the value the assert expected, at /Users/you/orders/src/main.rs:24
retrace:     in orders::handle on thread 0, (431, 6762)
...
```

Line 24 of the server is `reply.status += 1;`. It was meant to count the item, and it adds to the status. retrace
recorded the test and the server the test started, then followed the 201 from the failed assert over the connection
to that addition.

## Install

```sh
brew install nmitchem/retrace/retrace
```

You'll need macOS 26 or 27 on Apple Silicon and the Command Line Tools (`xcode-select --install`). No root, and
SIP stays on. Both examples above are installed in `$(brew --prefix)/share/retrace/examples`.

To teach Claude Code when to reach for retrace, and how:

```sh
claude plugin marketplace add NMitchem/retrace
claude plugin install retrace@retrace
```

Other agents get the same instructions from the [guide](docs/guide.md#telling-your-agent-about-retrace): a few
lines to paste into `AGENTS.md`.

## Use

```sh
retrace record ./prog args        # run it once, recorded, into prog.retrace
retrace debug prog.retrace        # how it ended: the crash or panic, its thread and backtrace
retrace debug prog.retrace --script 'last-write counter'   # which line last wrote a global (or an address)
retrace debug prog.retrace --script explain                 # a failed assert: trace the bad value back to what made it
retrace lldb prog.retrace         # lldb, with reverse-continue and reverse-step
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace record" cargo test   # record every test binary
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace test" cargo test   # record every test; a failure explains itself
```

`retrace test` keeps nothing for a passing test. For a failing one it keeps the recording and prints `retrace:`
lines naming the line that wrote the bad value. The Claude Code plugin sets it up for every session unless
`RETRACE_AMBIENT=0`, so an agent gets those lines without asking for them.

Every command is one line of shell, and its answer is plain text. Add `--json` to `debug` and each command
prints one JSON object instead, so an agent runs the same loop you do and parses the answer. The
[guide](docs/guide.md) walks through a failing Rust test, the same questions in lldb, and every command.

## How it works

The program runs on 1 virtual CPU, in a Hypervisor.framework VM that retrace builds itself, with no kernel
inside. Every system call exits to retrace. While recording, retrace passes each one to macOS and saves what
came back: the return value and every byte the kernel wrote. A replay runs the same instructions and feeds the
saved answers back. It never calls the kernel, so it's exact. Going backwards is replaying forwards to the right
instruction.

If you know [rr](https://rr-project.org/), the record-and-replay debugger for Linux, retrace does that job on
macOS. It differs in 2 ways: threads switch only when one blocks, and a child process a program starts is recorded
only if it is one of the program's own binaries, and only under `retrace record --children`, or under `retrace
test`, which runs a failing test again to record them.

The cost: about 0.03 s to start a small program (0.08 s for CPython, 0.34 s for node), then computation within
about 10% of native. System calls that move a lot of memory are the slow part. A small test's recording is about
5 MiB. [More](docs/how-it-works.md).

## Limits

retrace is a technical preview. These are the limits you'll hit first:

- It runs command-line programs and test suites in C, C++, Rust and Swift. GUI apps don't run, and Swift
  programs can't use Dispatch queues or async/await.
- A server and client inside one program record and replay, and so does a program that waits on another program's
  connection (a child it starts, a server it connects to) in a blocking call, kqueue, `poll` or `select`, while its
  threads and timers run. `curl` and host-name lookups (`getaddrinfo`) stop. So does a handled signal sent to a
  thread that waits on such a connection, and a few rarer shapes, such as `EV_ONESHOT` on a listening socket.
- A recording covers a process and its own child binaries. A program can replace itself with `exec` or start child
  processes. Under `retrace record --children`, a child that is one of the program's own binaries (in a cargo
  project, anything in the same target directory) is recorded too, beside the parent's recording, and `retrace
  debug` lists it. `retrace test` records the parent only, then runs a failing test again with its children
  recorded if its run started one of those binaries; `RETRACE_CHILDREN=1` records children in every run and
  `RETRACE_CHILDREN=0` never. Plain `retrace record` records the parent only. Any other child runs natively and
  isn't recorded.
- Threads switch only when one blocks, so a race that needs 2 threads running at once won't reproduce.
- `explain` often says less than you would like, much more so in optimised builds, and it can be wrong: it can show
  a short number that was calculated with as a number your program never had. Check the lines it names ([what it
  can't tell you](docs/limits.md#what-explain-cant-tell-you)).

When a program reaches something retrace can't run, retrace prints 1 line naming the call and a link to
[what that means](docs/walls.md), then exits with status 4. [Every limit](docs/limits.md).

## More

[Guide](docs/guide.md) · [Limits](docs/limits.md) · [How it works](docs/how-it-works.md) ·
[What a wall means](docs/walls.md) · [Contributing](CONTRIBUTING.md)

Made by [Noah Mitchem](https://noahmitchem.com). Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).
