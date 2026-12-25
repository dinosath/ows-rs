//! The Date & Time node. Times are UTC unless the value carries its own offset.

use crate::util::*;
use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Months, NaiveDate, NaiveDateTime, SecondsFormat,
    Timelike, Utc,
};
use serde_json::{Value, json};

pub(crate) fn date_time(with: &Value, input: &Value) -> Result<Value, String> {
    let operation = text_or(with, "operation", "current");
    let results = items_or_empty(input)
        .into_iter()
        .map(|item| {
            let (default_name, result) = apply(operation, with, &item)?;
            let mut fields = object(item);
            fields.insert(
                text_or(with, "outputFieldName", default_name).to_owned(),
                result,
            );
            Ok(Value::Object(fields))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Value::Array(results))
}

fn apply<'a>(operation: &str, with: &'a Value, item: &Value) -> Result<(&'a str, Value), String> {
    // The date is the `value` parameter, or the item field named by `field`.
    let date = |parameter: &str| -> Result<DateTime<FixedOffset>, String> {
        let written = match &with[parameter] {
            Value::Null => None,
            Value::String(text) if text.is_empty() => None,
            other => Some(other.clone()),
        };
        let value = written
            .or_else(|| lookup(item, text_or(with, "field", "date")).cloned())
            .ok_or_else(|| format!("Date & Time needs a date in `{parameter}`"))?;
        parse(&value)
    };
    Ok(match operation {
        "current" => ("currentDate", json!(iso(&Utc::now().fixed_offset()))),
        "format" => {
            let format = text_or(with, "format", "yyyy-MM-dd");
            ("formattedDate", json!(formatted(&date("value")?, format)?))
        }
        "add" | "subtract" => {
            let amount = number(with, "duration", 1)?;
            let amount = if operation == "add" { amount } else { -amount };
            (
                "newDate",
                json!(iso(&shift(
                    date("value")?,
                    amount,
                    text_or(with, "unit", "days")
                )?)),
            )
        }
        "difference" => {
            let (start, end) = (date("value")?, date("endDate")?);
            (
                "timeDifference",
                difference(start, end, text_or(with, "unit", "days"))?,
            )
        }
        "extract" => {
            let date = date("value")?;
            let part = text_or(with, "part", "year");
            let value = match part {
                "year" => json!(date.year()),
                "month" => json!(date.month()),
                "week" => json!(date.iso_week().week()),
                "day" => json!(date.day()),
                "weekday" => json!(date.weekday().number_from_monday()),
                "hour" => json!(date.hour()),
                "minute" => json!(date.minute()),
                "second" => json!(date.second()),
                other => return Err(format!("Date & Time cannot extract `{other}`")),
            };
            (part, value)
        }
        "round" => {
            let date = date("value")?;
            (
                "roundedDate",
                json!(iso(&truncate(date, text_or(with, "unit", "day"))?)),
            )
        }
        other => return Err(format!("Date & Time has no operation `{other}`")),
    })
}

fn iso(date: &DateTime<FixedOffset>) -> String {
    date.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Reads an ISO 8601 date or date and time, or a Unix time in seconds or milliseconds.
fn parse(value: &Value) -> Result<DateTime<FixedOffset>, String> {
    let invalid = || format!("Date & Time cannot read `{}` as a date", display(value));
    if let Some(number) = value.as_i64() {
        let millis = if number.unsigned_abs() >= 100_000_000_000 {
            number
        } else {
            number.saturating_mul(1000)
        };
        return DateTime::from_timestamp_millis(millis)
            .map(|date| date.fixed_offset())
            .ok_or_else(invalid);
    }
    let text = value.as_str().ok_or_else(invalid)?.trim();
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Ok(date);
    }
    let naive = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
    });
    naive
        .map(|date| date.and_utc().fixed_offset())
        .ok_or_else(invalid)
}

/// Formats with the Luxon tokens n8n uses (`yyyy-MM-dd`), or with `%` directives.
fn formatted(date: &DateTime<FixedOffset>, format: &str) -> Result<String, String> {
    let pattern = if format.contains('%') {
        format.to_owned()
    } else {
        luxon(format)?
    };
    let mut output = String::new();
    std::fmt::Write::write_fmt(&mut output, format_args!("{}", date.format(&pattern)))
        .map_err(|_| format!("Date & Time cannot use the format `{format}`"))?;
    Ok(output)
}

