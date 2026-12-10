.section .text
.global _start
.type _start,@function
_start:
#if defined(FAULT_illegal)
    ud2
#elif defined(FAULT_divide)
    xor %ecx, %ecx
    xor %edx, %edx
    mov $1, %eax
    div %ecx
#elif defined(FAULT_page)
    xor %eax, %eax
    mov (%rax), %eax
#else
#error "select a fault for the smoke test"
#endif

    xor %edi, %edi
    xor %eax, %eax
    int $0x80
.size _start, .-_start
