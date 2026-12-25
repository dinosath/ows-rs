//! Draws the settings described in [`crate::params`] and writes what is chosen or typed back
//! into the task.

use crate::forms::labelled;
use crate::params::{Control, Param};
use crate::theme::*;
use crate::{FieldKind, FormTarget, WorkflowEditor};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, Textarea},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div,
};
use serde_json::{Map, Value, json};

/// How a setting's value reads, for comparing it with a choice.
fn shown(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// The value of the setting `key` below `values`.
fn at<'a>(values: &'a Value, key: &str) -> Option<&'a Value> {
    values.pointer(&format!("/{key}"))
}

/// Sets the setting at the path `key`, adding the objects on the way.
fn set(values: &mut Value, key: &str, value: Value) {
    let (name, rest) = key
        .split_once('/')
        .map_or((key, None), |(a, b)| (a, Some(b)));
    let Some(object) = values.as_object_mut() else {
        return;
    };
    match rest {
        None => {
            object.insert(name.to_owned(), value);
        }
        Some(rest) => set(
            object
                .entry(name)
                .or_insert_with(|| Value::Object(Map::new())),
            rest,
            value,
        ),
    }
}

/// An object as `name: value` lines, leaving out the keys that have their own field. With
/// `typed`, a text that reads as JSON is quoted, so that reading it back keeps it a text.
fn lines_of(held: Option<&Value>, kept: &[&str], typed: bool) -> String {
    match held {
        Some(Value::Object(fields)) => fields
            .iter()
            .filter(|(key, _)| !kept.contains(&key.as_str()))
            .map(|(key, value)| match value {
                Value::String(text)
                    if !text.contains('\n')
                        && !(typed && serde_json::from_str::<Value>(text).is_ok()) =>
                {
                    format!("{key}: {text}")
                }
                other => format!("{key}: {other}"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        // An expression standing for the whole object.
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// What a setting holds, or what its first choice would be when it holds nothing.
fn current(params: &[Param], values: &Value, key: &str) -> String {
    let value = shown(at(values, key));
    if !value.is_empty() {
        return value;
    }
    params
        .iter()
        .find_map(|param| match param.control {
            Control::Choice(options) if param.key == key => {
                options.first().map(|(value, _)| (*value).to_owned())
            }
            _ => None,
        })
        .unwrap_or(value)
}

fn visible(param: &Param, params: &[Param], values: &Value) -> bool {
    param.when.is_none_or(|(key, wanted)| {
        let held = current(params, values, key);
        wanted.iter().any(|value| value.eq_ignore_ascii_case(&held))
    })
}

/// Gives every choice that now applies a value it offers, so switching the action cannot leave
/// behind one that belongs to another action.
fn settle(params: &[Param], values: &mut Value) {
    for param in params {
        let Control::Choice(options) = param.control else {
            continue;
        };
        // Only a choice that belongs to another setting can be left over from another action.
        if param.when.is_none() || !visible(param, params, values) {
            continue;
        }
        let held = shown(at(values, param.key));
        if !held.is_empty()
            && !options
                .iter()
                .any(|(value, _)| value.eq_ignore_ascii_case(&held))
            && let (Some((first, _)), Some(object)) = (options.first(), values.as_object_mut())
        {
            object.insert(param.key.to_owned(), json!(first));
        }
    }
}

impl WorkflowEditor {
    /// The fields of `params`, for the parameters found at `base` in the task.
    pub(crate) fn param_fields(
        &mut self,
        target: &FormTarget,
        base: &str,
        params: &'static [Param],
        values: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let mut column = div().flex().flex_col().gap_3();
        for param in params {
            if visible(param, params, values) {
                column =
                    column.child(self.param_field(target, base, params, param, values, window, cx));
            }
        }
        column
    }

    #[allow(clippy::too_many_arguments)]
    fn param_field(
        &mut self,
        target: &FormTarget,
        base: &str,
        params: &'static [Param],
        param: &'static Param,
        values: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // An empty key stands for the whole object.
        let (pointer, held) = if param.key.is_empty() {
            (base.to_owned(), Some(values))
        } else {
            (format!("{base}/{}", param.key), at(values, param.key))
        };
        let text = shown(held);
        // How many steps of the pointer stay when an optional setting is emptied.
        let keep = base.matches('/').count();
        let written = |kind, json| {
            if param.optional {
                FieldKind::Optional { keep, json }
            } else {
                kind
            }
        };
        let control: AnyElement = match param.control {
            Control::Text | Control::Number => {
                let kind = if matches!(param.control, Control::Number) {
                    FieldKind::Loose
                } else {
                    written(FieldKind::Text, false)
                };
                let input = self.form_input(target, &pointer, text, kind, window, cx);
                Input::new(&input)
                    .aria_label(param.label)
                    .into_any_element()
            }
            Control::Secret => {
                let input = self.form_input(target, &pointer, text, FieldKind::Secret, window, cx);
                Input::new(&input)
                    .mask_toggle()
                    .aria_label(param.label)
                    .into_any_element()
            }
            Control::Area | Control::Code => {
                let code = matches!(param.control, Control::Code);
                let kind = written(FieldKind::Text, false);
                let area = self.form_area(target, &pointer, text, kind, window, cx);
                div()
                    .w_full()
                    .when(code, |field| field.font_family("JetBrains Mono"))
                    .child(crate::tab_through(
                        Textarea::new(&area).aria_label(param.label),
                    ))
                    .into_any_element()
            }
            Control::Lookup(operation, lines) => {
                let kind = if lines {
                    FieldKind::Lines
                } else {
                    written(FieldKind::Text, false)
                };
                self.lookup_field(
                    target,
                    &pointer,
                    param.label,
                    operation,
                    kind,
                    held,
                    window,
                    cx,
                )
            }
            Control::Lines => {
                let lines: Vec<&str> = held
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let area = self.form_area(
                    target,
                    &pointer,
                    lines.join("\n"),
                    FieldKind::Lines,
                    window,
                    cx,
                );
                div()
                    .w_full()
                    .child(crate::tab_through(
                        Textarea::new(&area).aria_label(param.label),
                    ))
                    .into_any_element()
            }
            Control::Extra(kept) => {
                let (kind, written) = (FieldKind::Extra(kept), lines_of(held, kept, true));
                let area = self.form_area(target, &pointer, written, kind, window, cx);
                div()
                    .w_full()
                    .font_family("JetBrains Mono")
                    .child(crate::tab_through(
                        Textarea::new(&area).aria_label(param.label),
                    ))
                    .into_any_element()
            }
            Control::Json => {
                let written = match held {
                    None => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(value) => serde_json::to_string_pretty(value).unwrap_or_default(),
                };
                let kind = if param.optional {
                    FieldKind::Optional { keep, json: true }
                } else {
                    FieldKind::Json
                };
                let area = self.form_area(target, &pointer, written, kind, window, cx);
                let typed = area.read(cx).value().trim().to_owned();
                let invalid = !typed.is_empty() && serde_json::from_str::<Value>(&typed).is_err();
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .font_family("JetBrains Mono")
                    .child(crate::tab_through(
                        Textarea::new(&area).aria_label(param.label),
                    ))
                    .when(invalid, |field| {
                        field.child(
                            div()
                                .font_family("IBM Plex Sans")
                                .text_xs()
                                .text_color(color(DANGER))
                                .child("Not saved: this is not valid JSON yet."),
                        )
                    })
                    .into_any_element()
            }
            Control::Toggle => {
                let (target, pointer) = (target.clone(), pointer.clone());
                return Checkbox::new(SharedString::from(format!("param-{pointer}")))
                    .label(param.label)
                    .checked(held.and_then(Value::as_bool).unwrap_or(false))
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        this.apply_form_value(&target, &pointer, Value::Bool(*checked), window, cx);
                    }))
                    .into_any_element();
            }
            Control::Choice(options) => {
                let chosen = current(params, values, param.key);
                let mut row = div().flex().flex_wrap().gap_1();
                for (value, label) in options {
                    let (value, base, target, values) =
                        (*value, base.to_owned(), target.clone(), values.clone());
                    let selected = chosen.eq_ignore_ascii_case(value);
                    row = row.child(
                        Button::new(SharedString::from(format!("choice-{pointer}-{value}")))
                            .small()
                            .label(*label)
                            .when(selected, |button| button.primary())
                            .when(!selected, |button| button.outline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let mut next = if values.is_object() {
                                    values.clone()
                                } else {
                                    Value::Object(Map::new())
                                };
                                set(&mut next, param.key, json!(value));
                                settle(params, &mut next);
                                // The other settings keep their inputs: only choices changed.
                                this.apply_form_value(&target, &base, next, window, cx);
                            })),
                    );
                }
                row.into_any_element()
            }
            Control::Values(noun) => {
                self.value_list(target, &pointer, param.label, noun, keep, held, window, cx)
            }
            Control::Rows(noun, columns) => {
                return self.param_rows(target, &pointer, param, noun, columns, held, window, cx);
            }
        };
        labelled(param.label, control)
            .when(!param.hint.is_empty(), |field| {
                field.child(div().text_xs().text_color(color(MUTED)).child(param.hint))
            })
            .into_any_element()
    }

    /// An input for each value of a list, with buttons to add and remove them.
    #[allow(clippy::too_many_arguments)]
    fn value_list(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        label: &'static str,
        noun: &'static str,
        keep: usize,
        held: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let values = crate::forms::entries(held);
        let mut list = div().w_full().flex().flex_col().gap_2();
        for (index, value) in values.iter().enumerate() {
            let number = index + 1;
            let input = self.form_input(
                target,
                &format!("{pointer}/{index}"),
                shown(Some(value)),
                FieldKind::Item(index),
                window,
                cx,
            );
            let mut without = values.clone();
            without.remove(index);
            let (target, pointer) = (target.clone(), pointer.to_owned());
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&input).aria_label(format!("{label} {number}"))),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "remove-value-{pointer}-{index}"
                        )))
                        .ghost()
                        .small()
                        .label("Remove")
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                // The entries below move up, so their inputs must be rebuilt.
                                this.forget_form_inputs();
                                // An empty list takes the setting out.
                                let next = if without.is_empty() {
                                    Value::Null
                                } else {
                                    Value::Array(without.clone())
                                };
                                let kind = FieldKind::Optional { keep, json: false };
                                this.apply_field(&target, &pointer, kind, next, window, cx);
                            },
                        )),
                    ),
            );
        }
        let mut longer = values;
        longer.push(json!(""));
        let (target, pointer) = (target.clone(), pointer.to_owned());
        list.child(
            div().flex().child(
                Button::new(SharedString::from(format!("add-value-{pointer}")))
                    .outline()
                    .small()
                    .label(format!("Add {noun}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let next = Value::Array(longer.clone());
                        this.apply_form_value(&target, &pointer, next, window, cx);
                    })),
            ),
        )
        .into_any_element()
    }

    /// A list of small forms, with a button to add and remove entries.
    #[allow(clippy::too_many_arguments)]
    fn param_rows(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        param: &'static Param,
        noun: &'static str,
        columns: &'static [Param],
        held: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = held.and_then(Value::as_array).cloned().unwrap_or_default();
        let mut list = div().flex().flex_col().gap_2();
        for (index, row) in rows.iter().enumerate() {
            let fields = self.param_fields(
                target,
                &format!("{pointer}/{index}"),
                columns,
                row,
                window,
                cx,
            );
            let mut without = rows.clone();
            without.remove(index);
            let (target, pointer) = (target.clone(), pointer.to_owned());
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(color(LINE))
                    .child(fields)
                    .child(
                        div().flex().justify_end().child(
                            Button::new(SharedString::from(format!(
                                "remove-row-{pointer}-{index}"
                            )))
                            .ghost()
                            .small()
                            .label(format!("Remove {noun}"))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    // The entries below move up, so their inputs must be rebuilt.
                                    this.forget_form_inputs();
                                    this.apply_form_value(
                                        &target,
                                        &pointer,
                                        Value::Array(without.clone()),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        ),
                    ),
            );
        }
        let mut with_row = rows;
        with_row.push(Value::Object(Map::new()));
        let (target, pointer) = (target.clone(), pointer.to_owned());
        labelled(
            param.label,
            list.child(
                div().flex().child(
                    Button::new(SharedString::from(format!("add-row-{pointer}")))
                        .outline()
                        .small()
                        .label(format!("Add {noun}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_form_value(
                                &target,
                                &pointer,
                                Value::Array(with_row.clone()),
                                window,
                                cx,
                            );
                        })),
                ),
            ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params;

    #[test]
    fn switching_the_action_replaces_a_choice_it_does_not_offer() {
        let params = params::core("crypto").unwrap();
        let mut values = json!({"action": "hash", "type": "uuid"});
        settle(params, &mut values);
        assert_eq!(values["type"], "SHA256");
    }

    #[test]
    fn parameters_written_as_lines_keep_their_types() {
        let held = json!({"operation": "post", "channel": "#general", "id": "7", "limit": 7});
        let written = lines_of(Some(&held), &["operation"], true);
        assert_eq!(written, "channel: #general\nid: \"7\"\nlimit: 7");
        assert_eq!(
            crate::forms::read_lines(&written, true),
            json!({"channel": "#general", "id": "7", "limit": 7})
        );
    }

    #[test]
    fn every_default_setting_of_a_core_node_has_a_field() {
        let mut missing = Vec::new();
        let databases = crate::catalog::NODE_TYPES
            .iter()
            .filter(|node| {
                matches!(node.ows, crate::catalog::Ows::Core(name) if ["postgres", "mysql", "sqlite", "microsoftSql", "oracle", "redis", "mongodb"].contains(&name))
            })
            .map(|node| {
                let definition = crate::catalog::node_definition(node);
                (node.label, json!({"do": [{ "query": definition }]}).to_string())
            });
        for (label, source) in crate::core_node_workflows().into_iter().chain(databases) {
            let workflow: Value = serde_json::from_str(&source).unwrap();
            let task = workflow["do"][0]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap();
            let Some(name) = task["call"]
                .as_str()
                .and_then(|call| call.strip_prefix("core."))
            else {
                continue;
            };
            if name == "noop" {
                continue;
            }
            let Some(params) = params::core(name) else {
                missing.push(format!("{label}: no settings at all"));
                continue;
            };
            for key in task["with"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, _)| key)
            {
                // A setting with fields below it, such as `startAfter/column`, has them.
                if !params.iter().any(|param| param.key == key) {
                    missing.push(format!("{label}: {key}"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "settings without a field:\n{}",
            missing.join("\n")
        );
    }
}
