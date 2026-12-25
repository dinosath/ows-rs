//! The node settings form: the fields of a task or trigger as inputs, a JSON view for anything
//! the form does not list, and the Database Trigger settings. Every change is written straight
//! back into the definition, as in the Dioxus editor.

use crate::document::*;
use crate::theme::*;
use crate::{FieldKind, FormTarget, WorkflowEditor, icon_el};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement as _,
    SharedString, Styled as _, Window, div,
};
use serde_json::{Value, json};

/// Escapes one key for use in a JSON pointer.
pub(crate) fn pointer_escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub(crate) fn child_pointer(parent: &str, key: &str) -> String {
    format!("{parent}/{}", pointer_escape(key))
}

/// What typed text means for a field of this kind, or `None` while it means nothing yet.
fn read_field(kind: FieldKind, raw: String) -> Option<Value> {
    Some(match kind {
        FieldKind::Text | FieldKind::Secret | FieldKind::Item(_) => Value::String(raw),
        FieldKind::Integer => Value::from(raw.trim().parse::<i64>().ok()?),
        FieldKind::Decimal => {
            Value::Number(serde_json::Number::from_f64(raw.trim().parse().ok()?)?)
        }
        FieldKind::Loose => raw
            .trim()
            .parse::<i64>()
            .map_or_else(|_| Value::String(raw.clone()), Value::from),
        FieldKind::Lines => Value::Array(
            raw.lines()
                .filter(|line| !line.is_empty())
                .map(|line| Value::String(line.to_owned()))
                .collect(),
        ),
        FieldKind::Optional { .. } if raw.trim().is_empty() => Value::Null,
        FieldKind::Optional { json: false, .. } => Value::String(raw),
        FieldKind::Optional { .. } if raw.trim_start().starts_with("${") => Value::String(raw),
        FieldKind::Optional { .. } => serde_json::from_str(&raw).ok()?,
        FieldKind::Json if raw.trim().is_empty() => Value::Object(serde_json::Map::new()),
        FieldKind::Json if raw.trim_start().starts_with("${") => Value::String(raw),
        FieldKind::Extra(_) => read_lines(&raw, true),
        FieldKind::Json => serde_json::from_str(&raw).ok()?,
    })
}

/// Reads `name: value` lines. A line without a colon is still being typed and is left out.
/// With `typed`, a value that reads as JSON is that value rather than its text.
pub(crate) fn read_lines(raw: &str, typed: bool) -> Value {
    let mut fields = serde_json::Map::new();
    for line in raw.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() {
            continue;
        }
        let value = typed
            .then(|| serde_json::from_str(value).ok())
            .flatten()
            .unwrap_or_else(|| Value::String(value.to_owned()));
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// Removes what `pointer` names, then each object that leaves empty, as far as the first
/// `keep` steps of the pointer.
pub(crate) fn take_out(root: &mut Value, pointer: &str, keep: usize) {
    let Some((parent, key)) = pointer.rsplit_once('/') else {
        return;
    };
    let key = key.replace("~1", "/").replace("~0", "~");
    let Some(object) = root.pointer_mut(parent).and_then(Value::as_object_mut) else {
        return;
    };
    object.remove(&key);
    if object.is_empty() && parent.matches('/').count() > keep {
        take_out(root, parent, keep);
    }
}

/// Sets the value at `pointer`, adding the objects and the key on the way when they are missing.
fn put(root: &mut Value, pointer: &str, value: Value) -> bool {
    if let Some(slot) = root.pointer_mut(pointer) {
        *slot = value;
        return true;
    }
    let Some((parent, key)) = pointer.rsplit_once('/') else {
        return false;
    };
    let key = key.replace("~1", "/").replace("~0", "~");
    if root.pointer(parent).is_none() && !put(root, parent, Value::Object(serde_json::Map::new())) {
        return false;
    }
    match root.pointer_mut(parent).and_then(Value::as_object_mut) {
        Some(object) => {
            object.insert(key, value);
            true
        }
        None => false,
    }
}

/// A stable key for the inputs of one node or trigger.
fn target_key(target: &FormTarget) -> String {
    match target {
        FormTarget::Task(name) => format!("task:{name}"),
        FormTarget::Trigger(index) => format!("trigger:{index}"),
    }
}

const METHODS: [&str; 7] = ["get", "post", "put", "patch", "delete", "head", "options"];

impl WorkflowEditor {
    /// Writes `value` at `pointer` inside the task or trigger that `target` names. An empty
    /// pointer replaces the whole body. A call task keeps its `call` target when its body is
    /// replaced, because the form does not show that key.
    pub(crate) fn apply_form_value(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        mut value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.document();
        let mut doc = before.clone();
        match target {
            FormTarget::Task(name) => {
                let Some(index) = doc["do"].as_array().and_then(|tasks| {
                    tasks
                        .iter()
                        .position(|task| task_name(task).as_deref() == Some(name.as_str()))
                }) else {
                    return;
                };
                let Some(mut definition) = task_definition(&doc["do"][index]) else {
                    return;
                };
                if pointer.is_empty() {
                    if let (Some(call), Value::Object(fields)) =
                        (definition.get("call").cloned(), &mut value)
                    {
                        fields.entry("call").or_insert(call);
                    }
                    definition = value;
                } else {
                    if !put(&mut definition, pointer, value) {
                        return;
                    }
                }
                replace_task_definition(&mut doc, index, name, definition);
            }
            FormTarget::Trigger(index) => {
                let Some(trigger) = doc["document"]["metadata"]["triggers"]
                    .as_array_mut()
                    .and_then(|t| t.get_mut(*index))
                else {
                    return;
                };
                if pointer.is_empty() {
                    *trigger = value;
                } else {
                    let Some(slot) = trigger.pointer_mut(pointer) else {
                        return;
                    };
                    *slot = value;
                }
            }
        }
        if doc != before {
            self.commit(&doc, window, cx);
        }
    }

    /// Writes what a field holds, taking an emptied optional setting out of the task.
    pub(crate) fn apply_field(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        kind: FieldKind,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let FieldKind::Item(index) = kind {
            return self.apply_item(target, pointer, index, value, window, cx);
        }
        let FieldKind::Optional { keep, .. } = kind else {
            return self.apply_form_value(target, pointer, value, window, cx);
        };
        if !value.is_null() {
            return self.apply_form_value(target, pointer, value, window, cx);
        }
        let FormTarget::Task(name) = target else {
            return;
        };
        let before = self.document();
        let mut doc = before.clone();
        let Some(index) = doc["do"].as_array().and_then(|tasks| {
            tasks
                .iter()
                .position(|task| task_name(task).as_deref() == Some(name.as_str()))
        }) else {
            return;
        };
        let Some(mut definition) = task_definition(&doc["do"][index]) else {
            return;
        };
        take_out(&mut definition, pointer, keep);
        replace_task_definition(&mut doc, index, name, definition);
        if doc != before {
            self.commit(&doc, window, cx);
        }
    }

    /// Writes one entry of a list of values. The entries that were not typed in keep their
    /// types, and a list written as one text becomes a list.
    fn apply_item(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        index: usize,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (FormTarget::Task(name), Some((list, _))) = (target, pointer.rsplit_once('/')) else {
            return;
        };
        let document = self.document();
        let held = document["do"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|task| task_name(task).as_deref() == Some(name.as_str()))
            .and_then(task_definition)
            .and_then(|definition| definition.pointer(list).cloned());
        let mut values = entries(held.as_ref());
        let Some(slot) = values.get_mut(index) else {
            return;
        };
        *slot = value;
        self.apply_form_value(target, list, Value::Array(values), window, cx);
    }

    /// A single-line input for a scalar field. It is made once and kept, so typing keeps its place.
    pub(crate) fn form_input(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        text: String,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let key = format!("{}|{pointer}", target_key(target));
        if let Some((entity, _)) = self.form_inputs.get(&key) {
            return entity.clone();
        }
        let entity = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter a value")
                .masked(kind == FieldKind::Secret)
        });
        entity.update(cx, |state, cx| state.set_value(text, window, cx));
        let (target_owned, pointer_owned) = (target.clone(), pointer.to_owned());
        let subscription = cx.subscribe_in(
            &entity,
            window,
            move |this, state, event: &InputEvent, window, cx| {
                // Focus alone changes nothing, and must not add a setting that is not there.
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let raw = state.read(cx).value().to_string();
                let Some(value) = read_field(kind, raw) else {
                    return;
                };
                this.apply_field(&target_owned, &pointer_owned, kind, value, window, cx);
            },
        );
        self.form_inputs.insert(key, (entity.clone(), subscription));
        entity
    }

    /// A multi-line field, kept like [`Self::form_input`].
    pub(crate) fn form_area(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        text: String,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let key = format!("{}|{pointer}", target_key(target));
        if let Some((entity, _)) = self.form_areas.get(&key) {
            return entity.clone();
        }
        let entity = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        entity.update(cx, |state, cx| state.set_value(text, window, cx));
        let (target_owned, pointer_owned) = (target.clone(), pointer.to_owned());
        let subscription = cx.subscribe_in(
            &entity,
            window,
            move |this, state, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let raw = state.read(cx).value().to_string();
                match read_field(kind, raw) {
                    Some(mut value) => {
                        if let FieldKind::Extra(kept) = kind {
                            this.keep_fields(&target_owned, &pointer_owned, kept, &mut value);
                        }
                        this.apply_field(&target_owned, &pointer_owned, kind, value, window, cx)
                    }
                    // Redraw, so the panel can say the text is not saved yet.
                    None => cx.notify(),
                }
            },
        );
        self.form_areas.insert(key, (entity.clone(), subscription));
        entity
    }

    /// Adds to `value` the keys of the object at `pointer` that other fields edit.
    fn keep_fields(&self, target: &FormTarget, pointer: &str, kept: &[&str], value: &mut Value) {
        let FormTarget::Task(name) = target else {
            return;
        };
        let document = self.document();
        let Some(definition) = document["do"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|task| task_name(task).as_deref() == Some(name.as_str()))
            .and_then(task_definition)
        else {
            return;
        };
        let Some(fields) = value.as_object_mut() else {
            return;
        };
        for key in kept {
            if let Some(held) = definition
                .pointer(pointer)
                .and_then(|object| object.get(key))
            {
                fields.insert((*key).to_owned(), held.clone());
            }
        }
    }

    /// Drops the kept inputs, so the form is filled from the definition again.
    pub(crate) fn forget_form_inputs(&mut self) {
        self.form_inputs.clear();
        self.form_areas.clear();
    }

    /// One value of a task or trigger, as a control for its kind: text, number, switch, list,
    /// object, or the HTTP method picker.
    pub(crate) fn value_form(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        key: &str,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match value {
            Value::Object(fields) => {
                let mut section = div().flex().flex_col().gap_2();
                let mut heading = div().flex().items_center().justify_between().child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_sm()
                        .child(form_field_label(key)),
                );
                let mut with_field = fields.clone();
                let mut index = fields.len() + 1;
                let mut new_key = format!("field_{index}");
                while with_field.contains_key(&new_key) {
                    index += 1;
                    new_key = format!("field_{index}");
                }
                with_field.insert(new_key, Value::String(String::new()));
                let (add_target, add_pointer) = (target.clone(), pointer.to_owned());
                heading = heading.child(
                    Button::new(SharedString::from(format!("add-field-{pointer}")))
                        .ghost()
                        .small()
                        .label("+ Add field")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_form_value(
                                &add_target,
                                &add_pointer,
                                Value::Object(with_field.clone()),
                                window,
                                cx,
                            );
                        })),
                );
                section = section.child(heading);
                let drawn =
                    |key: &String| !self.drawn_elsewhere.contains(&child_pointer(pointer, key));
                if !fields.keys().any(drawn) {
                    section = section.child(
                        div()
                            .text_sm()
                            .text_color(color(MUTED))
                            .child("No fields yet. Add a field to configure this option."),
                    );
                }
                for (child_key, child) in fields.iter() {
                    let child_path = child_pointer(pointer, child_key);
                    if self.drawn_elsewhere.contains(&child_path) {
                        continue;
                    }
                    let child_form =
                        self.value_form(target, &child_path, child_key, child, window, cx);
                    let mut without = fields.clone();
                    without.remove(child_key);
                    let (remove_target, remove_pointer) = (target.clone(), pointer.to_owned());
                    section =
                        section.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(child_form))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "remove-field-{pointer}-{child_key}"
                                    )))
                                    .ghost()
                                    .small()
                                    .icon(icon_el("icons/x.svg", 14.0, TEXT))
                                    .tooltip("Remove field")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_form_value(
                                            &remove_target,
                                            &remove_pointer,
                                            Value::Object(without.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        );
                }
                wrap_section(section).into_any_element()
            }
            Value::Array(items) => {
                let mut with_item = items.clone();
                with_item.push(
                    items
                        .first()
                        .map(default_form_value)
                        .unwrap_or_else(|| json!({})),
                );
                let (add_target, add_pointer) = (target.clone(), pointer.to_owned());
                let mut section = div().flex().flex_col().gap_2().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_sm()
                                .child(form_field_label(key)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("add-item-{pointer}")))
                                .ghost()
                                .small()
                                .label("+ Add item")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_form_value(
                                        &add_target,
                                        &add_pointer,
                                        Value::Array(with_item.clone()),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                );
                if items.is_empty() {
                    section = section.child(
                        div()
                            .text_sm()
                            .text_color(color(MUTED))
                            .child("No items yet. Add an item to configure this list."),
                    );
                }
                for (index, item) in items.iter().enumerate() {
                    let item_path = child_pointer(pointer, &index.to_string());
                    let item_form = self.value_form(
                        target,
                        &item_path,
                        &format!("Item {}", index + 1),
                        item,
                        window,
                        cx,
                    );
                    let mut without = items.clone();
                    without.remove(index);
                    let (remove_target, remove_pointer) = (target.clone(), pointer.to_owned());
                    section =
                        section.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(item_form))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "remove-item-{pointer}-{index}"
                                    )))
                                    .ghost()
                                    .small()
                                    .label("Remove")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_form_value(
                                            &remove_target,
                                            &remove_pointer,
                                            Value::Array(without.clone()),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        );
                }
                wrap_section(section).into_any_element()
            }
            Value::String(text) if key == "method" => {
                let mut row = div().flex().flex_wrap().gap_1();
                for method in METHODS {
                    let selected = text.eq_ignore_ascii_case(method);
                    let (method_target, method_pointer) = (target.clone(), pointer.to_owned());
                    let button =
                        Button::new(SharedString::from(format!("method-{pointer}-{method}")))
                            .small()
                            .label(method.to_uppercase())
                            .when(selected, |button| button.primary())
                            .when(!selected, |button| button.outline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_form_value(
                                    &method_target,
                                    &method_pointer,
                                    Value::String(method.to_owned()),
                                    window,
                                    cx,
                                );
                            }));
                    row = row.child(button);
                }
                labelled(form_field_label(key), row).into_any_element()
            }
            Value::String(text) if is_multiline_form_field(key) => {
                let area =
                    self.form_area(target, pointer, text.clone(), FieldKind::Text, window, cx);
                labelled(
                    form_field_label(key),
                    div().w_full().child(crate::tab_through(
                        Textarea::new(&area).aria_label(form_field_label(key)),
                    )),
                )
                .into_any_element()
            }
            Value::String(text) => {
                let input =
                    self.form_input(target, pointer, text.clone(), FieldKind::Text, window, cx);
                labelled(
                    form_field_label(key),
                    Input::new(&input).aria_label(form_field_label(key)),
                )
                .into_any_element()
            }
            Value::Number(number) => {
                let kind = if number.is_i64() {
                    FieldKind::Integer
                } else {
                    FieldKind::Decimal
                };
                let input = self.form_input(target, pointer, number.to_string(), kind, window, cx);
                labelled(
                    form_field_label(key),
                    Input::new(&input).aria_label(form_field_label(key)),
                )
                .into_any_element()
            }
            Value::Bool(checked) => {
                let (switch_target, switch_pointer) = (target.clone(), pointer.to_owned());
                Checkbox::new(SharedString::from(format!("bool-{pointer}")))
                    .label(form_field_label(key))
                    .checked(*checked)
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        this.apply_form_value(
                            &switch_target,
                            &switch_pointer,
                            Value::Bool(*checked),
                            window,
                            cx,
                        );
                    }))
                    .into_any_element()
            }
            Value::Null => {
                let input =
                    self.form_input(target, pointer, String::new(), FieldKind::Text, window, cx);
                labelled(
                    form_field_label(key),
                    Input::new(&input).aria_label(form_field_label(key)),
                )
                .into_any_element()
            }
        }
    }

    /// The settings of a Database Trigger: its name, table, the events it listens for, and the
    /// last event it heard.
    pub(crate) fn render_trigger_settings(
        &mut self,
        index: usize,
        trigger: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = FormTarget::Trigger(index);
        let name = trigger["name"]
            .as_str()
            .unwrap_or("Database Trigger")
            .to_owned();
        let table = trigger["table"].as_str().unwrap_or("").to_owned();
        let events: Vec<String> = trigger["events"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_else(|| vec!["INSERT".into(), "UPDATE".into(), "DELETE".into()]);
        let name_input = self.form_input(&target, "/name", name, FieldKind::Text, window, cx);

        let mut tables_row = div().flex().flex_wrap().gap_1();
        let mut options: Vec<String> = self.database_tables.clone();
        if !table.is_empty() && !options.contains(&table) {
            options.insert(0, table.clone());
        }
        for candidate in options {
            let selected = candidate == table;
            let (choice_target, candidate_name) = (target.clone(), candidate.clone());
            tables_row = tables_row.child(
                Button::new(SharedString::from(format!("table-{candidate}")))
                    .small()
                    .label(candidate.clone())
                    .when(selected, |button| button.primary())
                    .when(!selected, |button| button.outline())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_form_value(
                            &choice_target,
                            "/table",
                            Value::String(candidate_name.clone()),
                            window,
                            cx,
                        );
                    })),
            );
        }
        if self.database_tables.is_empty() && table.is_empty() {
            tables_row = tables_row.child(
                div()
                    .text_sm()
                    .text_color(color(MUTED))
                    .child("No tables are connected yet."),
            );
        }

        let mut operations = div().flex().flex_col().gap_2();
        for operation in ["INSERT", "UPDATE", "DELETE"] {
            let checked = events.iter().any(|event| event == operation);
            let (op_target, op_events) = (target.clone(), events.clone());
            operations = operations.child(
                Checkbox::new(SharedString::from(format!("event-{operation}")))
                    .label(operation)
                    .checked(checked)
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        let mut next: Vec<String> = op_events
                            .iter()
                            .filter(|event| event.as_str() != operation)
                            .cloned()
                            .collect();
                        if *checked {
                            next.push(operation.to_owned());
                        }
                        let value = Value::Array(next.into_iter().map(Value::String).collect());
                        this.apply_form_value(&op_target, "/events", value, window, cx);
                    })),
            );
        }

        let listen_table = table.clone();
        let listening = self.database_listening;
        let output = self.database_event.clone();
        let output_panel = match output {
            Some(text) => div()
                .p_3()
                .rounded_md()
                .bg(tint(0x15171aff))
                .text_sm()
                .child(text),
            None => div()
                .p_3()
                .text_sm()
                .text_color(color(MUTED))
                .child(if listening {
                    format!("Waiting for a database change in {table}.")
                } else {
                    "Listen for a test event to preview the row-change payload.".to_owned()
                }),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(labelled("Node name", Input::new(&name_input).aria_label("Node name")))
            .child(labelled("Table", tables_row))
            .child(labelled("Listen for", operations))
            .child(
                Button::new("listen-test-event")
                    .outline()
                    .label(if listening { "Listening…" } else { "Listen for test event" })
                    .disabled(listen_table.is_empty() || listening)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(crate::EditorEvent::ListenDatabaseEvent(listen_table.clone()));
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(color(MUTED))
                    .child("The event payload is available to workflow tasks as database.table, database.operation, database.old, and database.new."),
            )
            .child(output_panel)
            .into_any_element()
    }
}

fn wrap_section(section: gpui_kit::Div) -> gpui_kit::Div {
    section
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(color(LINE))
}

/// A field label above its control.
pub(crate) fn labelled(label: impl Into<SharedString>, control: impl IntoElement) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(color(MUTED)).child(label.into()))
        .child(control)
}

/// The entries of a list of values. A workflow may also write them as one text, separated by
/// commas outside brackets, where the `=` of an n8n expression stands for each of them.
pub(crate) fn entries(held: Option<&Value>) -> Vec<Value> {
    let source = match held {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(values)) => return values.clone(),
        Some(Value::String(source)) if source.trim().is_empty() => return Vec::new(),
        Some(Value::String(source)) => source,
        Some(other) => return vec![other.clone()],
    };
    let template = source.strip_prefix('=').filter(|rest| rest.contains("{{"));
    let text = template.unwrap_or(source);
    let (mut parts, mut depth, mut start) = (Vec::new(), 0_i32, 0);
    for (at, character) in text.char_indices() {
        match character {
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            ',' if depth <= 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
        .into_iter()
        .map(|part| match part.trim() {
            part if template.is_some() && part.contains("{{") => Value::String(format!("={part}")),
            part => Value::String(part.to_owned()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_that_is_not_in_the_task_yet_is_added() {
        let mut task = json!({"call": "core.jwt"});
        assert!(put(&mut task, "/with/claims", json!({"sub": "a"})));
        assert!(put(&mut task, "/with/operation", json!("sign")));
        assert_eq!(
            task,
            json!({"call": "core.jwt", "with": {"claims": {"sub": "a"}, "operation": "sign"}})
        );
    }

    #[test]
    fn an_emptied_setting_is_taken_out_with_what_it_leaves_empty() {
        let mut task = json!({"run": {"container": {"image": "a", "lifetime": {"after": "PT1S"}}}});
        take_out(&mut task, "/run/container/lifetime/after", 1);
        assert_eq!(task, json!({"run": {"container": {"image": "a"}}}));
        // The object the settings hang from stays, empty or not.
        let mut task = json!({"try": [], "catch": {"then": "end"}});
        take_out(&mut task, "/catch/then", 1);
        assert_eq!(task, json!({"try": [], "catch": {}}));
        let optional = FieldKind::Optional {
            keep: 1,
            json: false,
        };
        assert_eq!(read_field(optional, "  ".into()), Some(Value::Null));
        assert_eq!(read_field(optional, "end".into()), Some(json!("end")));
    }

    #[test]
    fn typed_text_becomes_the_value_its_field_holds() {
        let read = |kind, raw: &str| read_field(kind, raw.to_owned());
        assert_eq!(read(FieldKind::Loose, "3"), Some(json!(3)));
        assert_eq!(
            read(FieldKind::Loose, "${ .count }"),
            Some(json!("${ .count }"))
        );
        assert_eq!(read(FieldKind::Lines, "a\n\nb"), Some(json!(["a", "b"])));
        assert_eq!(
            entries(Some(&json!("={{ $json.a }}, {{ [1, 2] }}, x"))),
            [json!("={{ $json.a }}"), json!("={{ [1, 2] }}"), json!("x")]
        );
        assert_eq!(
            entries(Some(&json!(["a, b", 5]))),
            [json!("a, b"), json!(5)]
        );
        assert_eq!(read(FieldKind::Json, "${ . }"), Some(json!("${ . }")));
        assert_eq!(read(FieldKind::Json, "{\"id\": 1}"), Some(json!({"id": 1})));
        // Half-typed JSON is not saved over what was there.
        assert_eq!(read(FieldKind::Json, "{\"id\":"), None);
    }
}
