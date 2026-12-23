//! Run results: the logs drawer under the canvas, the execution history of the Executions tab,
//! and the step logs (input and output of each step) that both show.

use crate::document::*;
use crate::pressable;
use crate::theme::*;
use crate::{Drag, Tab, WorkflowEditor, WorkflowExecutionRecord, icon_el};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use serde_json::Value;

fn status_text(status: &str) -> &'static str {
    status_label(status)
}

fn status_hex(status: &str) -> u32 {
    match status {
        "succeeded" | "success" => SUCCESS,
        "running" => RUNNING,
        _ => DANGER,
    }
}

pub(crate) const MIN_LOGS_HEIGHT: f32 = 150.0;
pub(crate) const MAX_LOGS_HEIGHT: f32 = 700.0;

impl WorkflowEditor {
    /// Makes the logs drawer taller by `step`, within its limits.
    pub(crate) fn resize_logs(&mut self, step: f32) {
        self.logs_height = (self.logs_height + step).clamp(MIN_LOGS_HEIGHT, MAX_LOGS_HEIGHT);
    }

    /// The record of the current run, while there is one to show in the drawer.
    pub(crate) fn editor_records(&self) -> Vec<WorkflowExecutionRecord> {
        let execution = &self.execution;
        if !(execution.running || execution.execution_id.is_some() || execution.error.is_some()) {
            return Vec::new();
        }
        vec![WorkflowExecutionRecord {
            execution_id: execution
                .execution_id
                .clone()
                .unwrap_or_else(|| "current".to_owned()),
            status: execution.status.clone().unwrap_or_else(|| {
                if execution.running {
                    "running".to_owned()
                } else {
                    "failed".to_owned()
                }
            }),
            started_at: execution.started_at.clone().unwrap_or_default(),
            duration_ms: execution.duration_ms,
            input_json: execution
                .input_json
                .clone()
                .unwrap_or_else(|| "{}".to_owned()),
            output_json: execution.output.clone(),
            error: execution.error.clone(),
            steps: execution.steps.clone(),
        }]
    }

    /// The logs drawer under the editor: a bar that opens it, and its logs when open.
    pub(crate) fn render_logs_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.logs_open;
        let height = if open { self.logs_height } else { 34.0 };
        let mut footer = div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(height))
            .border_t_1()
            .border_color(color(LINE))
            .bg(color(TOOLBAR))
            .overflow_hidden();
        if open {
            footer = footer.child(
                div()
                    .id("logs-resize")
                    .focusable()
                    .tab_stop(true)
                    .role(Role::Splitter)
                    .aria_label("Height of the logs, up and down arrows change it")
                    .focus_visible(|style| style.bg(color(ACCENT)))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        let step = match event.keystroke.key.as_str() {
                            "up" => 24.0,
                            "down" => -24.0,
                            _ => return,
                        };
                        this.resize_logs(step);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .absolute()
                    .top(px(-3.))
                    .left_0()
                    .right_0()
                    .h(px(7.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.drag = Some(Drag::Logs {
                                pointer_y: f32::from(event.position.y),
                                start_height: this.logs_height,
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .left(px(0.))
                            .right(px(0.))
                            .mx_auto()
                            .w(px(48.))
                            .h(px(3.))
                            .rounded_md()
                            .bg(color(EDGE)),
                    ),
            );
        }
        footer = footer.child(
            pressable(div().id("logs-toggle"), "Logs")
                .aria_expanded(open)
                .border_1()
                .border_color(tint(0x00000000))
                .flex()
                .items_center()
                .gap_2()
                .h(px(33.))
                .px_4()
                .text_xs()
                .text_color(color(TEXT_SOFT))
                .cursor_pointer()
                .hover(|style| style.bg(tint(0x22252aff)).text_color(color(TEXT)))
                .child("Logs")
                .child(icon_el(
                    if open {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-up.svg"
                    },
                    14.0,
                    TEXT_SOFT,
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.logs_open = !this.logs_open;
                    cx.notify();
                })),
        );
        if open {
            let records = self.editor_records();
            footer = footer.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(color(LINE))
                    .child(self.render_logs(
                        &records,
                        "Run the workflow to see its logs here.",
                        self.logs_run.clone(),
                        cx,
                        false,
                    )),
            );
        }
        footer
    }

    /// The Executions tab's list of runs, newest first.
    pub(crate) fn render_execution_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_id = self
            .execution_run
            .clone()
            .or_else(|| self.history.first().map(|r| r.execution_id.clone()));
        let mut items = div()
            .id("execution-items")
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .overflow_y_scroll();
        if self.history.is_empty() {
            items = items.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(color(MUTED))
                    .child("No executions yet."),
            );
        }
        for record in &self.history {
            let selected = selected_id.as_deref() == Some(record.execution_id.as_str());
            let id = record.execution_id.clone();
            items = items.child(
                pressable(
                    div().id(SharedString::from(format!("run-{}", record.execution_id))),
                    format!(
                        "Run of {}, {}",
                        record.started_at,
                        status_text(&record.status)
                    ),
                )
                .aria_selected(selected)
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(color(if selected { 0x3c424b } else { TOOLBAR }))
                .when(selected, |item| item.bg(color(0x24282e)))
                .hover(|style| style.bg(color(0x24282e)))
                .cursor_pointer()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .w(px(8.))
                                .h(px(8.))
                                .rounded_full()
                                .bg(color(status_hex(&record.status))),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(record.started_at.clone()),
                        ),
                )
                .child(div().text_xs().text_color(color(MUTED)).child(format!(
                    "{} · {}",
                    status_text(&record.status),
                    format_duration(record.duration_ms)
                )))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.execution_run = Some(id.clone());
                    this.execution_node = None;
                    this.logs_step = None;
                    cx.notify();
                })),
            );
        }
        div()
            .w(px(250.))
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(color(LINE))
            .bg(color(TOOLBAR))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(color(LINE))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Executions"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(MUTED))
                            .child(self.history.len().to_string()),
                    ),
            )
            .child(items)
    }

    /// The selected run's step logs, beside the Executions tab's canvas.
    pub(crate) fn render_execution_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self
            .execution_run
            .clone()
            .or_else(|| self.history.first().map(|r| r.execution_id.clone()));
        div()
            .w(px(420.))
            .flex_none()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(color(LINE))
            .bg(color(PANEL))
            .child(self.render_logs(
                &self.history,
                "Run this workflow to see its execution logs.",
                selected,
                cx,
                true,
            ))
    }

    /// Runs and steps on the left, and the selected step's input or output on the right.
    pub(crate) fn render_logs(
        &self,
        records: &[WorkflowExecutionRecord],
        empty_message: &str,
        selected_run: Option<String>,
        cx: &mut Context<Self>,
        // Steps above the data, for a narrow panel.
        stacked: bool,
    ) -> AnyElement {
        if records.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(color(MUTED))
                .child(icon_el("icons/clock.svg", 22.0, MUTED))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("No execution data"),
                )
                .child(div().text_sm().child(empty_message.to_owned()))
                .into_any_element();
        }
        let record = records
            .iter()
            .find(|record| selected_run.as_deref() == Some(record.execution_id.as_str()))
            .or_else(|| records.first())
            .cloned()
            .expect("records is not empty");
        let step = self
            .logs_step
            .and_then(|index| record.steps.get(index))
            .cloned();
        let detail_title = step
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "When clicking ‘Execute workflow’".to_owned());
        let detail_status = step
            .as_ref()
            .map(|s| s.status.clone())
            .unwrap_or_else(|| record.status.clone());
        let input_data = if step.is_none() {
            Some(record.input_json.clone())
        } else {
            step.as_ref().and_then(|s| s.input_json.clone())
        };
        let output_data = if step.is_none() {
            record.output_json.clone()
        } else {
            step.as_ref().and_then(|s| s.output_json.clone())
        };
        let showing_input = self.logs_input;
        let payload = if showing_input {
            input_data.clone()
        } else {
            output_data.clone()
        };
        let item_count = payload
            .as_deref()
            .map(execution_data_item_count)
            .unwrap_or(0);
        let item_label = if item_count == 1 { "item" } else { "items" };

        // Sidebar: runs when there are several, the run summary, and its steps.
        let mut sidebar = div()
            .id("logs-steps")
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_color(color(LINE))
            .overflow_y_scroll()
            .when(stacked, |side| side.w_full().max_h(px(300.)).border_b_1())
            .when(!stacked, |side| side.w(px(230.)).border_r_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Logs"))
                    .when(records.len() > 1, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(color(MUTED))
                                .child(format!("{} executions", records.len())),
                        )
                    }),
            );
        if records.len() > 1 {
            for run in records {
                let id = run.execution_id.clone();
                let chosen = run.execution_id == record.execution_id;
                sidebar = sidebar.child(
                    pressable(
                        div().id(SharedString::from(format!("logs-run-{}", run.execution_id))),
                        format!("Run {}, {}", run.execution_id, status_text(&run.status)),
                    )
                    .aria_selected(chosen)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(color(if chosen { 0x3c424b } else { TOOLBAR }))
                    .when(chosen, |row| row.bg(color(0x24282e)))
                    .cursor_pointer()
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(status_hex(&run.status)))
                            .child(status_text(&run.status)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("#{}", run.execution_id)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(color(MUTED))
                            .child(run.started_at.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.logs_run = Some(id.clone());
                        this.logs_step = None;
                        this.execution_run = Some(id.clone());
                        this.execution_node = None;
                        cx.notify();
                    })),
                );
            }
        }
        sidebar = sidebar.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .text_color(color(status_hex(&record.status)))
                        .child(status_text(&record.status)),
                )
                .child(
                    div()
                        .text_color(color(MUTED))
                        .child(format!("in {}", format_duration(record.duration_ms))),
                ),
        );
        let mut steps = div().flex().flex_col().gap_1();
        steps = steps.child(step_row(
            "logs-step-start",
            "When clicking ‘Execute workflow’",
            format!(
                "{} in {}",
                status_text(&record.status),
                format_duration(record.duration_ms)
            ),
            self.logs_step.is_none(),
            cx,
            None,
        ));
        for (index, item) in record.steps.iter().enumerate() {
            steps = steps.child(step_row(
                "logs-step",
                &item.name,
                status_text(&item.status).to_owned(),
                self.logs_step == Some(index),
                cx,
                Some((index, item.name.clone())),
            ));
        }
        sidebar = sidebar.child(steps);

        // Detail: the step's title and status, its input or output, and any error.
        let mut tabs = div().flex().gap_1();
        for (label, input) in [("Input", true), ("Output", false)] {
            let active = showing_input == input;
            tabs = tabs.child(
                pressable(
                    div().id(SharedString::from(format!("logs-tab-{label}"))),
                    label,
                )
                .role(Role::Tab)
                .aria_selected(active)
                .border_1()
                .border_color(tint(0x00000000))
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(active, |tab| {
                    tab.bg(tint(0xc8f16912)).text_color(color(ACCENT))
                })
                .when(!active, |tab| tab.text_color(color(MUTED)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.logs_input = input;
                    cx.notify();
                })),
            );
        }
        let mut detail = div()
            .id("logs-detail")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(detail_title))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(color(status_hex(&detail_status)))
                                            .child(status_text(&detail_status)),
                                    )
                                    .child(
                                        div()
                                            .text_color(color(MUTED))
                                            .child(format!("#{}", record.execution_id)),
                                    ),
                            ),
                    )
                    .child(tabs.flex_none()),
            );
        if let Some(error) = record.error.clone() {
            detail = detail.child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(color(DANGER_BORDER))
                    .bg(tint(0x33222299))
                    .text_sm()
                    .text_color(color(DANGER))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Execution failed"),
                    )
                    .child(error),
            );
        }
        detail = detail.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(color(MUTED))
                .child(if showing_input {
                    "Input data"
                } else {
                    "Output data"
                })
                .child(format!("{item_count} {item_label}")),
        );
        let body = match payload {
            None => div()
                .text_sm()
                .text_color(color(MUTED))
                .child(if showing_input {
                    "This step has no input snapshot."
                } else {
                    "This step has no output snapshot."
                })
                .into_any_element(),
            Some(text) => match execution_data_table(&text) {
                // Wide tables scroll sideways; each column keeps a readable width.
                Some((columns, rows)) => div()
                    .id("logs-table")
                    .flex_none()
                    .overflow_x_scroll()
                    .child(data_table(&columns, &rows).min_w(px(120. * columns.len() as f32)))
                    .into_any_element(),
                None => div()
                    .id("logs-payload")
                    .p_3()
                    .rounded_md()
                    .bg(color(CANVAS))
                    .border_1()
                    .border_color(color(LINE))
                    .text_xs()
                    .font_family("JetBrains Mono")
                    .child(format_execution_json(&text))
                    .into_any_element(),
            },
        };
        detail = detail.child(body);

        div()
            .size_full()
            .flex()
            .when(stacked, |panel| panel.flex_col())
            .overflow_hidden()
            .child(sidebar)
            .child(detail)
            .into_any_element()
    }

    /// Moves a task one place up or down in the task list.
    pub(crate) fn move_task(
        &mut self,
        index: usize,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut doc = self.document();
        let mut tasks = doc["do"].as_array().cloned().unwrap_or_default();
        let target = index as isize + delta;
        if target < 0 || target as usize >= tasks.len() || index >= tasks.len() {
            return;
        }
        tasks.swap(index, target as usize);
        doc["do"] = Value::Array(tasks);
        self.selected_index = target as usize;
        self.commit(&doc, window, cx);
    }

    /// Selects a step, or the run itself when `step` is None.
    pub(crate) fn select_step(&mut self, step: Option<(usize, String)>, cx: &mut Context<Self>) {
        match step {
            Some((index, name)) => {
                self.logs_step = Some(index);
                self.logs_input = false;
                if self.tab == Tab::Executions {
                    self.execution_node = Some(name);
                }
            }
            None => {
                self.logs_step = None;
                self.logs_input = false;
                self.execution_node = None;
            }
        }
        cx.notify();
    }
}

