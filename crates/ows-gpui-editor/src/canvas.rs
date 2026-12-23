//! The node canvas: the grid, the tasks and triggers as nodes with their ports, the connections
//! between them, the zoom controls, and the mouse and keyboard gestures that move, link and
//! select them.

use crate::catalog::{badge_color, badge_text};
use crate::document::*;
use crate::keyboard::{Card, card_key};
use crate::theme::*;
use crate::{
    Drag, EditorEvent, Layout, Pending, Polyline, Tab, WorkflowEditor, icon_el, icon_tool,
    pressable,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AccessibleAction, App, Bounds, ClickEvent, Context, Entity, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    ParentElement as _, PathBuilder, Role, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, fill, point, px, size,
};
use serde_json::Value;

/// Size of a node card in canvas units.
pub(crate) const NODE_WIDTH: f64 = 132.0;
pub(crate) const NODE_HEIGHT: f64 = 96.0;
/// Zoom limits and steps, in percent.
pub(crate) const MIN_ZOOM: i32 = 40;
const MAX_ZOOM: i32 = 160;
const ZOOM_STEP: i32 = 10;
/// The spacing of the dot grid, in pixels on screen.
const GRID: f64 = 22.0;
/// How close, in pixels, a click must be to a connection to select it.
const EDGE_HIT: f32 = 8.0;

/// One connection as drawn: its screen polyline and its colour.
struct Edge {
    from: String,
    to: String,
    points: Vec<(f32, f32)>,
    color: u32,
}

/// Points of a cubic link from `start` to `end`, sampled along its curve. Same curve as the
/// Dioxus editor's connector.
fn link_points(start: (f64, f64), end: (f64, f64)) -> Vec<(f64, f64)> {
    let control = ((end.0 - start.0).abs() * 0.45).max(35.0);
    let (c1, c2) = ((start.0 + control, start.1), (end.0 - control, end.1));
    (0..=24)
        .map(|step| {
            let t = step as f64 / 24.0;
            let u = 1.0 - t;
            (
                u * u * u * start.0
                    + 3.0 * u * u * t * c1.0
                    + 3.0 * u * t * t * c2.0
                    + t * t * t * end.0,
                u * u * u * start.1
                    + 3.0 * u * u * t * c1.1
                    + 3.0 * u * t * t * c2.1
                    + t * t * t * end.1,
            )
        })
        .collect()
}

