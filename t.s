    .text
    .globl fib
fib:
.L0:
    addi sp, sp, -32
    sd ra, 24(sp)
    sd s0, 16(sp)
    sd s1, 8(sp)
    sd s2, 0(sp)
    addi s0, sp, 32
    addi s1, a0, 0
    addi t0, zero, 0
    sub t0, s1, t0
    sltiu t0, t0, 1
    bne t0, zero, .L1
    jal zero, .L2
.L1:
    addi t0, zero, 0
    addi a0, t0, 0
    ld s2, 0(sp)
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
.L2:
    addi t0, zero, 1
    sub t0, s1, t0
    sltiu t0, t0, 1
    bne t0, zero, .L4
    jal zero, .L5
.L3:
.L4:
    addi t0, zero, 1
    addi a0, t0, 0
    ld s2, 0(sp)
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
.L5:
    addi t0, zero, 2
    sub t0, s1, t0
    sltiu t0, t0, 1
    bne t0, zero, .L7
    jal zero, .L8
.L6:
    jal zero, .L3
.L7:
    addi t0, zero, 1
    addi a0, t0, 0
    ld s2, 0(sp)
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
.L8:
    addi t0, zero, 1
    subw t0, s1, t0
    addi a0, t0, 0
    jal ra, fib
    addi s2, a0, 0
    addi t0, zero, 2
    subw t0, s1, t0
    addi a0, t0, 0
    jal ra, fib
    addw t0, s2, a0
    addi a0, t0, 0
    ld s2, 0(sp)
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
.L9:
    jal zero, .L6
    .globl main
main:
.L14:
    addi sp, sp, -32
    sd ra, 24(sp)
    sd s0, 16(sp)
    sd s1, 8(sp)
    addi s0, sp, 32
    jal ra, getint
    addi t0, zero, 0
    slt t0, t0, a0
    xori t0, t0, 1
    bne t0, zero, .L15
    jal zero, .L16
.L15:
    addi t0, zero, 0
    addi a0, t0, 0
    jal ra, putint
    addi t0, zero, 10
    addi a0, t0, 0
    jal ra, putch
    addi t0, zero, 0
    addi a0, t0, 0
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
.L16:
    jal zero, .L17
.L17:
    addi t0, zero, 10
    slt t0, t0, a0
    bne t0, zero, .L18
    jal zero, .L19
.L18:
    addi t0, zero, 10
    addi s1, t0, 0
    jal zero, .L20
.L19:
    addi s1, a0, 0
    jal zero, .L20
.L20:
    jal ra, starttime
    addi a0, s1, 0
    jal ra, printFibSequence
    jal ra, stoptime
    addi t0, zero, 0
    addi a0, t0, 0
    ld s1, 8(sp)
    ld s0, 16(sp)
    ld ra, 24(sp)
    addi sp, sp, 32
    jalr zero, ra, 0
    .globl printFibSequence
printFibSequence:
.L10:
    addi sp, sp, -448
    sd ra, 440(sp)
    sd s0, 432(sp)
    sd s1, 424(sp)
    sd s2, 416(sp)
    sd s3, 408(sp)
    addi s0, sp, 448
    addi s2, a0, 0
    addi s1, s0, -400
    addi t0, zero, 0
    addi s3, t0, 0
    jal zero, .L11
.L11:
    slt t0, s3, s2
    bne t0, zero, .L12
    jal zero, .L13
.L12:
    addi a0, s3, 0
    jal ra, fib
    addi t1, s1, 0
    addi t0, zero, 4
    mulw t0, t0, s3
    add t0, t1, t0
    sw a0, 0(t0)
    addi t0, zero, 1
    addw t0, s3, t0
    addi s3, t0, 0
    jal zero, .L11
.L13:
    addi a0, s2, 0
    addi a1, t1, 0
    jal ra, putarray
    ld s3, 408(sp)
    ld s2, 416(sp)
    ld s1, 424(sp)
    ld s0, 432(sp)
    ld ra, 440(sp)
    addi sp, sp, 448
    jalr zero, ra, 0