/// One row of the step list. Clicking it selects the step (or the run, with no step).
fn step_row(
    prefix: &str,
    title: &str,
    subtitle: String,
    selected: bool,
    cx: &mut Context<WorkflowEditor>,
    step: Option<(usize, String)>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let id = match &step {
        Some((index, _)) => SharedString::from(format!("{prefix}-{index}")),
        None => SharedString::from(prefix.to_owned()),
    };
    pressable(div().id(id), format!("Step {title}, {subtitle}"))
        .aria_selected(selected)
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(color(if selected { 0x3c424b } else { TOOLBAR }))
        .when(selected, |row| row.bg(color(0x24282e)))
        .cursor_pointer()
        .hover(|style| style.bg(color(0x24282e)))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .overflow_hidden()
                .child(title.to_owned()),
        )
        .child(div().text_xs().text_color(color(MUTED)).child(subtitle))
        .on_click(cx.listener(move |this, _, _, cx| this.select_step(step.clone(), cx)))
}

/// A table of rows, for JSON arrays of objects.
fn data_table(columns: &[String], rows: &[Vec<String>]) -> gpui_kit::Div {
    let mut table = div()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(color(LINE))
        .overflow_hidden();
    let mut header = div().flex().bg(color(CANVAS));
    for column in columns {
        header = header.child(
            div()
                .flex_1()
                .min_w(px(120.))
                .px_2()
                .py_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .child(column.clone()),
        );
    }
    table = table.child(header);
    for row in rows {
        let mut line = div().flex().border_t_1().border_color(color(LINE));
        for cell in row {
            line = line.child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .child(cell.clone()),
            );
        }
        table = table.child(line);
    }
    table
}
