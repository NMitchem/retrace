# Limits

retrace is a technical preview. This page covers what it runs, what it doesn't, and when it's the wrong tool.

## Reach for it when the writer is out of sight

If the source shows the bug at a glance, read the source. retrace pays off when the wrong value was written
somewhere the assert that caught it can't see:

- A test fails because a value is wrong, and the code that set it isn't obvious: it's in another module, on
  another thread, one of many writers, or long before the check.
- A crash whose cause comes well before the symptom, such as a pointer overwritten long before it's used.
- A failure that doesn't reproduce on demand, which you finally caught once and don't want to lose. The
  recording replays the same way every time.
- A program you can't add prints to.

And when not to:

- A bug the source shows at a glance, or a logic error 1 rerun will solve. Recording costs more than reading or a
  rerun.
- A Python or JavaScript bug. retrace records the interpreter, so you'd be debugging its machine code, not your
  script.
- A program that calls `curl` or looks up a host name (`getaddrinfo`). These stop at a
  [wall](walls.md#syscalls).
- A bug inside a child process the program starts, when the child isn't one of the program's own binaries: only
  those are recorded, and only under `retrace record --children`, or under `retrace test`, which runs a failing
  test again to record them.

## What `explain` can't tell you

[`explain`](guide.md#reading-what-explain-says) often says less than you would like: a number with no line, a
function with no line, "a longer value", or a stop part of the way. In optimised builds this happens much more
often. It can also be wrong. The known cases are listed here, so check a number or a line against the source before
you change anything.

Most reliable is `last write`: it comes from the recording, so that write to that memory did happen in this run. It
doesn't prove that the write set your number: in an optimised build it can be a register that a function saved, and
after the first step retrace has worked out which memory to look at. A write that retrace makes itself, such as a
`poll` result, isn't seen, and an earlier one is named instead. `computed from`, `copied by` and `the low byte of`
are worked out from the machine code, and in an optimised build the function and line shown for a write need
checking too.

### Numbers

- **A short number that was calculated with can be shown as a number your program never had.** Without
  optimisation this happens for an 8-bit or 16-bit number that was masked, negated or inverted (`!b`), multiplied, divided or
  shifted, or that lies in a bit-field. With `n` at 600, `(n as u8) << 1` gives `176 is the low byte of 1200`; the
  program calculated with 88 and never had 1200. `(a as u8) ^ (b as u8)` of 308 and 513 is shown as the low byte
  of 821, the result without the casts. The line is right. A 64-bit result cut straight to 8 or 16 bits can also
  show a 4-byte number in between that the program never had (`145 is the low byte of 2596069009`, and
  `2596069009 is the low 4 bytes of 1311768467463790225`); the longer number after it is right. Optimised builds do
  it in other shapes: two short numbers side by side in one word, such as a `[u16; 2]` or a C bit-field, where one
  was set after the other; a short difference beside a comparison of the whole numbers
  (`(now as u16).wrapping_sub(last as u16)` and `now < last` give `the low 2 bytes of` `now - last`); and a `u8` that
  counts the rounds of a loop.
- **"0 is a constant in the code of F" can mean a 0 that nobody wrote**: a `saturating_sub` that ended at 0 (with
  3 and 9 from texts, the answer is this sentence alone), a `contains` that found nothing, the empty upper half of
  a number that was made longer, and in an optimised build a 0 that the compiler worked out. Where the caller takes
  that 0 out of a small struct with a shift, the function named may be the caller.
- **A cut inside a called function can be missing.** `self.raw() + 5`, where `raw()` cuts 66068 to a `u16`, is
  shown as `537 was computed from 2 values: 65000, 1068`, which don't add up to 537. The same happens to a cut
  between two rounds of a loop.
- **Constants that the code adds are often not listed**, so a list needn't add up to the result.
- **Two texts that lie side by side in the program can be read as one.** `row * 10 + col`, parsed from the literals
  `"3"` and `"7"`, is shown as `parsed from the text "37"`.
- **A number below 0 can be listed without its sign** in an optimised build: an `i16` of -300 as `65236`, where a
  result without a sign was made from it. A negative short number can also be said to be the low bytes of its
  unsigned 4-byte reading: `-75 is the low 2 bytes of 4294967221`.
- **A sign that a later line gave can be said at the line of the sum.** After `int t = a + b;` and
  `int8_t c = (int8_t)t;`, with 200 and 37, the first line is said to give -19 where the program had 237.
- **A subtraction can be compiled as an addition of another number**, and that one is then listed. Of a `u16`,
  `n - 32_769` with `n` at 60000 lists `32767, a constant in the code`, beside a sum of 92767 that the program never
  had.
- A saturating sum that ended at the largest number of its type (255, 65535) can call that number a constant.
- A number built with `u32::from_le_bytes` is listed as one number in a sum, not as its bytes.
- A struct of two members, one of them 0, that was taken as one 8-byte number can show its other member as a third
  input of a calculation.
- A number read from a very long text can end at `was computed at`, or at `it was computed in too many steps`.
- `, and constants in the code` in an optimised build can mean a number from a text written in the code.
- `n as u16 | 1` can be shown as computed from `bits 1 to 31` of `n`: true of the bits, but no number of yours.
- **Of a `u128` above 2^64 read from a text, one half can be shown as a number of its own**, parsed from that text.
- In an optimised build two small members side by side can be shown as one number (`2621740 as one number`, for a
  300 and a 40), and a number can be given as `the low 4 bytes of` a longer number that the program never had.
- A number that came from the bytes of a file can end at `a longer value`.

### Lines and functions

- **In optimised code a function can be named that didn't touch your value.** A function saves a register for its
  caller when it starts and takes it back when it ends. If your value was in that register, `explain` can name the
  function, one of yours at the line of its `fn`, or a system one such as `mfm_free`, as the last write or as a
  copy. Go by `computed in`, `called from` and the sentences after them.
- **In optimised code a function your program didn't call can be named.** Where two functions have the same machine
  code, the compiler keeps one, and its name and line stand for both: a call of `readers` is shown as computed in
  `tint_green`. lldb and atos name the same line. A build without optimisation keeps both.
- **Many casts get no line**, also without optimisation. A line that cut a value can be missing beside the line that
  made it. A number narrowed into a variable and then used again, or copied, may get no line, or `cut before or when`.
- **A getter that takes one member out of a packed word can lack its line** without optimisation: the lowest
  member (`self.0 & 0xff`), where it lay in memory before the last system call, and the lowest of numbers packed
  into a word that was kept in memory (a `Vec`).
- In optimised code the line of a cast can be the line on which its result is used next, or the line where the
  number was parsed.
- In optimised code, when a later line masks a sum, the numbers of the sum can be listed at the line of the mask.
- In optimised code, where several functions wrote parts of one value, not every writer is named, and the first one
  named can be a neighbour's that wrote the whole word back.
- **Where one `writev` sends the middle byte of a number from another place than the bytes beside it**, the number
  is followed as one, and the line named for it can be wrong: it is the writer of the other bytes.
- **A number written in the code can be named without a line**, as a constant in the code of a function: one from a
  `const` or `static` table, one from a list written as `&[10, 20, 30]`, often a `u64`, `i64` or `u16` number, as
  in `with_tax(1200)`, any in optimised code, and some others.
- `#[inline(always)]` functions are inlined without optimisation too, so the line can be that of the call.
- A statement over several lines gets one of them, not always the first. A cast inside a macro has the macro's line.
- A cast of a number that a function returned as part of a struct or a tuple gets no line.
- In optimised code the line of a caller that only widens a short result can be named for the calculation (seen
  where 3 or 4 bytes were XORed and the caller made the `u8` longer).
- A sum made in 4 bytes and then cut, in an optimised build, can name the sum's line and not mention the cut.
- Clang can give an instruction the line of the `return` below it.
- Without full debug info (`debug = 1`, `line-tables-only`, an optimised dependency with `debug = false`) there are
  fewer lines.

### Where it stops

- **A long calculation with no system call in it makes `explain` slow.** retrace finds a place in the run by single
  steps from the last system call before it, about 24 million a second. A loop of a million rounds (without
  optimisation: 240 million instructions, 14 ms natively) before the failing assert took 41 s of processor time
  to explain; one of 100,000 rounds took 4 s. A simulation, a hash over much data or the parsing of a large text
  can be longer, and then `retrace test` says `no explanation within 60 s`. Set `RETRACE_EXPLAIN_SECS` higher, or
  give the test a smaller input, so that it calculates less.
- **Of a struct, tuple, enum, `Vec` or other value with parts, the first place where the two sides differ is
  followed**, and no second one: `it differs from right at left.rows[2].at`. Not compared are maps, sets,
  `VecDeque`, and types of other crates that hold raw pointers; if nothing else differs, `explain` prints the type
  and the address. So it does without debug info, for `assert_ne!`, and for a `u128`, which it shows but doesn't
  follow. If you wrote the type's `PartialEq` yourself and it skips a field, that field can be the place named.
- **Of `None`, `Ok` or another variant, `explain` names the write that made it that variant**, not why the program
  chose it. Where the variant is told by its own contents, as `Some` of a `String` is, the lines go on to where
  those were written.
- **Why a value was chosen is not followed**: a comparison, a `match`, an index. A value picked by an `if` can also
  be called a constant in the code of the function that picked it.
- **After a long loop a list can look complete and not be:** `computed from 179 values` for a loop over 1,000 words,
  where one entry is the running total the loop had reached and the earlier words are not listed.
- **A long calculation ends at `it was computed in too many steps`.** In a test program, an FNV hash over 2,500
  bytes was followed and one over 3,000 was not (without optimisation); optimised, the line was still named for
  40,000 bytes and not for 200,000. Checksums made of two sums (Adler, Fletcher) over a long text can end there too.
- **A long computation also takes long to explain.** A failing test that compares a number or a string and doesn't
  calculate for long usually takes a few seconds. A value computed from a few thousand numbers takes up to about
  half a minute; `explain` can then end with `it was computed in too many steps`, and names the function and a line
  near the computation where it can. Some shapes take minutes: a hash over 20,000 numbers in an optimised program,
  compared as fewer bits than it has, takes 2 min 40 s of processor time and 0.9 GB, and ends without the numbers.
  That time grows about with the square of the count: 60,000 numbers were not done after more than 20 minutes of
  it. Ctrl-C ends it; the lines printed until then stand, but with `--json` nothing is printed before the end. A
  hand-written parser over a file of about 50 KB (some 8,500 numbers), in an optimised program, takes up to about
  two minutes and 0.7 GB of memory. Where a loop also shifts each number (`t * 31 + (x >> 4)`), 2,000 numbers
  without optimisation take 45 to 55 seconds and 5,000 almost 3 minutes, and both end with `it was computed in too
  many steps`. Without optimisation, a sum over 500 atomics in a `static` array ends there too, so the numbers
  behind it aren't named; 300 were followed, and 2,000 in an optimised program. `retrace test` ends `explain` after
  60 seconds (`RETRACE_EXPLAIN_SECS` changes that), and the test's own result stays. Started by hand, it has no
  limit.
- In an optimised build a loop that the compiler turned into vector instructions, such as an XOR or a sum over a few
  words, ends at `it came from an instruction retrace does not follow`.
- Of a number that came in a register with others, `explain` can stop where it was taken out.
- In a number taken from one whose bytes were turned round (`to_be_bytes`, `htons`), the longer number can be left
  unnamed: `a longer value`.
- A value that was packed with others, sent, and masked out again is followed only to the mask.
- A constant of which only a part was kept is said `may be the low 2 bytes of a longer value`.
- **When another program changes a number in a file that both have mapped**, `explain` says that it did, but not
  whether it wrote all of the number or only a part.

### Optimised builds

A wrapper such as `cargo test --release` gets much less than a build without optimisation:

- A line is often `near`, and a function can be one of the standard library.
- A function of yours that the compiler put into another one (inlined) is named by its own name and line. Only one
  name is given for the instruction: the functions it was put into get no frame in the backtrace, so a caller can
  be missing from `bt`. In `--json`, `inlined_into` names the outermost of them, the function that holds the
  instruction; any in between aren't named.
- A constant is still said to be in the function that holds the instruction, not in one that was inlined into it.
  In a test that can be the standard library's `FnOnce::call_once`.
- `summary` can give a wrong address for the right side of an `assert_eq!` (`assert.right`), where the compiler
  built that side into the code.
- A number that the program did have can be `a longer value`: after `let t = a + b; println!("{t}");
  let k = t as u8;`, `explain` says that `k` is the low byte of a longer value and doesn't give `t`. Printing is not
  a proof that all of `t` was used.
- `N is the low byte of a longer value` can be said of a number that had no longer form in your source.
- Where only part of an operand was loaded, it is listed as its low bytes, and may be marked
  `which may be part of a longer value`.
- A number that was formatted can end at `no earlier write to it: it holds what it held when the program started`,
  at the standard library's table of digits.
- A test whose numbers are all written into it is often calculated by the compiler. `explain` then names no line of
  yours and may only say that the number is a constant in the code.

## What it runs, and where it stops

Besides programs you build yourself, retrace runs Homebrew's `jq`, the CPython interpreter, Homebrew's `node`
with its JIT on, tokio programs, Xcode's `git` for local work, and most of `/bin` and `/usr/bin`. A server and client in
one program, and a server or client of another program, run too. These are the limits you'll hit first.

**macOS 26 or 27 on Apple Silicon only.** retrace depends on measured behaviour of macOS internals (dyld,
libpthread, libdispatch, the shared cache), so an OS update can break it, and another major is refused until it's
measured. macOS 27 is measured at 27.2. macOS 26 was measured at 26.5.2 and is kept by construction, not
re-measured since. Other point releases of 26 and 27 run but are untested. A recording replays only on the macOS
build that made it.

**Not on hosted CI.** retrace needs Hypervisor.framework, which a Mac that is itself a virtual machine doesn't
offer. GitHub's hosted arm64 macOS runners are reported not to offer it, and retrace hasn't been run on one.
On a Mac you run yourself, a self-hosted runner included, it works as it does at your desk.

**The program's clock tracks I/O.** Besides advancing on its own, the clock advances by each system call's
recorded duration, so a loop that waits on the clock while doing I/O ends as it does natively. With several
threads doing I/O at once, the program's clock can run somewhat ahead of the wall clock.

**Threads run 1 at a time.** They switch only when one blocks or exits. That keeps the schedule replayable without
recording it, but races that need preemption won't reproduce, and parallel programs run serially. A thread that
spins waiting for another one, without ever blocking, hangs the run. After 20 seconds of that, the recorder prints
1 `retrace: thread N has run for 20 s` line naming the threads it's starving (ready to run, or waiting on a
timeout). A program that spins without a system call never reaches its `alarm` either. Under `retrace test`, a
thread that runs 20 seconds without blocking while others wait ends the recording only when retrace sees it return
to the same registers and memory with nothing in between (a loop it cannot leave). A loop that changes something
each pass runs on to the time budget, then natively.

**A test run under `retrace test` can run twice.** When retrace can't record a test binary (a host-name lookup, a GUI, a thread that spins while others wait, a `fork`, a run past the time budget, low disk space), it
runs the binary natively after 1 `retrace: not recorded` line. If the recording had started, the test runs
again from the beginning, so its side effects, such as files it writes, happen twice. A failing test that started one of the program's own binaries runs a third time, recorded with its
children, before the native run, so its side effects happen three times; if that run fails differently (because of
what the first run left, or a timeout around a slower recorded child), its recording is still the one kept. A failure is confirmed with
a native run. If that run passes, the failure happened only under recording; the exit status is then the native
run's, and the `retrace:` line is the only sign. A test that fails natively only because it is slow (a bound on
elapsed time) can pass under recording, since CPU work does not advance the program's clock, and a native run
happens only after a failure. Benchmarks (a binary run with `--bench`) are not recorded: they run natively.

