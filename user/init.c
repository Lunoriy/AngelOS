#include "runtime.h"

static void line_number(const char *label, i64 value) {
    puts(label);
    put_i64(value);
    puts("\n");
}

/*
 * Minimal user-space service supervisor.
 *
 * The service is a real second ring-3 process. It fails once, is restarted by
 * this supervisor, exits cleanly on the second attempt, and then becomes a
 * long-lived process. The supervisor sleeps while the child runs; it does not
 * busy-wait in a higher-priority loop and therefore cannot starve the shell.
 */
int main(void) {
    char service_name[] = "service";
    char attempt[] = "1";
    char *argv[] = {service_name, attempt, 0};

    /* Let the kernel finish printing the boot banner and shell prompt before
     * this AP-side supervisor starts writing to the same serial console. */
    user_sleep(1500);

    line_number("[init] pid=", user_getpid());
    puts("[init] angel-init service supervisor\n");

    for (int run = 1; run <= 3; run++) {
        attempt[0] = (char)('0' + run);
        line_number("[init] start attempt=", run);
        i64 pid = user_spawn_args("service", argv, 2, 0, 0);
        if (pid <= 0) {
            puts("[init] spawn failed\n");
            return 1;
        }
        line_number("[init] child pid=", pid);

        if (run == 3) {
            puts("[init] long-lived service started\n");
            break;
        }

        /* Leave enough time for the real child to run and exit before the
         * synchronous wait. This keeps the supervisor off the run queue. */
        user_sleep(run == 1 ? 200 : 2000);
        i64 code = user_wait(pid);
        line_number("[init] child exit=", code);
        puts("[init] restart policy: starting next attempt\n");
    }

    for (;;) {
        user_sleep(5000);
        puts("[init] supervisor alive\n");
    }
}
