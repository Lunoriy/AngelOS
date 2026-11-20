#include "runtime.h"

/*
 * Test service for the M5 supervisor.
 *
 * Attempt 1 fails on purpose, attempt 2 demonstrates a clean exit after three
 * heartbeats, and attempt 3 is a long-lived service. Every transition is a real
 * process exit observed by `angel-init` through SYS_WAIT.
 */
int main(int argc, char **argv, char **envp) {
    (void)envp;
    int attempt = 1;
    if (argc > 1 && argv[1] != 0 && argv[1][0] >= '1' && argv[1][0] <= '9') {
        attempt = argv[1][0] - '0';
    }

    puts("[svc] start attempt=");
    put_i64(attempt);
    puts("\n");

    if (attempt == 1) {
        puts("[svc] simulated failure\n");
        return 1;
    }

    if (attempt == 2) {
        for (int beat = 0; beat < 3; beat++) {
            puts("[svc] heartbeat\n");
            user_sleep(500);
        }
        puts("[svc] clean stop\n");
        return 0;
    }

    puts("[svc] long-lived\n");
    for (;;) {
        user_sleep(5000);
    }
}
