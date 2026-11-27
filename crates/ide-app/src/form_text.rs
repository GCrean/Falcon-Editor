//! Text helpers for showing argument lists and environment variables on one line.
use std::collections::BTreeMap;

/// Join arguments for display, quoting only the ones that need it.
pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) || a.contains('"') || a.contains('\'') {
                if a.contains('"') { format!("'{a}'") } else { format!("\"{a}\"") }
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `{A: "1", B: "two"}` -> `A=1, B=two`.
pub fn format_env(env: &BTreeMap<String, String>) -> String {
    env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_only_when_needed() {
        assert_eq!(join_args(&["--stdio".into(), "-c".into(), "my file.json".into(), "".into(), "say \"hi\"".into()]), "--stdio -c \"my file.json\" \"\" 'say \"hi\"'");
        assert_eq!(join_args(&[]), "");
    }

    #[test]
    fn environment_is_listed_in_key_order() {
        let env = BTreeMap::from([("B".to_string(), "two words".to_string()), ("A".to_string(), "1".to_string())]);
        assert_eq!(format_env(&env), "A=1, B=two words");
    }
}
