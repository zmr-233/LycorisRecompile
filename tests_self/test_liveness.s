.text
.globl main
.p2align 2
.type main, @function
main:
.LBB_f21_1:
        # === Block BB_1 ===
        # LIVE_IN: {}
        # PRESSURE: X=2, F=0
        # Function entry: no arguments
        # lower_stack_slot_init start
        # lower_stack_slot_init end
        li %X18, 3
        li %X5, 0
        blt %X5, %X18, .LBB_f21_2
        j .LBB_f21_3
        # LIVE_OUT: {}
.LBB_f21_3:
        # === Block BB_3 ===
        # LIVE_IN: {}
        # PRESSURE: X=2, F=0
        li %X3, 2
        li %X11, 3
        mulw %X17, %X3, %X11
        li %X2, 1
        subw %X16, %X17, %X2
        mv %X1, %X16
        j .LBB_f21_4
        # LIVE_OUT: VX:{v1}
        # NEXT_USE_OUT: {v1:1}
.LBB_f21_2:
        # === Block BB_2 ===
        # LIVE_IN: {}
        # PRESSURE: X=2, F=0
        li %X2, 1
        li %X3, 2
        mulw %X15, %X2, %X3
        addiw %X14, %X15, 1
        mv %X1, %X14
        j .LBB_f21_4
        # LIVE_OUT: VX:{v1}
        # NEXT_USE_OUT: {v1:1}
.LBB_f21_4:
        # === Block BB_4 ===
        # LIVE_IN: VX:{v1}
        # NEXT_USE_IN: {v1:imm}
        # PRESSURE: X=1, F=0
        # ret_pseudo %X1
        # LIVE_OUT: {}
END_main:
.size main, .END_main-main
