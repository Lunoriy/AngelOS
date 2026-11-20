/*
 * AngelOS native Python-3-subset interpreter.
 *
 * This is deliberately not CPython. There is no libc, POSIX, dynamic loader
 * or VFS in this user space, so the executable contains a small line-oriented
 * Python subset: integers, strings, variables, print, if/else, while and
 * for ... in range(). It has no modules, functions, classes, floats, lists or
 * file I/O. The built-in script is the executable self-test.
 */
#include "runtime.h"

#define PY_MAX_LINES 64
#define PY_LINE_MAX 160
#define PY_MAX_VARS 16
#define PY_NAME_MAX 20
#define PY_TEXT_MAX 96

typedef struct {
    char name[PY_NAME_MAX];
    long number;
    char text[PY_TEXT_MAX];
    int is_string;
} Var;

typedef struct {
    int indent;
    char text[PY_LINE_MAX];
} Line;

typedef struct {
    int is_string;
    long number;
    char text[PY_TEXT_MAX];
} Value;

typedef struct {
    const char *source;
    int position;
    int end;
    int failed;
} Expr;

static Var variables[PY_MAX_VARS];
static int variable_count;
static Line lines[PY_MAX_LINES];
static int line_count;
static int failed;
static char error_text[96];

static const char SCRIPT[] =
    "# AngelOS native Python subset\n"
    "total = 0\n"
    "for i in range(1, 6):\n"
    "    total = total + i\n"
    "    print(\"i =\", i)\n"
    "print(\"sum =\", total)\n"
    "if total == 15:\n"
    "    print(\"arithmetic OK\")\n"
    "else:\n"
    "    print(\"arithmetic FAIL\")\n"
    "n = 0\n"
    "while n < 3:\n"
    "    print(\"while\", n)\n"
    "    n = n + 1\n";

static int text_equal(const char *left, const char *right) {
    while (*left != 0 && *right != 0) {
        if (*left != *right) {
            return 0;
        }
        left++;
        right++;
    }
    return *left == 0 && *right == 0;
}

static int starts_with(const char *text, const char *prefix) {
    while (*prefix != 0) {
        if (*text != *prefix) {
            return 0;
        }
        text++;
        prefix++;
    }
    return 1;
}

