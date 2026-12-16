/* Tiny freestanding shared object for the dynamic-loader test. */
int angel_dyn_value = 40;

int angel_dyn_add(int value) {
    return value + angel_dyn_value + 2;
}
