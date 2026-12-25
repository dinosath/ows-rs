//! The nodes that reshape lists of items.

use crate::util::*;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;

/// The largest list a combination of inputs may produce.
const MAX_ITEMS: usize = 100_000;

pub(crate) fn limit(with: &Value, input: &Value) -> Result<Value, String> {
    let max = usize::try_from(number(with, "maxItems", 10)?)
        .map_err(|_| "`maxItems` cannot be negative".to_owned())?;
    let items = items(input);
    let kept = if text(with, "keep") == "last" {
        items[items.len().saturating_sub(max)..].to_vec()
    } else {
        items.into_iter().take(max).collect()
    };
    Ok(Value::Array(kept))
}

pub(crate) fn sort(with: &Value, input: &Value) -> Result<Value, String> {
    let key = required(with, "key", "Sort")?;
    let descending = text(with, "order") == "desc";
    let mut sorted = items(input);
    sorted.sort_by(|a, b| {
        let ordering = compare(lookup(a, key), lookup(b, key));
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
    Ok(Value::Array(sorted))
}

pub(crate) fn remove_duplicates(with: &Value, input: &Value) -> Result<Value, String> {
    let key = text(with, "key");
    let mut seen = std::collections::HashSet::new();
    let kept = items(input)
        .into_iter()
        .filter(|item| {
            let identity = if key.is_empty() {
                Some(item)
            } else {
                lookup(item, key)
            };
            seen.insert(identity.map(Value::to_string).unwrap_or_default())
        })
        .collect();
    Ok(Value::Array(kept))
}

pub(crate) fn rename_keys(with: &Value, input: &Value) -> Result<Value, String> {
    let mut renames = Vec::new();
    if !text(with, "from").is_empty() {
        renames.push((
            required(with, "from", "Rename Keys")?,
            required(with, "to", "Rename Keys")?,
        ));
    }
    for rename in with["renames"].as_array().into_iter().flatten() {
        renames.push((
            required(rename, "from", "Rename Keys")?,
            required(rename, "to", "Rename Keys")?,
        ));
    }
    if renames.is_empty() {
        return Err("Rename Keys needs a value in `from`".to_owned());
    }
    let renamed = items(input)
        .into_iter()
        .map(|item| match item {
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let new = renames
                            .iter()
                            .find(|(from, _)| *from == key)
                            .map(|(_, to)| (*to).to_owned());
                        (new.unwrap_or(key), value)
                    })
                    .collect(),
            ),
            other => other,
        })
        .collect();
    Ok(Value::Array(renamed))
}

pub(crate) fn split_out(with: &Value, input: &Value) -> Result<Value, String> {
    let field = required(with, "field", "Split Out")?;
    let mut split = Vec::new();
    for item in items(input) {
        match lookup(&item, field).and_then(Value::as_array) {
            Some(elements) => {
                for element in elements {
                    let mut copy = item.as_object().cloned().unwrap_or_default();
                    copy.insert(field.to_owned(), element.clone());
                    split.push(Value::Object(copy));
                }
            }
            None => split.push(item),
        }
        if split.len() > MAX_ITEMS {
            return Err(format!(
                "Split Out would produce more than {MAX_ITEMS} items"
            ));
        }
    }
    Ok(Value::Array(split))
}

/// Collects one field of every item into a list, or all items into one.
pub(crate) fn aggregate(with: &Value, input: &Value) -> Result<Value, String> {
    let items = items(input);
    if text(with, "mode") == "all" {
        return Ok(json!([{ text_or(with, "destination", "data"): items }]));
    }
    let field = required(with, "field", "Aggregate")?;
    let values: Vec<Value> = items
        .iter()
        .filter_map(|item| lookup(item, field).cloned())
        .collect();
    Ok(json!([{ text_or(with, "destination", field): values }]))
}