**Shared file mappings.** A program reads through a `MAP_SHARED` mapping what the file holds, and what it stores
through one reaches the file. retrace holds the mapping as a copy and keeps the two in step at system calls. Alone, a
program sees what it sees natively. Beside another process that writes the same file (a child, or one already running),
it sees the other's bytes from its next system call on, or stops at a [wall](walls.md#memory):

- When 2 processes change the same 8-byte number at the same moment without a lock, one its upper and one its lower
  half, the recording can hold a mixture of the two.
- Between 2 system calls the order of the program's stores isn't kept: they go out from the end of the file to its
  start. Another program that reads a header before what it counts is right. One that watches a flag lying behind its
  data, or in another file, without a lock, can see the flag first. A 16-byte number can arrive as 2 halves of 8, and so can an 8-byte number that does not lie at a multiple of 8.
- A program that watches the memory in a loop with no system call in it doesn't see the change.
- What the program is given of another process's changes stood in the file at one moment. Of a file retrace takes a
  frozen copy; of a shared memory object it reads until 2 reads in a row agree.
- While the program maps a file shared that you can write, its sleeps and timed waits take their real time when
  recording, so that another program has the time it has natively.
- Where the program stores the value a byte already holds, and another process changes that byte before the next
  comparison, the other's value stays.

