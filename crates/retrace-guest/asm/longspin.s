.section __TEXT,__text
.global _start
.p2align 2
// M67: a long stretch with no system call, and two writes to look for, for the debugger's own tests of the windows it makes and of its budget.
// Landmark 1 ends at `gettimeofday`, after a short spin, a word stored in `cell` and another beside it. Landmark 2 is a spin of 600,000
// instructions.
_start:
    mov  x0, #100
loop1:
    subs x0, x0, #1
    b.ne loop1
    adrp x1, cell@PAGE
    add  x1, x1, cell@PAGEOFF
    mov  w2, #5
    str  w2, [x1]                // the word
    mov  w2, #7
    str  w2, [x1, #4]            // the one beside it
    adrp x0, tv@PAGE
    add  x0, x0, tv@PAGEOFF
    mov  x1, #0
    mov  x2, #0
    mov  x16, #116               // SYS_gettimeofday
    svc  #0x80
    movz x0, #0x93e0             // 300,000
    movk x0, #0x4, lsl #16
loop2:
    subs x0, x0, #1
    b.ne loop2
    mov  x0, #0
    mov  x16, #1                 // SYS_exit
    svc  #0x80
.section __DATA,__data
.p2align 3
cell:
    .quad 0
tv:
    .quad 0, 0
