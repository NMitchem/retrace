// M63: a descriptor operand is its register's low 32 bits. `fdwidth_dyn` issues `read`, `write`, `fcntl(F_GETFL)`
// and `close` through a raw `svc` with garbage in the upper half of the descriptor register, on a pipe and on a
// regular file, then reuses the closed number. Before the width was one rule, the forwarded call acted on the real
// descriptor while the box's models (the fd table, the guest pipe's open count) updated a descriptor that does
// not exist, so a close left the slot open and a read after it waited or reused the wrong number. The output is
// dup2's target and F_DUPFD's minimum (M63 final M7) carry garbage too. The output is compared with native's, and pinned by value so the controls (the reuse lines) cannot both be 0.
mod util;

fn run(prog: &str, args: &[&str]) -> util::Bounded { util::run_bounded(prog, args, &[], 120) }

#[test]
fn a_descriptor_with_garbage_in_its_upper_half_is_the_low_32_bits() {
    let file = std::env::temp_dir().join(format!("retrace-fdwidth-{}", std::process::id()));
    let f = file.to_str().unwrap();
    let nat = run(retrace_guest::FDWIDTH_DYN, &[f]);
    assert_eq!(nat.code, Some(0), "native: {}", nat.stderr);
    let native = String::from_utf8_lossy(&nat.stdout).into_owned();
    let want = "pipe write=3\npipe getfl read end=0 write end=1\npipe read=3 abc\npipe close write=0\n\
                pipe read after the write end closed=0\npipe write on the closed end=-9\npipe close read=0\n\
                a closed number is reused: 1\nfile getfl=2\nfile write=5\nfile close=0\nfile read after close=-9\n\
                file reopened on the same number: 1\nfile read=5 hello\nfile close=0\n\
                dup2 to a slot with garbage above it=20\nread through the dup=5 hello\n\
                F_DUPFD with a minimum with garbage above it=30\nclose the dups=0 0 0\n";
    assert_eq!(native, want, "native");
    let _ = std::fs::remove_file(&file);
    let (rec, trace) = util::record_dynamic_args(retrace_guest::FDWIDTH_DYN, &[f]);
    assert_eq!(rec.code, 0, "record: {}", rec.stderr);
    assert_eq!(String::from_utf8_lossy(&rec.stdout), want, "record's stdout is native's");
    for i in 0..2 {
        let r = util::replay(&trace);
        assert_eq!(r.code, 0, "replay {i}: {}", r.stderr);
        assert_eq!(String::from_utf8_lossy(&r.stdout), want, "replay {i}");
    }
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_file(&trace);
}
