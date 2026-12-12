typedef int (*main_fn)(int, char **, char **);
extern int __libc_start_main(main_fn, int, char **, void (*)(void), void (*)(void), void (*)(void));
extern int pipe(int *);
extern int close(int);
extern int *__errno_location(void);
extern long read(int, void *, unsigned long);

extern long write(int, const void *, unsigned long);

static const char marker = 'M';
static const char *const relocated_marker __attribute__((used)) = &marker;

int main(int argc, char **argv, char **envp)
{
    const char message[] = "LINUX ABI: musl dynamic program verified\n";
    if (argc != 1 || !argv[0] || !envp)
        return 1;
    int descriptors[2];
    char received;
    if (pipe(descriptors) || write(descriptors[1], &marker, 1) != 1)
        return 2;
    // The dynamic linker has relocated this pointer and sealed its page.
    if (read(descriptors[0], (void *) &relocated_marker, 1) != -1
        || *__errno_location() != 14
        || read(descriptors[0], &received, 1) != 1 || received != marker)
        return 3;
    if (close(descriptors[0]) || close(descriptors[1]))
        return 4;
    return write(1, message, sizeof(message) - 1) == sizeof(message) - 1 ? 43 : 5;
}

void start_c(long *stack, main_fn application)
{
    __libc_start_main(application, (int) stack[0], (char **) (stack + 1), 0, 0, 0);
}