static int text_length(const char *text) {
    int length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static void copy_text(char *target, int capacity, const char *source) {
    int index = 0;
    while (source[index] != 0 && index + 1 < capacity) {
        target[index] = source[index];
        index++;
    }
    target[index] = 0;
}

static void set_error(const char *message) {
    if (!failed) {
        copy_text(error_text, (int)sizeof(error_text), message);
        failed = 1;
    }
}

static Var *find_variable(const char *name) {
    for (int index = 0; index < variable_count; index++) {
        if (text_equal(variables[index].name, name)) {
            return &variables[index];
        }
    }
    return 0;
}

static Var *ensure_variable(const char *name) {
    Var *existing = find_variable(name);
    if (existing != 0) {
        return existing;
    }
    if (variable_count >= PY_MAX_VARS) {
        set_error("too many variables");
        return 0;
    }
    Var *variable = &variables[variable_count++];
    copy_text(variable->name, PY_NAME_MAX, name);
    variable->number = 0;
    variable->text[0] = 0;
    variable->is_string = 0;
    return variable;
}

static int value_truth(const Value *value) {
    if (value->is_string) {
        return value->text[0] != 0;
    }
    return value->number != 0;
}

static void print_value(const Value *value) {
    if (value->is_string) {
        puts(value->text);
    } else {
        put_i64((i64)value->number);
    }
}

static void skip_space(Expr *expr) {
    while (expr->position < expr->end) {
        char ch = expr->source[expr->position];
        if (ch == ' ' || ch == '\t') {
            expr->position++;
        } else {
            break;
        }
    }
}

static int accept(Expr *expr, const char *token) {
    skip_space(expr);
    int length = text_length(token);
    if (expr->position + length > expr->end) {
        return 0;
    }
    for (int index = 0; index < length; index++) {
        if (expr->source[expr->position + index] != token[index]) {
            return 0;
        }
    }
    expr->position += length;
    return 1;
}

static Value parse_expression(Expr *expr, Value *value);

static Value parse_primary(Expr *expr) {
    Value value;
    value.is_string = 0;
    value.number = 0;
    value.text[0] = 0;
    skip_space(expr);
    if (expr->position >= expr->end) {
        set_error("expected expression");
        return value;
    }
    char ch = expr->source[expr->position];
    if (ch == '(') {
        expr->position++;
        value = parse_expression(expr, &value);
        if (!accept(expr, ")")) {
            set_error("expected ')'");
        }
        return value;
    }
    if (ch == '"' || ch == '\'') {
        char quote = ch;
        int out = 0;
        expr->position++;
        value.is_string = 1;
        while (expr->position < expr->end) {
            ch = expr->source[expr->position++];
            if (ch == quote) {
                value.text[out] = 0;
                return value;
            }
            if (ch == '\\' && expr->position < expr->end) {
                ch = expr->source[expr->position++];
                if (ch == 'n') {
                    ch = '\n';
                } else if (ch == 't') {
                    ch = '\t';
                }
            }
            if (out + 1 < PY_TEXT_MAX) {
                value.text[out++] = ch;
            }
        }
        set_error("unterminated string");
        return value;
    }
    if (ch >= '0' && ch <= '9') {
        long number = 0;
        while (expr->position < expr->end) {
            ch = expr->source[expr->position];
            if (ch < '0' || ch > '9') {
                break;
            }
            number = number * 10 + (ch - '0');
            expr->position++;
        }
        value.number = number;
        return value;
    }
    if ((ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || ch == '_') {
        char name[PY_NAME_MAX];
        int length = 0;
        while (expr->position < expr->end) {
            ch = expr->source[expr->position];
            if (!((ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') ||
                  (ch >= '0' && ch <= '9') || ch == '_')) {
                break;
            }
            if (length + 1 < PY_NAME_MAX) {
                name[length++] = ch;
            }
            expr->position++;
        }
        name[length] = 0;
        if (text_equal(name, "True")) {
            value.number = 1;
            return value;
        }
        if (text_equal(name, "False")) {
            value.number = 0;
            return value;
        }
        Var *variable = find_variable(name);
        if (variable == 0) {
            set_error("undefined name");
            return value;
        }
        value.is_string = variable->is_string;
        value.number = variable->number;
        copy_text(value.text, PY_TEXT_MAX, variable->text);
        return value;
    }
    set_error("unexpected character");
    return value;
}

static Value parse_unary(Expr *expr) {
    if (accept(expr, "-")) {
        Value value = parse_unary(expr);
        if (value.is_string) {
            set_error("unary '-' on string");
        }
        value.number = -value.number;
        return value;
    }
    if (accept(expr, "not")) {
        Value value = parse_unary(expr);
        value.is_string = 0;
        value.number = !value_truth(&value);
        return value;
    }
    if (accept(expr, "+")) {
        return parse_unary(expr);
    }
    return parse_primary(expr);
}

static Value parse_multiplicative(Expr *expr) {
    Value left = parse_unary(expr);
    for (;;) {
        if (accept(expr, "*")) {
            Value right = parse_unary(expr);
            if (left.is_string || right.is_string) {
                set_error("'*' only supports integers");
                return left;
            }
            left.number *= right.number;
        } else if (accept(expr, "//")) {
            Value right = parse_unary(expr);
            if (left.is_string || right.is_string || right.number == 0) {
                set_error("'//' failed");
                return left;
            }
            left.number /= right.number;
        } else if (accept(expr, "/")) {
            Value right = parse_unary(expr);
            if (left.is_string || right.is_string || right.number == 0) {
                set_error("'/' failed");
                return left;
            }
            left.number /= right.number;
        } else if (accept(expr, "%")) {
            Value right = parse_unary(expr);
            if (left.is_string || right.is_string || right.number == 0) {
                set_error("'%' failed");
                return left;
            }
            left.number %= right.number;
        } else {
            return left;
        }
    }
}

static Value parse_additive(Expr *expr) {
    Value left = parse_multiplicative(expr);
    for (;;) {
        if (accept(expr, "+")) {
            Value right = parse_multiplicative(expr);
            if (left.is_string && right.is_string) {
                int left_len = text_length(left.text);
                int right_len = text_length(right.text);
                if (left_len + right_len + 1 >= PY_TEXT_MAX) {
                    set_error("string too long");
                    return left;
                }
                for (int index = 0; index < right_len; index++) {
                    left.text[left_len + index] = right.text[index];
                }
                left.text[left_len + right_len] = 0;
            } else if (!left.is_string && !right.is_string) {
                left.number += right.number;
            } else {
                set_error("'+' requires two numbers or two strings");
                return left;
            }
        } else if (accept(expr, "-")) {
            Value right = parse_multiplicative(expr);
            if (left.is_string || right.is_string) {
                set_error("'-' only supports integers");
                return left;
            }
            left.number -= right.number;
        } else {
            return left;
        }
    }
}

static int parse_compare(Expr *expr, Value *left, int *operator_code) {
    skip_space(expr);
    int position = expr->position;
    if (accept(expr, "==")) {
        *operator_code = 1;
    } else if (accept(expr, "!=")) {
        *operator_code = 2;
    } else if (accept(expr, "<=")) {
        *operator_code = 3;
    } else if (accept(expr, ">=")) {
        *operator_code = 4;
    } else if (accept(expr, "<")) {
        *operator_code = 5;
    } else if (accept(expr, ">")) {
        *operator_code = 6;
    } else {
        expr->position = position;
        return 0;
    }
    *left = parse_additive(expr);
    return 1;
}

static Value parse_expression(Expr *expr, Value *unused) {
    (void)unused;
    Value left = parse_additive(expr);
    int operator_code = 0;
    Value right;
    if (parse_compare(expr, &right, &operator_code)) {
        int result = 0;
        if (left.is_string || right.is_string) {
            if (operator_code == 1 || operator_code == 2) {
                int same = left.is_string && right.is_string && text_equal(left.text, right.text);
                result = operator_code == 1 ? same : !same;
            } else {
                set_error("ordering comparison on strings is unsupported");
            }
        } else {
            switch (operator_code) {
                case 1: result = left.number == right.number; break;
                case 2: result = left.number != right.number; break;
                case 3: result = left.number <= right.number; break;
                case 4: result = left.number >= right.number; break;
                case 5: result = left.number < right.number; break;
                case 6: result = left.number > right.number; break;
                default: break;
            }
        }
        left.is_string = 0;
        left.number = result;
    }
    if (accept(expr, "and")) {
        Value right_value = parse_expression(expr, &right_value);
        left.is_string = 0;
        left.number = value_truth(&left) && value_truth(&right_value);
    } else if (accept(expr, "or")) {
        Value right_value = parse_expression(expr, &right_value);
        left.is_string = 0;
        left.number = value_truth(&left) || value_truth(&right_value);
    }
    return left;
}

static int evaluate(const char *source, int start, int end, Value *result) {
    Expr expr;
    expr.source = source;
    expr.position = start;
    expr.end = end;
    expr.failed = 0;
    Value value = parse_expression(&expr, result);
    skip_space(&expr);
    if (expr.position != expr.end) {
        set_error("trailing expression text");
    }
    if (expr.failed) {
        failed = 1;
    }
    *result = value;
    return !failed;
}

static void strip_comment(char *line) {
    int quote = 0;
    for (int index = 0; line[index] != 0; index++) {
        if (line[index] == '\\' && quote != 0) {
            index++;
            continue;
        }
        if (line[index] == '"' || line[index] == '\'') {
            if (quote == 0) {
                quote = line[index];
            } else if (quote == line[index]) {
                quote = 0;
            }
        } else if (line[index] == '#' && quote == 0) {
            line[index] = 0;
            return;
        }
    }
}

static int load_script(void) {
    const char *cursor = SCRIPT;
    while (*cursor != 0 && line_count < PY_MAX_LINES) {
        char line[PY_LINE_MAX];
        int length = 0;
        while (cursor[length] != 0 && cursor[length] != '\n' && length + 1 < PY_LINE_MAX) {
            line[length] = cursor[length];
            length++;
        }
        line[length] = 0;
        while (length > 0 && (line[length - 1] == '\r' || line[length - 1] == ' ')) {
            line[--length] = 0;
        }
        strip_comment(line);
        int indent = 0;
        while (line[indent] == ' ') {
            indent++;
        }
        if (line[indent] == '\t') {
            set_error("tabs are not supported for indentation");
            return 0;
        }
        if (line[indent] != 0) {
            int out = 0;
            while (line[indent + out] != 0 && out + 1 < PY_LINE_MAX) {
                lines[line_count].text[out] = line[indent + out];
                out++;
            }
            lines[line_count].text[out] = 0;
            lines[line_count].indent = indent;
            line_count++;
        }
        cursor += length;
        if (*cursor == '\n') {
            cursor++;
        } else {
            while (*cursor != 0 && *cursor != '\n') {
                cursor++;
            }
            if (*cursor == '\n') {
                cursor++;
            }
        }
    }
    return 1;
}

static int find_block_end(int start) {
    int base = lines[start].indent;
    int index = start + 1;
    while (index < line_count && lines[index].indent > base) {
        index++;
    }
    return index;
}

static int condition_range(const Line *line, int prefix, int *start, int *end) {
    int length = text_length(line->text);
    if (length <= prefix || line->text[length - 1] != ':') {
        return 0;
    }
    *start = prefix;
    *end = length - 1;
    return 1;
}

static void execute_range(int start, int end);

static int execute_print(const char *text) {
    const char *open = text;
    while (*open != 0 && *open != '(') {
        open++;
    }
    if (*open != '(') {
        set_error("print requires '('");
        return 0;
    }
    Expr expr;
    expr.source = text;
    expr.position = (int)(open - text) + 1;
    expr.end = text_length(text);
    expr.failed = 0;
    int printed = 0;
    for (;;) {
        skip_space(&expr);
        if (expr.position < expr.end && text[expr.position] == ')') {
            expr.position++;
            break;
        }
        Value value = parse_expression(&expr, &value);
        if (printed) {
            puts(" ");
        }
        print_value(&value);
        printed = 1;
        skip_space(&expr);
        if (expr.position < expr.end && text[expr.position] == ',') {
            expr.position++;
            continue;
        }
        if (expr.position < expr.end && text[expr.position] == ')') {
            expr.position++;
            break;
        }
        set_error("print expects ',' or ')'");
        return 0;
    }
    puts("\n");
    skip_space(&expr);
    if (expr.position != expr.end) {
        set_error("trailing print text");
    }
    return !failed;
}

static int execute_for(const Line *line) {
    const char *text = line->text;
    int position = 4;
    while (text[position] == ' ') {
        position++;
    }
    char name[PY_NAME_MAX];
    int name_len = 0;
    while (text[position] != 0 && text[position] != ' ' && text[position] != ':' &&
           name_len + 1 < PY_NAME_MAX) {
        name[name_len++] = text[position++];
    }
    name[name_len] = 0;
    while (text[position] == ' ') {
        position++;
    }
    if (!starts_with(text + position, "in")) {
        set_error("for requires 'in'");
        return 0;
    }
    position += 2;
    while (text[position] == ' ') {
        position++;
    }
    if (!starts_with(text + position, "range(")) {
        set_error("only 'for ... in range(...)' is supported");
        return 0;
    }
    position += 6;
    Expr expr;
    expr.source = text;
    expr.position = position;
    expr.end = text_length(text);
    expr.failed = 0;
    Value first = parse_expression(&expr, &first);
    Value second;
    second.is_string = 0;
    second.number = 0;
    int has_second = 0;
    skip_space(&expr);
    if (expr.position < expr.end && text[expr.position] == ',') {
        expr.position++;
        second = parse_expression(&expr, &second);
        has_second = 1;
    }
    skip_space(&expr);
    if (expr.position >= expr.end || text[expr.position] != ')') {
        set_error("range requires ')'");
        return 0;
    }
    expr.position++;
    if (first.is_string || (has_second && second.is_string)) {
        set_error("range requires integers");
        return 0;
    }
    long from = has_second ? first.number : 0;
    long to = has_second ? second.number : first.number;
    Var *variable = ensure_variable(name);
    if (variable == 0) {
        return 0;
    }
    int body_start = 0;
    int body_end = 0;
    int indent = line->indent;
    int index = -1;
    for (int scan = 0; scan < line_count; scan++) {
        if (&lines[scan] == line) {
            index = scan;
            break;
        }
    }
    if (index < 0) {
        set_error("internal line lookup failed");
        return 0;
    }
    body_start = index + 1;
    body_end = find_block_end(index);
    if (to - from > 100000) {
        set_error("range is too large");
        return 0;
    }
    (void)indent;
    for (long value = from; value < to; value++) {
        variable->is_string = 0;
        variable->number = value;
        execute_range(body_start, body_end);
        if (failed) {
            return 0;
        }
    }
    return 1;
}

static void execute_range(int start, int end) {
    int pc = start;
    while (pc < end && !failed) {
        Line *line = &lines[pc];
        const char *text = line->text;
        if (starts_with(text, "if ")) {
            int expr_start = 0;
            int expr_end = 0;
            if (!condition_range(line, 3, &expr_start, &expr_end)) {
                set_error("if requires ':'");
                return;
            }
            Value condition;
            evaluate(text, expr_start, expr_end, &condition);
            int body_end = find_block_end(pc);
            int else_index = -1;
            // find_block_end stops at the same-indent else; skip that block
            // as part of this if statement.
            if (body_end < line_count &&
                lines[body_end].indent == line->indent &&
                text_equal(lines[body_end].text, "else:")) {
                else_index = body_end;
                body_end = find_block_end(else_index);
            }
            if (value_truth(&condition)) {
                execute_range(pc + 1, else_index >= 0 ? else_index : body_end);
            } else if (else_index >= 0) {
                execute_range(else_index + 1, body_end);
            }
            pc = body_end;
        } else if (starts_with(text, "while ")) {
            int expr_start = 0;
            int expr_end = 0;
            if (!condition_range(line, 6, &expr_start, &expr_end)) {
                set_error("while requires ':'");
                return;
            }
            int body_end = find_block_end(pc);
            int iterations = 0;
            for (;;) {
                Value condition;
                evaluate(text, expr_start, expr_end, &condition);
                if (!value_truth(&condition) || failed) {
                    break;
                }
                execute_range(pc + 1, body_end);
                if (++iterations > 10000) {
                    set_error("while loop limit reached");
                    break;
                }
            }
            pc = body_end;
        } else if (starts_with(text, "for ")) {
            if (!execute_for(line)) {
                return;
            }
            pc = find_block_end(pc);
        } else if (starts_with(text, "print")) {
            execute_print(text);
            pc++;
        } else if (text_equal(text, "pass")) {
            pc++;
        } else if (text_equal(text, "else:")) {
            set_error("unexpected else");
            return;
        } else {
            int equal = -1;
            int depth = 0;
            int quote = 0;
            for (int index = 0; text[index] != 0; index++) {
                char ch = text[index];
                if (quote != 0) {
                    if (ch == '\\') {
                        index++;
                    } else if (ch == quote) {
                        quote = 0;
                    }
                    continue;
                }
                if (ch == '"' || ch == '\'') {
                    quote = ch;
                } else if (ch == '(') {
                    depth++;
                } else if (ch == ')') {
                    depth--;
                } else if (ch == '=' && depth == 0) {
                    char before = index > 0 ? text[index - 1] : 0;
                    char after = text[index + 1];
                    if (after != '=' && before != '=' && before != '!' && before != '<' && before != '>') {
                        equal = index;
                        break;
                    }
                }
            }
            if (equal <= 0) {
                set_error("unsupported statement");
                return;
            }
            char name[PY_NAME_MAX];
            int name_len = 0;
            while (text[name_len] == ' ') {
                name_len++;
            }
            int start_name = name_len;
            while (text[name_len] != 0 && text[name_len] != ' ' && text[name_len] != '=' &&
                   name_len - start_name + 1 < PY_NAME_MAX) {
                name[name_len - start_name] = text[name_len];
                name_len++;
            }
            name[name_len - start_name] = 0;
            Value value;
            evaluate(text, equal + 1, text_length(text), &value);
            Var *variable = ensure_variable(name);
            if (variable != 0) {
                variable->is_string = value.is_string;
                variable->number = value.number;
                copy_text(variable->text, PY_TEXT_MAX, value.text);
            }
            pc++;
        }
    }
}

int main(void) {
    puts("python-subset: native Python 3 subset (not CPython)\n");
    if (!load_script()) {
        puts("python-subset: syntax error: ");
        puts(error_text);
        puts("\n");
        return 1;
    }
    execute_range(0, line_count);
    if (failed) {
        puts("python-subset: error: ");
        puts(error_text);
        puts("\n");
        return 1;
    }
    Var *total = find_variable("total");
    if (total == 0 || total->is_string || total->number != 15) {
        puts("python-subset: self-test FAIL\n");
        return 1;
    }
    puts("python-subset: self-test PASS\n");
    return 0;
}
