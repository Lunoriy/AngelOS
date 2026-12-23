#include "runtime.h"
#include "initlib.h"

#define INIT_CONFIG_PATH "/etc/init.conf"
#define INIT_CONFIG_MAX 4096u
#define INIT_STATUS_MAX 480u
#define INIT_LINE_MAX 640u
#define INIT_TICK_MS 50u
#define INIT_STOP_TIMEOUT_MS 1000u

struct proc_info {
    u32 pid;
    u32 parent;
    u32 state;
    u32 uid;
    u32 gid;
    char name[16];
};

struct service_state {
    i64 pid;
    u32 state; /* 0 stopped, 1 running, 2 failed */
    u32 restarts;
    u32 pending;
    u64 next_start_ms;
};

static struct init_config config;
static u32 order[INIT_MAX_SERVICES];
static struct service_state states[INIT_MAX_SERVICES];
static char status_source[16] = "/etc/init.conf";
static u64 now_ms = 0;

static void line_number(const char *label, i64 value) {
    puts(label);
    put_i64(value);
    puts("\n");
}

static u32 text_length(const char *text) {
    u32 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static void copy_cstr(char *destination, const char *source) {
    u32 index = 0;
    while (source[index] != 0) {
        destination[index] = source[index];
        index++;
    }
    destination[index] = 0;
}

static void buf_text(char *buffer, u32 *length, u32 capacity, const char *text) {
    while (*text != 0 && *length + 1 < capacity) {
        buffer[*length] = *text;
        (*length)++;
        text++;
    }
    buffer[*length] = 0;
}

static void buf_i64(char *buffer, u32 *length, u32 capacity, i64 value) {
    char digits[24];
    u32 count = 0;
    u32 negative = 0;
    unsigned long magnitude;
    if (value < 0) {
        negative = 1;
        magnitude = (unsigned long)(-(value + 1)) + 1ul;
    } else {
        magnitude = (unsigned long)value;
    }
    if (magnitude == 0) {
        digits[count++] = '0';
    } else {
        while (magnitude != 0) {
            digits[count++] = (char)('0' + (magnitude % 10ul));
            magnitude /= 10ul;
        }
    }
    if (negative) {
        buf_text(buffer, length, capacity, "-");
    }
    while (count > 0) {
        count--;
        char one[2];
        one[0] = digits[count];
        one[1] = 0;
        buf_text(buffer, length, capacity, one);
    }
}

static const char *state_name(u32 state) {
    if (state == 1) {
        return "running";
    }
    if (state == 2) {
        return "failed";
    }
    return "stopped";
}

static void build_status(char *buffer, u32 capacity) {
    u32 length = 0;
    buffer[0] = 0;
    buf_text(buffer, &length, capacity, "source=");
    buf_text(buffer, &length, capacity, status_source);
    for (u32 position = 0; position < config.count; position++) {
        u32 index = order[position];
        const struct init_service *service = &config.services[index];
        const struct service_state *state = &states[index];
        buf_text(buffer, &length, capacity, " | ");
        buf_text(buffer, &length, capacity, service->name);
        buf_text(buffer, &length, capacity, "=");
        buf_text(buffer, &length, capacity, state_name(state->state));
        buf_text(buffer, &length, capacity, "(");
        if (state->state == 1 && state->pid > 0) {
            buf_text(buffer, &length, capacity, "pid=");
            buf_i64(buffer, &length, capacity, state->pid);
            buf_text(buffer, &length, capacity, ",");
        }
        buf_text(buffer, &length, capacity, "restarts=");
        buf_i64(buffer, &length, capacity, (i64)state->restarts);
        buf_text(buffer, &length, capacity, ")");
    }
}

static void publish_status(void) {
    char buffer[INIT_STATUS_MAX];
    build_status(buffer, INIT_STATUS_MAX);
    user_init_status(buffer, (u64)text_length(buffer));
}

static void log_status_line(void) {
    char status[INIT_STATUS_MAX];
    char line[INIT_LINE_MAX];
    build_status(status, INIT_STATUS_MAX);
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] status     ");
    buf_text(line, &length, INIT_LINE_MAX, status);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_config_fallback(const char *reason) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] config     /etc/init.conf ");
    buf_text(line, &length, INIT_LINE_MAX, reason);
    buf_text(line, &length, INIT_LINE_MAX, "; using built-in default service\n");
    puts(line);
}

