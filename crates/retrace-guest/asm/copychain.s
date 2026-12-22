// One value, 0x5_0000_0000, is stored, loaded, moved through a general and a SIMD&FP register, and copied from memory to memory twice, by the
// instruction: src -> dst[0] -> dst[1]. write(1, &dst[1], 8) publishes the address, then exit(0). The value's upper half is 5 and its lower half 0,
// so a copy that is followed through the wrong bytes shows in them. Then a number that the program starts with is copied to dst[2].
.section __TEXT,__text
.global _start
.p2align 2
_start:
    adrp x1, src@PAGE
    add  x1, x1, src@PAGEOFF
    adrp x2, dst@PAGE
    add  x2, x2, dst@PAGEOFF
    mov  x5, #5
    lsl  x5, x5, #32                // step 5: the value is computed
    str  x5, [x1]
    ldr  x9, [x1]                   // step 7
    mov  x3, x9
    fmov d1, x3
    str  d1, [x2]                   // step 10
    ldr  d2, [x2]
    str  d2, [x2, #8]               // step 12
    ldr  x6, [x1, #32]
    str  x6, [x2, #16]              // step 14
    mov  x0, #1
    add  x1, x2, #8                 // &dst[1]
    mov  x2, #8
    mov  x16, #4                    // SYS_write(1, &dst[1], 8)
    svc  #0x80
    mov  x0, #0
    mov  x16, #1                    // SYS_exit(0)
    svc  #0x80
.section __DATA,__data
.p2align 3
src: .space 8
dst: .space 24
own: .quad 7
