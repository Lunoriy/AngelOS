/* Host tests for user/initlib.c: config parser, start order, cycle detection
 * and restart backoff. Build and run:
 *   gcc -std=c11 -Wall -Wextra -Werror tests/init.c user/initlib.c -o build/init-host-test
 *   build/init-host-test
 */

#include <stdio.h>
#include <string.h>

#include "../user/initlib.h"

static unsigned int checks = 0;
static unsigned int failures = 0;

static void check(int condition, const char *name) {
    checks++;
    if (!condition) {
        failures++;
        printf("  FAIL  %s\n", name);
    }
}

static void expect_order(const struct init_config *config, const char *expected) {
    init_u32 order[INIT_MAX_SERVICES];
    char error[160];
    int result = init_plan_order(config, order, error, (init_u32)sizeof(error));
    check(result == 0, "order plan succeeds");
    if (result != 0) {
        printf("  error: %s\n", error);
        return;
    }
    char text[128];
    text[0] = 0;
    for (init_u32 index = 0; index < config->count; index++) {
        if (index > 0) {
            strcat(text, ",");
        }
        strcat(text, config->services[order[index]].name);
    }
    check(strcmp(text, expected) == 0, "start order matches");
    if (strcmp(text, expected) != 0) {
        printf("  order: got '%s', expected '%s'\n", text, expected);
    }
}

