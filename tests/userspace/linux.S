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
    # Exercise pipe ownership, status encoding and reaping independently
    # of the optional BusyBox integration test.
    sub $32, %rsp
    mov %rsp, %rdi
    mov $22, %eax
    syscall
    test %rax, %rax
    jne fail
    mov $57, %eax
    syscall
    test %rax, %rax
    js fail
    jz child
    mov %rax, %r12
    mov 4(%rsp), %edi
    mov $3, %eax
    syscall
    test %rax, %rax
    jne fail
    mov (%rsp), %edi
    lea 8(%rsp), %rsi
    mov $1, %edx
    xor %eax, %eax
    syscall
    cmp $1, %rax
    jne fail
    cmpb $76, 8(%rsp)
    jne fail
    xor %eax, %eax
    syscall
    test %rax, %rax
    jne fail
    mov $3, %eax
    syscall
    mov %r12, %rdi
    lea 16(%rsp), %rsi
    xor %edx, %edx
    xor %r10d, %r10d
    mov $61, %eax
    syscall
    cmp %r12, %rax
    jne fail
    cmpl $9472, 16(%rsp)  # 37 << 8
    jne fail
    mov $61, %eax
    syscall
    cmp $-10, %rax       # ECHILD
    jne fail
    jmp done
child:
    mov 4(%rsp), %edi
    mov $1, %esi
    mov $33, %eax
    syscall
    cmp $1, %rax
    jne fail
    mov $1, %edi
    lea message(%rip), %rsi
    mov $1, %edx
    mov $1, %eax
    syscall
    cmp $1, %rax
    jne fail
    mov $37, %edi
    mov $231, %eax
    syscall
    ud2
done:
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