static void log_config_broken(const char *error) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] config     /etc/init.conf broken: ");
    buf_text(line, &length, INIT_LINE_MAX, error);
    buf_text(line, &length, INIT_LINE_MAX, "; using built-in default service\n");
    puts(line);
}

static void log_config_loaded(void) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] config     /etc/init.conf loaded: ");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)config.count);
    buf_text(line, &length, INIT_LINE_MAX, " service(s), order=");
    for (u32 position = 0; position < config.count; position++) {
        if (position > 0) {
            buf_text(line, &length, INIT_LINE_MAX, ",");
        }
        buf_text(line, &length, INIT_LINE_MAX, config.services[order[position]].name);
    }
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_start(const char *name, i64 pid, u32 attempt) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] start      ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " attempt=");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)attempt);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_exit(const char *name, i64 pid, i64 code) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] exit       ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " status=");
    buf_i64(line, &length, INIT_LINE_MAX, code);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_restart(const char *name, u32 delay_ms, u32 attempt, i64 code) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] restart    ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " in ");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)delay_ms);
    buf_text(line, &length, INIT_LINE_MAX, " ms attempt=");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)attempt);
    buf_text(line, &length, INIT_LINE_MAX, " status=");
    buf_i64(line, &length, INIT_LINE_MAX, code);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_stop_decision(const char *name, u32 state, u32 restarts) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] stop       ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " state=");
    buf_text(line, &length, INIT_LINE_MAX, state_name(state));
    buf_text(line, &length, INIT_LINE_MAX, " restarts=");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)restarts);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_spawn_failed(const char *name, const char *path) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] failed     ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " path=");
    buf_text(line, &length, INIT_LINE_MAX, path);
    buf_text(line, &length, INIT_LINE_MAX, " spawn rejected\n");
    puts(line);
}

static void log_shutdown_begin(u32 running) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] shutdown   stopping ");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)running);
    buf_text(line, &length, INIT_LINE_MAX, " service(s) in reverse order\n");
    puts(line);
}

static void log_stop_service(const char *name, i64 pid) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] stop       ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " (shutdown)\n");
    puts(line);
}

static void log_kill_failed(const char *name, i64 pid) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] kill       ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " failed\n");
    puts(line);
}

static void log_stopped(const char *name, i64 pid, i64 code) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] stopped    ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " status=");
    buf_i64(line, &length, INIT_LINE_MAX, code);
    buf_text(line, &length, INIT_LINE_MAX, "\n");
    puts(line);
}

static void log_stop_timeout(const char *name, i64 pid, u64 timeout_ms) {
    char line[INIT_LINE_MAX];
    u32 length = 0;
    line[0] = 0;
    buf_text(line, &length, INIT_LINE_MAX, "[init] timeout    ");
    buf_text(line, &length, INIT_LINE_MAX, name);
    buf_text(line, &length, INIT_LINE_MAX, " pid=");
    buf_i64(line, &length, INIT_LINE_MAX, pid);
    buf_text(line, &length, INIT_LINE_MAX, " did not stop in ");
    buf_i64(line, &length, INIT_LINE_MAX, (i64)timeout_ms);
    buf_text(line, &length, INIT_LINE_MAX, " ms\n");
    puts(line);
}

/* Return RUNNING (1), ZOMBIE (2), 0 when absent, or -1 on syscall error. */
static i64 process_state(i64 pid) {
    struct proc_info infos[16];
    i64 count = syscall2(SYS_PROC_LIST, (i64)infos, 16);
    if (count < 0) {
        return -1;
    }
    for (i64 index = 0; index < count; index++) {
        if ((i64)infos[index].pid == pid) {
            return (i64)infos[index].state;
        }
    }
    return 0;
}