fn luxon(format: &str) -> Result<String, String> {
    let characters: Vec<char> = format.chars().collect();
    let mut pattern = String::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '\'' {
            index += 1;
            while index < characters.len() && characters[index] != '\'' {
                pattern.push(characters[index]);
                index += 1;
            }
            index += 1;
            continue;
        }
        let length = characters[index..]
            .iter()
            .take_while(|next| **next == character)
            .count();
        index += length;
        if !character.is_ascii_alphabetic() {
            pattern.extend(std::iter::repeat_n(character, length));
            continue;
        }
        pattern.push_str(match (character, length) {
            ('y', 2) => "%y",
            ('y', _) => "%Y",
            ('M', 1) => "%-m",
            ('M', 2) => "%m",
            ('M', 3) => "%b",
            ('M', _) => "%B",
            ('d', 1) => "%-d",
            ('d', _) => "%d",
            ('E', 3) => "%a",
            ('E', _) => "%A",
            ('H', 1) => "%-H",
            ('H', _) => "%H",
            ('h', 1) => "%-I",
            ('h', _) => "%I",
            ('m', 1) => "%-M",
            ('m', _) => "%M",
            ('s', 1) => "%-S",
            ('s', _) => "%S",
            ('S', _) => "%3f",
            ('a', _) => "%p",
            ('Z', _) => "%:z",
            (other, _) => {
                return Err(format!(
                    "Date & Time does not know the format letter `{other}`"
                ));
            }
        });
    }
    Ok(pattern)
}

fn shift(
    date: DateTime<FixedOffset>,
    amount: i64,
    unit: &str,
) -> Result<DateTime<FixedOffset>, String> {
    let out_of_range = || "Date & Time: the result is outside the supported dates".to_owned();
    let months = |per: i64| -> Result<DateTime<FixedOffset>, String> {
        let months = Months::new(
            u32::try_from(amount.unsigned_abs().saturating_mul(per.unsigned_abs()))
                .map_err(|_| out_of_range())?,
        );
        if amount >= 0 {
            date.checked_add_months(months)
        } else {
            date.checked_sub_months(months)
        }
        .ok_or_else(out_of_range)
    };
    let duration = match unit.trim_end_matches('s') {
        "year" => return months(12),
        "month" => return months(1),
        "week" => Duration::try_weeks(amount),
        "day" => Duration::try_days(amount),
        "hour" => Duration::try_hours(amount),
        "minute" => Duration::try_minutes(amount),
        "second" => Duration::try_seconds(amount),
        _ => return Err(format!("Date & Time has no unit `{unit}`")),
    };
    duration
        .and_then(|duration| date.checked_add_signed(duration))
        .ok_or_else(out_of_range)
}

fn difference(
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
    unit: &str,
) -> Result<Value, String> {
    let elapsed = end.signed_duration_since(start);
    let months = || {
        let mut months =
            (end.year() - start.year()) * 12 + end.month() as i32 - start.month() as i32;
        let rest = |date: &DateTime<FixedOffset>| (date.day(), date.num_seconds_from_midnight());
        if months > 0 && rest(&end) < rest(&start) {
            months -= 1;
        } else if months < 0 && rest(&end) > rest(&start) {
            months += 1;
        }
        months
    };
    Ok(match unit.trim_end_matches('s') {
        "year" => json!(months() / 12),
        "month" => json!(months()),
        "week" => json!(elapsed.num_weeks()),
        "day" => json!(elapsed.num_days()),
        "hour" => json!(elapsed.num_hours()),
        "minute" => json!(elapsed.num_minutes()),
        "second" => json!(elapsed.num_seconds()),
        _ => return Err(format!("Date & Time has no unit `{unit}`")),
    })
}

/// Rounds down to the start of the unit.
fn truncate(date: DateTime<FixedOffset>, unit: &str) -> Result<DateTime<FixedOffset>, String> {
    let unit = unit.trim_end_matches('s');
    let day = match unit {
        "year" => date.date_naive().with_ordinal(1),
        "month" => date.date_naive().with_day(1),
        "week" => Some(
            date.date_naive() - Duration::days(i64::from(date.weekday().num_days_from_monday())),
        ),
        "day" | "hour" | "minute" | "second" => Some(date.date_naive()),
        _ => return Err(format!("Date & Time has no unit `{unit}`")),
    };
    let time = match unit {
        "hour" => (date.hour(), 0, 0),
        "minute" => (date.hour(), date.minute(), 0),
        "second" => (date.hour(), date.minute(), date.second()),
        _ => (0, 0, 0),
    };
    day.and_then(|day| day.and_hms_opt(time.0, time.1, time.2))
        .and_then(|local| local.and_local_timezone(*date.offset()).single())
        .ok_or_else(|| "Date & Time: could not round this date".to_owned())
}