fn distance_to_polyline(point: (f32, f32), points: &[(f32, f32)]) -> f32 {
    points
        .windows(2)
        .map(|pair| {
            let (a, b) = (pair[0], pair[1]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length_sq = (dx * dx + dy * dy).max(f32::EPSILON);
            let t = (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / length_sq).clamp(0.0, 1.0);
            let (px_, py_) = (a.0 + dx * t - point.0, a.1 + dy * t - point.1);
            (px_ * px_ + py_ * py_).sqrt()
        })
        .fold(f32::MAX, f32::min)
}

fn zoomed(zoom: i32, change: i32) -> i32 {
    (zoom + change).clamp(MIN_ZOOM, MAX_ZOOM)
}

impl WorkflowEditor {
    /// The canvas stage: the grid and links, the nodes, the empty state and the zoom controls.
    pub(crate) fn render_stage(
        &mut self,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let scale = self.zoom as f64 / 100.0;
        let pan = self.pan;
        let readonly = self.tab == Tab::Executions;
        let screen =
            move |p: (f64, f64)| ((pan.0 + p.0 * scale) as f32, (pan.1 + p.1 * scale) as f32);

        // Connections, in the order the definition lists them, with the port each one lands on.
        let mut edges: Vec<Edge> = Vec::new();
        for (from, to) in &layout.connections {
            let (source_node, source_port) = split_connection_source(from);
            let Some(source_index) = layout
                .tasks
                .iter()
                .position(|task| task_name(task).as_deref() == Some(source_node))
            else {
                continue;
            };
            let Some(target_index) = layout
                .tasks
                .iter()
                .position(|task| task_name(task).as_deref() == Some(to.as_str()))
            else {
                continue;
            };
            let source_offsets =
                output_port_offsets(node_output_count(&layout.tasks[source_index]));
            let source_offset = source_offsets.get(source_port).copied().unwrap_or(48.0);
            let incoming: Vec<&(String, String)> = layout
                .connections
                .iter()
                .filter(|(_, target)| target == to)
                .collect();
            let port_index = incoming
                .iter()
                .position(|(f, t)| f == from && t == to)
                .unwrap_or(0);
            let input_offsets = input_port_offsets(incoming.len().max(1));
            let input_offset = input_offsets.get(port_index).copied().unwrap_or(48.0);
            let start = (
                layout.positions[source_index].0 + 116.0,
                layout.positions[source_index].1 + source_offset,
            );
            let end = (
                layout.positions[target_index].0 + 16.0,
                layout.positions[target_index].1 + input_offset,
            );
            let points = link_points(start, end).into_iter().map(|(x, y)| {
                let (sx, sy) = screen((x, y));
                (sx, sy)
            });
            edges.push(Edge {
                from: from.clone(),
                to: to.clone(),
                points: points.collect(),
                color: EDGE,
            });
        }
        // A link being dragged from an output port to the pointer.
        let mut preview: Option<Vec<(f32, f32)>> = None;
        if let Some(Drag::Connect {
            start,
            canvas_pointer,
            ..
        }) = self.drag.clone()
        {
            preview = Some(
                link_points(start, canvas_pointer)
                    .into_iter()
                    .map(&screen)
                    .collect(),
            );
        }
        self.edge_polylines = edges
            .iter()
            .map(|edge| ((edge.from.clone(), edge.to.clone()), edge.points.clone()))
            .collect();

        let bounds_cell = self.canvas_bounds.clone();
        let edge_paint: Vec<(Polyline, u32, bool)> = edges
            .iter()
            .map(|edge| {
                let selected = self.selected_connection.as_ref()
                    == Some(&(edge.from.clone(), edge.to.clone()));
                (
                    edge.points.clone(),
                    if selected { ACCENT } else { edge.color },
                    selected,
                )
            })
            .chain(preview.into_iter().map(|points| (points, ACCENT, false)))
            .collect();
        let pan_for_grid = pan;

        let mut stage = div()
            .id("canvas-stage")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(color(CANVAS))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.on_stage_down(event, window, cx);
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.on_stage_wheel(event, cx);
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<gpui_kit::Pixels>, _, window, _| {
                        bounds_cell.set(Some(bounds));
                        // Dot grid, moving with the pan.
                        let offset_x = pan_for_grid.0.rem_euclid(GRID);
                        let offset_y = pan_for_grid.1.rem_euclid(GRID);
                        let width = f32::from(bounds.size.width) as f64;
                        let height = f32::from(bounds.size.height) as f64;
                        let mut y = offset_y;
                        while y < height {
                            let mut x = offset_x;
                            while x < width {
                                let at = point(
                                    bounds.origin.x + px(x as f32),
                                    bounds.origin.y + px(y as f32),
                                );
                                window.paint_quad(fill(
                                    Bounds::new(at, size(px(2.), px(2.))),
                                    color(CANVAS_DOT),
                                ));
                                x += GRID;
                            }
                            y += GRID;
                        }
                        for (points, hex, selected) in &edge_paint {
                            let mut path =
                                PathBuilder::stroke(px(if *selected { 2.5 } else { 2.0 }));
                            if let Some((first, rest)) = points.split_first() {
                                path.move_to(point(
                                    bounds.origin.x + px(first.0),
                                    bounds.origin.y + px(first.1),
                                ));
                                for (x, y) in rest {
                                    path.line_to(point(
                                        bounds.origin.x + px(*x),
                                        bounds.origin.y + px(*y),
                                    ));
                                }
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, color(*hex));
                                }
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );

        // Triggers first, then tasks, so a task card sits above the links it touches.
        for (index, trigger) in layout.triggers.iter().enumerate() {
            if !trigger_kind_is_supported(trigger) {
                continue;
            }
            let (x, y) = screen(layout.trigger_positions[index]);
            let handle = self.card_handle(card_key(layout, Card::Trigger(index)), cx);
            let label = self.card_label(layout, Card::Trigger(index));
            stage = stage.child(
                self.render_trigger_node(index, trigger, x, y, scale, readonly, cx)
                    .track_focus(&handle)
                    .role(Role::Button)
                    .aria_label(label)
                    .focus_visible(|style| style.border_2().border_color(color(ACCENT)))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        this.on_card_key(Card::Trigger(index), event, window, cx);
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.is_keyboard() {
                            this.activate_card(Card::Trigger(index), window, cx);
                        }
                    }))
                    .on_a11y_action(
                        AccessibleAction::Click,
                        a11y_activate(cx.entity(), Card::Trigger(index)),
                    ),
            );
        }
        for (index, task) in layout.tasks.iter().enumerate() {
            if !task_kind_is_supported(task) {
                continue;
            }
            let (x, y) = screen(layout.positions[index]);
            stage = stage.child(
                self.render_task_node(layout, index, task, x, y, scale, readonly, window, cx),
            );
        }

        // What the keys do, shown while the keyboard is on a node.
        let on_card = window
            .focused(cx)
            .is_some_and(|focused| self.is_card_focus(&focused));
        if !readonly
            && (self.connect_from.is_some() || (on_card && window.last_input_was_keyboard()))
        {
            let hint = match &self.connect_from {
                Some(from) => format!(
                    "Connecting from {}. Arrows choose a node, Enter connects, Escape cancels.",
                    split_connection_source(from).0
                ),
                None => {
                    "Arrows move. Enter opens settings. A adds a step. C connects. Delete removes."
                        .to_owned()
                }
            };
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(180.))
                    .right(px(16.))
                    .bottom(px(16.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .border_1()
                            .border_color(color(BORDER))
                            .bg(color(PANEL))
                            .text_xs()
                            .text_color(color(TEXT_SOFT))
                            .child(hint),
                    ),
            );
        }

        // Links and their actions for the selected connection, drawn over the cards.
        if !readonly {
            for (from, to) in layout.connections.iter() {
                if self.selected_connection.as_ref() != Some(&(from.clone(), to.clone())) {
                    continue;
                }
                let mid = self
                    .edge_polylines
                    .iter()
                    .find(|((f, t), _)| f == from && t == to)
                    .and_then(|(_, points)| points.get(points.len() / 2).copied());
                if let Some((mx, my)) = mid {
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(mx - 30.))
                            .top(px(my - 16.))
                            .flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "insert-connection-{from}-{to}"
                                )))
                                .ghost()
                                .small()
                                .icon(icon_el("icons/plus.svg", 15.0, TEXT))
                                .tooltip("Insert node into connection")
                                .on_click({
                                    let (from, to) = (from.clone(), to.clone());
                                    cx.listener(move |this, _, _, cx| {
                                        this.open_palette(
                                            Pending::Insert(from.clone(), to.clone()),
                                            cx,
                                        );
                                    })
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "delete-connection-{from}-{to}"
                                )))
                                .ghost()
                                .small()
                                .icon(icon_el("icons/trash.svg", 15.0, DANGER))
                                .tooltip("Delete connection")
                                .on_click({
                                    let (from, to) = (from.clone(), to.clone());
                                    cx.listener(move |this, _, window, cx| {
                                        let mut doc = this.document();
                                        remove_specific_canvas_connection(&mut doc, &from, &to);
                                        this.selected_connection = None;
                                        this.commit(&doc, window, cx);
                                    })
                                }),
                            ),
                    );
                }
            }
        }

        if layout.tasks.is_empty() && layout.triggers.is_empty() {
            stage = stage.child(self.render_empty_canvas(cx));
        }
        if self.tab == Tab::Editor || self.tab == Tab::Executions {
            stage = stage.child(self.render_zoom_controls(cx));
        }
        let _ = window;
        stage
    }

    fn render_empty_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut column = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(color(MUTED))
            .child(icon_el("icons/workflow.svg", 30.0, MUTED))
            .child(if self.tab == Tab::Executions {
                "This workflow does not contain any executable steps."
            } else {
                "OWS workflows begin with their first declared task."
            });
        if self.tab == Tab::Editor {
            column = column.child(
                Button::new("add-first-task")
                    .primary()
                    .label("Add first task")
                    .icon(icon_el("icons/plus.svg", 15.0, ACCENT_INK))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_palette(Pending::Standalone, cx)),
                    ),
            );
        }
        column
    }

    fn render_zoom_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .left(px(16.))
            .bottom(px(16.))
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(color(0x393e46))
            .bg(tint(0x1b1e23ef))
            .shadow_lg()
            .occlude()
            .child(
                icon_tool("fit-workflow", "icons/maximize.svg", "Fit workflow").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.fit_view_now();
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_tool("zoom-in", "icons/zoom-in.svg", "Zoom in").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.zoom = zoomed(this.zoom, ZOOM_STEP);
                        cx.notify();
                    },
                )),
            )
            .child(
                icon_tool("zoom-out", "icons/zoom-out.svg", "Zoom out").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.zoom = zoomed(this.zoom, -ZOOM_STEP);
                        cx.notify();
                    },
                )),
            )
            .child(
                icon_tool("reset-view", "icons/wand.svg", "Reset view").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.zoom = 100;
                        this.pan = (0.0, 0.0);
                        cx.notify();
                    },
                )),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_trigger_node(
        &self,
        index: usize,
        trigger: &Value,
        x: f32,
        y: f32,
        scale: f64,
        readonly: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let is_database = trigger["type"].as_str() == Some("database");
        let name = trigger["name"]
            .as_str()
            .unwrap_or("Database Trigger")
            .to_owned();
        let detail = if is_database {
            format!(
                "{} · row changes",
                trigger["table"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Select table")
            )
        } else {
            format!(
                "{} · {}",
                trigger["method"].as_str().unwrap_or("GET"),
                trigger["path"].as_str().unwrap_or("/")
            )
        };
        let selected = !readonly && self.selected_trigger == Some(index);
        let mut group = div()
            .id(("trigger", index))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px((NODE_WIDTH * scale) as f32))
            .h(px((NODE_HEIGHT * scale) as f32))
            .rounded(px(10.))
            .border_1()
            .border_color(color(if selected { ACCENT } else { TRIGGER_BORDER }))
            .bg(color(TRIGGER_BG))
            .shadow_md()
            .p_3()
            .when(readonly, |group| group.opacity(0.85))
            .child(port_dot(false, 48.0 * scale as f32, scale as f32));
        let badge = div()
            .border_1()
            .border_color(color(0x424851))
            .bg(tint(0xc8f16912))
            .child(icon_el("icons/radio.svg", 19.0, ACCENT));
        group = card_face(group, badge, name, detail, scale);
        if !readonly {
            group = group.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let handle = this.card_handle(format!("trigger:{index}"), cx);
                    window.focus(&handle, cx);
                    this.selected_trigger = Some(index);
                    this.selected_index = this
                        .selected_index
                        .min(this.document_task_count().saturating_sub(1));
                    this.inspector_open = true;
                    this.more_menu = None;
                    if event.click_count >= 1 {
                        this.edit_error = None;
                    }
                    cx.notify();
                }),
            );
        }
        group
    }

    fn document_task_count(&self) -> usize {
        self.document()["do"].as_array().map_or(0, Vec::len)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_task_node(
        &mut self,
        layout: &Layout,
        index: usize,
        task: &Value,
        x: f32,
        y: f32,
        scale: f64,
        readonly: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let name = task_name(task).unwrap_or_else(|| "Unnamed task".into());
        let definition = task_definition(task).unwrap_or_else(|| serde_json::json!({}));
        let kind = task_type(&definition).unwrap_or("task").to_owned();
        let disabled = node_is_disabled(&layout.doc, &name);
        let selected = !readonly && self.selected_trigger.is_none() && self.selected_index == index;
        let highlighted = readonly && self.execution_node.as_deref() == Some(name.as_str());
        let incoming = layout
            .connections
            .iter()
            .filter(|(_, target)| target == &name)
            .count()
            .max(1);
        let input_offsets = input_port_offsets(incoming);
        let output_count = node_output_count(task);
        let output_offsets = output_port_offsets(output_count);
        let width = (NODE_WIDTH * scale) as f32;
        let height = (NODE_HEIGHT * scale) as f32;

        let border = if highlighted || selected {
            ACCENT
        } else if disabled {
            0x3b4048
        } else {
            NODE_BORDER
        };
        let node_type = read_canvas_node_type(&layout.doc, &name);
        let subtitle = match node_type {
            Some(node) => node.label.to_owned(),
            None => task_subtitle(task, &kind),
        };
        let badge = match node_type {
            Some(node) => div()
                .bg(color(badge_color(node.id)))
                .text_size(px(14.))
                .text_color(color(0xffffff))
                .font_weight(FontWeight::BOLD)
                .child(badge_text(node.label)),
            None => div()
                .border_1()
                .border_color(color(0x424851))
                .bg(tint(0xc8f16912))
                .child(icon_el(
                    &crate::assets::icon_path(node_icon(&kind)),
                    19.0,
                    ACCENT,
                )),
        };
        let hover_group = SharedString::from(format!("node-{index}"));
        let handle = self.card_handle(card_key(layout, Card::Task(index)), cx);
        // A card's buttons are tab stops too, so they show while the keyboard is among them.
        let keyboard_here = handle.contains_focused(window, cx);
        let mut group = div()
            .id(("task", index))
            .track_focus(&handle)
            .role(Role::Button)
            .aria_label(self.card_label(layout, Card::Task(index)))
            .aria_selected(selected)
            .focus_visible(|style| style.border_2().border_color(color(ACCENT)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_card_key(Card::Task(index), event, window, cx);
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.is_keyboard() {
                    this.activate_card(Card::Task(index), window, cx);
                }
            }))
            .on_a11y_action(
                AccessibleAction::Click,
                a11y_activate(cx.entity(), Card::Task(index)),
            )
            .group(hover_group.clone())
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .rounded(px(10.))
            .border_1()
            .border_color(color(border))
            .bg(color(if selected || highlighted {
                0x242b2c
            } else {
                RAISED
            }))
            .shadow_md()
            .when(disabled, |group| group.opacity(0.55));
        group = card_face(group, badge, name.clone(), subtitle, scale);

        for (port, offset) in input_offsets.iter().enumerate() {
            group = group.child(
                port_dot(false, *offset as f32 * scale as f32, scale as f32).id(("in-port", port)),
            );
        }
        for (port, offset) in output_offsets.iter().enumerate() {
            group = group.child(port_dot(true, *offset as f32 * scale as f32, scale as f32));
            if output_count > 1 {
                group = group.child(
                    div()
                        .absolute()
                        .right(px(10.))
                        .top(px(*offset as f32 * scale as f32 - 16.0))
                        .text_size(px(9.))
                        .text_color(color(MUTED))
                        .child(node_output_label(&kind, port, output_count)),
                );
            }
        }

        if readonly {
            return group.into_any_element();
        }

        // Connection gestures: a press on the card drags it, a press on an output starts a link,
        // and a release on an input finishes one.
        let node_name = name.clone();
        let pressed = name.clone();
        group = group.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if matches!(this.drag, Some(Drag::Connect { .. })) {
                    return;
                }
                let handle = this.card_handle(format!("task:{pressed}"), cx);
                window.focus(&handle, cx);
                if event.click_count >= 2 {
                    this.selected_index = index;
                    this.selected_trigger = None;
                    this.open_settings(cx);
                    return;
                }
                let pointer = (
                    f32::from(event.position.x) as f64,
                    f32::from(event.position.y) as f64,
                );
                let start = this
                    .layout()
                    .positions
                    .get(index)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                this.drag = Some(Drag::Node {
                    index,
                    pointer,
                    start,
                    moved: false,
                });
                this.selected_connection = None;
                cx.notify();
            }),
        );
        group = group.on_mouse_up(
            MouseButton::Left,
            cx.listener({
                let target = node_name.clone();
                move |this, _, window, cx| {
                    // A link dropped on this card lands on its first free input.
                    if let Some(Drag::Connect { from, .. }) = this.drag.clone() {
                        cx.stop_propagation();
                        this.drag = None;
                        let mut doc = this.document();
                        if add_canvas_connection(&mut doc, &from, &target) {
                            this.commit(&doc, window, cx);
                        }
                    }
                }
            }),
        );

        // Output ports start a link; the plus after each output adds a node from it.
        for (port, offset) in output_offsets.iter().enumerate() {
            let source = connection_source_id(&name, port);
            let start = (
                layout.positions[index].0 + 116.0,
                layout.positions[index].1 + offset,
            );
            let label = node_output_label(&kind, port, output_count);
            group = group.child(
                div()
                    .id(("out-port", port))
                    .absolute()
                    .right(px(-6.))
                    .top(px(*offset as f32 * scale as f32 - 6.0))
                    .w(px(12.))
                    .h(px(12.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.drag = Some(Drag::Connect {
                                from: source.clone(),
                                start,
                                pointer: (
                                    f32::from(event.position.x) as f64,
                                    f32::from(event.position.y) as f64,
                                ),
                                canvas_pointer: start,
                            });
                            cx.notify();
                        }),
                    ),
            );
            let source_for_add = connection_source_id(&name, port);
            group = group.child(
                div()
                    .absolute()
                    .right(px(-34.))
                    .top(px(*offset as f32 * scale as f32 - 13.0))
                    .child(
                        Button::new(SharedString::from(format!("add-after-{index}-{port}")))
                            .ghost()
                            .small()
                            .icon(icon_el("icons/plus.svg", 14.0, TEXT))
                            .tooltip(if output_count > 1 {
                                format!("Add node from {label} output")
                            } else {
                                format!("Add node connected to {node_name}")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_palette(Pending::After(source_for_add.clone()), cx);
                            })),
                    ),
            );
        }

        // Node actions above the card: run, switch off, edit, delete and more.
        let actions_top = -36.0_f32;
        let run_disabled =
            self.validation.checking || !self.validation.valid || self.execution.running;
        let _ = run_disabled;
        // Shown for the node in use. The strip reaches down to the card, so the pointer can
        // travel to it without leaving.
        let shown = selected || keyboard_here || self.more_menu == Some(index);
        let actions = div()
            .absolute()
            .left(px(0.))
            .top(px(actions_top))
            .h(px(-actions_top))
            .when(!shown, |strip| {
                strip
                    .opacity(0.)
                    .group_hover(hover_group.clone(), |style| style.opacity(1.))
                    .hover(|style| style.opacity(1.))
            })
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new(("node-run", index))
                    .ghost()
                    .small()
                    .icon(icon_el("icons/play.svg", 14.0, TEXT))
                    .tooltip("Run workflow")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(EditorEvent::Execute);
                        this.logs_open = true;
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("node-toggle", index))
                    .ghost()
                    .small()
                    .icon(icon_el(
                        "icons/power.svg",
                        15.0,
                        if disabled { ACCENT } else { TEXT },
                    ))
                    .tooltip(if disabled {
                        "Activate node"
                    } else {
                        "Deactivate node"
                    })
                    .on_click(cx.listener({
                        let node = name.clone();
                        move |this, _, window, cx| {
                            let mut doc = this.document();
                            set_node_disabled(&mut doc, &node, !disabled);
                            this.commit(&doc, window, cx);
                        }
                    })),
            )
            .child(
                Button::new(("node-edit", index))
                    .ghost()
                    .small()
                    .icon(icon_el("icons/file-pen-line.svg", 15.0, TEXT))
                    .tooltip("Edit node")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_index = index;
                        this.selected_trigger = None;
                        this.more_menu = None;
                        this.open_settings(cx);
                    })),
            )
            .child(
                Button::new(("node-delete", index))
                    .ghost()
                    .small()
                    .icon(icon_el("icons/trash.svg", 15.0, DANGER))
                    .tooltip("Delete node")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.delete_task(index, window, cx);
                    })),
            )
            .child(
                Button::new(("node-more", index))
                    .ghost()
                    .small()
                    .icon(icon_el("icons/ellipsis.svg", 15.0, TEXT))
                    .tooltip("More node options")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.more_menu = if this.more_menu == Some(index) {
                            None
                        } else {
                            Some(index)
                        };
                        cx.notify();
                    })),
            );
        group = group.child(actions);

        if self.more_menu == Some(index) {
            let item = |label: &'static str| {
                pressable(div().id(label), label)
                    .border_1()
                    .border_color(tint(0x00000000))
                    .px_3()
                    .py_2()
                    .text_sm()
                    .rounded_md()
                    .hover(|style| style.bg(tint(0x2a2e35ff)))
                    .cursor_pointer()
                    .child(label)
            };
            let menu = div()
                .absolute()
                .left(px(0.))
                .top(px(height + 6.0))
                .w(px(170.))
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(color(BORDER))
                .bg(color(PANEL))
                .shadow_lg()
                .occlude()
                .child(item("Edit").id(("menu-edit", index)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.selected_index = index;
                        this.selected_trigger = None;
                        this.more_menu = None;
                        this.open_settings(cx);
                    },
                )))
                .child(
                    item("Duplicate")
                        .id(("menu-duplicate", index))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let mut doc = this.document();
                            if let Some(duplicate_index) = duplicate_task(&mut doc, index) {
                                let source_name = task_name(&doc["do"][index]).unwrap_or_default();
                                let duplicate_name =
                                    task_name(&doc["do"][duplicate_index]).unwrap_or_default();
                                add_canvas_connection(&mut doc, &source_name, &duplicate_name);
                                this.selected_index = duplicate_index;
                                this.selected_trigger = None;
                                this.more_menu = None;
                                this.commit(&doc, window, cx);
                            }
                        })),
                )
                .child(
                    item(if disabled { "Activate" } else { "Deactivate" })
                        .id(("menu-toggle", index))
                        .on_click(cx.listener({
                            let node = name.clone();
                            move |this, _, window, cx| {
                                let mut doc = this.document();
                                set_node_disabled(&mut doc, &node, !disabled);
                                this.more_menu = None;
                                this.commit(&doc, window, cx);
                            }
                        })),
                )
                .child(
                    item("Delete")
                        .id(("menu-delete", index))
                        .text_color(color(DANGER))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_task(index, window, cx);
                        })),
                );
            group = group.child(menu);
        }

        // The add button that sits after the input side has no effect; the input is a drop target.
        let _ = input_offsets;
        group.into_any_element()
    }

    /// Removes a task, its connections, and selects the one before it.
    pub(crate) fn delete_task(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut doc = self.document();
        let mut tasks = doc["do"].as_array().cloned().unwrap_or_default();
        if let Some(removed) = tasks.get(index).and_then(task_name) {
            remove_canvas_connections(&mut doc, &removed, &tasks);
        }
        // remove_canvas_connections reads the task list; the task itself leaves after that.
        doc = self.document_after_removal(index, doc, &mut tasks);
        self.selected_index = index.saturating_sub(1);
        self.selected_trigger = None;
        self.more_menu = None;
        if doc["do"].as_array().is_some_and(Vec::is_empty) {
            self.inspector_open = false;
        }
        self.commit(&doc, window, cx);
    }

    fn document_after_removal(
        &self,
        index: usize,
        mut doc: Value,
        tasks: &mut Vec<Value>,
    ) -> Value {
        if index < tasks.len() {
            tasks.remove(index);
        }
        doc["do"] = Value::Array(std::mem::take(tasks));
        doc
    }

    fn on_stage_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let position = (f32::from(event.position.x), f32::from(event.position.y));
        if self.tab == Tab::Editor {
            let origin = self
                .canvas_bounds
                .get()
                .map(|bounds| (f32::from(bounds.origin.x), f32::from(bounds.origin.y)));
            if let Some(origin) = origin {
                let local = (position.0 - origin.0, position.1 - origin.1);
                let hit = self
                    .edge_polylines
                    .iter()
                    .find(|(_, points)| distance_to_polyline(local, points) <= EDGE_HIT)
                    .map(|(key, _)| key.clone());
                if hit.is_some() {
                    self.selected_connection = hit;
                    cx.notify();
                    return;
                }
            }
        }
        self.selected_connection = None;
        self.more_menu = None;
        if self.space_pressed || event.modifiers.control || event.modifiers.platform {
            self.drag = Some(Drag::Pan {
                pointer: (position.0 as f64, position.1 as f64),
                start: self.pan,
            });
        }
        cx.notify();
    }

    fn on_stage_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(16.));
        let (dx, dy) = (f32::from(delta.x) as f64, f32::from(delta.y) as f64);
        if event.modifiers.control || event.modifiers.platform {
            let direction = if dy > 0.0 {
                ZOOM_STEP
            } else if dy < 0.0 {
                -ZOOM_STEP
            } else {
                0
            };
            self.zoom = zoomed(self.zoom, direction);
        } else {
            self.pan = (self.pan.0 + dx, self.pan.1 + dy);
        }
        cx.notify();
    }

    /// Keys for the canvas: space to pan, plus and minus to zoom, 0 to reset, 1 to fit.
    pub(crate) fn on_canvas_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_top_layer(window, cx);
            return;
        }
        // Typing a digit or a minus into a field must not move the canvas.
        let typing = window
            .focused(cx)
            .is_some_and(|focused| focused != self.focus && !self.is_card_focus(&focused));
        if typing || self.palette_open || self.inspector_open {
            return;
        }
        match event.keystroke.key.as_str() {
            " " => self.space_pressed = true,
            "+" | "=" => self.zoom = zoomed(self.zoom, ZOOM_STEP),
            "-" | "_" => self.zoom = zoomed(self.zoom, -ZOOM_STEP),
            "0" => {
                self.zoom = 100;
                self.pan = (0.0, 0.0);
            }
            "1" => self.fit_view_now(),
            _ => return,
        }
        cx.notify();
    }

    pub(crate) fn on_canvas_key_up(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == " " {
            self.space_pressed = false;
            cx.notify();
        }
    }

    fn fit_view_now(&mut self) {
        let layout = self.layout();
        if let Some(view) = self.stage_size() {
            self.fit_to(&layout, view);
        }
    }

    pub(crate) fn delete_trigger(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut doc = self.document();
        if let Some(triggers) = doc["document"]["metadata"]["triggers"].as_array_mut()
            && index < triggers.len()
        {
            triggers.remove(index);
        }
        self.selected_trigger = None;
        self.inspector_open = false;
        self.commit(&doc, window, cx);
    }

    /// Closes whatever is on top: a menu, the node library, then the settings panel.
    fn close_top_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_from.take().is_some() {
            self.announce("Connecting cancelled", cx);
        } else if self.examples_open || self.more_menu.is_some() {
            self.examples_open = false;
            self.more_menu = None;
        } else if self.palette_open {
            self.close_palette(window, cx);
        } else if self.inspector_open {
            self.inspector_open = false;
        } else {
            return;
        }
        // Closing the settings puts the keyboard on their node at the next draw.
        if !self.settings_shown || self.inspector_open {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = true;
        self.settings_sync = true;
        self.forget_form_inputs();
        self.edit_error = None;
        self.more_menu = None;
        cx.notify();
    }
}

