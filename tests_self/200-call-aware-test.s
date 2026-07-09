.text
.globl main
.p2align 2
.type main, @function
main:
.LBB_f25_1:
        # ====== Liveness BB_1 ======
        # LIVE_IN: {}
        # PRESSURE: X=3, F=0
        # ====== IRC Color Result ======
        #   %VX1 -> a0
        #   %VX2 -> a1
        #   %VX3 -> a2
        #   %VX32 -> a0
        #   %VX33 -> t3
        #   %VX34 -> t3
        #   %VX35 -> t3
        #   %VX36 -> t3
        #   %VX37 -> t3
        #   %VX38 -> t3
        #   %VX39 -> t3
        #   %VX40 -> t3
        #   %VX41 -> t3
        #   %VX42 -> t3
        #   %VX43 -> t3
        #   %VX44 -> t3
        #   %VX45 -> t3
        #   %VX46 -> t3
        #   %VX47 -> a0
        # Function entry: no arguments
        # lower_stack_slot_init start
        # lower_stack_slot_init end
        reload slot#0 -> a0
        #   after: pressure(X=0, F=0)
        reload slot#1 -> a1
        #   after: pressure(X=1, F=0)
        reload slot#2 -> a2
        #   after: pressure(X=2, F=0)
        call_pseudo complex_call, a0(a0) #, [RegArg { vreg: X(A0), preg: X(A0) }, RegArg { vreg: X(A1), preg: X(A1) }, RegArg { vreg: X(A2), preg: X(A2) }]
        #   after: pressure(X=3, F=0)
        li t3, 3
        addiw t3, t3, 3
        addiw t3, t3, 4
        addiw t3, t3, 5
        addiw t3, t3, 6
        addiw t3, t3, 7
        addiw t3, t3, 8
        addiw t3, t3, 9
        addiw t3, t3, 10
        addiw t3, t3, 11
        addiw t3, t3, 12
        addiw t3, t3, 13
        addiw t3, t3, 14
        addiw t3, t3, 15
        addw a0, t3, a0
        ret_pseudo a0
        # LIVE_OUT: {}
END_main:
.size main, .END_main-main
.globl complex_call
.p2align 2
.type complex_call, @function
complex_call:
.LBB_f24_1:
        # ====== Liveness BB_1 ======
        # LIVE_IN: X:{a0,a1,a2}
        # NEXT_USE_IN: {a0:imm, a1:imm, a2:1}
        # PRESSURE: X=3, F=0
        # ====== IRC Color Result ======
        #   %VX1 -> a0
        #   %VX2 -> a1
        #   %VX3 -> a2
        #   %VX6 -> a0
        #   %VX7 -> a6
        # Function Args: [0]:%VX1(a0), [1]:%VX2(a1), [2]:%VX3(a2)
        # lower_stack_slot_init start
        # lower_stack_slot_init end
        addw a6, a0, a1
        addw a0, a6, a2
        ret_pseudo a0
        # LIVE_OUT: {}
END_complex_call:
.size complex_call, .END_complex_call-complex_call
