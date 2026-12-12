.global _start
.text
_start:
    xor %ebp, %ebp
    mov %rsp, %rdi
    lea main(%rip), %rsi
    and $-16, %rsp
    call start_c
    ud2
