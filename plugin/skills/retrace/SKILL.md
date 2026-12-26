---
name: retrace
description: Use when a Rust, C or C++ test or program on an Apple Silicon Mac crashes or fails because a value is wrong, and you need to know what set that value, from which line and on which thread, or a crash happens far from its cause, or a failure is rare and you want to keep the one run that showed it. retrace records the run once and replays it identically every time. retrace debug then says how the run ended and finds the last write to a value, with its function, file and line, thread and backtrace, as text or JSON. If the source shows the bug at a glance, read the source instead. retrace pays off when the value was written out of sight of the failing assert (in another module, on another thread, by one of many writers, or long before the check), when the failure doesn't reproduce on demand, or for a crash. Don't use it for Python or JavaScript bugs, for a bug in a child process other than the program's own binaries (those run unrecorded), or for programs that look up host names (`curl` included) or need a GUI.
---

# Debugging a recorded run with retrace

retrace runs a program inside a small virtual machine, records everything the outside world gave it (system calls,
signals, the kernel's writes to memory), and can replay the run bit for bit. Each question about the recording is one
command: how did the run end, which instruction last wrote this value, from which line, on which thread. A recording
gives the same answer every time. It's the macOS counterpart of rr on Linux. It needs Apple Silicon and macOS 26 or
27.

## When to use it

If the source shows the bug at a glance, read the source. retrace pays off when the wrong value was written out of
sight of the assert that caught it.

- A test fails because a value is wrong, and the code that set it isn't obvious: it's in another module, on another
  thread, one of many writers, or long before the check.
- A crash or panic happens long after the mistake that caused it.
- A failure is rare or doesn't reproduce on demand. Once recorded, it can be examined at will.
- You can't add prints to the program.

## When not to use it

- A bug the source shows at a glance, or a logic error one rerun will solve: recording costs more.
- Python or JavaScript bugs: retrace records the interpreter, so you would debug its machine code.
- Programs that look up host names (`getaddrinfo`) or call `curl`, and UDP and Unix-domain `bind`: they stop at a
  wall (see "Read the result"). A server and client in one program record and replay, tokio and threads included,
  and so does a program that waits on another program's connection (a child it starts, a server it connects to). A
  handled signal sent to a thread that waits on such a connection stops at a wall.
- Bugs inside a child process that isn't one of the program's own binaries. A program may start one
  (`posix_spawn`, `system()`, `popen()`, Rust's `Command`), but it runs natively and isn't recorded, and its output
  to the terminal is absent on replay. Under `retrace record --children`, and under `retrace test` when a failing
  test is run again (`RETRACE_CHILDREN=1` records every run, `0` none), a child that is the project's own binary
  (in a cargo project, anything in the same target directory) is recorded as a trace beside the parent's:
  `retrace debug <trace>` lists it under `children`, and a failing `retrace test` names it with an `ask:` line to
  debug it. Under `retrace record`, `fork` fails with `EAGAIN`, retrace prints a `retrace: refused:` line and the
  program goes on; under `retrace test`, a `fork` ends the recording and the binary runs natively.
- GUI programs, or ones that need a daemon or XPC service (`RETRACE_VERBOSE=1` shows each refused call).
- Races that need preemption. Guest threads switch only when one blocks, so a race that depends on the scheduler
  interrupting a thread won't reproduce.

## Record

A program, static or dynamic, by path. The trace defaults to `<basename>.retrace`:

```sh
retrace record ./prog arg1 arg2
retrace record -o crash.retrace ./prog
```

Options go before the program. The program's output is unchanged and its exit code is yours. Build with debug info
(`-g`, or a Cargo dev profile) so the debugger can show file and line, and leave the binary in place: file and line
are read from the binary on disk, and a rebuilt one gives names only.

A Cargo test suite, through cargo's runner. Set it in the environment, not in `.cargo/config.toml`, where it would
also apply to `cargo run`:

```sh
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace record" RETRACE_DIR="$PWD/target/retrace" cargo test --no-fail-fast
```

`RETRACE_DIR` is where a recording made without `-o` goes (created if missing). It's absolute so that in a workspace,
where cargo runs each member's tests in that member's directory, every member records into the root's `target/`. Use
`--no-fail-fast`: without it cargo stops after the first failing test binary and the rest are never recorded. Facts
about this form:

- Every test binary is recorded as `<name>-<hash>.retrace`: unit tests, each file in `tests/`.
- retrace prints `retrace: saved the recording to <path>` on stderr, under the `Running ...` line of its binary. The
  failing binary's trace is the one printed under the failing `Running` line.
- Doctests all record as `rust_out.retrace`, each overwriting the last, and print no saved line. To debug one doctest,
  run it alone with `cargo test --doc <name>`.
- A test filter still records every binary, including those the filter matches nothing in.
- Cargo's exit code is the test run's. A failing test gives 101, as without retrace.

## Ask the recording

### What happened

```sh
retrace debug target/retrace/ledger-844be10fb1d57b0c.retrace
```

With no other arguments, `retrace debug` prints a summary. On a failing `assert_eq!` (abridged):

```
> summary
program: /Users/you/ledger/target/debug/deps/ledger-844be10fb1d57b0c
ended: exited with 101
panic on thread 2 at (462, 12447)
  #0 0x100077ba8 in __rustc::rust_panic+0x0
  ...
  #8 0x100001198 in ledger::tests::settling_four_hundred_leaves_the_rest+0x14c at /Users/you/ledger/src/lib.rs:63
  ...
  assert_eq! left operand at 0x304125c0, right at 0x10007e3a0
stdout (last 20 lines):
  ...
```

- `ended:` is `exited with <code>`, `killed by <signal>`, or for a crash `killed by <signal>, fault at <address>`. A
  recording with no ending opens too: `stopped at a wall: <the wall>`, `killed by the program that started it
  (<parent> at landmark <n>)`, or `it stops without an ending: its process was killed, or its recorder stopped`.
- Each Rust panic, a caught one included and up to 16, comes with its position `(n, k)`, its thread and its backtrace.
  A frame in the program's own code has its file and line, and paths are absolute.
- A failing `assert_eq!` adds the addresses of the two values it compared. For `assert_eq!(x.field, 100)`, `left` is
  the field itself. For `assert_eq!(f(), x)` it's a temporary, whose last write is on the assert's own line: watch
  where the value lives instead, by its `{:p}` address (below).
- The last 20 lines of the program's stdout and stderr follow. libtest prints a failing test's panic message on
  stdout.
- For a crash or a signal, the lines after `ended:` say where it stopped: the thread, the position and the backtrace
  (`crash on thread 0 at (<n>, <k>)` or `signal on …`, then `#0 …`).
- `summary` leaves the cursor at the end of the recording, which for a crash is the faulting instruction. `goto` goes
  back to a panic.
- `thread N` is retrace's own index: 0 is the program's main thread, then threads in the order they were created. It
  doesn't match the number in libtest's `thread '<name>' (1048578)`, which is Rust's `ThreadId`, or lldb's `thread
  #N`.
- Only the program the recording started as is searched for panics. If it execs another program, the new program's
  panics aren't listed.

`retrace debug <trace> --script explain` does the next step for a failing test in one command: the panic, the
program's own frame, and for an `assert_eq!` on a primitive value or a string (its first differing byte) the last write to the left operand, the program's own copies on the way, plus an
`ask:` command to go further.

`explain` also says what a number was computed from, and follows a value from another program into that program's
recording, when it was recorded. Read its lines newest first:

- `N was computed from …`: what went in, at that line. A constant the code adds is often not listed.
- `the low byte of`, `bits a to b of`: the longer number was cut to those bits. `cut before or when F:L ran`: cut
  on that line or earlier in the run.
- `a longer value`: it can't tell the number from its neighbours, so it names none. Common in optimised builds.
- `could not follow it further: <reason>`: what is above that line stands.

It follows how a value was calculated and copied, not why it was chosen (a comparison, a `match`, an index). It
can be wrong, so check the lines against the source. Without optimisation, a short (8 or 16 bit) number that was
masked, negated, multiplied, divided or shifted can be shown as a number the program never had; `0 is a constant
in the code of F` can be a 0 that nobody wrote. In optimised code a function can be named that didn't touch the
value, or that the program didn't call. All of it:
[docs/limits.md](https://github.com/NMitchem/retrace/blob/main/docs/limits.md#what-explain-cant-tell-you).

### Who wrote this value

```sh
retrace debug <trace> --script 'goto <n> <k>; last-write <address> <size>'
```

`<n> <k>` is the panic's position and `<address>` the left operand's address, both from the summary. `<size>` is the
size of the left side's type in bytes, from the assert line or the field's declaration (8 if omitted): 1 for `u8`,
`i8`, `bool`; 2 for `u16`, `i16`; 4 for `u32`, `i32`, `f32`, `char`; 8 for `u64`, `i64`, `usize`, `isize`, `f64`, a
reference or a pointer. retrace refuses any other size (`watch len must be 1, 2, 4, or 8`) and an address that isn't a
multiple of the size (`watch address 0x… must be 4-byte aligned`), with exit 5. A size larger than the value also
watches the bytes beside it, so it can report a write to a neighbour. A larger value (a `u128`, a struct) can't be
watched whole: print the address of one of its fields with `{:p}` and watch that.

On the example above, `l.balance` is an `i64`, and `goto 462 12447; last-write 0x304125c0 8` prints:

```
> last-write 0x304125c0 8
last write to 0x304125c0 (8 bytes): store at 0x100001ab4 in ledger::fees::charge+0x78 at /Users/you/ledger/src/fees.rs:14 on thread 2, (462, 2575)
#0 0x100001ab4 in ledger::fees::charge+0x78 at /Users/you/ledger/src/fees.rs:14
#1 0x100000d0c in ledger::Ledger::settle+0x1c at /Users/you/ledger/src/lib.rs:25
...
```

- The first line names the store's function, file and line, thread and position, and its backtrace follows. The writer
  may be another thread than the one that failed: a worker's backtrace includes the closure it was spawned with.
- Memory the kernel wrote (a `read` into a buffer) is named by its system call instead:
  `last write to <address>: syscall read (3) on thread 0, (<n>, 0)`. A write retrace makes itself (an emulated call's result such as a `kevent`
  event list or a `poll`/`select` result, or a signal handler's frame) isn't seen: it names an earlier write instead.
- With no earlier write it prints `no earlier write to <address>: it holds what it held when the program started`, or
  `no write to <address> since the exec at (<n>, 0)`, and the cursor stays where it was.
- Otherwise the cursor moves to the write, so a second `last-write` finds the write before it. Without a position,
  `break rust_panic; continue` stops at the first panic.
- `last-write` uses one of the four hardware watch slots. With four `watch`es armed it's an error.
- At the start of the recording it searches back from the end. Built with `-g`, a C or C++ global or a field of one
  can stand for the address (`last-write app.insert`), and its size is the length.

Positions can differ between two recordings of the same test, so take them from the recording you are asking. One
recording answers the same question the same way every time.

### JSON

Add `--json` (`retrace debug <trace> --json [--script '<cmds>']`) and each command prints one JSON object on its own
line: `command`, `ok`, `output` (the text lines), and after any motion `position`, `thread`, `pc`, `function` (the
readable name alone), `offset` (into the function), `file` and `line`. Beyond those:

- `summary`: `programs`; `ending` (`kind` is `exit`, `crash` or `signal`, with `code` or `signal`, a crash's
  `fault_address`, and its `frames`), or `ended` for a recording with no ending (`kind` `killed`, `wall` or
  `stopped`); `panics` (each with `position`, `thread`, `frames` and, for an `assert_eq!`, `assert` with `left` and
  `right`); `threads`; `stdout_tail`; `stderr_tail`; `children` when child processes were recorded (each with `pid`,
  `thread`, the parent's thread that started it or null, `trace`, `ended` and `panics`).
- `last-write`: `found`. When true, `kind` (`store`, `syscall`, `received`, or `another_program` where another process changed a shared file
  mapping), `value_before`, `value_after`, and `frames` for a
  store, `syscall` (`number`, `name`) for a kernel write, and for `received` (sent inside the program) `sent` and
  `sender_last_write`. A byte another program sent is a `syscall` with a `received` object: `outside`, `fd`, `conn`
  (`local`, `peer`), `offset`, `recording` (null if not recorded) and `candidates`. When false, `reason` (`start`, `exec`).
- `bt`: `frames`, each with `index`, `pc`, `function`, `offset`, `file` and `line`.
- `value_before` and `value_after` are the bytes in memory order, in hex. Apple Silicon is little-endian, so
  `f401000000000000` is 500.
- `file` and `line` are `null` where there's no line information, and `source_note` says why: `no line information at
  this address`, `the binary changed since the recording`, that the binary wasn't found, or that `dsymutil` or `atos`
  (which read the binary's debug info) failed or timed out.
- A command that fails prints `{"command":…,"ok":false,"error":"…"}`, and retrace exits 5.

### Other commands

`where`, `bt [<thread>]`, `goto <n> <k>` (also `goto (n, k)`), `continue`, `reverse-continue`, `stepi [n]`,
`reverse-stepi [n]`, `break <name or address>`, `delete <name or address>`, `watch <address> [size] [thread <n>]`,
`unwatch <address>`, `threads`, `regs [thread]`, `x <address> <length>`. Function names are readable (Rust and C++
demangled, the Rust hash dropped), and `break` takes them: `break rust_panic`, `break
ledger::tests::settling_four_hundred_leaves_the_rest`. There are at most six breakpoints. Commands are separated by
`;` and run in order.

### The address of a value no assertion names

A Rust local has no name in `retrace debug`, so print its address from the test and record again. The address it
prints is the address in that recording:

```rust
eprintln!("{:p}", &account.balance);
assert_eq!(account.balance, 100);
```

Read the address from the recording's output and use it with `last-write`.

### Variables: lldb

For variables by name, use lldb: `retrace lldb <trace>` serves the same recording to lldb and starts it. Run it in
batch mode, with `-o` commands after `--`:

```sh
retrace lldb <trace> -- --batch -o 'breakpoint set -n rust_panic' -o 'process continue' -o 'bt'
```

For a C program, break on the failing function or on `abort` instead. `frame select N` followed by `frame variable`
shows that frame's locals. lldb has no Rust language plugin, so it shows Rust variables only in part.

For a crash, `process continue` alone stops at the fault, and every command after it goes in a `-k` flag instead of
`-o`. Once the program stops on a crash, lldb's batch mode drops the remaining `-o` commands and still exits 0. `-k`
commands run after a crash:

```sh
retrace lldb crash.retrace -- --batch -o 'process continue' -k 'bt' -k 'frame variable'
```

## When a failing test prints retrace: lines

With `CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace test"` set, which the plugin's hook does in every
session (`RETRACE_AMBIENT=0` turns it off), `cargo test` keeps the recording of a failing
test binary and prints `retrace:` lines: the panic, the program's own frame, the last write to an `assert_eq!`'s
primitive left operand, and an `ask:` command. The `ask:` line names the recording, and every command above works
on it. A line follows: `a native run fails too (exit <n>)`, or `a native run passed; this failure happened only
under recording (…)`, whose exit status is 0, so the line is the only sign. `retrace: not recorded (<reason>)…` means
the binary ran natively and there is no recording. When a failing test started one of the program's own binaries,
retrace runs up to three failing tests again, hidden, with the children recorded (`retrace: running the failing tests
again…`, then `failed again: <tests>; the recording kept has its child processes`, naming the tests that failed
again and, in parentheses, any that passed this time, or a line saying the first run's recording is kept). A kept
rerun recording holds only the tests run again, so its `summary` differs from the output you saw.
A passing binary leaves nothing. The rest is in
[docs/guide.md](https://github.com/NMitchem/retrace/blob/main/docs/guide.md#recording-every-test-as-it-runs).

## Read the result

| Exit | Meaning | What to do |
|---|---|---|
| the program's own | The program ran to its end. | Its code is what the program returned. |
| 128 + signal | The program died of a signal, as natively (139 is a segfault, 134 an abort). | Ask the recording. |
| 2 | Bad input to retrace: a missing file, a file that isn't an arm64 program or not a recording, a missing entitlement. | Read the line retrace printed. |
| 3 | The replay didn't match its recording. | A retrace bug. Report it with the trace. |
| 4 | A wall: the program did something retrace can't run yet. | See below. |
| 5 | A debugger error: a `retrace debug` command that failed (`DEBUG ERROR: …`, or the `"ok":false` line) or a `gdbserver` error. | Read the line retrace printed. |
| 70 | An internal error in retrace. | A retrace bug. Report it. |

`retrace lldb` exits with lldb's own status once lldb has started: under `--batch`, 0 even after a crash stop.

A wall prints the program's output so far, then one line:

```
retrace: unsupported: chroot (syscall 61) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#syscalls
```

The line names what the program did and links the section of `docs/walls.md` that explains it. That is retrace's
limit, not a fault in the program. The recording up to the wall stays on disk: `retrace replay` runs it to the wall and
exits 4, and `retrace debug`, `retrace gdbserver` and `retrace lldb` open it and run to its last record, so debug the
run up to the wall there, or change the program so it doesn't do that under test.

## Clean up

Delete recordings when you finish: `rm -rf target/retrace`, or `rm <name>.retrace`. They are tens to hundreds of MiB
each, and a recording is only valid for the retrace version that made it.
