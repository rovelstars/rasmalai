// Generated stubs: LLVM IAS rejects GAS .rept \@ counters. Regenerate with a python loop
// emitting one 16-byte-aligned push/jmp stub per vector and 16 aarch64 vector entries.

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.isr, "ax", @progbits
    .balign 16
    .global rnx_isr_base
rnx_isr_base:
    .balign 16
    .global rnx_isr_0
rnx_isr_0:
    .byte 0x68
    .long 0
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_1
rnx_isr_1:
    .byte 0x68
    .long 1
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_2
rnx_isr_2:
    .byte 0x68
    .long 2
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_3
rnx_isr_3:
    .byte 0x68
    .long 3
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_4
rnx_isr_4:
    .byte 0x68
    .long 4
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_5
rnx_isr_5:
    .byte 0x68
    .long 5
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_6
rnx_isr_6:
    .byte 0x68
    .long 6
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_7
rnx_isr_7:
    .byte 0x68
    .long 7
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_8
rnx_isr_8:
    .byte 0x68
    .long 8
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_9
rnx_isr_9:
    .byte 0x68
    .long 9
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_10
rnx_isr_10:
    .byte 0x68
    .long 10
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_11
rnx_isr_11:
    .byte 0x68
    .long 11
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_12
rnx_isr_12:
    .byte 0x68
    .long 12
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_13
rnx_isr_13:
    .byte 0x68
    .long 13
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_14
rnx_isr_14:
    .byte 0x68
    .long 14
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_15
rnx_isr_15:
    .byte 0x68
    .long 15
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_16
rnx_isr_16:
    .byte 0x68
    .long 16
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_17
rnx_isr_17:
    .byte 0x68
    .long 17
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_18
rnx_isr_18:
    .byte 0x68
    .long 18
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_19
rnx_isr_19:
    .byte 0x68
    .long 19
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_20
rnx_isr_20:
    .byte 0x68
    .long 20
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_21
rnx_isr_21:
    .byte 0x68
    .long 21
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_22
rnx_isr_22:
    .byte 0x68
    .long 22
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_23
rnx_isr_23:
    .byte 0x68
    .long 23
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_24
rnx_isr_24:
    .byte 0x68
    .long 24
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_25
rnx_isr_25:
    .byte 0x68
    .long 25
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_26
rnx_isr_26:
    .byte 0x68
    .long 26
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_27
rnx_isr_27:
    .byte 0x68
    .long 27
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_28
rnx_isr_28:
    .byte 0x68
    .long 28
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_29
rnx_isr_29:
    .byte 0x68
    .long 29
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_30
rnx_isr_30:
    .byte 0x68
    .long 30
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_31
rnx_isr_31:
    .byte 0x68
    .long 31
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_32
rnx_isr_32:
    .byte 0x68
    .long 32
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_33
rnx_isr_33:
    .byte 0x68
    .long 33
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_34
rnx_isr_34:
    .byte 0x68
    .long 34
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_35
rnx_isr_35:
    .byte 0x68
    .long 35
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_36
rnx_isr_36:
    .byte 0x68
    .long 36
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_37
rnx_isr_37:
    .byte 0x68
    .long 37
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_38
rnx_isr_38:
    .byte 0x68
    .long 38
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_39
rnx_isr_39:
    .byte 0x68
    .long 39
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_40
rnx_isr_40:
    .byte 0x68
    .long 40
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_41
rnx_isr_41:
    .byte 0x68
    .long 41
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_42
rnx_isr_42:
    .byte 0x68
    .long 42
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_43
rnx_isr_43:
    .byte 0x68
    .long 43
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_44
rnx_isr_44:
    .byte 0x68
    .long 44
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_45
rnx_isr_45:
    .byte 0x68
    .long 45
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_46
rnx_isr_46:
    .byte 0x68
    .long 46
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_47
rnx_isr_47:
    .byte 0x68
    .long 47
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_48
rnx_isr_48:
    .byte 0x68
    .long 48
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_49
rnx_isr_49:
    .byte 0x68
    .long 49
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_50
rnx_isr_50:
    .byte 0x68
    .long 50
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_51
rnx_isr_51:
    .byte 0x68
    .long 51
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_52
rnx_isr_52:
    .byte 0x68
    .long 52
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_53
rnx_isr_53:
    .byte 0x68
    .long 53
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_54
rnx_isr_54:
    .byte 0x68
    .long 54
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_55
rnx_isr_55:
    .byte 0x68
    .long 55
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_56
rnx_isr_56:
    .byte 0x68
    .long 56
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_57
rnx_isr_57:
    .byte 0x68
    .long 57
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_58
rnx_isr_58:
    .byte 0x68
    .long 58
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_59
rnx_isr_59:
    .byte 0x68
    .long 59
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_60
rnx_isr_60:
    .byte 0x68
    .long 60
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_61
rnx_isr_61:
    .byte 0x68
    .long 61
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_62
rnx_isr_62:
    .byte 0x68
    .long 62
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_63
rnx_isr_63:
    .byte 0x68
    .long 63
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_64
rnx_isr_64:
    .byte 0x68
    .long 64
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_65
rnx_isr_65:
    .byte 0x68
    .long 65
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_66
rnx_isr_66:
    .byte 0x68
    .long 66
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_67
rnx_isr_67:
    .byte 0x68
    .long 67
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_68
rnx_isr_68:
    .byte 0x68
    .long 68
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_69
rnx_isr_69:
    .byte 0x68
    .long 69
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_70
rnx_isr_70:
    .byte 0x68
    .long 70
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_71
rnx_isr_71:
    .byte 0x68
    .long 71
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_72
rnx_isr_72:
    .byte 0x68
    .long 72
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_73
rnx_isr_73:
    .byte 0x68
    .long 73
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_74
rnx_isr_74:
    .byte 0x68
    .long 74
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_75
rnx_isr_75:
    .byte 0x68
    .long 75
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_76
rnx_isr_76:
    .byte 0x68
    .long 76
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_77
rnx_isr_77:
    .byte 0x68
    .long 77
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_78
rnx_isr_78:
    .byte 0x68
    .long 78
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_79
rnx_isr_79:
    .byte 0x68
    .long 79
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_80
rnx_isr_80:
    .byte 0x68
    .long 80
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_81
rnx_isr_81:
    .byte 0x68
    .long 81
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_82
rnx_isr_82:
    .byte 0x68
    .long 82
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_83
rnx_isr_83:
    .byte 0x68
    .long 83
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_84
rnx_isr_84:
    .byte 0x68
    .long 84
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_85
rnx_isr_85:
    .byte 0x68
    .long 85
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_86
rnx_isr_86:
    .byte 0x68
    .long 86
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_87
rnx_isr_87:
    .byte 0x68
    .long 87
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_88
rnx_isr_88:
    .byte 0x68
    .long 88
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_89
rnx_isr_89:
    .byte 0x68
    .long 89
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_90
rnx_isr_90:
    .byte 0x68
    .long 90
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_91
rnx_isr_91:
    .byte 0x68
    .long 91
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_92
rnx_isr_92:
    .byte 0x68
    .long 92
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_93
rnx_isr_93:
    .byte 0x68
    .long 93
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_94
rnx_isr_94:
    .byte 0x68
    .long 94
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_95
rnx_isr_95:
    .byte 0x68
    .long 95
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_96
rnx_isr_96:
    .byte 0x68
    .long 96
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_97
rnx_isr_97:
    .byte 0x68
    .long 97
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_98
rnx_isr_98:
    .byte 0x68
    .long 98
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_99
rnx_isr_99:
    .byte 0x68
    .long 99
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_100
rnx_isr_100:
    .byte 0x68
    .long 100
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_101
rnx_isr_101:
    .byte 0x68
    .long 101
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_102
rnx_isr_102:
    .byte 0x68
    .long 102
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_103
rnx_isr_103:
    .byte 0x68
    .long 103
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_104
rnx_isr_104:
    .byte 0x68
    .long 104
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_105
rnx_isr_105:
    .byte 0x68
    .long 105
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_106
rnx_isr_106:
    .byte 0x68
    .long 106
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_107
rnx_isr_107:
    .byte 0x68
    .long 107
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_108
rnx_isr_108:
    .byte 0x68
    .long 108
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_109
rnx_isr_109:
    .byte 0x68
    .long 109
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_110
rnx_isr_110:
    .byte 0x68
    .long 110
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_111
rnx_isr_111:
    .byte 0x68
    .long 111
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_112
rnx_isr_112:
    .byte 0x68
    .long 112
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_113
rnx_isr_113:
    .byte 0x68
    .long 113
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_114
rnx_isr_114:
    .byte 0x68
    .long 114
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_115
rnx_isr_115:
    .byte 0x68
    .long 115
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_116
rnx_isr_116:
    .byte 0x68
    .long 116
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_117
rnx_isr_117:
    .byte 0x68
    .long 117
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_118
rnx_isr_118:
    .byte 0x68
    .long 118
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_119
rnx_isr_119:
    .byte 0x68
    .long 119
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_120
rnx_isr_120:
    .byte 0x68
    .long 120
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_121
rnx_isr_121:
    .byte 0x68
    .long 121
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_122
rnx_isr_122:
    .byte 0x68
    .long 122
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_123
rnx_isr_123:
    .byte 0x68
    .long 123
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_124
rnx_isr_124:
    .byte 0x68
    .long 124
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_125
rnx_isr_125:
    .byte 0x68
    .long 125
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_126
rnx_isr_126:
    .byte 0x68
    .long 126
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_127
rnx_isr_127:
    .byte 0x68
    .long 127
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_128
rnx_isr_128:
    .byte 0x68
    .long 128
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_129
rnx_isr_129:
    .byte 0x68
    .long 129
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_130
rnx_isr_130:
    .byte 0x68
    .long 130
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_131
rnx_isr_131:
    .byte 0x68
    .long 131
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_132
rnx_isr_132:
    .byte 0x68
    .long 132
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_133
rnx_isr_133:
    .byte 0x68
    .long 133
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_134
rnx_isr_134:
    .byte 0x68
    .long 134
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_135
rnx_isr_135:
    .byte 0x68
    .long 135
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_136
rnx_isr_136:
    .byte 0x68
    .long 136
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_137
rnx_isr_137:
    .byte 0x68
    .long 137
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_138
rnx_isr_138:
    .byte 0x68
    .long 138
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_139
rnx_isr_139:
    .byte 0x68
    .long 139
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_140
rnx_isr_140:
    .byte 0x68
    .long 140
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_141
rnx_isr_141:
    .byte 0x68
    .long 141
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_142
rnx_isr_142:
    .byte 0x68
    .long 142
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_143
rnx_isr_143:
    .byte 0x68
    .long 143
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_144
rnx_isr_144:
    .byte 0x68
    .long 144
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_145
rnx_isr_145:
    .byte 0x68
    .long 145
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_146
rnx_isr_146:
    .byte 0x68
    .long 146
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_147
rnx_isr_147:
    .byte 0x68
    .long 147
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_148
rnx_isr_148:
    .byte 0x68
    .long 148
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_149
rnx_isr_149:
    .byte 0x68
    .long 149
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_150
rnx_isr_150:
    .byte 0x68
    .long 150
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_151
rnx_isr_151:
    .byte 0x68
    .long 151
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_152
rnx_isr_152:
    .byte 0x68
    .long 152
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_153
rnx_isr_153:
    .byte 0x68
    .long 153
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_154
rnx_isr_154:
    .byte 0x68
    .long 154
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_155
rnx_isr_155:
    .byte 0x68
    .long 155
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_156
rnx_isr_156:
    .byte 0x68
    .long 156
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_157
rnx_isr_157:
    .byte 0x68
    .long 157
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_158
rnx_isr_158:
    .byte 0x68
    .long 158
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_159
rnx_isr_159:
    .byte 0x68
    .long 159
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_160
rnx_isr_160:
    .byte 0x68
    .long 160
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_161
rnx_isr_161:
    .byte 0x68
    .long 161
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_162
rnx_isr_162:
    .byte 0x68
    .long 162
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_163
rnx_isr_163:
    .byte 0x68
    .long 163
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_164
rnx_isr_164:
    .byte 0x68
    .long 164
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_165
rnx_isr_165:
    .byte 0x68
    .long 165
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_166
rnx_isr_166:
    .byte 0x68
    .long 166
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_167
rnx_isr_167:
    .byte 0x68
    .long 167
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_168
rnx_isr_168:
    .byte 0x68
    .long 168
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_169
rnx_isr_169:
    .byte 0x68
    .long 169
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_170
rnx_isr_170:
    .byte 0x68
    .long 170
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_171
rnx_isr_171:
    .byte 0x68
    .long 171
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_172
rnx_isr_172:
    .byte 0x68
    .long 172
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_173
rnx_isr_173:
    .byte 0x68
    .long 173
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_174
rnx_isr_174:
    .byte 0x68
    .long 174
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_175
rnx_isr_175:
    .byte 0x68
    .long 175
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_176
rnx_isr_176:
    .byte 0x68
    .long 176
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_177
rnx_isr_177:
    .byte 0x68
    .long 177
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_178
rnx_isr_178:
    .byte 0x68
    .long 178
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_179
rnx_isr_179:
    .byte 0x68
    .long 179
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_180
rnx_isr_180:
    .byte 0x68
    .long 180
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_181
rnx_isr_181:
    .byte 0x68
    .long 181
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_182
rnx_isr_182:
    .byte 0x68
    .long 182
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_183
rnx_isr_183:
    .byte 0x68
    .long 183
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_184
rnx_isr_184:
    .byte 0x68
    .long 184
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_185
rnx_isr_185:
    .byte 0x68
    .long 185
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_186
rnx_isr_186:
    .byte 0x68
    .long 186
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_187
rnx_isr_187:
    .byte 0x68
    .long 187
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_188
rnx_isr_188:
    .byte 0x68
    .long 188
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_189
rnx_isr_189:
    .byte 0x68
    .long 189
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_190
rnx_isr_190:
    .byte 0x68
    .long 190
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_191
rnx_isr_191:
    .byte 0x68
    .long 191
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_192
rnx_isr_192:
    .byte 0x68
    .long 192
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_193
rnx_isr_193:
    .byte 0x68
    .long 193
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_194
rnx_isr_194:
    .byte 0x68
    .long 194
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_195
rnx_isr_195:
    .byte 0x68
    .long 195
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_196
rnx_isr_196:
    .byte 0x68
    .long 196
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_197
rnx_isr_197:
    .byte 0x68
    .long 197
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_198
rnx_isr_198:
    .byte 0x68
    .long 198
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_199
rnx_isr_199:
    .byte 0x68
    .long 199
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_200
rnx_isr_200:
    .byte 0x68
    .long 200
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_201
rnx_isr_201:
    .byte 0x68
    .long 201
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_202
rnx_isr_202:
    .byte 0x68
    .long 202
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_203
rnx_isr_203:
    .byte 0x68
    .long 203
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_204
rnx_isr_204:
    .byte 0x68
    .long 204
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_205
rnx_isr_205:
    .byte 0x68
    .long 205
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_206
rnx_isr_206:
    .byte 0x68
    .long 206
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_207
rnx_isr_207:
    .byte 0x68
    .long 207
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_208
rnx_isr_208:
    .byte 0x68
    .long 208
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_209
rnx_isr_209:
    .byte 0x68
    .long 209
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_210
rnx_isr_210:
    .byte 0x68
    .long 210
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_211
rnx_isr_211:
    .byte 0x68
    .long 211
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_212
rnx_isr_212:
    .byte 0x68
    .long 212
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_213
rnx_isr_213:
    .byte 0x68
    .long 213
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_214
rnx_isr_214:
    .byte 0x68
    .long 214
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_215
rnx_isr_215:
    .byte 0x68
    .long 215
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_216
rnx_isr_216:
    .byte 0x68
    .long 216
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_217
rnx_isr_217:
    .byte 0x68
    .long 217
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_218
rnx_isr_218:
    .byte 0x68
    .long 218
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_219
rnx_isr_219:
    .byte 0x68
    .long 219
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_220
rnx_isr_220:
    .byte 0x68
    .long 220
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_221
rnx_isr_221:
    .byte 0x68
    .long 221
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_222
rnx_isr_222:
    .byte 0x68
    .long 222
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_223
rnx_isr_223:
    .byte 0x68
    .long 223
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_224
rnx_isr_224:
    .byte 0x68
    .long 224
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_225
rnx_isr_225:
    .byte 0x68
    .long 225
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_226
rnx_isr_226:
    .byte 0x68
    .long 226
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_227
rnx_isr_227:
    .byte 0x68
    .long 227
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_228
rnx_isr_228:
    .byte 0x68
    .long 228
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_229
rnx_isr_229:
    .byte 0x68
    .long 229
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_230
rnx_isr_230:
    .byte 0x68
    .long 230
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_231
rnx_isr_231:
    .byte 0x68
    .long 231
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_232
rnx_isr_232:
    .byte 0x68
    .long 232
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_233
rnx_isr_233:
    .byte 0x68
    .long 233
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_234
rnx_isr_234:
    .byte 0x68
    .long 234
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_235
rnx_isr_235:
    .byte 0x68
    .long 235
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_236
rnx_isr_236:
    .byte 0x68
    .long 236
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_237
rnx_isr_237:
    .byte 0x68
    .long 237
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_238
rnx_isr_238:
    .byte 0x68
    .long 238
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_239
rnx_isr_239:
    .byte 0x68
    .long 239
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_240
rnx_isr_240:
    .byte 0x68
    .long 240
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_241
rnx_isr_241:
    .byte 0x68
    .long 241
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_242
rnx_isr_242:
    .byte 0x68
    .long 242
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_243
rnx_isr_243:
    .byte 0x68
    .long 243
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_244
rnx_isr_244:
    .byte 0x68
    .long 244
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_245
rnx_isr_245:
    .byte 0x68
    .long 245
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_246
rnx_isr_246:
    .byte 0x68
    .long 246
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_247
rnx_isr_247:
    .byte 0x68
    .long 247
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_248
rnx_isr_248:
    .byte 0x68
    .long 248
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_249
rnx_isr_249:
    .byte 0x68
    .long 249
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_250
rnx_isr_250:
    .byte 0x68
    .long 250
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_251
rnx_isr_251:
    .byte 0x68
    .long 251
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_252
rnx_isr_252:
    .byte 0x68
    .long 252
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_253
rnx_isr_253:
    .byte 0x68
    .long 253
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_254
rnx_isr_254:
    .byte 0x68
    .long 254
    jmp rnx_isr_common
    .balign 16
    .global rnx_isr_255
