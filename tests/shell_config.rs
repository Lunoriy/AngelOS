#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/shell/config.rs"] mod config;
use config::{Config, Theme, expand_alias, parse, render_prompt};

#[test]
fn system_and_user_layers_compose_without_mutating_base() {
    let default = Config::default();
    let system = parse(&default, b"version = 1\ntheme = \"compact\"\nbanner = false\nalias ll = \"ls -l\"\n").unwrap();
    let user = parse(&system, b"theme = \"diagnostic\"\nprompt = \"{layout} {user}@{host}:{path}{priv} \"\naccent = \"#C0C0C0\"\n").unwrap();
    assert_eq!(default.theme, Theme::Classic);
    assert_eq!(system.theme, Theme::Compact);
    assert_eq!(user.theme, Theme::Diagnostic);
    assert_eq!(user.accent, 192);
    assert!(!user.banner);
    assert_eq!(render_prompt(&user, "DE", "luna", "angelos", "/home/luna", false),
        "DE luna@angelos:/home/luna$ ");
    assert_eq!(expand_alias(&user, "ll /tmp").unwrap(), "ls -l /tmp");
}

#[test]
fn malformed_reload_cannot_change_the_last_valid_config() {
    let live = parse(&Config::default(), b"theme = \"compact\"\n").unwrap();
    for source in [b"theme = \"gold\"".as_slice(), b"accent = \"#AA9900\"",
        b"prompt = \"{user}{priv} \"", b"alias exit = \"reboot\"",
        b"theme = \"classic\"\ntheme = \"compact\"", b"version = 2"] {
        assert!(parse(&live, source).is_err());
        assert_eq!(live.theme, Theme::Compact);
    }
}

#[test]
fn bounded_aliases_and_literals() {
    let config = parse(&Config::default(), b"alias a = \"b\"\nalias b = \"pwd\"\ngreeting = \"Hello \\\"there\\\"\" # comment\n").unwrap();
    assert_eq!(expand_alias(&config, "a").unwrap(), "pwd");
    assert_eq!(config.greeting, "Hello \"there\"");
    assert!(parse(&config, b"alias loop = \"loop\"").unwrap().aliases.len() == 3);
    let looped = parse(&config, b"alias loop = \"loop\"").unwrap();
    assert_eq!(expand_alias(&looped, "loop"), Err("alias expansion too deep"));
    assert!(parse(&config, &alloc::vec![b'x'; 8193]).is_err());
}

#[test]
fn malformed_bytes_never_panic_or_change_the_base() {
    let base = Config::default();
    let mut state = 0x6A09_E667_F3BC_C909u64;
    for length in 0..256 {
        let mut bytes = alloc::vec![0u8; length];
        for byte in &mut bytes {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = state as u8;
        }
        let _ = parse(&base, &bytes);
        assert_eq!(base, Config::default());
    }
}
