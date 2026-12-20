//! Turns a raw text line from a microcontroller into named numeric readings.
//!
//! Supported shapes:
//! - `23.5,48.1,1013` (comma, semicolon, tab or space separated)
//! - `temp:23.5 hum=48.1` (labels, with optional units such as `23.5C` or `48%`)
//! - `{"temp":23.5,"hum":48.1}` (flat JSON)
//! - a `temp,hum` header line directly before the first numeric line
//!
//! Anything else yields no readings. It is still shown and logged as text.

use std::collections::VecDeque;

#[derive(Default)]
pub struct Parser {
    /// Names from a header line, in use for positional values.
    header: Vec<String>,
    /// The previous line, if it looked like a header.
    candidate: Option<Vec<String>>,
}

impl Parser {
    pub fn parse(&mut self, line: &str) -> Vec<(String, f64)> {
        let candidate = self.candidate.take();

        let labelled = parse_labelled(line);
        if !labelled.is_empty() {
            return labelled;
        }

        let values: Option<Vec<f64>> = split_fields(line).map(|f| f.parse().ok()).collect();
        match values {
            Some(values) if !values.is_empty() => {
                if let Some(names) = candidate.filter(|names| names.len() == values.len()) {
                    self.header = names;
                }
                let named = self.header.len() == values.len();
                values
                    .into_iter()
                    .enumerate()
                    .filter(|(_, value)| value.is_finite())
                    .map(|(i, value)| {
                        let name = if named {
                            self.header[i].clone()
                        } else {
                            format!("Value {}", i + 1)
                        };
                        (name, value)
                    })
                    .collect()
            }
            _ => {
                self.candidate = header_names(line);
                Vec::new()
            }
        }
    }
}

fn split_fields(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|field| !field.is_empty())
}

fn header_names(line: &str) -> Option<Vec<String>> {
    let names: Vec<String> = line
        .split([',', ';', '\t'])
        .map(|name| name.trim().trim_matches('"').to_owned())
        .collect();
    let valid = names.len() >= 2
        && names
            .iter()
            .all(|name| !name.is_empty() && name.parse::<f64>().is_err());
    valid.then_some(names)
}

fn parse_labelled(line: &str) -> Vec<(String, f64)> {
    // Make separators their own tokens, so "a:1", "a: 1" and "a : 1" read the same.
    let mut spaced = String::with_capacity(line.len() + 16);
    for c in line.chars() {
        match c {
            ':' | '=' => spaced.push_str(" = "),
            '{' | '}' | '"' => spaced.push(' '),
            c => spaced.push(c),
        }
    }
    let mut tokens: VecDeque<&str> = split_fields(&spaced).collect();
    let mut readings: Vec<(String, f64)> = Vec::new();
    while tokens.len() >= 3 {
        if tokens[1] == "="
            && tokens[0].starts_with(|c: char| c.is_alphabetic() || c == '_')
            && let Some(value) = parse_with_unit(tokens[2])
        {
            let name = tokens[0];
            if !readings.iter().any(|(existing, _)| existing == name) {
                readings.push((name.to_owned(), value));
            }
            tokens.drain(..3);
        } else {
            tokens.pop_front();
        }
    }
    readings
}

/// Parses `23.5`, `-1e3`, `23.5C`, `48%`. Rejects things like `0x13` or `1.2.3`.
fn parse_with_unit(text: &str) -> Option<f64> {
    if let Ok(value) = text.parse::<f64>() {
        return value.is_finite().then_some(value);
    }
    let unit_start = text.find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '-' | '+'))?;
    let (number, unit) = text.split_at(unit_start);
    if unit.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Vec<(String, f64)> {
        Parser::default().parse(line)
    }

    fn readings(pairs: &[(&str, f64)]) -> Vec<(String, f64)> {
        pairs.iter().map(|(n, v)| (n.to_string(), *v)).collect()
    }

    #[test]
    fn positional_values() {
        let expected = readings(&[("Value 1", 1.0), ("Value 2", -2.5), ("Value 3", 3000.0)]);
        for line in ["1,-2.5,3e3", "1 -2.5 3e3", "1\t-2.5\t3e3", "1; -2.5; 3e3"] {
            assert_eq!(parse(line), expected, "{line}");
        }
    }

    #[test]
    fn labelled_values() {
        let expected = readings(&[("temp", 23.5), ("hum", 40.0)]);
        for line in [
            "temp:23.5 hum:40",
            "temp: 23.5, hum: 40",
            "temp=23.5C;hum=40%",
            "temp : 23.5 C hum : 40 %",
            r#"{"temp":23.5,"hum":40}"#,
        ] {
            assert_eq!(parse(line), expected, "{line}");
        }
    }

    #[test]
    fn header_names_following_rows() {
        let mut parser = Parser::default();
        assert!(parser.parse("temp,hum").is_empty());
        let expected = readings(&[("temp", 1.0), ("hum", 2.0)]);
        assert_eq!(parser.parse("1,2"), expected);
        assert_eq!(parser.parse("1,2"), expected);
        assert_eq!(parser.parse("7"), readings(&[("Value 1", 7.0)]));
    }

    #[test]
    fn nan_keeps_later_columns_in_place() {
        assert_eq!(parse("nan,2"), readings(&[("Value 2", 2.0)]));
    }

    #[test]
    fn text_is_not_plotted() {
        for line in [
            "",
            "Connected in 5 s",
            "12:30:45",
            "rst:0x1 (POWERON_RESET)",
            "Error: sensor missing",
        ] {
            assert!(parse(line).is_empty(), "{line}");
        }
    }
}
