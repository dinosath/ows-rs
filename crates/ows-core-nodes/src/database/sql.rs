//! Reading the placeholders of a query written by hand: `$1` for a value and `$1:name` for a
//! table or column name, as n8n writes them.

use super::Dialect;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug)]
enum Piece<'a> {
    /// Copied as it stands.
    Text(&'a str),
    /// `$number`, or `$number:name`.
    Placeholder { number: usize, name: bool },
}

/// The query with its names written in, its placeholders rewritten for `dialect`, and the values
/// to bind to them. A query without values is left as it is.
pub(super) fn placeholders(
    dialect: Dialect,
    query: &str,
    params: Vec<Value>,
) -> Result<(String, Vec<Value>), String> {
    if params.is_empty() {
        return Ok((query.to_owned(), params));
    }
    let pieces = pieces(dialect, query);
    let value = |number: usize| {
        number
            .checked_sub(1)
            .and_then(|index| params.get(index))
            .ok_or_else(|| format!("there is no value for parameter ${number}"))
    };
    let used = |as_name: bool| -> BTreeSet<usize> {
        pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Placeholder { number, name } if *name == as_name => Some(*number),
                _ => None,
            })
            .collect()
    };
    let (names, values) = (used(true), used(false));
    // The values that are only names are not bound, so the others move down to fill the gaps.
    let bound: Vec<usize> = (1..=params.len())
        .filter(|number| values.contains(number) || !names.contains(number))
        .collect();
    let mut sql = String::new();
    let mut ordered = Vec::new();
    for piece in &pieces {
        match *piece {
            Piece::Text(text) => sql.push_str(text),
            Piece::Placeholder { number, name: true } => {
                sql.push_str(&identifier(dialect, value(number)?)?);
            }
            Piece::Placeholder {
                number,
                name: false,
            } => {
                let value = value(number)?;
                // MySQL and Oracle take a value for each place one is used.
                if matches!(dialect, Dialect::MySql | Dialect::Oracle) {
                    ordered.push(value.clone());
                    sql.push_str(&dialect.placeholder(ordered.len()));
                } else {
                    let position = bound.iter().position(|kept| *kept == number).unwrap_or(0);
                    sql.push_str(&dialect.placeholder(position + 1));
                }
            }
        }
    }
    // A MySQL query may use `?` itself, which takes the values in order.
    if ordered.is_empty() {
        ordered = bound
            .iter()
            .map(|number| params[number - 1].clone())
            .collect();
    }
    Ok((sql, ordered))
}

/// A name, or a list of names, quoted.
fn identifier(dialect: Dialect, value: &Value) -> Result<String, String> {
    match value {
        Value::String(name) => dialect.quote(name),
        Value::Array(names) if !names.is_empty() => Ok(names
            .iter()
            .map(|name| identifier(dialect, name))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ")),
        other => Err(format!("{} is no table or column name", json!(other))),
    }
}

fn pieces<'a>(dialect: Dialect, query: &'a str) -> Vec<Piece<'a>> {
    let mysql = dialect == Dialect::MySql;
    let mut pieces = Vec::new();
    let (mut at, mut copied) = (0, 0);
    let mut previous = ' ';
    while let Some(first) = query[at..].chars().next() {
        let rest = &query[at..];
        let step = match first {
            // Only MySQL, and PostgreSQL in `E'...'`, let a backslash hide a quote.
            '\'' | '"' | '`' => quoted(
                rest,
                first,
                first != '`' && (mysql || (first == '\'' && matches!(previous, 'e' | 'E'))),
            ),
            '[' if dialect == Dialect::MsSql => quoted(rest, ']', false),
            '#' if mysql => line(rest),
            '-' if rest.starts_with("--") && (!mysql || rest.starts_with("-- ")) => line(rest),
            '/' if rest.starts_with("/*") => rest.find("*/").map_or(rest.len(), |end| end + 2),
            // A `$` inside a name, as in `price$1`, is no placeholder.
            '$' if !(previous.is_alphanumeric() || previous == '_') => {
                if let Some((length, number, name)) = placeholder(&rest[1..]) {
                    pieces.push(Piece::Text(&query[copied..at]));
                    pieces.push(Piece::Placeholder { number, name });
                    at += 1 + length;
                    copied = at;
                    previous = ' ';
                    continue;
                }
                dollar_quoted(rest).filter(|_| !mysql).unwrap_or(1)
            }
            other => other.len_utf8(),
        };
        previous = rest[..step].chars().next_back().unwrap_or(' ');
        at += step;
    }
    pieces.push(Piece::Text(&query[copied..]));
    pieces
}

