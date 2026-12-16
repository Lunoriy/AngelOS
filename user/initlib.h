#ifndef ANGEL_INITLIB_H
#define ANGEL_INITLIB_H

/*
 * Pure init logic shared by user/init.c and the host test tests/init.c.
 *
 * /etc/init.conf has one service per line:
 *   name=<id> path=<image> [args=<a1,a2>] [restart=always|on-failure|never]
 *   [after=<dep1,dep2>]
 * Whitespace around '=' and between fields is optional. '#' starts a comment.
 * If restart= is omitted the policy is on-failure.
 */

typedef unsigned int init_u32;
typedef long init_i64;

#define INIT_MAX_SERVICES 8
#define INIT_MAX_LINE 256
#define INIT_NAME_LEN 16
#define INIT_PATH_LEN 32
#define INIT_MAX_ARGS 6
#define INIT_ARG_LEN 32
#define INIT_MAX_AFTER 4
#define INIT_BACKOFF_BASE_MS 100u
#define INIT_BACKOFF_CAP_MS 1600u

#define INIT_RESTART_NEVER 0
#define INIT_RESTART_ON_FAILURE 1
#define INIT_RESTART_ALWAYS 2

struct init_service {
    char name[INIT_NAME_LEN];
    char path[INIT_PATH_LEN];
    init_u32 args_count;
    char args[INIT_MAX_ARGS][INIT_ARG_LEN];
    init_u32 restart;
    init_u32 after_count;
    char after[INIT_MAX_AFTER][INIT_NAME_LEN];
};

struct init_config {
    init_u32 count;
    struct init_service services[INIT_MAX_SERVICES];
};

/* Parse a config text. Returns 0 on success, -1 with a reason in error. */
int init_parse_config(const char *text, init_u32 length, struct init_config *out,
                      char *error, init_u32 error_size);

/* Fill order[] with service indices so every `after` comes first.
 * Returns 0 on success, -1 with a reason in error (unknown dependency or cycle). */
int init_plan_order(const struct init_config *config, init_u32 *order,
                    char *error, init_u32 error_size);

/* Delay before restart number `attempt` (1 = first restart): 100, 200, 400, ...
 * doubled up to INIT_BACKOFF_CAP_MS. */
init_u32 init_backoff_ms(init_u32 attempt);

#endif