/// A port: a small dot on a node's edge, at `offset` from the top of the card.
fn port_dot(output: bool, offset: f32, _scale: f32) -> gpui_kit::Div {
    div()
        .absolute()
        .when(output, |port| port.right(px(-6.)))
        .when(!output, |port| port.left(px(-6.)))
        .top(px(offset - 6.0))
        .w(px(11.))
        .h(px(11.))
        .rounded_full()
        .border_2()
        .border_color(color(BACKGROUND))
        .bg(color(PORT))
}

/// What a task does, for a card that was not made from a library node.
pub(crate) fn task_subtitle(task: &Value, kind: &str) -> String {
    let definition = task_definition(task).unwrap_or_default();
    let detail = match kind {
        "call" => match definition["call"].as_str() {
            Some("http") => Some("HTTP request"),
            Some("openapi") => Some("OpenAPI operation"),
            Some("grpc") => Some("gRPC call"),
            Some("asyncapi") => Some("AsyncAPI message"),
            Some("mcp") => Some("MCP tool"),
            Some("a2a") => Some("Agent message"),
            Some(function) => return format!("Call {function}"),
            None => None,
        },
        "run" => ["script", "shell", "container", "workflow"]
            .into_iter()
            .find(|what| definition["run"][what].is_object())
            .map(|what| match what {
                "script" => "Run script",
                "shell" => "Run command",
                "container" => "Run container",
                _ => "Run workflow",
            }),
        _ => None,
    };
    detail.map_or_else(|| pretty_type(kind), str::to_owned)
}