- Mappings up to 128 KiB are compared with their files at every system call, at up to about 20 microseconds a call.
  With hundreds of mappings a call can cost about 1 ms.
  Larger ones are compared when the file's size or times move, which a `write`, `pwrite` or `ftruncate` by another
  process does at once.
- Not seen: what another process stores through a mapping of its own into a large mapped file (more than 128 KiB),
  unless that process is the program's own child, or the program has just taken a lock, and in both cases the mappings
  of files you can write come to 16 MiB or less.
- Taking a lock beside writable mappings above 128 KiB makes retrace read them whole: about 0.13 ms a call beside
  1 MiB, about 3 ms beside 16 MiB. A write to a file costs about 1.4 ms beside 16 MiB.
- A read of a mapped page past the end of its file gives zeros, where natively it ends the program with SIGBUS.
- A writable mapping of a descriptor opened for reading only succeeds, where natively it is EACCES.
- Stored bytes of a large mapping reach the file when something could read them there (a `read`, `msync`, `munmap`,
  a lock taken or given up, a file created, renamed, removed or written, its size, mode, times or attributes changed, a
  message to another process, a connection opened or shut down), before every thread of the program waits and before a
  read or receive from outside that may wait, at the first system call that comes more than a tenth of a second or so
  after the last time (longer where writing them takes more than 5 ms), and when the run ends. A wait shorter than the
  last writing took writes nothing until that time is up. A sign retrace does not know of, such as a Darwin notification
  or a socket file bound, can be seen before them while the program runs on. Stopping retrace with Ctrl-C loses the
  stores it had not yet written: those of the last moment, and all made since the last system call if the program is
  computing.
