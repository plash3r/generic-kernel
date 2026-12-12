# Static Linux x86-64 ET_EXEC. No Generic headers, linker script or runtime.
.global _start
.text
_start:
    test $15, %rsp
    jnz fail
    cmpq $1, (%rsp)
    jne fail
    mov 8(%rsp), %rax
    cmpb $0, (%rax)
    je fail
    cmpq $0, 16(%rsp)
    jne fail
    lea 24(%rsp), %rdi
env:
    cmpq $0, (%rdi)
    lea 8(%rdi), %rdi
    jne env
aux:
    mov (%rdi), %rax
    test %rax, %rax
    jz fail
    lea 16(%rdi), %rdi
    cmp $6, %rax
    jne aux
    cmpq $4096, -8(%rdi)
    jne fail

    mov $39, %eax
    syscall
    mov %rax, %r8
    test %rax, %rax
    jle fail
    mov $186, %eax
    syscall
    cmp %r8, %rax
    jne fail
    mov $1, %eax
    mov $-1, %edi
    lea message(%rip), %rsi
    mov $(end-message), %edx
    syscall
    cmp $-9, %rax
    jne fail
    mov $1, %edi
    mov $1, %eax
    syscall
    cmp $(end-message), %rax
    jne fail
    mov $42, %edi
    mov $60, %eax
    syscall
fail:
    mov $1, %edi
    mov $231, %eax
    syscall
    ud2
.section .rodata
message:
    .ascii "LINUX ABI: static ELF write verified\n"
end:
