// M64: a syscall whose x0 lies in Hypervisor.framework's SMCCC window (0xC1xx_xxxx). The box must see x0
// untouched at the stop: getpid ignores it, so the value is only observable through the trap.
.section __TEXT,__text
.global _start
.p2align 2
_start:
    movz x0, #0x3000
    movk x0, #0xc112, lsl #16   // x0 = 0xC112_3000
    mov  x16, #20               // SYS_getpid
    svc  #0x80
    mov  x0, #0
    mov  x16, #1                // SYS_exit
    svc  #0x80
