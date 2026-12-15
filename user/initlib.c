#include "initlib.h"

static init_u32 text_length(const char *text) {
    init_u32 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static int same_text(const char *a, const char *b) {
    init_u32 index = 0;
    while (a[index] != 0 && b[index] != 0) {
        if (a[index] != b[index]) {
            return 0;
        }
        index++;
    }
    return a[index] == 0 && b[index] == 0;
}

static int token_same(const char *start, init_u32 length, const char *text) {
    init_u32 index = 0;
    while (index < length && text[index] != 0) {
        if (start[index] != text[index]) {
            return 0;
        }
        index++;
    }
    return index == length && text[index] == 0;
}

static int is_space(char ch) {
    return ch == ' ' || ch == '\t' || ch == '\r';
}

static int is_name_char(char ch) {
    return (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
           (ch >= '0' && ch <= '9') || ch == '_' || ch == '-' || ch == '.';
}

static void error_reset(char *error, init_u32 size) {
    if (error != 0 && size > 0) {
        error[0] = 0;
    }
}

static void error_add(char *error, init_u32 size, init_u32 *used, const char *text) {
    if (error == 0 || size == 0) {
        return;
    }
    while (*text != 0 && *used + 1 < size) {
        error[*used] = *text;
        (*used)++;
        text++;
    }
    error[*used] = 0;
}

static void error_add_u32(char *error, init_u32 size, init_u32 *used, init_u32 value) {
    char digits[16];
    init_u32 count = 0;
    if (value == 0) {
        digits[count++] = '0';
    } else {
        while (value != 0) {
            digits[count++] = (char)('0' + (value % 10));
            value /= 10;
        }
    }
    while (count > 0) {
        count--;
        char one[2];
        one[0] = digits[count];
        one[1] = 0;
        error_add(error, size, used, one);
    }
}

static void error_line(char *error, init_u32 size, init_u32 line, const char *text) {
    error_reset(error, size);
    init_u32 used = 0;
    error_add(error, size, &used, "line ");
    error_add_u32(error, size, &used, line);
    error_add(error, size, &used, ": ");
    error_add(error, size, &used, text);
}

static void error_token(char *error, init_u32 size, init_u32 line, const char *prefix,
                        const char *token, init_u32 token_length, const char *suffix) {
    char saved[INIT_MAX_LINE];
    init_u32 count = token_length;
    if (count >= INIT_MAX_LINE) {
        count = INIT_MAX_LINE - 1;
    }
    for (init_u32 index = 0; index < count; index++) {
        saved[index] = token[index];
    }
    saved[count] = 0;
    error_line(error, size, line, prefix);
    init_u32 used = text_length(error);
    error_add(error, size, &used, saved);
    error_add(error, size, &used, suffix);
}

static int valid_name(const char *name) {
    init_u32 length = 0;
    while (name[length] != 0) {
        if (!is_name_char(name[length]) || length + 1 >= INIT_NAME_LEN) {
            return 0;
        }
        length++;
    }
    return length > 0;
}

static int valid_path(const char *path) {
    init_u32 length = 0;
    while (path[length] != 0) {
        char ch = path[length];
        if (ch < 33 || ch > 126 || length + 1 >= INIT_PATH_LEN) {
            return 0;
        }
        length++;
    }
    return length > 0;
}

static void copy_text(char *destination, const char *source) {
    init_u32 index = 0;
    while (source[index] != 0) {
        destination[index] = source[index];
        index++;
    }
    destination[index] = 0;
}

static void clear_service(struct init_service *service) {
    service->name[0] = 0;
    service->path[0] = 0;
    service->args_count = 0;
    service->restart = INIT_RESTART_ON_FAILURE;
    service->after_count = 0;
}

static int parse_args(struct init_service *service, const char *value, char *error,
                      init_u32 error_size, init_u32 line) {
    service->args_count = 0;
    if (value[0] == 0) {
        return 0;
    }
    init_u32 position = 0;
    for (;;) {
        init_u32 start = position;
        while (value[position] != 0 && value[position] != ',') {
            position++;
        }
        init_u32 length = position - start;
        if (length == 0) {
            error_line(error, error_size, line, "empty argument");
            return -1;
        }
        if (length >= INIT_ARG_LEN) {
            error_line(error, error_size, line, "argument too long");
            return -1;
        }
        if (service->args_count >= INIT_MAX_ARGS) {
            error_line(error, error_size, line, "too many arguments");
            return -1;
        }
        for (init_u32 index = 0; index < length; index++) {
            service->args[service->args_count][index] = value[start + index];
        }
        service->args[service->args_count][length] = 0;
        service->args_count++;
        if (value[position] == 0) {
            return 0;
        }
        position++;
        if (value[position] == 0) {
            error_line(error, error_size, line, "empty argument");
            return -1;
        }
    }
}

static int parse_after(struct init_service *service, const char *value, char *error,
                       init_u32 error_size, init_u32 line) {
    service->after_count = 0;
    if (value[0] == 0) {
        return 0;
    }
    init_u32 position = 0;
    for (;;) {
        init_u32 start = position;
        while (value[position] != 0 && value[position] != ',') {
            position++;
        }
        init_u32 length = position - start;
        if (length == 0) {
            error_line(error, error_size, line, "empty dependency");
            return -1;
        }
        if (length >= INIT_NAME_LEN) {
            error_line(error, error_size, line, "dependency name too long");
            return -1;
        }
        if (service->after_count >= INIT_MAX_AFTER) {
            error_line(error, error_size, line, "too many dependencies");
            return -1;
        }
        for (init_u32 index = 0; index < length; index++) {
            char ch = value[start + index];
            if (!is_name_char(ch)) {
                error_line(error, error_size, line, "invalid dependency name");
                return -1;
            }
            service->after[service->after_count][index] = ch;
        }
        service->after[service->after_count][length] = 0;
        service->after_count++;
        if (value[position] == 0) {
            return 0;
        }
        position++;
        if (value[position] == 0) {
            error_line(error, error_size, line, "empty dependency");
            return -1;
        }
    }
}

static int find_service(const struct init_config *config, const char *name) {
    for (init_u32 index = 0; index < config->count; index++) {
        if (same_text(config->services[index].name, name)) {
            return (int)index;
        }
    }
    return -1;
}

int init_parse_config(const char *text, init_u32 length, struct init_config *out,
                      char *error, init_u32 error_size) {
    if (text == 0 || out == 0) {
        error_reset(error, error_size);
        init_u32 used = 0;
        error_add(error, error_size, &used, "invalid parser arguments");
        return -1;
    }
    out->count = 0;
    init_u32 position = 0;
    init_u32 line_number = 0;
    while (position < length) {
        init_u32 start = position;
        while (position < length && text[position] != '\n') {
            position++;
        }
        init_u32 end = position;
        if (position < length) {
            position++;
        }
        line_number++;

        for (init_u32 index = start; index < end; index++) {
            if (text[index] == '#') {
                end = index;
                break;
            }
        }
        while (start < end && is_space(text[start])) {
            start++;
        }
        while (end > start && is_space(text[end - 1])) {
            end--;
        }
        if (start == end) {
            continue;
        }
        if (end - start >= INIT_MAX_LINE) {
            error_line(error, error_size, line_number, "line too long");
            return -1;
        }

        char line[INIT_MAX_LINE];
        for (init_u32 index = start; index < end; index++) {
            line[index - start] = text[index];
        }
        line[end - start] = 0;

        struct init_service service;
        clear_service(&service);
        init_u32 seen_name = 0;
        init_u32 seen_path = 0;
        init_u32 seen_args = 0;
        init_u32 seen_restart = 0;
        init_u32 seen_after = 0;

        char *cursor = line;
        while (*cursor != 0) {
            while (is_space(*cursor)) {
                cursor++;
            }
            if (*cursor == 0) {
                break;
            }
            char *key = cursor;
            while (*cursor != 0 && *cursor != '=' && !is_space(*cursor)) {
                cursor++;
            }
            init_u32 key_length = (init_u32)(cursor - key);
            if (key_length == 0) {
                error_line(error, error_size, line_number, "expected key=value");
                return -1;
            }
            while (is_space(*cursor)) {
                cursor++;
            }
            if (*cursor != '=') {
                error_line(error, error_size, line_number, "expected key=value");
                return -1;
            }
            cursor++;
            while (is_space(*cursor)) {
                cursor++;
            }
            char *value = cursor;
            while (*cursor != 0 && !is_space(*cursor)) {
                cursor++;
            }
            init_u32 value_length = (init_u32)(cursor - value);
            if (value_length >= INIT_MAX_LINE) {
                error_line(error, error_size, line_number, "value too long");
                return -1;
            }
            char value_buffer[INIT_MAX_LINE];
            for (init_u32 index = 0; index < value_length; index++) {
                value_buffer[index] = value[index];
            }
            value_buffer[value_length] = 0;

            if (token_same(key, key_length, "name")) {
                if (seen_name) {
                    error_line(error, error_size, line_number, "duplicate key 'name'");
                    return -1;
                }
                seen_name = 1;
                if (!valid_name(value_buffer)) {
                    error_line(error, error_size, line_number, "invalid service name");
                    return -1;
                }
                copy_text(service.name, value_buffer);
            } else if (token_same(key, key_length, "path")) {
                if (seen_path) {
                    error_line(error, error_size, line_number, "duplicate key 'path'");
                    return -1;
                }
                seen_path = 1;
                if (!valid_path(value_buffer)) {
                    error_line(error, error_size, line_number, "invalid path");
                    return -1;
                }
                copy_text(service.path, value_buffer);
            } else if (token_same(key, key_length, "args")) {
                if (seen_args) {
                    error_line(error, error_size, line_number, "duplicate key 'args'");
                    return -1;
                }
                seen_args = 1;
                if (parse_args(&service, value_buffer, error, error_size, line_number) != 0) {
                    return -1;
                }
            } else if (token_same(key, key_length, "restart")) {
                if (seen_restart) {
                    error_line(error, error_size, line_number, "duplicate key 'restart'");
                    return -1;
                }
                seen_restart = 1;
                if (same_text(value_buffer, "always")) {
                    service.restart = INIT_RESTART_ALWAYS;
                } else if (same_text(value_buffer, "on-failure")) {
                    service.restart = INIT_RESTART_ON_FAILURE;
                } else if (same_text(value_buffer, "never")) {
                    service.restart = INIT_RESTART_NEVER;
                } else {
                    error_line(error, error_size, line_number, "invalid restart policy");
                    return -1;
                }
            } else if (token_same(key, key_length, "after")) {
                if (seen_after) {
                    error_line(error, error_size, line_number, "duplicate key 'after'");
                    return -1;
                }
                seen_after = 1;
                if (parse_after(&service, value_buffer, error, error_size, line_number) != 0) {
                    return -1;
                }
            } else {
                error_token(error, error_size, line_number, "unknown key '", key, key_length,
                            "'");
                return -1;
            }
        }

        if (!seen_name) {
            error_line(error, error_size, line_number, "missing field 'name'");
            return -1;
        }
        if (!seen_path) {
            error_line(error, error_size, line_number, "missing field 'path'");
            return -1;
        }
        if (out->count >= INIT_MAX_SERVICES) {
            error_line(error, error_size, line_number, "too many services");
            return -1;
        }
        if (find_service(out, service.name) >= 0) {
            error_token(error, error_size, line_number, "duplicate service '", service.name,
                        text_length(service.name), "'");
            return -1;
        }
        out->services[out->count] = service;
        out->count++;
    }
    if (out->count == 0) {
        error_reset(error, error_size);
        init_u32 used = 0;
        error_add(error, error_size, &used, "no services defined");
        return -1;
    }
    return 0;
}

int init_plan_order(const struct init_config *config, init_u32 *order,
                    char *error, init_u32 error_size) {
    if (config == 0 || order == 0) {
        error_reset(error, error_size);
        init_u32 used = 0;
        error_add(error, error_size, &used, "invalid order arguments");
        return -1;
    }
    if (config->count == 0 || config->count > INIT_MAX_SERVICES) {
        error_reset(error, error_size);
        init_u32 used = 0;
        error_add(error, error_size, &used, "invalid service count");
        return -1;
    }
    for (init_u32 index = 0; index < config->count; index++) {
        const struct init_service *service = &config->services[index];
        for (init_u32 dep = 0; dep < service->after_count; dep++) {
            if (find_service(config, service->after[dep]) < 0) {
                error_reset(error, error_size);
                init_u32 used = 0;
                error_add(error, error_size, &used, "'");
                error_add(error, error_size, &used, service->name);
                error_add(error, error_size, &used, "' after unknown service '");
                error_add(error, error_size, &used, service->after[dep]);
                error_add(error, error_size, &used, "'");
                return -1;
            }
        }
    }

    init_u32 placed[INIT_MAX_SERVICES];
    for (init_u32 index = 0; index < INIT_MAX_SERVICES; index++) {
        placed[index] = 0;
    }
    init_u32 count = 0;
    while (count < config->count) {
        int pick = -1;
        for (init_u32 index = 0; index < config->count; index++) {
            if (placed[index]) {
                continue;
            }
            int ready = 1;
            const struct init_service *service = &config->services[index];
            for (init_u32 dep = 0; dep < service->after_count; dep++) {
                int dep_index = find_service(config, service->after[dep]);
                if (!placed[dep_index]) {
                    ready = 0;
                    break;
                }
            }
            if (ready) {
                pick = (int)index;
                break;
            }
        }
        if (pick < 0) {
            init_u32 path[INIT_MAX_SERVICES];
            init_u32 path_length = 0;
            init_u32 current = 0;
            while (current < config->count && placed[current]) {
                current++;
            }
            for (;;) {
                init_u32 seen = path_length;
                for (init_u32 index = 0; index < path_length; index++) {
                    if (path[index] == current) {
                        seen = index;
                        break;
                    }
                }
                if (seen < path_length && path_length > 0) {
                    error_reset(error, error_size);
                    init_u32 used = 0;
                    error_add(error, error_size, &used, "dependency cycle: ");
                    for (init_u32 index = seen; index < path_length; index++) {
                        error_add(error, error_size, &used,
                                  config->services[path[index]].name);
                        error_add(error, error_size, &used, " -> ");
                    }
                    error_add(error, error_size, &used, config->services[current].name);
                    return -1;
                }
                if (path_length >= INIT_MAX_SERVICES) {
                    break;
                }
                path[path_length++] = current;
                init_u32 next = config->count;
                const struct init_service *service = &config->services[current];
                for (init_u32 dep = 0; dep < service->after_count; dep++) {
                    int dep_index = find_service(config, service->after[dep]);
                    if (dep_index >= 0 && !placed[dep_index]) {
                        next = (init_u32)dep_index;
                        break;
                    }
                }
                if (next == config->count) {
                    break;
                }
                current = next;
            }
            error_reset(error, error_size);
            init_u32 used = 0;
            error_add(error, error_size, &used, "dependency order unresolved");
            return -1;
        }
        placed[pick] = 1;
        order[count] = (init_u32)pick;
        count++;
    }
    return 0;
}

init_u32 init_backoff_ms(init_u32 attempt) {
    init_u32 delay = INIT_BACKOFF_BASE_MS;
    init_u32 step = 1;
    while (step < attempt && delay < INIT_BACKOFF_CAP_MS) {
        if (delay > INIT_BACKOFF_CAP_MS / 2) {
            delay = INIT_BACKOFF_CAP_MS;
        } else {
            delay *= 2;
        }
        step++;
    }
    return delay;
}
