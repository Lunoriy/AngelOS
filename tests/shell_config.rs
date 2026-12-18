#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/shell/config.rs"] mod config;
#[path = "../kernel/src/shell/prompt.rs"] mod prompt;
#[path = "../kernel/src/shell/repo.rs"] mod repo;
#[path = "../kernel/src/gfx/mod.rs"] mod gfx;
#[path = "../kernel/src/terminal/mod.rs"] mod terminal;
#[path = "../kernel/src/shell/ui.rs"] mod ui;
use config::{Config, Theme, expand_alias, expand_function, expand_vars, parse, split_words, strip_comment};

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
        time: "22:05", exit: None, git: None, env: &[],
    }
}

#[test]
fn system_default_aliases_and_prompt_tokens_are_applied() {
    let source = b"# defaults\n\nversion = 1\ntheme = \"studio\"\nprompt = \"{layout} %n@%d%# \"\nalias ll = \"ls -l\"\n";
    let cfg = parse(&Config::default(), source).unwrap();
    assert_eq!(cfg.theme, Theme::Studio);
    assert_eq!(cfg.aliases.iter().find(|entry| entry.0 == "ll").unwrap().1, "ls -l");
    let prompt = prompt::Prompt { theme: cfg.theme, template: Some(&cfg.prompt), ..sample() };
    assert_eq!(prompt.to_string(), "[DE] luna@~$ ");
    let root = prompt::Prompt { root: true, ..prompt };
    assert_eq!(root.to_string(), "[DE] luna@~# ");
}

#[test]
fn zsh_style_prompt_variables_expand() {
    let cfg = parse(&Config::default(), br#"prompt = "%n@%m:%d %t %# $USER $PWD $HOME $TIME $TAG"
var TAG = "dev""#).unwrap();
    let prompt = prompt::Prompt { template: Some(&cfg.prompt), env: &cfg.env, ..sample() };
    assert_eq!(prompt.to_string(), "luna@angelos:~ 22:05 $ luna ~ ~ 22:05 dev ");
    let dollar = parse(&Config::default(), br#"prompt = "${USER}:$PWD:$TIME "
var X = "1""#).unwrap();
    let prompt = prompt::Prompt { template: Some(&dollar.prompt), root: true, env: &dollar.env, ..sample() };
    assert_eq!(prompt.to_string(), "luna:~:22:05 ");
}

#[test]
fn functions_variables_and_quotes_work() {
    let cfg = parse(&Config::default(), b"version = 1\nfn greet = \"echo hello $1 from $0\"\nvar NAME = \"world\"\n").unwrap();
    assert_eq!(cfg.functions[0].0, "greet");
    assert_eq!(expand_function(&cfg.functions[0].1, "greet", &["ada"]), "echo hello ada from greet");
    assert_eq!(expand_vars("echo $NAME ${NAME} $MISSING \\$NAME", &cfg.env), "echo world world $MISSING $NAME");
    assert_eq!(split_words("write /tmp/x \"a b \\\"c\\\"\\nsecond\"").unwrap(),
        alloc::vec![String::from("write"), String::from("/tmp/x"), String::from("a b \"c\"\\nsecond")]);
    assert_eq!(strip_comment("alias a = \"x # y\" # tail").trim(), "alias a = \"x # y\"");
    assert!(split_words("echo \"open").is_err());
    assert!(parse(&Config::default(), b"fn set = \"echo no\"").is_err());
    assert!(parse(&Config::default(), b"prompt = \"plain text\"").is_err());
    assert!(parse(&Config::default(), b"prompt = \"%n@%d%Q \"").is_err());
}

#[test]
fn malformed_rc_lines_report_errors_without_crashing() {
    let base = Config::default();
    for line in ["broken line", "theme = \"missing\"", "alias = \"x\"",
        "fn bad name = \"echo\"", "prompt = \"%d%z\"", "var 1x = \"a\""] {
        assert!(parse(&base, line.as_bytes()).is_err(), "accepted {line}");
    }
    let ok = parse(&base, b"\n# comment\n  \nalias q = \"echo \\\"quoted # text\\\"\"\n").unwrap();
    assert_eq!(expand_alias(&ok, "q").unwrap(), "echo \"quoted # text\"");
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
