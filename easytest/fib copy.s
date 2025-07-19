.text
    .globl fib
fib:
.L0:
    addi t0, a0, 0
    addi t1, zero, 1
    slt t1, t1, t0
    xori t1, t1, 1
    bne t1, zero, .L1
    jal zero, .L2
.L1:
    addi a0, t0, 0
    jalr zero, ra, 0
.L2:
    jal zero, .L3
.L3:
    addi t1, zero, 2
    addi t2, zero, 0
    addi t3, zero, 1
    jal zero, .L4
.L4:
    slt t4, t0, t1
    xori t4, t4, 1
    bne t4, zero, .L5
    jal zero, .L6
.L5:
    addw t4, t2, t3
    addi t2, zero, 1
    addw t1, t1, t2
    addi t2, t3, 0
    addi t3, t4, 0
    jal zero, .L4
.L6:
    addi a0, t3, 0
    jalr zero, ra, 0
    .globl main
main:
.L11:
    addi sp, sp, -32
    sd ra, 24(sp)
    sd s0, 16(sp)
    sd s1, 8(sp)
    addi s0, sp, 0
    jal ra, getint
    addi s1, a0, 0
    addi t0, zero, 0
    slt t0, t0, s1
    xori t0, t0, 1
    bne t0, zero, .L12
    jal zero, .L13
.L12:
    addi t0, zero, 0
    addi a0, t0, 0
    jal ra, putint
    addi t0, zero, 10
    addi a0, t0, 0
    jal ra, putch
    addi t0, zero, 0
    ld ra, 24(sp)
    ld s0, 16(sp)
    ld s1, 8(sp)
    addi sp, sp, 32
    addi a0, t0, 0
    jalr zero, ra, 0
.L13:
    jal zero, .L14
.L14:
    addi t0, zero, 10
    slt t0, t0, s1
    bne t0, zero, .L15
    jal zero, .L16
.L15:
    addi t0, zero, 10
    addi s1, t0, 0
    jal zero, .L17
.L16:
    jal zero, .L17
.L17:
    jal ra, starttime
    addi a0, s1, 0
    jal ra, printFibSequence
    jal ra, stoptime
    addi t0, zero, 0
    ld ra, 24(sp)
    ld s0, 16(sp)
    ld s1, 8(sp)
    addi sp, sp, 32
    addi a0, t0, 0
    jalr zero, ra, 0
    .globl printFibSequence
printFibSequence:
.L7:
    addi sp, sp, -96
    sd ra, 88(sp)
    sd s0, 80(sp)
    sd s1, 72(sp)
    sd s2, 64(sp)
    sd s3, 56(sp)
    sd s4, 48(sp)
    addi s0, sp, 0
    addi s2, a0, 0
    addi s1, s0, 0
    addi t1, zero, 0
    addi s3, t1, 0
    jal zero, .L8
.L8:
    slt t1, s3, s2
    bne t1, zero, .L9
    jal zero, .L10
.L9:
    addi a0, s3, 0
    jal ra, fib
    addi s4, a0, 0
    addi t0, s1, 0
    addi t1, zero, 4
    mulw t1, t1, s3
    add t1, t0, t1
    sw s4, 0(t1)
    addi t1, zero, 1
    addw t1, s3, t1
    addi s3, t1, 0
    jal zero, .L8
.L10:
    addi a0, s2, 0
    addi a1, t0, 0
    jal ra, putarray
    ld ra, 88(sp)
    ld s0, 80(sp)
    ld s1, 72(sp)
    ld s2, 64(sp)
    ld s3, 56(sp)
    ld s4, 48(sp)
    addi sp, sp, 96
    jalr zero, ra, 0
