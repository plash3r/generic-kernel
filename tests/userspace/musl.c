typedef int (*main_fn)(int, char **, char **);
extern int __libc_start_main(main_fn, int, char **, void (*)(void), void (*)(void), void (*)(void));
extern int pipe(int *);
extern int close(int);
extern int *__errno_location(void);
extern long read(int, void *, unsigned long);

extern long write(int, const void *, unsigned long);

extern int fcntl(int, int, ...);
extern int dup(int);
extern void *mmap(void *, unsigned long, int, int, int, long);
extern int munmap(void *, unsigned long);

static int check_mapping(void)
{
    enum { RW = 3, PRIVATE_ANON = 0x22, FIXED = 0x10 };
    unsigned char *p = mmap(0, 8192, RW, PRIVATE_ANON, -1, 0);
    if (p == (void *) -1)
        return 0;
    p[0] = 11;
    p[4096] = 22;
    if (mmap(p+1, 4096, RW, PRIVATE_ANON | FIXED, -1, 0) != (void *) -1
        || p[0] != 11 || p[4096] != 22)
        return 0;
    if (mmap(p, 4096, RW, PRIVATE_ANON | FIXED, -1, 0) != p
        || p[0] != 0 || p[4096] != 22)
        return 0;
    return munmap(p, 8192) == 0;
}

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
    enum { GETFD = 1, SETFD = 2, CLOEXEC = 1 };
    if (fcntl(descriptors[0], SETFD, CLOEXEC) != 0)
        return 8;
    int copy = dup(descriptors[0]);
    if (copy < 0 || fcntl(copy, GETFD) != 0
        || fcntl(descriptors[0], GETFD) != CLOEXEC || close(copy))
        return 9;
    if (!check_mapping())
        return 10;
    // The dynamic linker has relocated this pointer and sealed its page.
    if (read(descriptors[0], (void *) &relocated_marker, 1) != -1
        || *__errno_location() != 14
        || read(descriptors[0], &received, 1) != 1 || received != marker)
        return 3;
    if (close(descriptors[0]) || close(descriptors[1]))
        return 4;
#ifdef TEST_ZLIB_LINK
    extern char *getenv(const char *);
    extern long readlink(const char *, char *, unsigned long);
    extern int memcmp(const void *, const void *, unsigned long);
    const char *path = getenv("GENERIC_ZLIB_ELF");
    if (!path)
        path = "/usr/lib/libz.so.1";
    const char target[] = "libz.so.1.3.2";
    char buf[sizeof(target)];
    buf[sizeof(target)-1] = '!';
    if (readlink(path, buf, sizeof(buf)) != sizeof(target)-1
        || memcmp(buf, target, sizeof(target)-1) || buf[sizeof(target)-1] != '!'
        || readlink(path, buf, 3) != 3 || memcmp(buf, "lib", 3))
        return 11;
    // Linux x86-64 stat has st_mode at offset 24. A self-link is
    // inspectable via lstat but following it must terminate with ELOOP.
    extern int lstat(const char *, void *);
    extern int stat(const char *, void *);
    extern int symlink(const char *, const char *);
    unsigned int info[36] __attribute__((aligned(8)));
    const char *loop = getenv("PROBE_LOOP");
    if (!loop)
        loop = "/tmp/probe-loop";
    if (lstat(path, info) || (info[6] & 0170000) != 0120000
        || stat(path, info) || (info[6] & 0170000) != 0100000
        || symlink("probe-loop", loop) || lstat(loop, info)
        || symlink("probe-loop", loop) != -1 || *__errno_location() != 17
        || stat(loop, info) != -1 || *__errno_location() != 40)
        return 13;
    const char link_ok[] = "LINUX ABI: Alpine libz symlink verified\n";
    if (write(1, link_ok, sizeof(link_ok)-1) != sizeof(link_ok)-1)
        return 12;
#endif
#ifdef TEST_ZLIB
    extern unsigned long crc32(unsigned long, const unsigned char *, unsigned);
    const char verified[] = "LINUX ABI: Alpine libz CRC32 verified\n";
    if (crc32(0, (const unsigned char *) "123456789", 9) != 0xcbf43926UL)
        return 6;
    if (write(1, verified, sizeof(verified)-1) != sizeof(verified)-1)
        return 7;
#endif
    return write(1, message, sizeof(message) - 1) == sizeof(message) - 1 ? 43 : 5;
}

void start_c(long *stack, main_fn application)
{
    __libc_start_main(application, (int) stack[0], (char **) (stack + 1), 0, 0, 0);
}