- A shared memory object (`shm_open`) is followed when the program maps it writable. One it only reads keeps the bytes
  it had when mapped.
- A mapping made with `PROT_READ` alone can be written in a recording, where natively the store would fault.

**One process.** A program that replaces itself (`execve`, `posix_spawn` with `POSIX_SPAWN_SETEXEC`, a `#!` script)
runs, recorded and replayed, and the debugger follows each image. A program that starts a child with `posix_spawn`,
`system()`, `popen()` or Rust's `std::process::Command` records and replays, and `fork` fails with `EAGAIN` under
`retrace record` (under `retrace test` a `fork` ends the recording and the binary runs natively). Under `retrace
record --children`, and under `retrace test` when a failing test is run again, a child that is one of the program's
own binaries is recorded as a trace of its own, beside the parent's. The directory its executable must lie under is
the cargo target directory of the program, else the program's own directory. `retrace debug` on the parent lists
the child, and `retrace test` keeps it with the parent's recording. Plain `retrace record` records the parent only.
`retrace test` records the parent only in its first run; when a test binary fails and its run started one of the
program's own binaries, it runs up to three of the failing tests again with their children recorded, and keeps that
recording if they fail again. `RETRACE_CHILDREN=1` records children in every run, with no second run, and
`RETRACE_CHILDREN=0` never. A test that fails only after other tests have run passes when run alone by name, so its
recording is kept without its children. When the second run's recording is kept, failing tests beyond three are in
no kept recording. Any other child runs natively and isn't recorded, so `retrace debug` sees
the parent only. A child the program kills (a signal sent to it while it runs) is kept with the others, and its recording ends
with the signal: `replay` runs it to its last record, and `debug` opens it and says which program killed it
([incomplete recordings](walls.md#incomplete-recordings)). A recorded child that closes its stdout gives its parent
end-of-file only when it exits, and its writes to a pipe whose reader has closed don't fail with `EPIPE` or
`SIGPIPE`: it runs on. Under plain `retrace record --children`, a child still running when the parent ends goes on
recording into its kept file, and the run is reported as not fully recorded. A recorded child's own children,
recorded or not, write no crash report when they crash. A child is recorded only if its file actions touch just
descriptors 0, 1 and 2, it takes no signal mask or ignored signals from the parent, it isn't put in its own process
group, and its program path and arguments are UTF-8; otherwise it runs natively.
A recording takes at most 32 children. A recorded child starts later and runs slower than it does natively, so a
parent's timeout around it can fire where native would not. A `RETRACE_*` variable the parent sets for its child
isn't passed to it. A handler in a recorded child for a signal sent from outside doesn't run, and its recording
ends incomplete. Under `retrace test` the recording runs in its own process group, so a test that reads or
configures the terminal is stopped by `SIGTTIN` or `SIGTTOU`. While the parent waits for a child, or reads a pipe
the child holds, no other thread of the parent runs. What a child writes to an inherited terminal is shown while
recording and is absent on replay. A child gets only the descriptors the spawn's file actions name and the parent's
standard descriptors that are still open, whatever their close-on-exec flag; natively a descriptor without the flag
would be inherited too. Rust's `Command` never relies on that. A sleep or timed wait in the parent while a child
runs takes the real time it names (the recorder sleeps the host for it), so a timeout around a child sees time pass
as it does natively; a replay never sleeps. A few shapes still stop at a wall (a `SIGCHLD` handler, `waitid`, a
`kevent` on a child's pipe): see [walls](walls.md#process-creation).

**Command-line programs only.** XPC service lookups, I/O Kit and GUI frameworks aren't modelled. kqueue, `poll`
and `select` readiness cover a program's own pipes, `socketpair`s and TCP connections. A `poll`, `select` or `pselect`
whose set also holds a listener, a connection to another program or a pipe a child holds may hold a terminal, a
file, `/dev/null` or an inherited descriptor too: the host answers those, so a client that waits on its standard input
and a socket runs. Waiting on such a descriptor in a set with none of those still stops at a [wall](walls.md#threads),
and so does a kqueue that watches one (libuv's one probe is the exception). A server and a client in the same program
record and replay, over IPv4 or IPv6 loopback (a thread's blocking `accept`, `read` and `write` wait for the other
thread).

A program may also wait on another program's connection (a child it starts, a server it connects to, a client that
connects to it) while its threads and timers run. A blocking `accept`, `read` or `write`, a `kevent`, a `poll` and
a `select` each wait for the other program as they do natively: the thread parks, the program's other threads and
timers go on, and the thread wakes when the other program answers. The recording keeps each answer and the
connection's two addresses, so a replay needs no other program, and `last-write` at a read of its bytes names
the other program's recording when that program was recorded. When nothing in the program can run, the recorder waits in real time, as the program
would natively, and the program's clock moves by the time waited. A sleep or timed wait takes the real time it names while
the program holds a connection to another program or a listener that nothing in the program connected to, as it does while a child runs, so a loop that polls a
connection with a non-blocking read and a sleep, against a budget on the program's own clock, gives the other program the
time it has natively. retrace notices the answer when a thread blocks,
so a thread that computes without blocking delays it. Three things differ from native. A `kevent`, `poll` or
`select` that wakes because of something inside the program reports what is ready inside the program, so a
connection from another program that is ready at the same moment shows up on the next call, where natively both
could be in the same answer. In one `kevent` return that holds events from inside the program and events from
another program's connections, the events from inside the program come first, where natively the order is the
kernel's. And a kqueue `EV_ONESHOT` filter on a connection to another program that has fired on
the host but has not been delivered yet, and that the program then deletes, stops at the [wall](walls.md#threads)
about the host refusing to watch the connection, where natively the delete fails with `ENOENT`.

Still stopping at a wall: a handled signal sent to a thread that waits on a connection, a `sendmsg` to another
program that would have to go in pieces, and `EV_ONESHOT` on a listening socket. UDP and Unix-domain listeners (`bind`) aren't
modelled, and a program that looks up a host name with `getaddrinfo` stops at a wall, and so does `curl`. A
blocking read or write that has to wait for another thread to feed or drain a pipe or socket pair stops at a wall,
and so does a handled signal sent to a thread blocked in a condition variable or mutex.

**A system call or Mach message retrace has no model for stops the recording at a wall.** In the latest sweep, 46
of the 54 Apple binaries in the committed sample recorded and replayed with native's stdout and exit status, and
48 recorded and replayed identically (that sweep predates child-process support). Four of the rest, `csh`, `tcsh`,
`flex` and `desdp`, stopped at a process call that retrace records since then, and are unmeasured since; the others
stop at another call retrace doesn't model, or print host state.

**Small programs mostly just work.** Of the 42 small C, C++, Rust and Swift programs in the first-contact corpus
(`firstcontact_e2e`), the kind a newcomer tries first, 40 record and replay as they run natively, one of them a
program that starts a child process. The other 2 are Swift programs that stop at a libdispatch call
retrace doesn't model (a workloop, a workqueue opcode).

**A recording holds the program's environment.** A recording you share shares it. Run retrace under `env -i` to
pass only what the program needs.

**Traces are big:** tens of MiB to over a GiB, uncompressed. Each `ledger` recording in the guide is tens of MiB,
and node's `console.log(1)` is about 505 MiB, because retrace backs V8's address-space reservations in full.
`retrace test` keeps the newest 8 failing recordings per directory, and older ones only while the total stays under
4 GiB. It never deletes one under 10 minutes old, or the one just kept, so a directory can exceed 4 GiB. Delete them
when you're done. The format isn't stable: recordings from the format before this one still replay, and older ones are
rejected.

**`retrace debug` works in addresses, functions, files and lines.** It reads globals by name for `last-write`
(through lldb, from a C or C++ program built with `-g`), but no other variables. File and line come from the
program's own debug info (the tests measure a Cargo dev profile and C and C++ built with `-g`), read from the
binary on disk, so a rebuilt program gives names only, with the note `the binary changed since the recording`.
Where there's no line information, as at `rust_panic` in Rust's standard library, the note is `no line
information at this address`. lldb reads variables ([guide](guide.md#debugging-the-same-way-in-lldb)), but it has
no Rust language plugin, so it shows Rust variables only in part. `summary` lists the panics of the program the
recording started as, not of a program it execs.

**Six breakpoints and 4 watch slots,** the hardware's, and `last-write` takes 1 of the 4. Watches trigger on writes
only. A write retrace itself makes into the program's memory isn't seen by `last-write` or a watch, so
`last-write` names an earlier write: the result of a call it emulates (a `kevent` event list, or a `poll` or
`select` result, also one handed to a thread as it wakes) and a signal handler's frame. A Mach reply retrace
answers is recorded, and is seen. Under lldb, each `process continue -R` replays forward from the start of the
recording, and `process interrupt` can't stop a long reverse motion.

**A wild pointer can crash later under retrace than natively, or not at all.** Some addresses that are unmapped
natively are backed by memory retrace reserved for the program, so a read there returns zeros instead of faulting.
Measured: a pointer of `0x726570706f` faults natively and reads 0 under retrace. A pointer that isn't a valid
address at all, such as one overwritten by text, faults in both.

**System-library frames have names in `retrace debug`, not in lldb.** `retrace debug` names a frame in the shared
cache from this Mac's own copy of it, as in `vdbeUnbind+0x20 (libsqlite3.dylib)`. Under `retrace lldb`, the same
frame shows as a bare address.
