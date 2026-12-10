.section .text
.global _start
.type _start,@function
_start:
#if defined(PREEMPT_long)
    mov $0x12345678, %r12d
    movq %r12, %xmm0
    rdtsc
    shl $32, %rdx
    or %rdx, %rax
    mov %rax, %r13
.Lcompute:
    pause
    rdtsc
    shl $32, %rdx
    or %rdx, %rax
    sub %r13, %rax
    cmp $900000000, %rax
    jb .Lcompute

    cmp $0x12345678, %r12d
    jne .Lbad_context
    movq %xmm0, %rax
    cmp %r12, %rax
    jne .Lbad_context
#elif defined(PREEMPT_short)
    pxor %xmm0, %xmm0
#else
#error "select a program for the preemption smoke test"
#endif
    xor %edi, %edi
    jmp .Lexit
.Lbad_context:
    mov $1, %edi
.Lexit:
    xor %eax, %eax
    int $0x80
    ud2
.size _start, .-_start
