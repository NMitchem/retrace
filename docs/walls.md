# When retrace stops at a wall

retrace records a program by running it in a small virtual machine and answering every system call the program
makes. A **wall** is something the program does that retrace doesn't handle yet. At a wall, retrace prints the
program's output so far, then 1 line, and exits with status 4:

    retrace: unsupported: chroot (syscall 61) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#syscalls

The line names what the program did and links the section below that explains it. The recording up to the wall
stays on disk. `retrace replay` replays it to the same point, and `retrace debug` opens it and runs to its last record
(see [Incomplete recordings](#incomplete-recordings)). To see every call the program made before the wall, run the same
`record` command again with `RETRACE_TRACE=1` set. That log is the most useful thing you can attach to a report.

Under `retrace test` a wall doesn't end the run. A test binary that reaches one runs again natively, after 1
`retrace: not recorded (<reason>)` line, and exits with the program's status, not 4. That fallback isn't a wall
exit and has no recording to replay.

A wall isn't a bug. It's a limit retrace documents, and retrace stops at it on purpose. A bug
looks different: retrace prints this line and exits with status 70.

    retrace: internal error - this is a bug in retrace, not in your program.

Please report it at https://github.com/NMitchem/retrace/issues, with the line it asks for.

| Exit status | Meaning |
|---|---|
| the program's own | The program ran to its end. A program killed by a signal, a crash included, gives 128 + the signal, as it does natively. |
| 2 | retrace couldn't start: a bad argument, a file it can't read or write, a file that isn't an arm64 Mach-O program, or a missing hypervisor entitlement. |
| 3 | `replay` found the program behaving differently from its recording. |
| 4 | A wall, on `record`. On `replay`: the end of a recording that stopped at a wall. |
| 5 | `debug` or `gdbserver` couldn't run. |
| 70 | A bug in retrace. |

Some calls retrace answers with an error the program can handle, instead of stopping at a wall. For those it
prints `retrace: refused: <call>, returned <error> to the program` and keeps recording. `fork` is refused this way under `retrace record`; under `retrace test` it ends the recording
instead.
So is a message to a system service retrace doesn't host, such as an XPC daemon, but its line prints only with
`RETRACE_VERBOSE=1`: almost every program that sends one carries on without an answer. If a program says it
couldn't reach a service, record it again with `RETRACE_VERBOSE=1` to see the calls retrace refused.

A program that crashes or is killed by a signal ends with 1 line of retrace's own, after the program's output,
such as `retrace: the program was killed by SIGSEGV (fault at 0x0, pc 0x100003f2c in main+0x2c)`. Set
`RETRACE_VERBOSE=1` to see retrace's other diagnostic lines, such as the count of exceptions it handled for the
program. They're off by default, because they aren't the program's output.

## Syscalls

The program made a system call that retrace has no model of yet. The line names the call the way
the macOS SDK does, with its number, for example `chroot (syscall 61)`, or a Mach trap with its
negative number, for example `swtch_pri (mach trap -59)`. A program that waits in a call retrace
doesn't model may also stop here: `sched_yield`, `clock_sleep_trap` and `mach_wait_until` do.

The filesystem and process calls real programs make most (`unlinkat`, `symlink`, `ftruncate`, `fsync` and
their neighbours) and `readv`, `writev`, `preadv` and `pwritev` are modelled. These still stop here:

- A `flock` that would wait for a lock another descriptor or process holds (`flock (syscall 131) on fd N
  would wait for a lock another descriptor or process holds`).
- A `readv` or `writev` on a guest pipe whose later iovec entry is unreachable (`... with an unreachable
  entry after the first, on guest pipe fd N`). That's measured natively for `readv`, and a `writev` is refused
  the same way. So is an iovec array that splits into more than 1024 host entries.
- A length argument larger than the memory behind its buffer, for example a `sysctl` `*oldlenp` or a
  `stat64_extended` `*xsecurity_size` past its buffer's backing (`syscall 341 was given a length of …`).
  Natively the call may succeed, because the kernel writes only what it needs, but retrace can't size the
  memory it must watch. Pass the buffer's real size.
- A Sandbox check retrace doesn't answer (`a Sandbox check for "mach-lookup": retrace answers only
  "syscall-unix" and "file-write-data"`). `curl` stops here, and so does a program that looks up a host name
  with `getaddrinfo`, at the check for `"process-fork"`.
- Any `__mac_syscall` other than the ones programs were measured making: AMFI's dyld policy, two Sandbox
  calls, and Quarantine's label read and write on a descriptor (which `copyfile` makes when it copies onto an
  existing file, as Rust's `std::fs::copy` does). A Quarantine call on a guest kqueue stops here too.
- An `ffsctl` with any command other than the one `copyfile` was measured making (`ffsctl (syscall 245) with
  command 0x…`).
- `chroot`, which is privileged and stays out of scope for good.

`socketpair` of a Unix-domain stream pair runs, which is what tokio's runtime needs, and the pair
is a guest object like a pipe: `poll`, `select` and the kqueue filters (with `EV_CLEAR` and `EV_RECEIPT`) see
it. What still stops here, each line naming the call and its descriptor:

- A `socketpair` of another type or domain (`socketpair of SOCK_DGRAM: only a stream pair is modelled`,
  or `socketpair of domain … succeeded on the host and is not modelled`). Natively a datagram pair works,
  but retrace has no model of datagram boundaries.
- On a socket pair end, `shutdown`, `sendmsg` (any: its msghdr iovec isn't translated, and with control data an `SCM_RIGHTS` descriptor would also carry a
  host number), `sendmsg_x`, and `setsockopt` of `SO_SNDBUF`, `SO_RCVBUF`, `SO_SNDLOWAT` or `SO_RCVLOWAT`,
  because the model's buffer constants would go stale (`… on guest socket fd N is not modelled`).
- `fcntl(F_SETFL)` on a guest pipe or socket end with a status flag beyond `O_NONBLOCK`, `O_APPEND` and
  `O_ASYNC` (`fcntl(F_SETFL, 0x…) on guest fd N: a status flag … is not modelled`).
- `bind` of a datagram socket, or of a Unix-domain socket path: a listener is modelled for TCP over IPv4 and IPv6
  only (`bind of a datagram socket (fd N): only stream sockets are modelled`). Serve over TCP, or run the
  program natively.
- On a TCP connection inside the program, `setsockopt` of `SO_SNDBUF`, `SO_RCVBUF`, `SO_SNDLOWAT` or
  `SO_RCVLOWAT`, because the model's buffer sizes would no longer match the host's, and `sendmsg` and `sendmsg_x`
  (any), because a message header's iovec isn't translated. Use `send`, `sendto`, `write` or `writev`.
- `recvmsg` and `recvmsg_x` on any socket, because they write through the message header's iovec, which retrace doesn't
  translate (`recvmsg (syscall 27), which writes through a pointer inside a struct`). Use `recv`, `recvfrom`, `read` or
  `readv`.
- On a connection to a program outside this one, a `sendmsg` that the host takes only part of, because its message
  header's iovec isn't translated and a message can't go in pieces (`sendmsg on fd N, connected to a program
  outside this one, would have to go in pieces: its message's buffers are not translated`). A message the host takes
  whole runs. Use `send`, `sendto`, `write` or `writev`, which go in pieces.
- On a connection to a program outside this one, a blocking `writev` with an unreachable entry after the first, or a
  `sendmsg` with a name or control data, that finds the other program's end full (`writev (syscall 121) on fd N,
  connected to a program outside this one, found the other end's socket full in a call retrace cannot send in pieces
  (an entry after the first is unreachable): natively the kernel queues the first entry's bytes and answers EFAULT at
  once`). With room in the socket both run as natively, and a `writev` with an unreachable entry answers `EFAULT` with
  the first entry's bytes sent. Pass `writev` only entries that are mapped, or use `write`.

A client that connects to a numeric address and a server and client in the same program record and replay. A
datagram pair isn't modelled.

## Mach messages

The program sent a Mach message, a request to the kernel or a system service through a port, that
retrace doesn't answer yet. The line names the message's id (`msgh_id`). Programs that talk to
system services, such as I/O Kit or an XPC service, reach this.

## Process creation

A program may start a child process with `posix_spawn` (what `system()`, `popen()` and Rust's
`std::process::Command` reach through libc), wait for it with `wait4` and signal it with `kill`. retrace
starts the child on the host as the program asked, with the descriptors, arguments, environment, signal
dispositions and signal mask the program gave it, and records the spawn, the wait and the kill. The child
runs natively and isn't recorded, unless it is one of the program's own binaries and the run is `retrace
record --children` or a `retrace test` rerun of a failing test (or `RETRACE_CHILDREN=1`), and a replay
starts no process. What the child writes straight to an inherited standard output or error is shown while
recording and isn't in the recording. These shapes stop here, each naming itself in the line:

- A `posix_spawn` of a child while the program has a `SIGCHLD` handler installed: running the handler when
  the child exits would be an asynchronous signal, which isn't modelled. The line reads
  `posix_spawn of a child process while a SIGCHLD handler is installed (syscall 244)`.
- A `posix_spawn` of a child while `SIGCHLD` is ignored or `SA_NOCLDWAIT` is set: natively the kernel reaps the
  child itself and `wait4` answers `ECHILD`, which isn't modelled.
- A `sigaction(SIGCHLD)` that installs a handler, `SIG_IGN` or `SA_NOCLDWAIT` while a child the program started
  is unreaped (`sigaction(SIGCHLD) installing a handler, SIG_IGN or SA_NOCLDWAIT while a child process this
  program started is unreaped`): the handler would run, or the kernel would reap the child, when it exits. Install
  the handler before the first spawn and the spawn stops instead, or wait for the child first.
- A `kill` to a child the program already waited for (`kill to a reaped child`): the pid may belong to
  another process by now. A `kill` to a pid that isn't a child of the program stops under
  [Signals](#signals).
- A spawn that gives the child a descriptor retrace has no host descriptor for (a guest kqueue), a close
  action on a descriptor the program has closed, or a binary preference with a cputype.
- A `posix_spawn` attribute or extension outside the list below (`POSIX_SPAWN_SETPGROUP` is accepted for a
  child), named by value.
- A `kevent` on an end of a pipe a child holds (`kevent on a child's pipe`): the child's writes never pass through
  a call of the program's, so the model can't tell when the end is ready. `poll`, `select` and `pselect` over such a
  pipe are fine (retrace makes the one call on the host and records the answer), unless the set also holds a guest
  kqueue, or `pselect` carries a signal mask. A set that also holds a socket is answered from retrace's model: the
  host is asked, without waiting, about the pipe, and the call parks if nothing is ready.
- A spawn that gives the child an end of a socket pair, a listening socket, an end of a TCP connection whose
  other end is in the program, or a pipe a kqueue already watches: refused before the child starts
  (`posix_spawn of a child process that receives descriptor N, a listening socket: …`). What the child did with
  the descriptor would not reach retrace's model of it. Don't hand it over: let the child connect to the listener's port.
  An end connected to a program outside this one may be handed over.
- A blocking read on a child's pipe, or a poll over child pipes alone, holds every other thread of the program until
  the child acts, so a program whose own other thread must act first waits until the child exits or the call's
  timeout.
- A `fork` under `retrace test`: `fork (syscall 2): a child that is a copy of this program`. Rust's `Command`
  takes fork+exec when a program name has no slash and the child's environment is cleared and set, so a test that
  does that stops here and runs natively after the `not recorded` line. Plain `retrace record` answers `fork` with
  `EAGAIN` instead and goes on.
- `waitid` and `vfork`. Under `retrace record`, `fork` returns `EAGAIN`, and what the program does next with that
  error is up to it.

The child gets only the descriptors the spawn's file actions name and the program's standard descriptors still open (a stdout the program redirected to a file or pipe is inherited, one it closed is not),
whatever their close-on-exec flag: a descriptor the program didn't name that natively would be inherited
isn't. Rust's `Command` never relies on that.

A program may replace its own image: `execve`, a `posix_spawn` with `POSIX_SPAWN_SETEXEC` and a
`#!` script (one level) run in place, recorded and replayed. These shapes of exec stop here, each
naming itself in the line:

- An x86_64-only image, which macOS runs under Rosetta, and a universal binary with no arm64 slice.
- A static image (one with no dynamic linker), a setuid or setgid file, and an image whose segments
  overlap retrace's own low memory, the commpage or the shared region, aren't 16 KiB aligned or end past
  2^36 bytes.
- An image whose load commands can't be walked (a command that's too short or runs past the end of the
  file). Natively the kernel accepts such an `execve` and then kills the process with `SIGKILL` (exit 137),
  so there's no error to answer. A file too short to hold a Mach-O header, or without the magic, answers
  `ENOEXEC`, as natively. A set-id `#!` script is refused under the setuid/setgid rule above, although
  macOS by default runs one without the privileges.
- Arguments and environment together past retrace's 128 KiB start-stack limit (past 1 MiB the call returns
  `E2BIG`, as natively).
