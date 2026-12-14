#!/usr/bin/env bash
# Keystrokes for the headless boot tests, in the same style as the other
# drivers: fixed sleeps, no expectations about how fast the host is.
#
# AngelOS asks who is there before it gives a shell. A fresh image has no root
# password, so the first boot prints the one-time setup screen; a later boot of
# the same image skips it. The value below is a test value, not a shipped
# default, and it matches the password the account tests already use for root.
#
# Source this file from a script that also sources scripts/emulator-env.sh.

# Answer the first-boot screen: "New password" and "Retype new password".
angel_set_root_password() {
    printf 'angelos\r'
    sleep 2
    printf 'angelos\r'
    sleep 2
}

# Answer the login prompt after a boot that already has a root password.
angel_login() {
    printf 'root\r'
    sleep 1
    printf 'angelos\r'
    sleep 2
}

# First boot in one call: set the password, then log in with it.
angel_first_boot() {
    angel_set_root_password
    angel_login
}