/// What a screen reader's "click" does on a card. A real click there only selects it.
fn a11y_activate(
    editor: Entity<WorkflowEditor>,
    card: Card,
) -> impl FnMut(Option<&gpui_kit::accesskit::ActionData>, &mut Window, &mut App) + 'static {
    move |_, window, cx| editor.update(cx, |this, cx| this.activate_card(card, window, cx))
}

/// Below this zoom a card is too small to hold its text.
const COMPACT_BELOW: f64 = 0.8;

/// Fills a card with its badge and name. Zoomed out, the badge takes the middle of the card and
/// the name goes underneath, at a size that can still be read.
fn card_face<E: gpui_kit::ParentElement>(
    card: E,
    badge: gpui_kit::Div,
    name: String,
    detail: String,
    scale: f64,
) -> E {
    let badge = badge
        .absolute()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.));
    let title = div()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .truncate()
        .child(name);
    if scale < COMPACT_BELOW {
        let (width, height) = ((NODE_WIDTH * scale) as f32, (NODE_HEIGHT * scale) as f32);
        let size = (44.0 * scale as f32).max(24.0);
        return card
            .child(
                badge
                    .left(px((width - size) / 2.0 - 1.0))
                    .top(px((height - size) / 2.0 - 1.0))
                    .w(px(size))
                    .h(px(size)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(-18.))
                    .right(px(-18.))
                    .top(px(height + 2.0))
                    .flex()
                    .justify_center()
                    .child(title.max_w_full()),
            );
    }
    card.child(badge.left(px(8.)).top(px(14.)).w(px(34.)).h(px(34.)))
        .child(
            div()
                .absolute()
                .left(px(49.))
                .top(px(15.))
                .right(px(6.))
                .flex()
                .flex_col()
                .gap_1()
                .overflow_hidden()
                .child(title)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(color(MUTED))
                        .truncate()
                        .child(detail),
                ),
        )
}
