//! Command line lexing and parsing: words, redirections and pipes.
//!
//! There is no quoting and no globbing. An operator may touch its neighbours
//! (`cat</tmp/in`, `echo hi>>/tmp/out`), so the lexer splits a token at the
//! first `|`, `<`, `>` or `2>` it finds.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{ParseError, Pipeline, Stage};

/// Longest pipeline the parser accepts.
pub const MAX_STAGES: usize = 4;

/// Split a line into words, with `|`, `<`, `>`, `>>` and `2>` as their own
/// tokens.
fn lex(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in line.split_whitespace() {
        let bytes = raw.as_bytes();
        let mut word = String::new();
        let mut index = 0usize;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte == b'|' {
                if !word.is_empty() {
                    tokens.push(core::mem::take(&mut word));
                }
                tokens.push("|".to_string());
                index += 1;
                continue;
            }
            if byte == b'2' && bytes.get(index + 1) == Some(&b'>') && word.is_empty() {
                tokens.push("2>".to_string());
                index += 2;
                continue;
            }
            if byte == b'>' {
                if !word.is_empty() {
                    tokens.push(core::mem::take(&mut word));
                }
                if bytes.get(index + 1) == Some(&b'>') {
                    tokens.push(">>".to_string());
                    index += 2;
                } else {
                    tokens.push(">".to_string());
                    index += 1;
                }
                continue;
            }
            if byte == b'<' {
                if !word.is_empty() {
                    tokens.push(core::mem::take(&mut word));
                }
                tokens.push("<".to_string());
                index += 1;
                continue;
            }
            word.push(byte as char);
            index += 1;
        }
        if !word.is_empty() {
            tokens.push(word);
        }
    }
    tokens
}

/// True when the line contains an operator the engine must handle.
pub fn has_operators(line: &str) -> bool {
    lex(line)
        .iter()
        .any(|token| matches!(token.as_str(), "|" | ">" | ">>" | "<" | "2>"))
}

fn apply_redirect(stage: &mut Stage, op: &str, target: &str) -> Result<(), ParseError> {
    match op {
        "<" => {
            if stage.stdin.is_some() {
                return Err(ParseError::DuplicateRedirect);
            }
            stage.stdin = Some(target.to_string());
        }
        ">" | ">>" => {
            if stage.stdout.is_some() {
                return Err(ParseError::DuplicateRedirect);
            }
            stage.stdout = Some((target.to_string(), op == ">>"));
        }
        "2>" => {
            if stage.stderr.is_some() {
                return Err(ParseError::DuplicateRedirect);
            }
            stage.stderr = Some(target.to_string());
        }
        _ => return Err(ParseError::MissingTarget),
    }
    Ok(())
}

/// Split a command line into stages and their redirections.
pub fn parse(line: &str) -> Result<Pipeline, ParseError> {
    if line.trim().is_empty() {
        return Err(ParseError::Empty);
    }
    let mut stages: Vec<Stage> = Vec::new();
    let mut stage = Stage::default();
    let words = lex(line);
    let mut tokens = words.iter();
    while let Some(token) = tokens.next() {
        if token == "|" {
            if stage.words.is_empty() {
                return Err(ParseError::MissingCommand);
            }
            stages.push(stage);
            if stages.len() >= MAX_STAGES {
                return Err(ParseError::TooManyStages);
            }
            stage = Stage::default();
            continue;
        }
        if matches!(token.as_str(), ">" | ">>" | "<" | "2>") {
            let target = tokens.next().ok_or(ParseError::MissingTarget)?;
            apply_redirect(&mut stage, token, target)?;
            continue;
        }
        stage.words.push(token.clone());
    }
    if stage.words.is_empty() {
        return Err(ParseError::MissingCommand);
    }
    stages.push(stage);
    Ok(Pipeline { stages })
}