/// The length, number and kind of the placeholder that follows a `$`.
fn placeholder(after: &str) -> Option<(usize, usize, bool)> {
    let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = after[..digits].parse().ok()?;
    let name = after[digits..]
        .strip_prefix(":name")
        .is_some_and(|next| !next.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
    Some((digits + if name { ":name".len() } else { 0 }, number, name))
}

/// The length of the quoted text at the start of `rest`, quotes included.
fn quoted(rest: &str, quote: char, escapes: bool) -> usize {
    let mut characters = rest.char_indices().skip(1);
    while let Some((at, character)) = characters.next() {
        if character == '\\' && escapes {
            characters.next();
        } else if character == quote {
            return at + 1;
        }
    }
    rest.len()
}

fn line(rest: &str) -> usize {
    rest.find('\n').unwrap_or(rest.len())
}

/// The length of PostgreSQL's `$tag$...$tag$`, when `rest` starts one.
fn dollar_quoted(rest: &str) -> Option<usize> {
    let end = rest[1..].find('$')? + 2;
    let tag = &rest[..end];
    tag[1..end - 1]
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then(|| {
            rest[end..]
                .find(tag)
                .map_or(rest.len(), |close| end + close + end)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(list: Value) -> Vec<Value> {
        list.as_array().unwrap().clone()
    }

    #[test]
    fn mysql_takes_question_marks_in_the_order_of_use() {
        let (sql, ordered) = placeholders(
            Dialect::MySql,
            "SELECT '$1', `a$2`, price$1 -- $2\n /* $2 */ WHERE b = $2 AND a = $1 OR c = $2",
            values(json!(["one", "two"])),
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT '$1', `a$2`, price$1 -- $2\n /* $2 */ WHERE b = ? AND a = ? OR c = ?"
        );
        assert_eq!(ordered, values(json!(["two", "one", "two"])));
        let marks = values(json!(["one", "two"]));
        assert_eq!(
            placeholders(Dialect::MySql, "SELECT ?, ?", marks.clone()),
            Ok(("SELECT ?, ?".to_owned(), marks))
        );
        assert!(placeholders(Dialect::MySql, "SELECT $3", values(json!([1]))).is_err());
    }

    #[test]
    fn names_are_written_in_and_the_values_renumbered() {
        let given = values(json!(["us\"ers", "email", ["id", "age"]]));
        assert_eq!(
            placeholders(
                Dialect::Postgres,
                "SELECT $3:name FROM $1:name WHERE email = $2 AND x = '$1:name'",
                given.clone(),
            ),
            Ok((
                "SELECT \"id\", \"age\" FROM \"us\"\"ers\" WHERE email = $1 AND x = '$1:name'"
                    .to_owned(),
                values(json!(["email"])),
            ))
        );
        assert!(placeholders(Dialect::Postgres, "SELECT $1:name", values(json!([5]))).is_err());
    }

    #[test]
    fn a_dollar_quoted_text_is_left_alone() {
        let (sql, _) = placeholders(
            Dialect::Postgres,
            "SELECT $tag$ $1:name $tag$, $1:name",
            values(json!(["a"])),
        )
        .unwrap();
        assert_eq!(sql, "SELECT $tag$ $1:name $tag$, \"a\"");
    }
}
