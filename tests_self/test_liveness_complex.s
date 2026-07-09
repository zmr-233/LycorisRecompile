.text
.globl main
.p2align 2
.type main, @function
main:
.LBB_f24_1:
        # === Block BB_1 ===
        # LIVE_IN: VX:{v5}
        # NEXT_USE_IN: {v5:20}
        # PRESSURE: X=3, F=0
        # Function entry: no arguments
        # lower_stack_slot_init start
        # lower_stack_slot_init end
        # addr slot#0 -> %X47
        li %X1, 0
        mv %X2, %X47
        j .LBB_f24_2
        # LIVE_OUT: VX:{v1,v2,v5}
        # NEXT_USE_OUT: {v1:2, v2:6, v5:13}
.LBB_f24_2:
        # === Block BB_2 ===
        # LIVE_IN: VX:{v1,v2,v5}
        # NEXT_USE_IN: {v1:1, v2:5, v5:12}
        # PRESSURE: X=4, F=0
        li %X9, 10
        blt %X1, %X9, .LBB_f24_3
        j .LBB_f24_4
        # LIVE_OUT: VX:{v1,v2,v5}
        # NEXT_USE_OUT: {v1:2, v2:2, v5:9}
.LBB_f24_4:
        # === Block BB_4 ===
        # LIVE_IN: VX:{v2,v5}
        # NEXT_USE_IN: {v2:1, v5:8}
        # PRESSURE: X=3, F=0
        li %X3, 0
        mv %X4, %X2
        j .LBB_f24_5
        # LIVE_OUT: VX:{v3,v4,v5}
        # NEXT_USE_OUT: {v3:2, v4:8, v5:5}
.LBB_f24_5:
        # === Block BB_5 ===
        # LIVE_IN: VX:{v3,v4,v5}
        # NEXT_USE_IN: {v3:1, v4:7, v5:4}
        # PRESSURE: X=4, F=0
        li %X9, 10
        blt %X3, %X9, .LBB_f24_6
        j .LBB_f24_7
        # LIVE_OUT: VX:{v3,v4,v5}
        # NEXT_USE_OUT: {v3:1, v4:4, v5:1}
.LBB_f24_7:
        # === Block BB_7 ===
        # LIVE_IN: VX:{v5}
        # NEXT_USE_IN: {v5:imm}
        # PRESSURE: X=1, F=0
        # ret_pseudo %X5
        # LIVE_OUT: {}
.LBB_f24_6:
        # === Block BB_6 ===
        # LIVE_IN: VX:{v3,v4,v5}
        # NEXT_USE_IN: {v3:imm, v4:3, v5:7}
        # PRESSURE: X=5, F=0
        sext.w %X46, %X3
        li %X28, 4
        mul %X45, %X46, %X28
        add %X44, %X4, %X45
        lw %X43, 0(%X44)
        j .LBB_f24_8
        # LIVE_OUT: VX:{v3,v4,v43,v5}
        # NEXT_USE_OUT: {v3:5, v43:1, v5:1}
.LBB_f24_8:
        # === Block BB_8 ===
        # LIVE_IN: VX:{v3,v4,v43,v5}
        # NEXT_USE_IN: {v3:4, v43:imm, v5:imm}
        # PRESSURE: X=4, F=0
        addw %X42, %X5, %X43
        mv %X6, %X42
        j .LBB_f24_9
        # LIVE_OUT: VX:{v3,v4,v5}
        # NEXT_USE_OUT: {v3:1}
.LBB_f24_9:
        # === Block BB_9 ===
        # LIVE_IN: VX:{v3,v4,v5}
        # NEXT_USE_IN: {v3:imm}
        # PRESSURE: X=3, F=0
        addiw %X41, %X3, 1
        mv %X3, %X41
        j .LBB_f24_5
        # LIVE_OUT: VX:{v3,v4,v5}
.LBB_f24_3:
        # === Block BB_3 ===
        # LIVE_IN: VX:{v1,v2,v5}
        # NEXT_USE_IN: {v1:1, v2:5}
        # PRESSURE: X=6, F=0
        li %X12, 2
        mulw %X40, %X1, %X12
        sext.w %X39, %X1
        li %X28, 4
        mul %X38, %X39, %X28
        add %X37, %X2, %X38
        sw %X40, 0(%X37)
        addiw %X36, %X1, 1
        mv %X1, %X36
        j .LBB_f24_2
        # LIVE_OUT: VX:{v1,v2,v5}
END_main:
.size main, .END_main-main
