    .text
    .globl main
main:
.L1:
    addi sp, sp, -16
    sd ra, 8(sp)
    sd s0, 0(sp)
    addi s0, sp, 16
    jal ra, myget
    fsgnj.d ft0, fa0, fa0
    fsgnj.d fa0, ft0, ft0
    jal ra, putfloat
    addi t0, zero, 0
    addi a0, t0, 0
    ld s0, 0(sp)
    ld ra, 8(sp)
    addi sp, sp, 16
    jalr zero, ra, 0
    .globl myget
myget:
.L0:
    addi sp, sp, -16
    sd ra, 8(sp)
    sd s0, 0(sp)
    addi s0, sp, 16
    jal ra, getfloat
    fsgnj.d ft0, fa0, fa0
    addi t0, zero, 2
    fcvt.d.w ft1, t0
    fadd.d ft2, ft0, ft1
    fsgnj.d fa0, ft2, ft2
    ld s0, 0(sp)
    ld ra, 8(sp)
    addi sp, sp, 16
    jalr zero, ra, 0
