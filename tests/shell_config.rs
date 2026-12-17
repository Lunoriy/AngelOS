#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/shell/config.rs"] mod config;
#[path = "../kernel/src/shell/prompt.rs"] mod prompt;
#[path = "../kernel/src/shell/repo.rs"] mod repo;
#[path = "../kernel/src/gfx/mod.rs"] mod gfx;
#[path = "../kernel/src/terminal/mod.rs"] mod terminal;
#[path = "../kernel/src/shell/ui.rs"] mod ui;
use config::{Config, Theme, expand_alias, parse};

#[test]
fn system_and_user_layers_compose_without_mutating_base() {
    let default = Config::default();
    let system = parse(&default, b"version = 1\ntheme = \"compact\"\nbanner = false\nalias ll = \"ls -l\"\n").unwrap();
    let user = parse(&system, b"theme = \"diagnostic\"\nprompt = \"{layout} {user}@{host}:{path}{priv} \"\naccent = \"#C0C0C0\"\n").unwrap();
    assert_eq!(default.theme, Theme::Studio);
    assert_eq!(system.theme, Theme::Compact);
    assert_eq!(user.theme, Theme::Diagnostic);
    assert_eq!(user.accent, 192);
    assert!(!user.banner);
    let prompt = prompt::Prompt { template: Some(&user.prompt), theme: user.theme, ..sample() };
    assert_eq!(prompt.to_string(), "[DE] luna@angelos:~$ ");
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
    assert!(parse(&config, b"alias loop = \"loop\"").unwrap().aliases.len() == 4);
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

fn sample() -> prompt::Prompt<'static> {
    prompt::Prompt {
        theme: Theme::Studio, template: None, layout: "DE", user: "luna",
        path: "/home/luna", home: "/home/luna", root: false, columns: 158,
        time: "22:05", exit: None, git: None,
    }
}

#[test]
fn studio_prompt_keeps_git_and_exit_above_the_input() {
    let prompt = prompt::Prompt {
        git: Some(("feature/rework", Some(true))), exit: Some(23), root: true, ..sample()
    };
    let mut metadata = alloc::string::String::new();
    prompt.metadata(&mut metadata).unwrap();
    assert_eq!(metadata, "git:feature/rework *  [!23]\n");
    assert_eq!(prompt.to_string(), "[DE] luna@angelos:~# ");
    metadata.clear();
    sample().metadata(&mut metadata).unwrap();
    assert_eq!(metadata, "[?]\n");
}

#[test]
fn prompt_reserves_input_space_and_shortens_at_component_boundaries() {
    let path = "/home/luna/very-long-directory-name-with-many-letters/projects/kernel/src";
    let prompt = prompt::Prompt { path, columns: 58, ..sample() };
    let rendered = prompt.to_string();
    assert_eq!(rendered, "[DE] luna@angelos:.../projects/kernel/src$ ");
    assert!(rendered.len() <= 58 - 14);
    let lookalike = prompt::Prompt { path: "/home/lunaris", ..sample() };
    assert_eq!(lookalike.to_string(), "[DE] luna@angelos:/home/lunaris$ ");
    let controls = prompt::Prompt { path: "/tmp/a\x1b[2Jé", ..sample() };
    assert_eq!(controls.to_string(), "[DE] luna@angelos:/tmp/a?[2J?$ ");
}

#[test]
fn templates_have_real_values_and_fall_back_if_the_line_would_wrap() {
    let cfg = parse(&Config::default(), br#"prompt = "{{{layout}}} {time} ({exit}) {path} {priv}"
theme = "diagnostic""#).unwrap();
    let prompt = prompt::Prompt { theme: cfg.theme, template: Some(&cfg.prompt), exit: Some(7), ..sample() };
    assert_eq!(prompt.to_string(), "{[DE]} 22:05 (7) ~ $ ");
    let narrow = prompt::Prompt { columns: 24, ..prompt };
    let rendered = narrow.to_string();
    assert!(rendered.len() <= 18 && rendered.starts_with("[DE]") && rendered.ends_with("$ "));
    let themed = parse(&cfg, b"theme = \"compact\"").unwrap();
    assert!(!themed.custom_prompt);
}

#[test]
fn rejects_unreadable_accents_and_reserved_aliases() {
    for input in [r##"accent = "#101010""##, r##"accent = "#éAAAA""##,
        r#"alias source = "echo""#, r#"alias admin = "sudo help""#] {
        assert!(parse(&Config::default(), input.as_bytes()).is_err());
    }
    let cfg = Config::default();
    assert!(matches!(expand_alias(&cfg, "  echo ok"), Ok(alloc::borrow::Cow::Borrowed("echo ok"))));
}

#[test]
fn git_head_supports_branches_and_detached_commits_without_a_walk() {
    assert_eq!(repo::parse_head(b"ref: refs/heads/topic/rework\n").unwrap().label(), "topic/rework");
    assert_eq!(repo::parse_head(b"0123456789012345678901234567890123456789\n").unwrap().label(), "0123456");
    assert!(repo::parse_head(b"ref: refs/heads/\x1b[2J\n").is_none());
    assert!(repo::parse_head(b"ref: invalid\n").is_none());
}
