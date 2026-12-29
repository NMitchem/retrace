#!/usr/bin/env python3
"""Single-step one case of `windows.c` natively under lldb and print its window.

    PYTHONPATH="$(lldb -P)" /usr/bin/python3 capture.py BINARY OPT CASE KIND NUMBER

The window runs from the case function's first instruction until it returns. The first line (`== O0 CASE ...`) says what the unit tests may know by
construction: the number the digits spell (`n`), where its digits are in memory (`digits`, most significant first), and where the
number was made: `origin=KIND:INDEX`, the index of the step in the window. KIND is `const` (the `movz` that makes the argument
before the case calls the formatter), `mem` (the one load before the call), `sub` (the one subtraction before it), `add` (its
last addition), `flag` (the last step that wrote the number and is neither a copy nor a load: where a comparison's answer was added) or
`none` (no step holds the whole number). The lines after it are each instruction word before it runs, then the
registers that changed since the line before (the first line has every register that is not zero), as the unit tests in
`slice.rs` read them: `WORD rN=HEX ...`, with `sp` and `nz` (the flags, N, Z, C and V as bits 3 to 0).
"""
import sys

import lldb


def is_call(word):
    return word & 0xFC000000 in (0x94000000, 0x14000000)  # bl, b


def origin(kind, rows, number=0):
    """The index of the step that made the number, from the case function's own code before it calls the formatter."""
    end = next(i for i, (word, _) in enumerate(rows) if is_call(word))
    mine = [(i, word) for i, (word, _) in enumerate(rows[:end])]
    if kind == "const":  # movz w0, #N
        return [i for i, w in mine if w & 0xFFE0001F == 0x52800000 or w & 0xFFE0001F == 0xD2800000][-1]
    if kind == "mem":  # the one load: ldr w0, [x8, #off]
        loads = [i for i, w in mine if w & 0xFFC00000 == 0xB9400000]
        assert len(loads) == 1, loads
        return loads[0]
    if kind == "sub":  # sub or subs of registers
        subs = [i for i, w in mine if w & 0x7F200000 in (0x4B000000, 0x6B000000)]
        assert len(subs) == 1, subs
        return subs[0]
    if kind == "add":  # the last add of registers
        return [i for i, w in mine if w & 0x7F200000 == 0x0B000000][-1]
    if kind == "flag":  # the last data-processing step that wrote the number: not a move, an add of 0, an extension or a mask
        for i, w in reversed(mine):
            rd = w & 31
            if (w >> 25) & 0xE != 0x8 and (w >> 25) & 7 != 5:
                continue
            copy = (w & 0x7F2003E0 == 0x2A0003E0 or (w & 0x7F000000 == 0x11000000 and (w >> 10) & 0xFFF == 0)
                    or (w & 0x1F800000 == 0x13000000 and (w >> 16) & 0x3F == 0) or (w & 0x1F800000 == 0x12000000 and (w >> 29) & 3 == 0))
            after = rows[i + 1][1][f"x{rd}"] & (0xFFFFFFFFFFFFFFFF if w >> 31 else 0xFFFFFFFF)
            if rd != 31 and not copy and after == number:
                return i
        raise SystemExit("no step wrote the number")
    return -1


def main():
    exe, opt, case, kind, number = sys.argv[1:6]
    number = int(number)
    dbg = lldb.SBDebugger.Create()
    dbg.SetAsync(False)
    target = dbg.CreateTarget(exe)
    info = lldb.SBLaunchInfo([case])
    info.SetLaunchFlags(lldb.eLaunchFlagStopAtEntry | lldb.eLaunchFlagDisableASLR)
    err = lldb.SBError()
    process = target.Launch(info, err)
    if not err.Success():
        sys.exit(f"launch: {err}")
    funcs = target.FindFunctions(case)
    if funcs.GetSize() != 1:
        sys.exit(f"{case}: {funcs.GetSize()} functions")
    start = funcs.GetContextAtIndex(0).GetSymbol().GetStartAddress().GetLoadAddress(target)
    bp = target.BreakpointCreateByAddress(start)
    process.Continue()
    thread = process.GetSelectedThread()
    assert thread.GetFrameAtIndex(0).GetPC() == start, "stopped elsewhere"
    bp.SetEnabled(False)

    rows = []
    text = None
    for _ in range(20000):
        frame = thread.GetFrameAtIndex(0)
        if frame.GetFunctionName() == "main":
            text = frame.FindRegister("x0").GetValueAsUnsigned()
            break
        pc = frame.GetPC()
        word = int.from_bytes(process.ReadMemory(pc, 4, err), "little")
        gp = frame.GetRegisters().GetFirstValueByName("General Purpose Registers")
        v = {}
        for i in range(gp.GetNumChildren()):
            c = gp.GetChildAtIndex(i)
            v[c.GetName()] = c.GetValueAsUnsigned()
        regs = {f"x{i}": v[f"x{i}"] for i in range(29)}
        regs["x29"], regs["x30"], regs["sp"] = v["fp"], v["lr"], v["sp"]
        regs["nz"] = (v["cpsr"] >> 28) & 0xF
        rows.append((word, regs))
        thread.StepInstruction(False)
    else:
        sys.exit("no return")
    process.Kill()

    # The text is "-5" for a negative number; its digits are the magnitude's.
    magnitude = str(abs(number))
    sign = 1 if number < 0 else 0
    digits = [text + sign + k for k in range(len(magnitude))]
    idx = origin(kind, rows, number)
    print(f"== O{opt} {case} n={number} origin={kind}:{idx} digits=" + ",".join(f"{a:x}" for a in digits))

    # A register that no word of the window names (as a destination, a source or a base) cannot be read by it, so
    # its value before the first step is left out; a register is kept from the step that changes it.
    named = {"x29", "x30", "sp"}
    for word, _ in rows:
        for shift in (0, 5, 10, 16):
            r = (word >> shift) & 31
            if r < 31:
                named.add(f"x{r}")
    prev = {}
    for n, (word, regs) in enumerate(rows):
        if n == 0:
            changed = [f"{k}={val:x}" for k, val in regs.items() if val and (k in named or k == "nz")]
        else:
            changed = [f"{k}={val:x}" for k, val in regs.items() if val != prev[k]]
        print(f"{word:08x}" + "".join(" " + c for c in changed))
        prev = regs


main()