static int sleep_until_poll(u64 total_ms) {
    u64 remaining = total_ms;
    while (remaining > 0) {
        u64 chunk = remaining < 100 ? remaining : 100;
        user_sleep(chunk);
        remaining -= chunk;
        if (user_init_poll() > 0) {
            return 1;
        }
    }
    return 0;
}

/* Stop every running service in reverse start order, then tell the kernel the
 * shutdown is complete. This function does not return: the power path follows. */
static void shutdown_services(void) {
    u32 running = 0;
    for (u32 position = 0; position < config.count; position++) {
        if (states[order[position]].pid > 0) {
            running++;
        }
    }
    log_shutdown_begin(running);
    for (u32 position = config.count; position > 0; position--) {
        u32 index = order[position - 1];
        const struct init_service *service = &config.services[index];
        struct service_state *state = &states[index];
        state->pending = 0;
        if (state->pid <= 0) {
            continue;
        }
        i64 pid = state->pid;
        log_stop_service(service->name, pid);
        if (user_kill(pid, SIGTERM) < 0) {
            log_kill_failed(service->name, pid);
        }
        u64 waited = 0;
        int gone = 0;
        for (;;) {
            i64 process = process_state(pid);
            if (process == 2 || process == 0) {
                gone = 1;
                break;
            }
            if (waited >= INIT_STOP_TIMEOUT_MS) {
                break;
            }
            u64 chunk = INIT_TICK_MS;
            if (waited + chunk > INIT_STOP_TIMEOUT_MS) {
                chunk = INIT_STOP_TIMEOUT_MS - waited;
            }
            user_sleep(chunk);
            waited += chunk;
        }
        if (gone) {
            i64 code = user_wait(pid);
            state->pid = 0;
            state->state = 0;
            log_stopped(service->name, pid, code);
        } else {
            state->state = 2;
            log_stop_timeout(service->name, pid, INIT_STOP_TIMEOUT_MS);
        }
        publish_status();
    }
    publish_status();
    log_status_line();
    puts("[init] shutdown   services stopped\n");
    user_init_done();
    for (;;) {
        user_sleep(1000);
    }
}

static void spawn_service(u32 index) {
    const struct init_service *service = &config.services[index];
    struct service_state *state = &states[index];
    char *argv[INIT_MAX_ARGS + 1];
    argv[0] = (char *)service->path;
    for (u32 arg = 0; arg < service->args_count; arg++) {
        argv[arg + 1] = (char *)service->args[arg];
    }
    i64 pid = user_spawn_args(service->path, argv, (i64)(service->args_count + 1), 0, 0);
    if (pid > 0) {
        state->pid = pid;
        state->state = 1;
        log_start(service->name, pid, state->restarts + 1);
    } else {
        state->pid = 0;
        state->state = 2;
        state->pending = 0;
        log_spawn_failed(service->name, service->path);
    }
    publish_status();
}

static void handle_exit(u32 index) {
    const struct init_service *service = &config.services[index];
    struct service_state *state = &states[index];
    i64 pid = state->pid;
    i64 code = user_wait(pid);
    state->pid = 0;
    state->state = code == 0 ? 0u : 2u;
    log_exit(service->name, pid, code);
    int restart = 0;
    if (service->restart == INIT_RESTART_ALWAYS) {
        restart = 1;
    } else if (service->restart == INIT_RESTART_ON_FAILURE && code != 0) {
        restart = 1;
    }
    if (restart) {
        u32 delay = init_backoff_ms(state->restarts + 1);
        state->pending = 1;
        state->next_start_ms = now_ms + (u64)delay;
        log_restart(service->name, delay, state->restarts + 2, code);
    } else {
        state->pending = 0;
        log_stop_decision(service->name, state->state, state->restarts);
    }
    publish_status();
}

static void run_config_mode(void) {
    for (u32 position = 0; position < config.count; position++) {
        spawn_service(order[position]);
    }
    log_status_line();
    for (;;) {
        if (user_init_poll() > 0) {
            shutdown_services();
        }
        for (u32 position = 0; position < config.count; position++) {
            u32 index = order[position];
            struct service_state *state = &states[index];
            if (state->pid > 0 && process_state(state->pid) == 2) {
                handle_exit(index);
            }
        }
        for (u32 position = 0; position < config.count; position++) {
            u32 index = order[position];
            struct service_state *state = &states[index];
            if (state->pending && now_ms >= state->next_start_ms) {
                state->pending = 0;
                state->restarts++;
                spawn_service(index);
            }
        }
        user_sleep(INIT_TICK_MS);
        now_ms += INIT_TICK_MS;
    }
}

