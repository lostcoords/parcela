// Measure the cost of one XNU table copy independently of TLS, the user
// service and the app. Keep only timings and aggregate counts.
#include "../../src/process/darwin.c"
#include <stdio.h>
#include <stdlib.h>
#include <sys/sysctl.h>
#include <time.h>

enum { samples = 500, slack = 1024 * 1024, limit = 64 * 1024 * 1024 };

static int compare(const void *a, const void *b) {
    const uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void report(const char *stage, uint64_t *ns) {
    qsort(ns, samples, sizeof(*ns), compare);
    printf("tcp_table %s p50/p95/p99/max us=%.1f/%.1f/%.1f/%.1f\n", stage,
           ns[samples / 2 - 1] / 1e3, ns[samples * 95 / 100 - 1] / 1e3,
           ns[samples * 99 / 100 - 1] / 1e3, ns[samples - 1] / 1e3);
}

int main(void) {
    const char *name = "net.inet.tcp.pcblist64";
    uint64_t wall[samples], cpu[samples], parse[samples];
    size_t capacity = 0, peak = 0;
    int unstable = 0;
    if (sysctlbyname(name, NULL, &capacity, NULL, 0) < 0) {
        perror("TCP table size");
        return 1;
    }
    if (capacity == 0 || capacity > limit) return 1;
    // Preallocate outside the timing window to isolate the kernel call.
    capacity = capacity < limit - slack ? capacity + slack : limit;
    uint8_t *buffer = malloc(capacity);
    if (!buffer) return 1;
    for (int i = 0; i < samples; ++i) {
        size_t size = capacity;
        uint64_t started = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        uint64_t thread = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID);
        if (sysctlbyname(name, buffer, &size, NULL, 0) < 0) {
            perror("TCP table read");
            free(buffer);
            return 1;
        }
        cpu[i] = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) - thread;
        uint64_t copied = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        wall[i] = copied - started;
        if (size > peak) peak = size;
        // Port zero selects no bound listener. Count generation conflicts
        // without retrying, so each sample represents one copy attempt.
        struct parcela_tcp_entry entry;
        int n = parcela_tcp_records(buffer, size, 0, 0, &entry, 1);
        parse[i] = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - copied;
        if (n == -EAGAIN) {
            ++unstable;
        } else if (n != 0) {
            fprintf(stderr, "Unexpected TCP table result %d\n", n);
            free(buffer);
            return 1;
        }
    }
    free(buffer);
    printf("tcp_table copies=%d peak_bytes=%zu unstable=%d\n", samples, peak, unstable);
    report("copy_wall", wall);
    report("copy_thread_cpu", cpu);
    report("parse_wall", parse);
    return 0;
}
