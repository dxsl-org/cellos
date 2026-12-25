// SPDX-License-Identifier: MPL-2.0
// mlibc `posix` checks for x86_64 Tier-2 (runtime plan R3a). Each check prints
// "MLIBC-POSIX: <name> OK|FAIL"; the summary line is "MLIBC-POSIX: <p>/<t> pass".

#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <link.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define THREADS 8
#define ROUNDS 1000
#define COND_WAIT_NS 50000000LL
#define SLEEP_NS 20000000LL

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static long counter;
static int once_runs;
static int tls_ok;
static __thread int tls_value = 7;

static void once_fn(void) { once_runs++; }

static long long mono_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (long long)t.tv_sec * 1000000000LL + t.tv_nsec;
}

// Every thread must see the initial TLS image, then keep its own TLS value and
// its own errno across a lock-heavy loop that yields.
static void *worker(void *arg) {
    int id = (int)(long)arg;
    int ok = tls_value == 7;
    tls_value = 100 + id;
    errno = 200 + id;
    pthread_once(&once, once_fn);
    for (int i = 0; i < ROUNDS; i++) {
        pthread_mutex_lock(&lock);
        counter++;
        pthread_mutex_unlock(&lock);
        if ((i & 63) == 0)
            sched_yield();
    }
    ok = ok && tls_value == 100 + id && errno == 200 + id;
    pthread_mutex_lock(&lock);
    tls_ok += ok;
    pthread_mutex_unlock(&lock);
    return (void *)(long)ok;
}

struct phdr_scan {
    int eh_frame;
    int build_id;
};

static void scan_notes(const char *n, const char *end, struct phdr_scan *s) {
    while (n + sizeof(Elf64_Nhdr) <= end) {
        const Elf64_Nhdr *h = (const Elf64_Nhdr *)n;
        size_t name = (h->n_namesz + 3u) & ~3u;
        size_t desc = (h->n_descsz + 3u) & ~3u;
        const char *owner = n + sizeof(*h);
        if (h->n_type == NT_GNU_BUILD_ID && h->n_namesz == 4 && memcmp(owner, "GNU", 4) == 0
            && h->n_descsz == 20)
            s->build_id = 1;
        n = owner + name + desc;
    }
}

static int scan_phdrs(struct dl_phdr_info *info, size_t size, void *data) {
    (void)size;
    struct phdr_scan *s = data;
    for (int i = 0; i < info->dlpi_phnum; i++) {
        const Elf64_Phdr *p = &info->dlpi_phdr[i];
        if (p->p_type == PT_GNU_EH_FRAME)
            s->eh_frame = 1;
        if (p->p_type == PT_NOTE) {
            const char *n = (const char *)(info->dlpi_addr + p->p_vaddr);
            scan_notes(n, n + p->p_memsz, s);
        }
    }
    return 0;
}

static int check(const char *name, int ok) {
    printf("MLIBC-POSIX: %s %s\n", name, ok ? "OK" : "FAIL");
    return ok ? 1 : 0;
}

// Worker for thread-stack-4m: allocates a 2 MiB local array on its thread stack
// (32x larger than the old 64 KiB kernel spawn stack) and verifies every page.
static void *big_stack_worker(void *arg) {
    (void)arg;
    volatile unsigned char buf[2 * 1024 * 1024];
    for (size_t i = 0; i < sizeof(buf); i += 4096) {
        buf[i] = (unsigned char)((i >> 12) ^ 0xA5u);
    }
    int ok = 1;
    for (size_t i = 0; i < sizeof(buf); i += 4096) {
        if (buf[i] != (unsigned char)((i >> 12) ^ 0xA5u)) {
            ok = 0;
            break;
        }
    }
    return (void *)(long)ok;
}

static int test_anon_mmap_128m(void) {
    const size_t len = 128UL * 1024UL * 1024UL;
    unsigned char *p = (unsigned char *)mmap(
        NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED)
        return 0;

    int ok = 1;
    // Touch stride pages across the full 128 MiB (> 64 MiB single-commit cap).
    for (size_t off = 0; off < len; off += 1024UL * 1024UL) {
        p[off] = (unsigned char)((off >> 20) ^ 0x5Au);
    }
    for (size_t off = 0; off < len; off += 1024UL * 1024UL) {
        if (p[off] != (unsigned char)((off >> 20) ^ 0x5Au)) {
            ok = 0;
            break;
        }
    }

    // Downgrade first 64 KiB to PROT_READ and verify contents remain readable.
    p[4096] = 0x3Cu;
    if (mprotect(p, 65536, PROT_READ) != 0 || p[4096] != 0x3Cu)
        ok = 0;

    // Downgrade second 64 KiB to PROT_NONE, then restore RW and confirm
    // backing frames preserved written contents.
    p[65536] = 0x7Eu;
    if (mprotect(p + 65536, 65536, PROT_NONE) != 0)
        ok = 0;
    if (mprotect(p + 65536, 65536, PROT_READ | PROT_WRITE) != 0 || p[65536] != 0x7Eu)
        ok = 0;

    if (munmap(p, len) != 0)
        ok = 0;
    return ok;
}