static void setup_legacy_config(void) {
    config.count = 1;
    struct init_service *service = &config.services[0];
    service->name[0] = 0;
    service->path[0] = 0;
    service->args_count = 0;
    service->restart = INIT_RESTART_ALWAYS;
    service->after_count = 0;
    copy_cstr(service->name, "service");
    copy_cstr(service->path, "service");
    order[0] = 0;
    states[0].pid = 0;
    states[0].state = 0;
    states[0].restarts = 0;
    states[0].pending = 0;
    states[0].next_start_ms = 0;
    copy_cstr(status_source, "builtin");
}

/* The built-in default: the original three-attempt service demo. It is used
 * when /etc/init.conf is missing or broken, and it keeps the same log lines. */
static int run_default_mode(const char *reason, int broken) {
    puts("[init] angel-init service supervisor\n");
    if (broken) {
        log_config_broken(reason);
    } else {
        log_config_fallback(reason);
    }
    char service_name[] = "service";
    char attempt[] = "1";
    char *argv[] = {service_name, attempt, 0};
    for (int run = 1; run <= 3; run++) {
        attempt[0] = (char)('0' + run);
        line_number("[init] start attempt=", run);
        i64 pid = user_spawn_args("service", argv, 2, 0, 0);
        if (pid <= 0) {
            puts("[init] spawn failed\n");
            return 1;
        }
        states[0].pid = pid;
        states[0].state = 1;
        states[0].restarts = (u32)(run - 1);
        line_number("[init] child pid=", pid);
        publish_status();
        if (run == 3) {
            puts("[init] long-lived service started\n");
            break;
        }
        u64 wait_ms = run == 1 ? 200 : 2000;
        if (sleep_until_poll(wait_ms)) {
            shutdown_services();
        }
        i64 code = user_wait(pid);
        states[0].pid = 0;
        states[0].state = code == 0 ? 0u : 2u;
        line_number("[init] child exit=", code);
        publish_status();
        puts("[init] restart policy: starting next attempt\n");
    }
    log_status_line();
    /* One line only: this text goes to the terminal of the user. */
    int announced = 0;
    for (;;) {
        u64 elapsed = 0;
        while (elapsed < 5000) {
            if (sleep_until_poll(100)) {
                shutdown_services();
            }
            elapsed += 100;
        }
        if (!announced) puts("[init] supervisor alive\n");
        announced = 1;
    }
}

int main(void) {
    i64 init_pid = user_getpid();
    /* Let the kernel finish printing the boot banner and shell prompt before
     * this AP-side supervisor starts writing to the same serial console. */
    user_sleep(1500);
    line_number("[init] pid=", init_pid);

    char text[INIT_CONFIG_MAX];
    i64 size = user_read_file(INIT_CONFIG_PATH, text, (u64)INIT_CONFIG_MAX);
    int loaded = 0;
    char error[160];
    error[0] = 0;
    const char *reason = "";
    int broken = 0;
    if (size == -2) {
        reason = "missing";
    } else if (size == -3) {
        reason = "permission denied";
    } else if (size == -4) {
        reason = "too large";
    } else if (size < 0) {
        reason = "unreadable";
    } else if (size == 0) {
        reason = "empty";
    } else if (init_parse_config(text, (u32)size, &config, error, (u32)sizeof(error)) != 0) {
        reason = error;
        broken = 1;
    } else if (init_plan_order(&config, order, error, (u32)sizeof(error)) != 0) {
        reason = error;
        broken = 1;
    } else {
        loaded = 1;
    }

    if (!loaded) {
        setup_legacy_config();
        return run_default_mode(reason, broken);
    }
    puts("[init] angel-init service supervisor\n");
    log_config_loaded();
    run_config_mode();
    return 0;
}