int main(void) {
    static const char sample[] =
        "# services\n"
        "\n"
        "name = base path = service args = 3 restart = always\n"
        "name = db path = service args = alpha,beta after = base # inline\n"
        "name = web path = service restart = on-failure after = db,base\n"
        "name = once path = service restart = never after = web\n";
    struct init_config config;
    char error[160];

    int parsed = init_parse_config(sample, (init_u32)strlen(sample), &config, error,
                                   (init_u32)sizeof(error));
    check(parsed == 0, "sample config parses");
    if (parsed != 0) {
        printf("  error: %s\n", error);
        return 1;
    }
    check(config.count == 4, "service count");
    check(strcmp(config.services[0].name, "base") == 0, "name parsed");
    check(strcmp(config.services[0].path, "service") == 0, "path parsed");
    check(config.services[0].args_count == 1 &&
              strcmp(config.services[0].args[0], "3") == 0,
          "args parsed");
    check(config.services[0].restart == INIT_RESTART_ALWAYS, "restart always");
    check(config.services[1].args_count == 2 &&
              strcmp(config.services[1].args[0], "alpha") == 0 &&
              strcmp(config.services[1].args[1], "beta") == 0,
          "comma args parsed");
    check(config.services[1].after_count == 1 &&
              strcmp(config.services[1].after[0], "base") == 0,
          "after parsed");
    check(config.services[2].restart == INIT_RESTART_ON_FAILURE, "restart on-failure");
    check(config.services[2].after_count == 2 &&
              strcmp(config.services[2].after[1], "base") == 0,
          "multiple after parsed");
    check(config.services[3].restart == INIT_RESTART_NEVER, "restart never");
    check(config.services[3].args_count == 0, "default args empty");

    struct init_config defaults;
    static const char minimal[] = "name=one path=service\n";
    check(init_parse_config(minimal, (init_u32)strlen(minimal), &defaults, error,
                            (init_u32)sizeof(error)) == 0,
          "minimal line parses");
    check(defaults.count == 1 && defaults.services[0].restart == INIT_RESTART_ON_FAILURE,
          "restart defaults to on-failure");

    struct init_config broken;
    static const char unknown[] = "name=one path=service bogus=1\n";
    check(init_parse_config(unknown, (init_u32)strlen(unknown), &broken, error,
                            (init_u32)sizeof(error)) != 0 &&
              strstr(error, "line 1") != NULL && strstr(error, "unknown key") != NULL,
          "unknown key reports line");

    static const char missing_path[] = "name=one\n";
    check(init_parse_config(missing_path, (init_u32)strlen(missing_path), &broken, error,
                            (init_u32)sizeof(error)) != 0 &&
              strstr(error, "missing field 'path'") != NULL,
          "missing path rejected");

    static const char bad_restart[] = "name=one path=service restart=sometimes\n";
    check(init_parse_config(bad_restart, (init_u32)strlen(bad_restart), &broken, error,
                            (init_u32)sizeof(error)) != 0 &&
              strstr(error, "invalid restart policy") != NULL,
          "bad restart policy rejected");

    static const char duplicate[] = "name=one path=service\nname=one path=service\n";
    check(init_parse_config(duplicate, (init_u32)strlen(duplicate), &broken, error,
                            (init_u32)sizeof(error)) != 0 &&
              strstr(error, "duplicate service") != NULL,
          "duplicate service rejected");

    static const char empty[] = "# only a comment\n\n";
    check(init_parse_config(empty, (init_u32)strlen(empty), &broken, error,
                            (init_u32)sizeof(error)) != 0 &&
              strstr(error, "no services defined") != NULL,
          "empty config rejected");

    /* Start order: config order differs from dependency order. */
    static const char ordered[] =
        "name=web path=service after=db\n"
        "name=db path=service after=base\n"
        "name=base path=service\n";
    struct init_config order_config;
    check(init_parse_config(ordered, (init_u32)strlen(ordered), &order_config, error,
                            (init_u32)sizeof(error)) == 0,
          "ordered config parses");
    expect_order(&order_config, "base,db,web");

    /* Ties keep config order. */
    static const char ties[] =
        "name=one path=service\n"
        "name=two path=service\n"
        "name=three path=service after=one\n";
    struct init_config tie_config;
    check(init_parse_config(ties, (init_u32)strlen(ties), &tie_config, error,
                            (init_u32)sizeof(error)) == 0,
          "tie config parses");
    expect_order(&tie_config, "one,two,three");

    /* Cycle detection reports a usable path instead of hanging. */
    static const char cycle[] =
        "name=a path=service after=b\n"
        "name=b path=service after=c\n"
        "name=c path=service after=a\n";
    struct init_config cycle_config;
    check(init_parse_config(cycle, (init_u32)strlen(cycle), &cycle_config, error,
                            (init_u32)sizeof(error)) == 0,
          "cycle config parses");
    init_u32 cycle_order[INIT_MAX_SERVICES];
    int cycle_result = init_plan_order(&cycle_config, cycle_order, error,
                                       (init_u32)sizeof(error));
    check(cycle_result != 0, "cycle rejected");
    check(strstr(error, "dependency cycle: a -> b -> c -> a") != NULL,
          "cycle error names the path");
    if (strstr(error, "dependency cycle") == NULL) {
        printf("  error: %s\n", error);
    }

    static const char self_cycle[] = "name=loop path=service after=loop\n";
    struct init_config self_config;
    check(init_parse_config(self_cycle, (init_u32)strlen(self_cycle), &self_config, error,
                            (init_u32)sizeof(error)) == 0,
          "self cycle config parses");
    int self_result = init_plan_order(&self_config, cycle_order, error,
                                      (init_u32)sizeof(error));
    check(self_result != 0 && strstr(error, "loop -> loop") != NULL, "self cycle rejected");

    static const char unknown_dep[] = "name=web path=service after=ghost\n";
    struct init_config unknown_config;
    check(init_parse_config(unknown_dep, (init_u32)strlen(unknown_dep), &unknown_config, error,
                            (init_u32)sizeof(error)) == 0,
          "unknown dep config parses");
    int unknown_result = init_plan_order(&unknown_config, cycle_order, error,
                                         (init_u32)sizeof(error));
    check(unknown_result != 0 && strstr(error, "unknown service 'ghost'") != NULL,
          "unknown dependency rejected");

    /* Backoff: 100, 200, 400, 800, 1600, then capped. */
    check(init_backoff_ms(1) == 100, "backoff 1 = 100 ms");
    check(init_backoff_ms(2) == 200, "backoff 2 = 200 ms");
    check(init_backoff_ms(3) == 400, "backoff 3 = 400 ms");
    check(init_backoff_ms(4) == 800, "backoff 4 = 800 ms");
    check(init_backoff_ms(5) == 1600, "backoff 5 = 1600 ms");
    check(init_backoff_ms(6) == 1600, "backoff cap at 1600 ms");
    check(init_backoff_ms(100) == 1600, "backoff stays at cap");

    printf("[init-host] %u checks, %u failures: %s\n", checks, failures,
           failures == 0 ? "PASS" : "FAIL");
    return failures == 0 ? 0 : 1;
}
