#!/bin/bash
# Rebuild windows.txt: compile windows.c at -O0 and -O2, run every case natively under lldb and write what it executed.
#     crates/retrace/tests/fixtures/windows/regen.sh
# needs Xcode's clang and lldb. The output changes only when the compiler does; the unit tests of crates/retrace/src/slice.rs read it.
set -e
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PYTHONPATH="$(lldb -P)"
: > "$here/windows.txt"
for opt in 0 2; do
  clang -target arm64-apple-macos -O$opt -g0 -o "$work/w$opt" "$here/windows.c"
  cap() { /usr/bin/python3 "$here/capture.py" "$work/w$opt" $opt "$@" >> "$here/windows.txt"; }
  for f in utoa10 utoa10_sub utoa100 utoa100_sub; do
    for n in 7 57 100 10 1 201 48 53 5243; do cap const_${f}_$n const $n; done
  done
  for f in utoa10 utoa100; do
    for n in 7 57 100 10 1 201 48 53 5243; do cap mem_${f}_$n mem $n; done
  done
  cap sub_2_1_utoa10 sub 1; cap sub_101_100_utoa10 sub 1; cap sub_200_100_utoa100 sub 100; cap sub_200_100_utoa10 sub 100
  cap sub_11_1_utoa10_sub sub 10; cap sub_2_1_utoa100 sub 1
  cap add_sub_add add 3; cap mask_sext add 201; cap halves none 4294967303; cap neg_1_6 sub -5
  cap flag_var flag 5; cap flag_plain flag 5; cap pages_var flag 1
done