- A `posix_spawn` attribute or extension retrace doesn't model, named by value: a flag other than
  `SETEXEC`, `SETSIGMASK`, `SETSIGDEF` or `CLOEXEC_DEFAULT` (and, for a child, `SETPGROUP`), a binary preference with no arm64 entry, a
  non-default priority, memory-limit, QoS or jetsam field, port actions, MAC, coalition, persona or
  credential extensions, a subsystem root, a conclave id, a fileport `dup2` action, and an `addinherit_np`
  of a guest kqueue. macOS accepts all of these, so the wall is retrace's limit.
- A `posix_spawn` with `chdir` file actions from a working directory retrace can't save (one the
  program made unreadable or deleted): the line reads `the working directory couldn't be saved for a chdir
  file action`.
- `__mac_execve`.

A dylib, bundle or object file given to exec, a nested `#!`, a missing file and a bad pointer return native's
errno instead. They aren't walls. A signal the new image would be stopped by stops the recording under
[Signals](#signals), because stopping a process isn't modelled.

- A `posix_spawn` of a child while more than 16 MiB of writable shared file mappings are live (`posix_spawn while more
  than 16 MiB of writable shared file mappings are live`): a child can store into them through a mapping of its own,
  which only comparing them whole at every system call would show, and above this that costs too much. Unmap the file,
  or close the database, before starting the child.

With Xcode selected, `/usr/bin/git`, `/usr/bin/python3` and the other xcrun shims run
`xcodebuild -license check` as a child first when xcrun's cache is cold, which ends at this wall. With a
warm cache they exec the real tool in place. Run the tool itself (`$(xcrun -f git)`) or select the Command
Line Tools (`DEVELOPER_DIR=/Library/Developer/CommandLineTools`).

## Signals

The program used a signal in a way retrace doesn't model yet. These reach it today:

- A signal raised while blocked, whose default action ends the process when it's unblocked (a signal that is
  not blocked, with such an action, ends the process at the raise, whatever its target is doing).
