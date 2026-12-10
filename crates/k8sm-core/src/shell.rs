//! POSIX-shell compatible quoting and splitting.
//!
//! The app never runs commands through a shell. These helpers only turn an
//! argv into text a user can paste into a terminal, and turn edited text back
//! into an argv. Anything that would behave differently in a real shell
//! (pipes, redirects, substitutions, variables, `~`) is rejected instead of
//! being silently passed through as a literal.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SplitError {
    #[error("명령이 비어 있습니다")]
    Empty,
    #[error("따옴표가 닫히지 않았습니다")]
    Unterminated,
    #[error("이 앱은 셸을 거치지 않고 실행합니다. `{0}` 같은 셸 기능(파이프, 리다이렉트, 변수, 치환)은 터미널에서 실행하세요.")]
    ShellFeature(String),
}

fn is_safe_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-./=:,@%+".contains(c)
}

/// Quote one argument so a POSIX shell reads it back unchanged.
pub fn quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(is_safe_char) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Join an argv into a single line a user can paste into a terminal.
pub fn join<S: AsRef<str>>(argv: &[S]) -> String {
    argv.iter()
        .map(|a| quote(a.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a command line the way a POSIX shell would, rejecting shell features.
pub fn split(input: &str) -> Result<Vec<String>, SplitError> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    // Whether the current word started with an unquoted `~`.
    let mut word_start_unquoted_tilde = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                if in_word {
                    if word_start_unquoted_tilde {
                        return Err(SplitError::ShellFeature("~".into()));
                    }
                    args.push(std::mem::take(&mut cur));
                    in_word = false;
                    word_start_unquoted_tilde = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return Err(SplitError::Unterminated),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\')) => cur.push(ch),
                            Some(ch @ ('$' | '`')) => {
                                return Err(SplitError::ShellFeature(format!("\\{ch}")))
                            }
                            Some(ch) => {
                                cur.push('\\');
                                cur.push(ch);
                            }
                            None => return Err(SplitError::Unterminated),
                        },
                        Some('$') => return Err(SplitError::ShellFeature("$".into())),
                        Some('`') => return Err(SplitError::ShellFeature("`".into())),
                        Some(ch) => cur.push(ch),
                        None => return Err(SplitError::Unterminated),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some('\n') => {}
                    Some(ch) => cur.push(ch),
                    None => return Err(SplitError::Unterminated),
                }
            }
            '|' | '>' | '<' | ';' | '&' | '`' | '(' | ')' => {
                return Err(SplitError::ShellFeature(c.to_string()))
            }
            '$' => return Err(SplitError::ShellFeature("$".into())),
            '*' | '?' | '[' | '{' | '!' => {
                // Globs, brace and history expansion would change the argument
                // in a real shell; refuse so the app and terminal behave alike.
                return Err(SplitError::ShellFeature(c.to_string()));
            }
            '#' if !in_word => return Err(SplitError::ShellFeature("#".into())),
            '~' if !in_word => {
                in_word = true;
                word_start_unquoted_tilde = true;
                cur.push('~');
            }
            _ => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        if word_start_unquoted_tilde {
            return Err(SplitError::ShellFeature("~".into()));
        }
        args.push(cur);
    }
    if args.is_empty() {
        return Err(SplitError::Empty);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn simple_words() {
        assert_eq!(
            split("kubectl get pods -n demo").unwrap(),
            vec!["kubectl", "get", "pods", "-n", "demo"]
        );
    }

    #[test]
    fn quotes() {
        assert_eq!(
            split(r#"kubectl label pod a 'x=hello world' "y=it's""#).unwrap(),
            vec!["kubectl", "label", "pod", "a", "x=hello world", "y=it's"]
        );
    }

    #[test]
    fn rejects_shell_features() {
        for bad in [
            "kubectl get pods | grep web",
            "kubectl get pods > out.txt",
            "kubectl get pods; rm -rf /",
            "kubectl get pods && echo",
            "kubectl get pods -n $NS",
            "kubectl get pods -n \"$NS\"",
            "kubectl get $(cat x)",
            "kubectl get `x`",
            "kubectl apply -f ~/x.yaml",
            "kubectl get pods web-*",
        ] {
            assert!(
                matches!(split(bad), Err(SplitError::ShellFeature(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn quoted_specials_are_literal() {
        assert_eq!(
            split("kubectl annotate pod a 'note=a|b>c;$x'").unwrap()[4],
            "note=a|b>c;$x"
        );
        assert_eq!(split("echo '~/x'").unwrap()[1], "~/x");
    }

    #[test]
    fn errors() {
        assert_eq!(split("   "), Err(SplitError::Empty));
        assert_eq!(split("kubectl 'abc"), Err(SplitError::Unterminated));
    }

    #[test]
    fn quote_safe_and_unsafe() {
        assert_eq!(quote("deployment/web"), "deployment/web");
        assert_eq!(quote("--replicas=3"), "--replicas=3");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("~/x"), "'~/x'");
    }

    proptest! {
        #[test]
        fn join_split_roundtrip(argv in proptest::collection::vec(any::<String>(), 1..6)) {
            // NUL can't appear in a real argv.
            prop_assume!(argv.iter().all(|a| !a.contains('\0')));
            let line = join(&argv);
            prop_assert_eq!(split(&line).unwrap(), argv);
        }
    }
}