rnx_isr_255:
    .byte 0x68
    .long 255
    jmp rnx_isr_common
    "#
);

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
unsafe extern "C" {
    static rnx_isr_0: u8;
    static rnx_isr_1: u8;
    static rnx_isr_2: u8;
    static rnx_isr_3: u8;
    static rnx_isr_4: u8;
    static rnx_isr_5: u8;
    static rnx_isr_6: u8;
    static rnx_isr_7: u8;
    static rnx_isr_8: u8;
    static rnx_isr_9: u8;
    static rnx_isr_10: u8;
    static rnx_isr_11: u8;
    static rnx_isr_12: u8;
    static rnx_isr_13: u8;
    static rnx_isr_14: u8;
    static rnx_isr_15: u8;
    static rnx_isr_16: u8;
    static rnx_isr_17: u8;
    static rnx_isr_18: u8;
    static rnx_isr_19: u8;
    static rnx_isr_20: u8;
    static rnx_isr_21: u8;
    static rnx_isr_22: u8;
    static rnx_isr_23: u8;
    static rnx_isr_24: u8;
    static rnx_isr_25: u8;
    static rnx_isr_26: u8;
    static rnx_isr_27: u8;
    static rnx_isr_28: u8;
    static rnx_isr_29: u8;
    static rnx_isr_30: u8;
    static rnx_isr_31: u8;
    static rnx_isr_32: u8;
    static rnx_isr_33: u8;
    static rnx_isr_34: u8;
    static rnx_isr_35: u8;
    static rnx_isr_36: u8;
    static rnx_isr_37: u8;
    static rnx_isr_38: u8;
    static rnx_isr_39: u8;
    static rnx_isr_40: u8;
    static rnx_isr_41: u8;
    static rnx_isr_42: u8;
    static rnx_isr_43: u8;
    static rnx_isr_44: u8;
    static rnx_isr_45: u8;
    static rnx_isr_46: u8;
    static rnx_isr_47: u8;
    static rnx_isr_48: u8;
    static rnx_isr_49: u8;
    static rnx_isr_50: u8;
    static rnx_isr_51: u8;
    static rnx_isr_52: u8;
    static rnx_isr_53: u8;
    static rnx_isr_54: u8;
    static rnx_isr_55: u8;
    static rnx_isr_56: u8;
    static rnx_isr_57: u8;
    static rnx_isr_58: u8;
    static rnx_isr_59: u8;
    static rnx_isr_60: u8;
    static rnx_isr_61: u8;
    static rnx_isr_62: u8;
    static rnx_isr_63: u8;
    static rnx_isr_64: u8;
    static rnx_isr_65: u8;
    static rnx_isr_66: u8;
    static rnx_isr_67: u8;
    static rnx_isr_68: u8;
    static rnx_isr_69: u8;
    static rnx_isr_70: u8;
    static rnx_isr_71: u8;
    static rnx_isr_72: u8;
    static rnx_isr_73: u8;
    static rnx_isr_74: u8;
    static rnx_isr_75: u8;
    static rnx_isr_76: u8;
    static rnx_isr_77: u8;
    static rnx_isr_78: u8;
    static rnx_isr_79: u8;
    static rnx_isr_80: u8;
    static rnx_isr_81: u8;
    static rnx_isr_82: u8;
    static rnx_isr_83: u8;
    static rnx_isr_84: u8;
    static rnx_isr_85: u8;
    static rnx_isr_86: u8;
    static rnx_isr_87: u8;
    static rnx_isr_88: u8;
    static rnx_isr_89: u8;
    static rnx_isr_90: u8;
    static rnx_isr_91: u8;
    static rnx_isr_92: u8;
    static rnx_isr_93: u8;
    static rnx_isr_94: u8;
    static rnx_isr_95: u8;
    static rnx_isr_96: u8;
    static rnx_isr_97: u8;
    static rnx_isr_98: u8;
    static rnx_isr_99: u8;
    static rnx_isr_100: u8;
    static rnx_isr_101: u8;
    static rnx_isr_102: u8;
    static rnx_isr_103: u8;
    static rnx_isr_104: u8;
    static rnx_isr_105: u8;
    static rnx_isr_106: u8;
    static rnx_isr_107: u8;
    static rnx_isr_108: u8;
    static rnx_isr_109: u8;
    static rnx_isr_110: u8;
    static rnx_isr_111: u8;
    static rnx_isr_112: u8;
    static rnx_isr_113: u8;
    static rnx_isr_114: u8;
    static rnx_isr_115: u8;
    static rnx_isr_116: u8;
    static rnx_isr_117: u8;
    static rnx_isr_118: u8;
    static rnx_isr_119: u8;
    static rnx_isr_120: u8;
    static rnx_isr_121: u8;
    static rnx_isr_122: u8;
    static rnx_isr_123: u8;
    static rnx_isr_124: u8;
    static rnx_isr_125: u8;
    static rnx_isr_126: u8;
    static rnx_isr_127: u8;
    static rnx_isr_128: u8;
    static rnx_isr_129: u8;
    static rnx_isr_130: u8;
    static rnx_isr_131: u8;
    static rnx_isr_132: u8;
    static rnx_isr_133: u8;
    static rnx_isr_134: u8;
    static rnx_isr_135: u8;
    static rnx_isr_136: u8;
    static rnx_isr_137: u8;
    static rnx_isr_138: u8;
    static rnx_isr_139: u8;
    static rnx_isr_140: u8;
    static rnx_isr_141: u8;
    static rnx_isr_142: u8;
    static rnx_isr_143: u8;
    static rnx_isr_144: u8;
    static rnx_isr_145: u8;
    static rnx_isr_146: u8;
    static rnx_isr_147: u8;
    static rnx_isr_148: u8;
    static rnx_isr_149: u8;
    static rnx_isr_150: u8;
    static rnx_isr_151: u8;
    static rnx_isr_152: u8;
    static rnx_isr_153: u8;
    static rnx_isr_154: u8;
    static rnx_isr_155: u8;
    static rnx_isr_156: u8;
    static rnx_isr_157: u8;
    static rnx_isr_158: u8;
    static rnx_isr_159: u8;
    static rnx_isr_160: u8;
    static rnx_isr_161: u8;
    static rnx_isr_162: u8;
    static rnx_isr_163: u8;
    static rnx_isr_164: u8;
    static rnx_isr_165: u8;
    static rnx_isr_166: u8;
    static rnx_isr_167: u8;
    static rnx_isr_168: u8;
    static rnx_isr_169: u8;
    static rnx_isr_170: u8;
    static rnx_isr_171: u8;
    static rnx_isr_172: u8;
    static rnx_isr_173: u8;
    static rnx_isr_174: u8;
    static rnx_isr_175: u8;
    static rnx_isr_176: u8;
    static rnx_isr_177: u8;
    static rnx_isr_178: u8;
    static rnx_isr_179: u8;
    static rnx_isr_180: u8;
    static rnx_isr_181: u8;
    static rnx_isr_182: u8;
    static rnx_isr_183: u8;
    static rnx_isr_184: u8;
    static rnx_isr_185: u8;
    static rnx_isr_186: u8;
    static rnx_isr_187: u8;
    static rnx_isr_188: u8;
    static rnx_isr_189: u8;
    static rnx_isr_190: u8;
    static rnx_isr_191: u8;
    static rnx_isr_192: u8;
    static rnx_isr_193: u8;
    static rnx_isr_194: u8;
    static rnx_isr_195: u8;
    static rnx_isr_196: u8;
    static rnx_isr_197: u8;
    static rnx_isr_198: u8;
    static rnx_isr_199: u8;
    static rnx_isr_200: u8;
    static rnx_isr_201: u8;
    static rnx_isr_202: u8;
    static rnx_isr_203: u8;
    static rnx_isr_204: u8;
    static rnx_isr_205: u8;
    static rnx_isr_206: u8;
    static rnx_isr_207: u8;
    static rnx_isr_208: u8;
    static rnx_isr_209: u8;
    static rnx_isr_210: u8;
    static rnx_isr_211: u8;
    static rnx_isr_212: u8;
    static rnx_isr_213: u8;
    static rnx_isr_214: u8;
    static rnx_isr_215: u8;
    static rnx_isr_216: u8;
    static rnx_isr_217: u8;
    static rnx_isr_218: u8;
    static rnx_isr_219: u8;
    static rnx_isr_220: u8;
    static rnx_isr_221: u8;
    static rnx_isr_222: u8;
    static rnx_isr_223: u8;
    static rnx_isr_224: u8;
    static rnx_isr_225: u8;
    static rnx_isr_226: u8;
    static rnx_isr_227: u8;
    static rnx_isr_228: u8;
    static rnx_isr_229: u8;
    static rnx_isr_230: u8;
    static rnx_isr_231: u8;
    static rnx_isr_232: u8;
    static rnx_isr_233: u8;
    static rnx_isr_234: u8;
    static rnx_isr_235: u8;
    static rnx_isr_236: u8;
    static rnx_isr_237: u8;
    static rnx_isr_238: u8;
    static rnx_isr_239: u8;
    static rnx_isr_240: u8;
    static rnx_isr_241: u8;
    static rnx_isr_242: u8;
    static rnx_isr_243: u8;
    static rnx_isr_244: u8;
    static rnx_isr_245: u8;
    static rnx_isr_246: u8;
    static rnx_isr_247: u8;
    static rnx_isr_248: u8;
    static rnx_isr_249: u8;
    static rnx_isr_250: u8;
    static rnx_isr_251: u8;
    static rnx_isr_252: u8;
    static rnx_isr_253: u8;
    static rnx_isr_254: u8;
    static rnx_isr_255: u8;
}

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
fn isr_stub_addr(n: usize) -> usize {
    match n {
        0 => &raw const rnx_isr_0 as usize,
        1 => &raw const rnx_isr_1 as usize,
        2 => &raw const rnx_isr_2 as usize,
        3 => &raw const rnx_isr_3 as usize,
        4 => &raw const rnx_isr_4 as usize,
        5 => &raw const rnx_isr_5 as usize,
        6 => &raw const rnx_isr_6 as usize,
        7 => &raw const rnx_isr_7 as usize,
        8 => &raw const rnx_isr_8 as usize,
        9 => &raw const rnx_isr_9 as usize,
        10 => &raw const rnx_isr_10 as usize,
        11 => &raw const rnx_isr_11 as usize,
        12 => &raw const rnx_isr_12 as usize,
        13 => &raw const rnx_isr_13 as usize,
        14 => &raw const rnx_isr_14 as usize,
        15 => &raw const rnx_isr_15 as usize,
        16 => &raw const rnx_isr_16 as usize,
        17 => &raw const rnx_isr_17 as usize,
        18 => &raw const rnx_isr_18 as usize,
        19 => &raw const rnx_isr_19 as usize,
        20 => &raw const rnx_isr_20 as usize,
        21 => &raw const rnx_isr_21 as usize,
        22 => &raw const rnx_isr_22 as usize,
        23 => &raw const rnx_isr_23 as usize,
        24 => &raw const rnx_isr_24 as usize,
        25 => &raw const rnx_isr_25 as usize,
        26 => &raw const rnx_isr_26 as usize,
        27 => &raw const rnx_isr_27 as usize,
        28 => &raw const rnx_isr_28 as usize,
        29 => &raw const rnx_isr_29 as usize,
        30 => &raw const rnx_isr_30 as usize,
        31 => &raw const rnx_isr_31 as usize,
        32 => &raw const rnx_isr_32 as usize,
        33 => &raw const rnx_isr_33 as usize,
        34 => &raw const rnx_isr_34 as usize,
        35 => &raw const rnx_isr_35 as usize,
        36 => &raw const rnx_isr_36 as usize,
        37 => &raw const rnx_isr_37 as usize,
        38 => &raw const rnx_isr_38 as usize,
        39 => &raw const rnx_isr_39 as usize,
        40 => &raw const rnx_isr_40 as usize,
        41 => &raw const rnx_isr_41 as usize,
        42 => &raw const rnx_isr_42 as usize,
        43 => &raw const rnx_isr_43 as usize,
        44 => &raw const rnx_isr_44 as usize,
        45 => &raw const rnx_isr_45 as usize,
        46 => &raw const rnx_isr_46 as usize,
        47 => &raw const rnx_isr_47 as usize,
        48 => &raw const rnx_isr_48 as usize,
        49 => &raw const rnx_isr_49 as usize,
        50 => &raw const rnx_isr_50 as usize,
        51 => &raw const rnx_isr_51 as usize,
        52 => &raw const rnx_isr_52 as usize,
        53 => &raw const rnx_isr_53 as usize,
        54 => &raw const rnx_isr_54 as usize,
        55 => &raw const rnx_isr_55 as usize,
        56 => &raw const rnx_isr_56 as usize,
        57 => &raw const rnx_isr_57 as usize,
        58 => &raw const rnx_isr_58 as usize,
        59 => &raw const rnx_isr_59 as usize,
        60 => &raw const rnx_isr_60 as usize,
        61 => &raw const rnx_isr_61 as usize,
        62 => &raw const rnx_isr_62 as usize,
        63 => &raw const rnx_isr_63 as usize,
        64 => &raw const rnx_isr_64 as usize,
        65 => &raw const rnx_isr_65 as usize,
        66 => &raw const rnx_isr_66 as usize,
        67 => &raw const rnx_isr_67 as usize,
        68 => &raw const rnx_isr_68 as usize,
        69 => &raw const rnx_isr_69 as usize,
        70 => &raw const rnx_isr_70 as usize,
        71 => &raw const rnx_isr_71 as usize,
        72 => &raw const rnx_isr_72 as usize,
        73 => &raw const rnx_isr_73 as usize,
        74 => &raw const rnx_isr_74 as usize,
        75 => &raw const rnx_isr_75 as usize,
        76 => &raw const rnx_isr_76 as usize,
        77 => &raw const rnx_isr_77 as usize,
        78 => &raw const rnx_isr_78 as usize,
        79 => &raw const rnx_isr_79 as usize,
        80 => &raw const rnx_isr_80 as usize,
        81 => &raw const rnx_isr_81 as usize,
        82 => &raw const rnx_isr_82 as usize,
        83 => &raw const rnx_isr_83 as usize,
        84 => &raw const rnx_isr_84 as usize,
        85 => &raw const rnx_isr_85 as usize,
        86 => &raw const rnx_isr_86 as usize,
        87 => &raw const rnx_isr_87 as usize,
        88 => &raw const rnx_isr_88 as usize,
        89 => &raw const rnx_isr_89 as usize,
        90 => &raw const rnx_isr_90 as usize,
        91 => &raw const rnx_isr_91 as usize,
        92 => &raw const rnx_isr_92 as usize,
        93 => &raw const rnx_isr_93 as usize,
        94 => &raw const rnx_isr_94 as usize,
        95 => &raw const rnx_isr_95 as usize,
        96 => &raw const rnx_isr_96 as usize,
        97 => &raw const rnx_isr_97 as usize,
        98 => &raw const rnx_isr_98 as usize,
        99 => &raw const rnx_isr_99 as usize,
        100 => &raw const rnx_isr_100 as usize,
        101 => &raw const rnx_isr_101 as usize,
        102 => &raw const rnx_isr_102 as usize,
        103 => &raw const rnx_isr_103 as usize,
        104 => &raw const rnx_isr_104 as usize,
        105 => &raw const rnx_isr_105 as usize,
        106 => &raw const rnx_isr_106 as usize,
        107 => &raw const rnx_isr_107 as usize,
        108 => &raw const rnx_isr_108 as usize,
        109 => &raw const rnx_isr_109 as usize,
        110 => &raw const rnx_isr_110 as usize,
        111 => &raw const rnx_isr_111 as usize,
        112 => &raw const rnx_isr_112 as usize,
        113 => &raw const rnx_isr_113 as usize,
        114 => &raw const rnx_isr_114 as usize,
        115 => &raw const rnx_isr_115 as usize,
        116 => &raw const rnx_isr_116 as usize,
        117 => &raw const rnx_isr_117 as usize,
        118 => &raw const rnx_isr_118 as usize,
        119 => &raw const rnx_isr_119 as usize,
        120 => &raw const rnx_isr_120 as usize,
        121 => &raw const rnx_isr_121 as usize,
        122 => &raw const rnx_isr_122 as usize,
        123 => &raw const rnx_isr_123 as usize,
        124 => &raw const rnx_isr_124 as usize,
        125 => &raw const rnx_isr_125 as usize,
        126 => &raw const rnx_isr_126 as usize,
        127 => &raw const rnx_isr_127 as usize,
        128 => &raw const rnx_isr_128 as usize,
        129 => &raw const rnx_isr_129 as usize,
        130 => &raw const rnx_isr_130 as usize,
        131 => &raw const rnx_isr_131 as usize,
        132 => &raw const rnx_isr_132 as usize,
        133 => &raw const rnx_isr_133 as usize,
        134 => &raw const rnx_isr_134 as usize,
        135 => &raw const rnx_isr_135 as usize,
        136 => &raw const rnx_isr_136 as usize,
        137 => &raw const rnx_isr_137 as usize,
        138 => &raw const rnx_isr_138 as usize,
        139 => &raw const rnx_isr_139 as usize,
        140 => &raw const rnx_isr_140 as usize,
        141 => &raw const rnx_isr_141 as usize,
        142 => &raw const rnx_isr_142 as usize,
        143 => &raw const rnx_isr_143 as usize,
        144 => &raw const rnx_isr_144 as usize,
        145 => &raw const rnx_isr_145 as usize,
        146 => &raw const rnx_isr_146 as usize,
        147 => &raw const rnx_isr_147 as usize,
        148 => &raw const rnx_isr_148 as usize,
        149 => &raw const rnx_isr_149 as usize,
        150 => &raw const rnx_isr_150 as usize,
        151 => &raw const rnx_isr_151 as usize,
        152 => &raw const rnx_isr_152 as usize,
        153 => &raw const rnx_isr_153 as usize,
        154 => &raw const rnx_isr_154 as usize,
        155 => &raw const rnx_isr_155 as usize,
        156 => &raw const rnx_isr_156 as usize,
        157 => &raw const rnx_isr_157 as usize,
        158 => &raw const rnx_isr_158 as usize,
        159 => &raw const rnx_isr_159 as usize,
        160 => &raw const rnx_isr_160 as usize,
        161 => &raw const rnx_isr_161 as usize,
        162 => &raw const rnx_isr_162 as usize,
        163 => &raw const rnx_isr_163 as usize,
        164 => &raw const rnx_isr_164 as usize,
        165 => &raw const rnx_isr_165 as usize,
        166 => &raw const rnx_isr_166 as usize,
        167 => &raw const rnx_isr_167 as usize,
        168 => &raw const rnx_isr_168 as usize,
        169 => &raw const rnx_isr_169 as usize,
        170 => &raw const rnx_isr_170 as usize,
        171 => &raw const rnx_isr_171 as usize,
        172 => &raw const rnx_isr_172 as usize,
        173 => &raw const rnx_isr_173 as usize,
        174 => &raw const rnx_isr_174 as usize,
        175 => &raw const rnx_isr_175 as usize,
        176 => &raw const rnx_isr_176 as usize,
        177 => &raw const rnx_isr_177 as usize,
        178 => &raw const rnx_isr_178 as usize,
        179 => &raw const rnx_isr_179 as usize,
        180 => &raw const rnx_isr_180 as usize,
        181 => &raw const rnx_isr_181 as usize,
        182 => &raw const rnx_isr_182 as usize,
        183 => &raw const rnx_isr_183 as usize,
        184 => &raw const rnx_isr_184 as usize,
        185 => &raw const rnx_isr_185 as usize,
        186 => &raw const rnx_isr_186 as usize,
        187 => &raw const rnx_isr_187 as usize,
        188 => &raw const rnx_isr_188 as usize,
        189 => &raw const rnx_isr_189 as usize,
        190 => &raw const rnx_isr_190 as usize,
        191 => &raw const rnx_isr_191 as usize,
        192 => &raw const rnx_isr_192 as usize,
        193 => &raw const rnx_isr_193 as usize,
        194 => &raw const rnx_isr_194 as usize,
        195 => &raw const rnx_isr_195 as usize,
        196 => &raw const rnx_isr_196 as usize,
        197 => &raw const rnx_isr_197 as usize,
        198 => &raw const rnx_isr_198 as usize,
        199 => &raw const rnx_isr_199 as usize,
        200 => &raw const rnx_isr_200 as usize,
        201 => &raw const rnx_isr_201 as usize,
        202 => &raw const rnx_isr_202 as usize,
        203 => &raw const rnx_isr_203 as usize,
        204 => &raw const rnx_isr_204 as usize,
        205 => &raw const rnx_isr_205 as usize,
        206 => &raw const rnx_isr_206 as usize,
        207 => &raw const rnx_isr_207 as usize,
        208 => &raw const rnx_isr_208 as usize,
        209 => &raw const rnx_isr_209 as usize,
        210 => &raw const rnx_isr_210 as usize,
        211 => &raw const rnx_isr_211 as usize,
        212 => &raw const rnx_isr_212 as usize,
        213 => &raw const rnx_isr_213 as usize,
        214 => &raw const rnx_isr_214 as usize,
        215 => &raw const rnx_isr_215 as usize,
        216 => &raw const rnx_isr_216 as usize,
        217 => &raw const rnx_isr_217 as usize,
        218 => &raw const rnx_isr_218 as usize,
        219 => &raw const rnx_isr_219 as usize,
        220 => &raw const rnx_isr_220 as usize,
        221 => &raw const rnx_isr_221 as usize,
        222 => &raw const rnx_isr_222 as usize,
        223 => &raw const rnx_isr_223 as usize,
        224 => &raw const rnx_isr_224 as usize,
        225 => &raw const rnx_isr_225 as usize,
        226 => &raw const rnx_isr_226 as usize,
        227 => &raw const rnx_isr_227 as usize,
        228 => &raw const rnx_isr_228 as usize,
        229 => &raw const rnx_isr_229 as usize,
        230 => &raw const rnx_isr_230 as usize,
        231 => &raw const rnx_isr_231 as usize,
        232 => &raw const rnx_isr_232 as usize,
        233 => &raw const rnx_isr_233 as usize,
        234 => &raw const rnx_isr_234 as usize,
        235 => &raw const rnx_isr_235 as usize,
        236 => &raw const rnx_isr_236 as usize,
        237 => &raw const rnx_isr_237 as usize,
        238 => &raw const rnx_isr_238 as usize,
        239 => &raw const rnx_isr_239 as usize,
        240 => &raw const rnx_isr_240 as usize,
        241 => &raw const rnx_isr_241 as usize,
        242 => &raw const rnx_isr_242 as usize,
        243 => &raw const rnx_isr_243 as usize,
        244 => &raw const rnx_isr_244 as usize,
        245 => &raw const rnx_isr_245 as usize,
        246 => &raw const rnx_isr_246 as usize,
        247 => &raw const rnx_isr_247 as usize,
        248 => &raw const rnx_isr_248 as usize,
        249 => &raw const rnx_isr_249 as usize,
        250 => &raw const rnx_isr_250 as usize,
        251 => &raw const rnx_isr_251 as usize,
        252 => &raw const rnx_isr_252 as usize,
        253 => &raw const rnx_isr_253 as usize,
        254 => &raw const rnx_isr_254 as usize,
        255 => &raw const rnx_isr_255 as usize,
        _ => 0,
    }
}

#[cfg(all(feature = "freestanding", target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.a64vec, "ax", @progbits
    .balign 2048
    .global rnx_a64_vectors
rnx_a64_vectors:
    .balign 128
    mov x0, #0
    b rnx_a64_common
    .balign 128
    mov x0, #1
    b rnx_a64_common
    .balign 128
    mov x0, #2
    b rnx_a64_common
    .balign 128
    mov x0, #3
    b rnx_a64_common
    .balign 128
    mov x0, #4
    b rnx_a64_common
    .balign 128
    mov x0, #5
    b rnx_a64_common
    .balign 128
    mov x0, #6
    b rnx_a64_common
    .balign 128
    mov x0, #7
    b rnx_a64_common
    .balign 128
    mov x0, #8
    b rnx_a64_common
    .balign 128
    mov x0, #9
    b rnx_a64_common
    .balign 128
    mov x0, #10
    b rnx_a64_common
    .balign 128
    mov x0, #11
    b rnx_a64_common
    .balign 128
    mov x0, #12
    b rnx_a64_common
    .balign 128
    mov x0, #13
    b rnx_a64_common
    .balign 128
    mov x0, #14
    b rnx_a64_common
    .balign 128
    mov x0, #15
    b rnx_a64_common
    "#
);