pub(crate) fn filter(with: &Value, input: &Value) -> Result<Value, String> {
    let condition = required(with, "condition", "Filter")?.trim();
    let expression = condition
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(condition)
        .trim();
    let expression = ows_expressions::parse(expression)
        .map_err(|error| format!("Filter condition is invalid: {error}"))?;
    let mut kept = Vec::new();
    for item in items(input) {
        let mut variables = Map::new();
        variables.insert("item".to_owned(), item.clone());
        let result =
            ows_expressions::eval_single(&expression, &item, &ows_expressions::Env::new(variables))
                .map_err(|error| format!("Filter condition failed: {error}"))?;
        if !matches!(result, Value::Null | Value::Bool(false)) {
            kept.push(item);
        }
    }
    Ok(Value::Array(kept))
}

/// The separate inputs of a node that combines several: the `inputs` parameter when given,
/// otherwise the lists in the input, which is what a `fork` task produces.
fn inputs(with: &Value, input: &Value) -> Vec<Vec<Value>> {
    if let Some(inputs) = with["inputs"]
        .as_array()
        .filter(|inputs| !inputs.is_empty())
    {
        return inputs.iter().map(items).collect();
    }
    match input.as_array() {
        Some(lists) if !lists.is_empty() && lists.iter().all(Value::is_array) => {
            lists.iter().map(items).collect()
        }
        _ => vec![items(input)],
    }
}

pub(crate) fn merge(with: &Value, input: &Value) -> Result<Value, String> {
    let lists = inputs(with, input);
    let too_many = || format!("Merge would produce more than {MAX_ITEMS} items");
    let merged = match text_or(with, "mode", "append") {
        "append" => lists.into_iter().flatten().collect(),
        "position" => {
            let length = lists.iter().map(Vec::len).max().unwrap_or(0);
            (0..length)
                .map(|index| {
                    Value::Object(combine(lists.iter().filter_map(|list| list.get(index))))
                })
                .collect()
        }
        "key" => {
            let key = required(with, "key", "Merge")?;
            let mut lists = lists.into_iter();
            let mut rows = lists.next().unwrap_or_default();
            for list in lists {
                let mut joined = Vec::new();
                for left in &rows {
                    let Some(value) = lookup(left, key) else {
                        continue;
                    };
                    for right in list
                        .iter()
                        .filter(|right| lookup(right, key) == Some(value))
                    {
                        joined.push(Value::Object(combine([left, right])));
                        if joined.len() > MAX_ITEMS {
                            return Err(too_many());
                        }
                    }
                }
                rows = joined;
            }
            rows
        }
        "all" => {
            let mut rows = vec![Map::new()];
            for list in lists {
                if rows.len().saturating_mul(list.len()) > MAX_ITEMS {
                    return Err(too_many());
                }
                rows = rows
                    .iter()
                    .flat_map(|row| {
                        list.iter().map(|item| {
                            let mut combined = row.clone();
                            combined.extend(object(item.clone()));
                            combined
                        })
                    })
                    .collect();
            }
            rows.into_iter().map(Value::Object).collect()
        }
        other => {
            return Err(format!(
                "Merge has no mode `{other}`; use append, position, key or all"
            ));
        }
    };
    Ok(Value::Array(merged))
}

/// The fields of several items in one, later items winning.
fn combine<'a>(items: impl IntoIterator<Item = &'a Value>) -> Map<String, Value> {
    items
        .into_iter()
        .flat_map(|item| object(item.clone()))
        .collect()
}