- A handled signal sent to a thread blocked in a condition variable (`psynch_cvwait`), a mutex
  (`psynch_mutexwait`), `poll`, `select` or `pselect`, or a parked workqueue thread (`a handled signal
  (SIGUSR1) to thread N, blocked in psynch_cvwait: delivery there isn't modelled`). Natively the signal is
  delivered at once and the wait returns early. The kernel's return for a condition variable or mutex carries
  an effect on its sequence word that retrace doesn't reproduce. A multi-thread tokio program that
  signals itself while `main` waits in `block_on` reaches this: a process-directed signal goes to main first.
- A handled signal sent to a thread blocked in `accept`, `read`, `recv`, `write` or `send` on a TCP connection,
  whether its other end is inside the program or in another program (`a handled signal (SIGUSR1) to thread N,
  blocked in recv on a socket: whether the call is interrupted or restarted is not modelled`). Natively the call
  either returns `EINTR` or restarts, depending on the handler's `SA_RESTART`, and retrace doesn't model which.
  Block the signal on that thread, or give the call a non-blocking descriptor and `poll` it.
- A hardware fault on a thread that has its signal blocked, which the program didn't survive natively either.
- `kill` with a signal other than 0 to another process.
- `terminate_with_payload`, which ends a process by its pid.
- `setitimer` or `getitimer` on `ITIMER_VIRTUAL` or `ITIMER_PROF`, which count CPU time the synthetic clock doesn't have (`only ITIMER_REAL is modelled`).
- A signal sent to the process (`kill(getpid(), …)`, a timer's `SIGALRM`) when the main thread has exited and every other thread masks it.
- A stop signal (`SIGSTOP`, `SIGTSTP`, `SIGTTIN`, `SIGTTOU`) pending at an exec that would stop the new image (`… pending at exec, which stops the new image: stopping a process is not modelled`).
- A signal blocked, raised and then unblocked at its default action, which ends the recording where native exits 128 plus the signal.

`pause()` and `sigsuspend()` wait for a signal and return `EINTR` after its handler, `ITIMER_REAL` (so
`alarm`) runs on the synthetic clock, a signal ends a `sleep` early, and `kill` with a signal number outside 0 to 31
returns `EINVAL`, as natively. A `pause()` that nothing can ever signal is the deadlock case under
[Threads](#threads).

A handler installed with `signal()`, `kill(pid, 0)` and `pthread_kill(thread, 0)`, and
`abort_with_payload` (which dyld calls when a library is missing) run as they do natively.

`longjmp` and `siglongjmp` run, out of a signal handler on an alternate stack too. retrace works out whether a
thread is on its alternate stack from the stack pointer, so a program that sets that flag by hand (`sigreturn`
with `UC_SET_ALT_STACK`) and then asks `sigaltstack` sees it clear, where natively it reads set.

## Threads

The program's threads reached a state retrace can't schedule, or a wait retrace doesn't model.
A contended `pthread_mutex` (`psynch_mutexwait`), `semaphore_timedwait_trap` (-38, which
Rust's test harness uses), `swtch_pri` (-59) and `thread_switch` (-61) are modelled. What still stops
here: a contended `os_unfair_lock` or any `__ulock_wait2` (544), the mach semaphore traps
`semaphore_signal_all_trap` (-34), `semaphore_signal_thread_trap` (-35), `semaphore_wait_signal_trap`
(-37) and `semaphore_timedwait_signal_trap` (-39), a wait on a semaphore that was destroyed, a
`pthread_mutex` with the fairshare policy, a condition-variable wait that carries a mutex, a
`thread_switch` with an option other than none, depress or wait, and a `proc_pidinfo` thread lookup
by thread id, or a program that creates more than 65,535 threads over its run (retrace never reuses a thread id).

A duplicated kqueue is one kqueue, and `poll`, `select` and `pselect` over a program's own pipes, socket pairs and
TCP connections, and over connections to other programs, are modelled. A set that holds a listener, a connection to another
program or a pipe a child holds can also hold a terminal, a file, `/dev/null` or an inherited pipe: the host answers those, as it
does the connection, so a client that waits on its standard input and a socket runs. What stops here: `poll`, `select` or
`pselect` on a descriptor that isn't a guest pipe or socket end (a file, a terminal) when none of the set's descriptors is one of
those, `pselect` with a signal mask, a write end in a `select` read set or a read end in a write
set, a `poll` over 4096 entries, closing a descriptor a blocked `poll` or `select` watches, closing the kqueue
descriptor a `kevent` waiter blocks on, a `kevent` with an event list on a kqueue another thread is blocked on
(a call whose own changes answer it with receipts or errors, as mio's register and wake do, takes no event and
doesn't stop), and an `EVFILT_USER` add that carries both `EV_DISABLE` and
`NOTE_TRIGGER`. Each line names the call and its descriptor. A `bind` of a datagram or Unix-domain socket, or
a socket pair of another type, stops under [Syscalls](#syscalls).

A read or write on a guest pipe or socket pair that would wait for another thread stops here. (A TCP connection
doesn't, whether its other end is inside the program or in another program: a blocking call on it parks its thread
until the other side acts, as natively.)
A blocking `read` on an empty guest pipe or socket pair end whose other side is still open, and a blocking write
larger than the free room (65536 bytes for a pipe from empty, 8192 per direction for a socket), end with
`read on guest pipe fd N would wait for another thread to write` (or `write of N bytes on guest socket fd
M would wait for another thread to read`, `… blocking I/O between threads isn't modelled`). Natively the
call blocks until another thread feeds or drains the end and then completes. Setting `O_NONBLOCK` first (tokio
and mio do) avoids it. Two more walls land here: a blocking `recv` with `MSG_WAITALL` for more bytes than are held, on a
guest socket pair end whose peer is open (`… with MSG_WAITALL would wait for N more bytes …`), and a guest end whose byte count
the model lost, for example after a read that returned more than it counted (`socket N: the byte count is unknown`). Lifting this needs a block-and-retry model, which would make the
blocked thread runnable when the call can complete.

A connection to or from a program outside this one (another process, such as a child the program starts) goes to
the host and is waited on as natively: a blocking `accept`, `read` or `write`, a `kevent`, a `poll` and a `select`
park the calling thread while the program's other threads and timers run, and the thread wakes when the other
program answers. The recording keeps each answer, so a replay starts no process. Two walls stand beside that, and a
third, a `sendmsg` that would have to go in pieces, is under [Syscalls](#syscalls):

- `kevent on fd N: the host refused to watch this connection to another program (<errno>), so its readiness cannot
  be recorded`: retrace mirrors a kqueue's filters on such a connection into a kqueue on the host, and the host
  would not take a registration the program's kqueue accepted. The errno is the host's reason. A program can reach
  it with an `EV_ONESHOT` filter that has fired on the host but has not been delivered yet, and that the program
  then deletes: natively the delete fails with `ENOENT`.
- `kevent change N: (ident 0x…, filter …, flags 0x…, fflags 0x…, data 0x…): EV_ONESHOT on a listening socket's
  filter is not modelled`: a listening socket registered with `EV_ONESHOT`, whether its clients are inside the
  program or outside it. Register it without `EV_ONESHOT`.

A connection inside the program can stop at its listener's queue: `connect on fd N: the listener's backlog is
full; waiting for a slot is not modelled` (a `listen` backlog the program set, with more connections than that
waiting for `accept`). Natively the connect waits for the server to accept one. Accept sooner, or raise the
backlog.

A handled signal that arrives while a thread waits in `poll`, a condition variable or a mutex stops the
recording here too (see [Signals](#signals)). A signal that ends a `sleep`, a `sigsuspend`, a semaphore wait
(`x0` 14, called again) or a `kevent` (`EINTR`) doesn't: it runs its handler and the call returns
as natively. A signal that's pending at any other wake
is listed under [Signals](#signals).

One case is special: every thread is blocked and nothing is left to wake any of them. Natively that
program would hang forever, so the line says so. It also names a thread blocked in `sigsuspend`
(`thread N waits in sigsuspend for a signal nothing can send`), which is what a `pause()` with no timer and no
sender is. If the same program doesn't hang outside
retrace, that's a bug in retrace: please report it. A handled signal to a thread blocked in `poll`, a condition variable or a mutex is refused
when it's raised (see [Signals](#signals)).

A program that spins forever waiting for another thread, without blocking, isn't a wall for a plain
`retrace record`: it hangs under retrace, where natively the other thread would run on another core. Nothing in the recording tells a spin
from slow work, and reading the wall clock into it would make recordings differ from run to run. What the
recorder does with the clock is below, and none of it is in a recording.

The recorder does read the host clock for one thing, a single stderr line. A thread that
runs for 20 seconds of real time without blocking, while other threads are ready to run, prints
`retrace: thread N has run for 20 s without blocking while thread(s) … are ready to run`, once per
time that thread was picked to run. The line is control-plane only: it's in no recording, replay
never prints it, and the recording goes on. It means the program is probably waiting for one of
those threads, which retrace won't run until this one blocks. The fix is preemption, which is
not planned.

Under `retrace test` the recorder goes one step further, on record only. From the 20 seconds on it samples the
thread's registers every 10 ms of real time, and when the same registers recur it hashes the guest's memory, at
most once a second. If the registers and the memory are the same at two points at least a second apart, with no
system call or trap in between, the thread can never leave its loop and the recording ends at this wall (the
only case where a spin is one), naming
the thread and the time between the two points. A loop that changes a register or a byte each pass is never
proven, so it runs on to the time budget, then natively.

## Memory

The program asked for a kind of memory mapping retrace doesn't support yet, such as an unmodelled
use of `MAP_JIT` memory, or a write to the per-thread JIT protection register with a value retrace
doesn't admit. Other memory walls are a `vm_remap` or `mach_vm_map` option retrace doesn't model, a
fixed mapping that straddles an existing one.

Shared file mappings stop here where another process and the program cannot both be followed exactly, each line naming
the file:

- `another program changed <file> where this program had stored`: both wrote the same 4 bytes since they were last
  compared. Which came last is not known, and retrace writes nothing over the other's bytes.
- `has written ... for a second without a pause`: another process writes a shared memory object the program maps, with
  no moment in which all of it could be read as it stood.
- `two of its shared mappings hold`: the program stored into a part of a file that 2 of its own mappings hold. Each is
  a copy, and neither would see the other's stores.

A bad pointer the program passes to a call gets the error it gets natively, usually EFAULT, and the recording goes on.

malloc's reclaim ring is the other source. macOS's malloc queues freed large blocks in a ring the kernel
empties, and retrace empties it when the program asks. A ring macOS would kill the program over stops the
recording here instead: unreadable indices or entries, more entries than the ring holds, an entry that
frees memory that isn't all mapped, or an entry of a kind macOS doesn't define.

## Exceptions

The program ran an instruction retrace can't run or record, such as one of Apple's AMX matrix
instructions, or read a system register retrace doesn't model. The line names the instruction, its
address and its exception class.

The traps a program uses to stop itself are recorded as crashes with native's signal and
exit status: `brk` (Swift's and Rust's runtime checks, SIGTRAP, 133), `udf` and `hlt` (SIGILL, 132),
and a misaligned PC or stack pointer (SIGBUS, 138).

## macOS version

retrace runs on macOS 26 and 27, at any point release. 27.2 and 26.5.2 are the measured builds, and other point releases are untested. On another major every command ends at one line, `macOS <product> (<build>) is not supported: retrace runs on macOS 26 and 27`, with exit 4, before any VM exists.

Every recording of a dynamic program carries the macOS version, build and shared-cache UUID of the Mac that made it, and **such a recording replays only on the macOS build that made it**. A static recording carries no UUID and isn't pinned. Replaying one on a Mac with a different shared cache is refused with `<trace> was recorded on macOS <product> (<build>) with a different shared cache`, exit 2. A recording of a format older than the one before this is refused by its format.

retrace reads the dyld shared cache's own header to find its files, and checks each file against the subcache table there. A cache laid out in a way retrace hasn't met is refused, exit 4, with `has a shared cache retrace does not recognise: <why>`, naming the host's macOS version and build, rather than mis-read.

The guest's physical address space is 40 bits (1 TiB), because macOS 27's malloc reserves 24 GiB at a random address above 448 GiB. A Mac whose hypervisor allows fewer than 40 bits (`hv_vm_config_get_max_ipa_size`) is refused before any VM is made, exit 4, with `this Mac's hypervisor allows a <n>-bit guest address space and retrace needs 40 bits`. A guest that maps FIXED at or past 1 TiB still gets the wall or `EINVAL` it got at 64 GiB before.

## Incomplete recordings

A recording that stopped at a wall, or whose recorder was killed, has no end: no exit, crash or
fatal signal. `retrace replay` runs it to where it stops, prints the program's output up to there,
then one line, and exits with status 4:

    retrace: incomplete recording: it ends at landmark 342 (pc 0x1804b5478) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#incomplete-recordings

A recorder stopped (Ctrl-C, a kill) while every thread of the program waited, one of them on another program (an `accept`, a `recv`, a
`kevent` or `poll` on such a connection), leaves such a recording too, and the line gives the landmark, as for any other.

The line names the wall when replay meets it itself, in code the recording and the replay share, such as:

    retrace: incomplete recording: it ends at semaphore_signal_trap (-33) on port 0x1003 found 2 waiters parked ([1, 2]), but -33 wakes exactly ONE. ... - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#incomplete-recordings

Otherwise it names the last landmark it replayed and that landmark's address, as it does for a
recording whose recorder was killed. A call that stops at the first form is `chroot`: the recording
ended before it, so replay has nothing to meet. A difference before that point is still a divergence, with exit status 3.

A recording whose tail was torn, because the recorder was killed in the middle of a write or the
disk filled up, is the same case: retrace drops the torn tail, the recording then has no terminal
event, and replay ends at its last whole landmark with this line.

A child process the program killed (`kill` with SIGKILL, or with a signal that ends a process by default) leaves a
recording of this kind too, because the signal ended its recorder. Under `record --children` that recording is kept with
the other children's, under its final name `<parent>.child-<pid>.retrace`, and replays to its last record. When the parent's recording shows the kill, the line
says so:

    retrace: incomplete recording: it ends at landmark 422, where its process was killed by the program that started it (t.bin.child-60062.retrace at landmark 433) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#incomplete-recordings

The first landmark is where the child's own recording ends, and the one in parentheses is where the parent's recording
has its `kill`. A recording moved away from its parent's, or one the parent's recording shows no kill for, gets the first
form.

A child that was ending by itself when the `kill` landed, such as a server that exits after one request and a test
that kills it a moment later, may have been writing the last part of its recording, the memory it ended with. Its
recording is then cut back to before its exit and reads as killed, like any other. Only an exit is cut back. A child
whose crash or fatal signal was being written down is not kept: the run is reported as not fully recorded, `it was
killed while its crash (SIGSEGV) was being recorded`. When the process is one that a server started, and the server
was still running when its test ended, the rest of the run is kept and one line says so: `child <pid> of child <pid>
(<the server's program>) was killed while its crash (SIGSEGV) was being recorded; its recording is not kept`.

A child process that is still running when the program that started it ends, a server a test never stopped for one,
leaves such a recording under `retrace test`, which ends what still runs: it is kept with the others and stops where the
process was. A parent's recording cannot show that a child was still running, only that the parent's program ended
without killing it or collecting its exit, so that is what the line says:

    retrace: incomplete recording: it ends at landmark 422, where its process stops: the program that started it (orders.4242.retrace) ended without killing it or collecting its exit - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#incomplete-recordings

A child that had already stopped by then, at a wall or ended by another program, and was not collected gets the same
line. Plain `retrace record --children` ends nothing that would go on by itself. It knows at that moment whether the
child is there, and reports one that is as not fully recorded, `it was still running when the program that started it
ended` (`when the recording of the program that started it ended`, where that program stopped at a wall). The child goes
on recording until it ends.

`retrace debug` and `retrace gdbserver` open every incomplete recording whose records are intact, walled, killed or
stopped, and say how it ends. In `retrace debug`'s summary the line `ended: ...` has one of three forms, and in JSON
the summary has an `ended` object in place of `ending`:

- `killed by the program that started it (<parent> at landmark <m>)`, in JSON `{"kind": "killed", "parent": "...",
  "at": <m>, "landmark": <n>}`;
- `stopped at a wall: <the wall>`, in JSON `{"kind": "wall", "line": "..."}`, when replay meets the wall itself, as in
  the second line above;
- `it stops without an ending: its process was killed, or its recorder stopped`, in JSON
  `{"kind": "stopped", "landmark": <n>}`. A recorder that stopped of its own bug, or at a wall replay does not meet (such
  as `chroot`), cannot be told from one killed by a program outside the run, so this form covers them. For a child whose
  parent's recording shows that its program ended without killing it or collecting its exit, the line says that instead,
  `it stops without an ending: the program that started it (<parent>) ended without killing it or collecting its exit`,
  and the object has a `parent` too.

A kill the parent's recording shows is what ended the process, and the first form is the answer even when replay also
meets a wall at the end: a process killed while it waited in a call nothing would wake (a `pause`, say) ends at the
deadlock wall in replay. A signal counts as a kill when its default action ends the process, SIGKILL included; a
SIGSTOP, SIGTSTP, SIGCONT, SIGTTIN or SIGTTOU the parent sent does not. A child its parent neither
killed nor collected may have waited in such a call too, so there the last form is its answer in place of the deadlock
wall; at any other wall the wall is.

Positions run to the last record. A command that needs a position past it (`continue`, a step into it, a `goto` beyond
it) stops at the last record and prints `the recording ends here: <how>`, with the same text, and `gdbserver` answers
the same words as an exception stop on the thread that made the last record, with its registers and its stack, and keeps the session, so lldb can still go backward.

A recording without an ending holds nothing of the final memory, so replay's comparison of the program's memory at the end does not
happen for it. Every recorded event is still checked as it is replayed.

What a killed recording can lack is the call its process was in when its recorder died. Each record is written to the
file before the program goes on, so every call that returned is there. A send is the exception in one narrow place:
the host takes the bytes, and the record is written a moment later. Between the two, a kill loses the record of a send
the other program has already read. That gap is short: over 22 sends to programs outside the run, in an unoptimised build, it
ran from 11 to 84 microseconds, with a median of 28.
