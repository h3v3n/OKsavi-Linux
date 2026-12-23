//! Minimalne dzielenie i cytowanie poleceń w stylu powłoki (dla wpisów
//! `command = "..."` w konfiguracji i linii `Exec=` z plików `.desktop`).

use anyhow::{Result, bail};

/// Dzieli tekst na słowa: obsługuje `'…'`, `"…"` (z `\"`, `\\`, `\$`, `` \` ``)
/// i ukośnik wsteczny poza cudzysłowami.
pub fn split(s: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => bail!("niezamknięty apostrof w: {s}"),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => bail!("niezamknięty cudzysłów w: {s}"),
                        },
                        Some(c) => cur.push(c),
                        None => bail!("niezamknięty cudzysłów w: {s}"),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(c) => cur.push(c),
                    None => bail!("ukośnik na końcu: {s}"),
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// Cytuje słowo tak, by było bezpieczne w `sh`.
pub fn quote(word: &str) -> String {
    let safe = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

pub fn join(words: &[String]) -> String {
    words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words() {
        assert_eq!(split("a  b\tc").unwrap(), ["a", "b", "c"]);
        assert_eq!(
            split(r#"x 'a b' "c \"d\"" e\ f"#).unwrap(),
            ["x", "a b", "c \"d\"", "e f"]
        );
        assert_eq!(split("''").unwrap(), [""]);
        assert!(split("").unwrap().is_empty());
        assert!(split("'abc").is_err());
        assert!(split("\"abc").is_err());
    }

    #[test]
    fn quotes_roundtrip() {
        let words: Vec<String> = ["ls", "a b", "it's", "", "--x=1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let joined = join(&words);
        assert_eq!(joined, r"ls 'a b' 'it'\''s' '' --x=1");
        assert_eq!(split(&joined).unwrap(), words);
    }
}