pub(crate) fn compare_datasets(with: &Value, input: &Value) -> Result<Value, String> {
    let key = required(with, "key", "Compare Datasets")?;
    let lists = inputs(with, input);
    let [first, second] = lists.as_slice() else {
        return Err("Compare Datasets needs two inputs: put two lists in `inputs`, or follow a fork with two branches".to_owned());
    };
    let (mut only_first, mut same, mut different) = (Vec::new(), Vec::new(), Vec::new());
    let mut matched = vec![false; second.len()];
    for item in first {
        let found = second
            .iter()
            .enumerate()
            .find(|(index, other)| !matched[*index] && lookup(other, key) == lookup(item, key));
        match found {
            Some((index, other)) => {
                matched[index] = true;
                if other == item {
                    same.push(item.clone());
                } else {
                    different.push(json!({ "a": item, "b": other }));
                }
            }
            None => only_first.push(item.clone()),
        }
    }
    let only_second: Vec<&Value> = second
        .iter()
        .zip(&matched)
        .filter(|(_, seen)| !**seen)
        .map(|(item, _)| item)
        .collect();
    Ok(
        json!({ "inAOnly": only_first, "same": same, "different": different, "inBOnly": only_second }),
    )
}

pub(crate) fn summarize(with: &Value, input: &Value) -> Result<Value, String> {
    let fields = with["fields"].as_array().cloned().unwrap_or_default();
    if fields.is_empty() {
        return Err("Summarize needs at least one entry in `fields`".to_owned());
    }
    let split_by = text(with, "splitBy");
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    for item in items(input) {
        let group = if split_by.is_empty() {
            Value::Null
        } else {
            lookup(&item, split_by).cloned().unwrap_or(Value::Null)
        };
        match groups.iter_mut().find(|(value, _)| *value == group) {
            Some((_, members)) => members.push(item),
            None => groups.push((group, vec![item])),
        }
    }
    if groups.is_empty() {
        groups.push((Value::Null, Vec::new()));
    }
    let mut summaries = Vec::new();
    for (group, members) in groups {
        let mut summary = Map::new();
        if !split_by.is_empty() {
            summary.insert(split_by.to_owned(), group);
        }
        for entry in &fields {
            let field = required(entry, "field", "Summarize")?;
            let operation = text_or(entry, "operation", "count");
            let values: Vec<&Value> = members
                .iter()
                .filter_map(|item| lookup(item, field))
                .collect();
            let numbers = || -> Result<Vec<f64>, String> {
                values
                    .iter()
                    .map(|value| {
                        value
                            .as_f64()
                            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
                            .ok_or_else(|| format!("Summarize cannot {operation} `{field}`: {value} is not a number"))
                    })
                    .collect()
            };
            let result = match operation {
                "count" => json!(values.len()),
                "countUnique" => json!(
                    values
                        .iter()
                        .map(|value| value.to_string())
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                ),
                "sum" => whole(numbers()?.iter().sum()),
                "min" => numbers()?
                    .into_iter()
                    .reduce(f64::min)
                    .map_or(Value::Null, whole),
                "max" => numbers()?
                    .into_iter()
                    .reduce(f64::max)
                    .map_or(Value::Null, whole),
                "average" => {
                    let numbers = numbers()?;
                    if numbers.is_empty() {
                        Value::Null
                    } else {
                        whole(numbers.iter().sum::<f64>() / numbers.len() as f64)
                    }
                }
                "append" => json!(values),
                "concatenate" => json!(
                    values
                        .iter()
                        .map(|value| display(value))
                        .collect::<Vec<_>>()
                        .join(text_or(entry, "separator", ","))
                ),
                other => return Err(format!("Summarize has no operation `{other}`")),
            };
            // n8n names the result after the operation, e.g. `sum_price`.
            let prefix = match operation {
                "countUnique" => "unique_count",
                "append" => "appended",
                "concatenate" => "concatenated",
                other => other,
            };
            summary.insert(format!("{prefix}_{field}"), result);
        }
        summaries.push(Value::Object(summary));
    }
    Ok(Value::Array(summaries))
}

/// A number written without a fraction when it has none.
fn whole(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9.0e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// Orders two field values: numbers by value, then everything else by its text. A missing field
/// sorts first.
fn compare(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&y.as_f64().unwrap_or(0.0)),
        (Some(Value::String(x)), Some(Value::String(y))) => x.cmp(y),
        (Some(x), Some(y)) => x.to_string().cmp(&y.to_string()),
    }
}