static int test_malloc_churn_192m(void) {
    const size_t chunk = 32UL * 1024UL * 1024UL;
    for (int round = 0; round < 6; round++) {
        unsigned char *buf = (unsigned char *)malloc(chunk);
        if (!buf)
            return 0;
        unsigned char tag = (unsigned char)(0xC0 + round);
        buf[0] = tag;
        buf[chunk / 2] = (unsigned char)(tag ^ 0x33u);
        buf[chunk - 1] = (unsigned char)(tag ^ 0x55u);
        if (buf[0] != tag || buf[chunk / 2] != (unsigned char)(tag ^ 0x33u)
            || buf[chunk - 1] != (unsigned char)(tag ^ 0x55u)) {
            free(buf);
            return 0;
        }
        free(buf);
    }
    return 1;
}

static int test_file_mmap_private(void) {
    int fd = open("/bin/mlibc-smoke", O_RDONLY);
    if (fd < 0)
        return 0;
    if (lseek(fd, 64, SEEK_SET) != 64) {
        close(fd);
        return 0;
    }
    unsigned char *p = (unsigned char *)mmap(
        NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    if (p == MAP_FAILED) {
        close(fd);
        return 0;
    }
    int ok = (p[0] == 0x7Fu && p[1] == 'E' && p[2] == 'L' && p[3] == 'F');
    // Mutate private copy and verify fd offset stayed at 64 and file is intact.
    p[0] = 'X';
    if (lseek(fd, 0, SEEK_CUR) != 64)
        ok = 0;
    unsigned char hdr[4] = {0, 0, 0, 0};
    if (lseek(fd, 0, SEEK_SET) != 0 || read(fd, hdr, 4) != 4
        || hdr[0] != 0x7Fu || hdr[1] != 'E' || hdr[2] != 'L' || hdr[3] != 'F')
        ok = 0;
    if (munmap(p, 8192) != 0)
        ok = 0;
    close(fd);
    return ok;
}

static int test_thread_stack_4m(void) {
    pthread_attr_t tattr;
    if (pthread_attr_init(&tattr) != 0)
        return 0;
    if (pthread_attr_setstacksize(&tattr, 4UL * 1024UL * 1024UL) != 0) {
        pthread_attr_destroy(&tattr);
        return 0;
    }
    pthread_t tid;
    int rc = pthread_create(&tid, &tattr, big_stack_worker, NULL);
    pthread_attr_destroy(&tattr);
    if (rc != 0)
        return 0;
    void *ret = NULL;
    if (pthread_join(tid, &ret) != 0)
        return 0;
    return ret == (void *)1;
}

int mlibc_posix_witness(void) {
    int pass = 0, total = 0;

    pthread_t threads[THREADS];
    int created = 1, joined = 1;
    for (long i = 0; i < THREADS; i++)
        created &= pthread_create(&threads[i], NULL, worker, (void *)i) == 0;
    for (int i = 0; created && i < THREADS; i++) {
        void *ret = NULL;
        joined &= pthread_join(threads[i], &ret) == 0 && ret == (void *)1;
    }
    total++, pass += check("threads", created && joined && counter == THREADS * ROUNDS);
    total++, pass += check("once", once_runs == 1);
    total++, pass += check("tls-errno", tls_ok == THREADS && tls_value == 7);

    // Nobody signals: the wait must time out, and not before its deadline.
    pthread_condattr_t attr;
    pthread_cond_t cond;
    pthread_condattr_init(&attr);
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
    pthread_cond_init(&cond, &attr);
    struct timespec deadline;
    clock_gettime(CLOCK_MONOTONIC, &deadline);
    long long start = (long long)deadline.tv_sec * 1000000000LL + deadline.tv_nsec;
    deadline.tv_nsec += COND_WAIT_NS;
    deadline.tv_sec += deadline.tv_nsec / 1000000000L;
    deadline.tv_nsec %= 1000000000L;
    pthread_mutex_lock(&lock);
    int rc = pthread_cond_timedwait(&cond, &lock, &deadline);
    pthread_mutex_unlock(&lock);
    total++, pass += check("cond-timedwait", rc == ETIMEDOUT && mono_ns() - start >= COND_WAIT_NS);

    struct timespec req = {0, SLEEP_NS};
    start = mono_ns();
    rc = clock_nanosleep(CLOCK_MONOTONIC, 0, &req, NULL);
    total++, pass += check("nanosleep", rc == 0 && mono_ns() - start >= SLEEP_NS);

    errno = 0;
    int fd = open("/nonexistent/mlibc-posix-x86", O_RDONLY);
    total++, pass += check("errno", fd < 0 && errno == ENOENT);

    struct phdr_scan scan = {0, 0};
    dl_iterate_phdr(scan_phdrs, &scan);
    total++, pass += check("dl_iterate_phdr", scan.eh_frame && scan.build_id);

    total++, pass += check("anon-mmap-128m", test_anon_mmap_128m());
    total++, pass += check("malloc-churn-192m", test_malloc_churn_192m());
    total++, pass += check("file-mmap-private", test_file_mmap_private());
    total++, pass += check("thread-stack-4m", test_thread_stack_4m());

    printf("MLIBC-POSIX: %d/%d pass\n", pass, total);
    return pass == total ? 0 : 1;
}
