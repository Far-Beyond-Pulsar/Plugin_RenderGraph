//! The toolbar, the side docks and the status bar, and the editor's layout.
//! Every list that grows with the graph is a `uniform_list`.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_core::graph::ports::{ColumnType, Direction};
use helio_graph_asset::ParamType;
use rust_i18n::t;
use serde_json::Value;
use ui::button::{Button, ButtonVariants as _};
use ui::input::TextInput;
use ui::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _,
    Sizable as _,
};

use crate::editor::{Compiled, Editing, Load, Menu, Overlay, RenderGraphEditor};
use crate::model::{Place, State};
use crate::table::column_colour;

const LINE: f32 = 28.0;

/// One line of the right dock.
enum Prop {
    Back,
    Title(String),
    Muted(String),
    Heading(String),
    /// A pass the user can go to.
    Go {
        label: String,
        value: String,
        pass: usize,
    },
    Toggle {
        key: String,
        label: String,
        on: bool,
    },
    Param {
        key: String,
        label: String,
        value: String,
        modified: bool,
        step: Option<f64>,
    },
    /// A port's name, type and colour.
    PortName {
        label: String,
        kind: String,
        colour: Option<usize>,
    },
    /// What an input is wired to; a click lists the choices.
    Picker {
        port: &'static str,
        value: String,
    },
    /// One choice of an open picker.
    Option {
        port: &'static str,
        label: String,
        column: Option<(String, String)>,
        previous: bool,
        current: bool,
    },
    /// What an output writes, and who reads it.
    Output {
        port: &'static str,
        value: String,
        column: Option<usize>,
    },
    Actions,
}

impl RenderGraphEditor {
    fn toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let problems = self.view.problems.len();
        let errors = self.view.problems.iter().any(|p| p.error);
        let dirty = self.is_dirty();
        let compile = match &self.compiled {
            Compiled::Pending => t!("RenderGraph.Toolbar.Compile").to_string(),
            Compiled::Ok { left_out: 0 } => t!("RenderGraph.Toolbar.Compiled").to_string(),
            Compiled::Ok { left_out } => {
                t!("RenderGraph.Toolbar.CompiledLeftOut", count = left_out).to_string()
            }
            Compiled::Failed => t!("RenderGraph.Toolbar.CompileFailed").to_string(),
        };
        let pending = self.compiled == Compiled::Pending && dirty;
        let save = if self.read_only() {
            Button::new("toolbar-save")
                .small()
                .icon(IconName::Copy)
                .label(t!("RenderGraph.Toolbar.SaveCopy").to_string())
        } else {
            Button::new("toolbar-save")
                .small()
                .icon(IconName::FloppyDisk)
                .label(t!("RenderGraph.Toolbar.Save").to_string())
                .disabled(!dirty)
        };
        let menu_button = |id: &'static str, label: String, menu: Menu, cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = (this.menu != Some(menu)).then_some(menu);
                    cx.notify();
                }))
        };
        h_flex()
            .w_full()
            .h(px(40.0))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(menu_button(
                "menu-file",
                t!("RenderGraph.Title").to_string(),
                Menu::File,
                cx,
            ))
            .child(menu_button(
                "menu-edit",
                t!("RenderGraph.Menu.Edit").to_string(),
                Menu::Edit,
                cx,
            ))
            .child(
                Button::new("toolbar-add-pass")
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("RenderGraph.Toolbar.AddPass").to_string())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let place = this
                            .selected
                            .last()
                            .cloned()
                            .map_or(Place::End, Place::After);
                        this.open_add_pass(place, window, cx)
                    })),
            )
            .child(
                Button::new("toolbar-add-group")
                    .ghost()
                    .small()
                    .icon(IconName::Group)
                    .label(t!("RenderGraph.Toolbar.AddGroup").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.add_group(window, cx))),
            )
            .child(
                Button::new("toolbar-comment")
                    .ghost()
                    .small()
                    .label(t!("RenderGraph.Toolbar.Comment").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.add_comment(window, cx))),
            )
            .child(
                Button::new("toolbar-reorder")
                    .ghost()
                    .small()
                    .label(t!("RenderGraph.Toolbar.Reorder").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.open_reorder(cx))),
            )
            .when(self.selected.len() > 1, |bar| {
                bar.child(
                    Button::new("toolbar-group-selected")
                        .ghost()
                        .small()
                        .label(
                            t!(
                                "RenderGraph.Toolbar.GroupSelected",
                                count = self.selected.len()
                            )
                            .to_string(),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.group_selected(window, cx)),
                        ),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .w(px(280.0))
                    .child(TextInput::new(&self.search).small()),
            )
            .child(
                div()
                    .w(px(180.0))
                    // After the list's own "clicked outside", which this is.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.buffer_list = true;
                            cx.notify();
                        }),
                    )
                    .child(TextInput::new(&self.buffer_search).small()),
            )
            .children(self.only_column().map(|c| {
                let name = self.view.columns[c].name.clone();
                Button::new("toolbar-only")
                    .small()
                    .selected(true)
                    .label(t!("RenderGraph.Buffers.Showing", buffer = name).to_string())
                    .icon(IconName::Close)
                    .on_click(cx.listener(|this, _, _, cx| this.clear_only(cx)))
            }))
            .child(div().flex_1())
            .child(
                Button::new("toolbar-order")
                    .ghost()
                    .small()
                    .label(t!("RenderGraph.View.ByFirstWrite").to_string())
                    .selected(self.by_first_write)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.by_first_write = !this.by_first_write;
                        this.relayout(cx);
                    })),
            )
            .child(
                Button::new("toolbar-bands")
                    .ghost()
                    .small()
                    .label(t!("RenderGraph.View.Bands").to_string())
                    .selected(self.bands)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bands = !this.bands;
                        this.relayout(cx);
                    })),
            )
            .child(
                Button::new("toolbar-internal")
                    .ghost()
                    .small()
                    .label(t!("RenderGraph.View.HideInternal").to_string())
                    .selected(self.hide_internal)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hide_internal = !this.hide_internal;
                        this.relayout(cx);
                    })),
            )
            .child(
                Button::new("toolbar-compile")
                    .small()
                    .when(pending, |b| b.primary())
                    .label(compile)
                    .on_click(cx.listener(|this, _, _, cx| this.compile(cx))),
            )
            .child(
                Button::new("toolbar-undo")
                    .ghost()
                    .small()
                    .icon(IconName::Undo)
                    .disabled(!self.can_undo())
                    .tooltip(t!("RenderGraph.Menu.Undo").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                Button::new("toolbar-redo")
                    .ghost()
                    .small()
                    .icon(IconName::Redo)
                    .disabled(!self.can_redo())
                    .tooltip(t!("RenderGraph.Menu.Redo").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
            )
            .child(
                Button::new("toolbar-right")
                    .ghost()
                    .small()
                    .icon(IconName::PanelRight)
                    .selected(self.show_right)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_right = !this.show_right;
                        let shown = this.show_right;
                        if let Some(preview) = &this.preview {
                            preview.update(cx, |preview, _| preview.set_shown(shown));
                        }
                        cx.notify();
                    })),
            )
            .child(
                menu_button(
                    "menu-problems",
                    if problems == 0 {
                        t!("RenderGraph.Problems.None").to_string()
                    } else {
                        t!("RenderGraph.Problems.Count", count = problems).to_string()
                    },
                    Menu::Problems,
                    cx,
                )
                .when(errors, |b| b.danger()),
            )
            .child(save.on_click(cx.listener(|this, _, _, cx| this.save(cx))))
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let mount = self.read_only.as_ref()?;
        Some(
            h_flex()
                .w_full()
                .px_2()
                .py_1()
                .gap_2()
                .text_xs()
                .bg(cx.theme().warning.opacity(0.12))
                .border_b_1()
                .border_color(cx.theme().border)
                .child(t!("RenderGraph.Banner.ReadOnly", mount = mount).to_string())
                .child(div().flex_1())
                .when(self.is_dirty(), |d| {
                    d.child(
                        Button::new("banner-discard")
                            .ghost()
                            .xsmall()
                            .label(t!("RenderGraph.Banner.Discard").to_string())
                            .on_click(cx.listener(|this, _, _, cx| this.discard_changes(cx))),
                    )
                }),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.view.passes.iter().filter(|p| p.state.runs()).count();
        let gpu = self
            .timings
            .total
            .map_or_else(|| "–".to_string(), |ms| format!("{ms:.2}"));
        let saved = if self.is_dirty() {
            t!("RenderGraph.Status.Unsaved")
        } else {
            t!("RenderGraph.Status.Saved")
        }
        .to_string();
        let (status_colour, status) = match &self.status {
            Some(s) if s.is_error => (cx.theme().danger, s.text.clone()),
            Some(s) => (cx.theme().muted_foreground, s.text.clone()),
            None => (cx.theme().muted_foreground, String::new()),
        };
        h_flex()
            .w_full()
            .h(px(24.0))
            .flex_shrink_0()
            .px_2()
            .gap_3()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(t!("RenderGraph.Hints").to_string())
            .child(
                t!(
                    "RenderGraph.Status.Running",
                    ms = gpu,
                    running = running,
                    count = self.view.passes.len()
                )
                .to_string(),
            )
            .child(t!("RenderGraph.Legend").to_string())
            .child(
                match self.layout.hidden {
                    0 => t!(
                        "RenderGraph.Status.Columns",
                        count = self.layout.columns.len()
                    ),
                    hidden => t!(
                        "RenderGraph.Status.ColumnsHidden",
                        count = self.layout.columns.len(),
                        hidden = hidden
                    ),
                }
                .to_string(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(status_colour)
                    .child(status),
            )
            .child(saved)
    }

    // ── Right dock ──────────────────────────────────────────────────────────

    fn overview_props(&self) -> Vec<Prop> {
        let running = self.view.passes.iter().filter(|p| p.state.runs()).count();
        let total = self
            .timings
            .total
            .map_or_else(|| "–".to_string(), |ms| format!("{ms:.2}"));
        let mut rows = vec![
            Prop::Title(t!("RenderGraph.Overview.Title").to_string()),
            Prop::Muted(
                t!(
                    "RenderGraph.Status.Running",
                    ms = total,
                    running = running,
                    count = self.view.passes.len()
                )
                .to_string(),
            ),
        ];
        let attention: Vec<&crate::model::Problem> = self.view.problems.iter().collect();
        if !attention.is_empty() {
            rows.push(Prop::Heading(
                t!("RenderGraph.Overview.Attention").to_string(),
            ));
            for problem in attention {
                match problem.pass {
                    Some(pass) => rows.push(Prop::Go {
                        label: problem.text.clone(),
                        value: String::new(),
                        pass,
                    }),
                    None => rows.push(Prop::Muted(problem.text.clone())),
                }
            }
        }
        // Values changed from their defaults, anywhere in the graph.
        let changed: Vec<Prop> = self
            .view
            .passes
            .iter()
            .enumerate()
            .flat_map(|(p, pass)| {
                let params = pass.descriptor.iter().flat_map(|d| d.params.iter());
                params
                    .filter(|param| param.key != "enabled")
                    .filter_map(move |param| {
                        let value = pass.params.get(&param.key)?;
                        Some(Prop::Go {
                            label: format!("{} · {}", pass.title, param.label),
                            value: shown(value),
                            pass: p,
                        })
                    })
            })
            .collect();
        if !changed.is_empty() {
            rows.push(Prop::Heading(
                t!("RenderGraph.Overview.Changed").to_string(),
            ));
            rows.extend(changed);
        }
        let mut costs: Vec<(usize, f32)> = (0..self.view.passes.len())
            .filter_map(|p| Some((p, self.pass_ms(p)?)))
            .collect();
        costs.sort_by(|a, b| b.1.total_cmp(&a.1));
        if !costs.is_empty() {
            rows.push(Prop::Heading(
                t!("RenderGraph.Overview.Costliest").to_string(),
            ));
            rows.extend(costs.into_iter().take(5).map(|(pass, ms)| Prop::Go {
                label: self.view.passes[pass].title.clone(),
                value: format!("{ms:.2} ms"),
                pass,
            }));
        }
        rows
    }

    fn pass_props(&self, index: usize) -> Vec<Prop> {
        let pass = &self.view.passes[index];
        let mut rows = vec![Prop::Back, Prop::Title(pass.title.clone())];
        if let Some(group) = pass.group {
            rows.push(Prop::Muted(self.view.groups[group].name.clone()));
        }
        let state = match pass.state {
            State::Running => "RenderGraph.State.Running",
            State::Partly => "RenderGraph.State.Partly",
            State::Idle => "RenderGraph.State.Idle",
            State::Off => "RenderGraph.State.Off",
            State::NotBuilt => "RenderGraph.State.NotBuilt",
        };
        rows.push(Prop::Heading(t!(state).to_string()));
        if !pass.why.is_empty() {
            rows.push(Prop::Muted(pass.why.clone()));
        }
        rows.push(Prop::Toggle {
            key: "enabled".into(),
            label: t!("RenderGraph.Run").to_string(),
            on: pass.params.get("enabled").and_then(Value::as_bool) != Some(false),
        });
        if let Some(descriptor) = &pass.descriptor {
            let params: Vec<_> = descriptor
                .params
                .iter()
                .filter(|p| p.key != "enabled")
                .collect();
            if !params.is_empty() {
                rows.push(Prop::Heading(t!("RenderGraph.Values").to_string()));
            }
            for param in params {
                let value = pass.params.get(&param.key).unwrap_or(&param.default);
                let modified = pass.params.contains_key(&param.key);
                rows.push(match &param.ty {
                    ParamType::Bool => Prop::Toggle {
                        key: param.key.clone(),
                        label: param.label.clone(),
                        on: value.as_bool() == Some(true),
                    },
                    ty => Prop::Param {
                        key: param.key.clone(),
                        label: param.label.clone(),
                        value: shown(value),
                        modified,
                        step: match ty {
                            ParamType::Int { .. } => Some(1.0),
                            ParamType::Float { .. } => Some(0.1),
                            _ => None,
                        },
                    },
                });
            }
        }
        for input in [true, false] {
            rows.push(Prop::Heading(
                t!(if input {
                    "RenderGraph.Reads"
                } else {
                    "RenderGraph.Writes"
                })
                .to_string(),
            ));
            for (port, bound) in pass.ports.iter().zip(&pass.bound) {
                if (port.direction != Direction::Output) != input {
                    continue;
                }
                let column = bound.map(|b| &self.view.columns[b.column]);
                rows.push(Prop::PortName {
                    label: port.label.to_string(),
                    kind: column.map_or_else(|| kind_of(&port.ty.ty), |column| kind_of(&column.ty)),
                    colour: column.map(|column| column.band),
                });
                if input {
                    let value = match bound {
                        None if port.optional => t!("RenderGraph.Port.None").to_string(),
                        None => t!("RenderGraph.Port.Unconnected").to_string(),
                        Some(bound) => self.source_label(index, bound.column, bound.previous),
                    };
                    rows.push(Prop::Picker {
                        port: port.label,
                        value,
                    });
                    if self.picking.as_ref() == Some(&(pass.id.clone(), port.label)) {
                        rows.extend(self.input_options(index, port, *bound));
                    }
                } else {
                    let value = match bound {
                        None => t!("RenderGraph.Port.Unconnected").to_string(),
                        Some(bound) if self.view.columns[bound.column].is_screen() => {
                            t!("RenderGraph.Port.Screen").to_string()
                        }
                        Some(bound) => {
                            let readers = self.view.readers[bound.column]
                                .iter()
                                .filter(|&&r| r != index)
                                .count();
                            format!(
                                "{} · {}",
                                self.view.columns[bound.column].name,
                                t!("RenderGraph.Port.ReadBy", count = readers)
                            )
                        }
                    };
                    rows.push(Prop::Output {
                        port: port.label,
                        value,
                        column: bound.map(|b| b.column),
                    });
                }
            }
        }
        rows.push(Prop::Actions);
        rows
    }

    /// "column — from the pass that wrote it last before `pass`".
    fn source_label(&self, pass: usize, column: usize, previous: bool) -> String {
        let name = &self.view.columns[column].name;
        let writer = self.view.writers[column]
            .iter()
            .copied()
            .filter(|&w| w < pass)
            .last();
        let from = match writer {
            _ if previous => t!("RenderGraph.Port.Previous").to_string(),
            Some(w) => t!("RenderGraph.Port.From", pass = self.view.passes[w].title).to_string(),
            None => t!("RenderGraph.Port.Host").to_string(),
        };
        format!("{name} — {from}")
    }

    /// Every type-compatible column an earlier pass (or the host) provides,
    /// last frame's where only a later pass writes it, and "Not connected".
    fn input_options(
        &self,
        pass: usize,
        port: &helio_core::graph::ports::PortDecl,
        bound: Option<crate::model::Bound>,
    ) -> Vec<Prop> {
        let mut options = Vec::new();
        for (c, column) in self.view.columns.iter().enumerate() {
            if port.ty.accepts(&column.ty).is_err() {
                continue;
            }
            let earlier = self.view.writes_before(c, pass);
            let previous = !earlier && !self.view.writers[c].is_empty();
            if !earlier && !previous {
                continue;
            }
            options.push(Prop::Option {
                port: port.label,
                label: self.source_label(pass, c, previous),
                column: Some((column.name.clone(), column.ty.to_string())),
                previous,
                current: bound.is_some_and(|b| b.column == c),
            });
        }
        options.push(Prop::Option {
            port: port.label,
            label: t!("RenderGraph.Port.Unconnected").to_string(),
            column: None,
            previous: false,
            current: bound.is_none(),
        });
        options
    }

    fn right_dock(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = (self.selected.len() == 1)
            .then(|| self.view.pass_index(&self.selected[0]))
            .flatten();
        let props = Rc::new(match selected {
            Some(pass) => self.pass_props(pass),
            None => self.overview_props(),
        });
        let count = props.len();
        let list = uniform_list(
            "render-graph-properties",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| this.prop_row(i, &props[i], selected, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0();
        v_flex()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .children(
                self.preview
                    .clone()
                    .map(|preview| div().w_full().h(px(220.0)).flex_shrink_0().child(preview)),
            )
            .child(list)
    }

    fn prop_row(
        &self,
        index: usize,
        prop: &Prop,
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pass = selected
            .map(|p| self.view.passes[p].id.clone())
            .unwrap_or_default();
        let base = h_flex()
            .id(("prop-row", index))
            .h(px(LINE))
            .w_full()
            .px_2()
            .gap_2()
            .text_xs();
        match prop {
            Prop::Back => base.child(
                Button::new("back")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronLeft)
                    .label(t!("RenderGraph.Overview.Title").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selected.clear();
                        this.relayout(cx);
                    })),
            ),
            Prop::Title(text) => base
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().truncate().child(text.clone())),
            Prop::Muted(text) => {
                let tip = text.clone();
                base.text_color(cx.theme().muted_foreground)
                    .child(div().truncate().child(text.clone()))
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
            }
            Prop::Heading(text) => base
                .items_end()
                .font_weight(FontWeight::SEMIBOLD)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(text.clone()),
            Prop::Go { label, value, pass } => {
                let pass = *pass;
                base.cursor_pointer()
                    .hover(|s| s.bg(cx.theme().secondary))
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .child(value.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.reveal(pass, cx)))
            }
            Prop::Toggle { key, label, on } => {
                let (key, on) = (key.clone(), *on);
                base.child(div().flex_1().child(label.clone())).child(
                    Button::new(("toggle", index))
                        .xsmall()
                        .selected(on)
                        .label(if on {
                            t!("RenderGraph.On").to_string()
                        } else {
                            t!("RenderGraph.Off").to_string()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let (pass, key) = (pass.clone(), key.clone());
                            // `enabled` defaults to on, so on is its absence.
                            let value = if key == "enabled" {
                                on.then_some(Value::from(false))
                            } else {
                                Some(Value::from(!on))
                            };
                            this.edit("RenderGraph.Edit.Param", cx, |asset| {
                                crate::model::set_param(asset, &pass, &key, value)
                            });
                        })),
                )
            }
            Prop::Param {
                key,
                label,
                value,
                modified,
                step,
            } => {
                let editing = self.editing
                    == Some(Editing::Param {
                        pass: pass.clone(),
                        key: key.clone(),
                    });
                let stepper =
                    |id: &'static str, icon: IconName, by: f64, cx: &mut Context<Self>| {
                        let (pass, key) = (pass.clone(), key.clone());
                        Button::new((id, index))
                            .ghost()
                            .xsmall()
                            .icon(icon)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.step_param(&pass, &key, by, cx)
                            }))
                    };
                let row = base.child(div().flex_1().min_w_0().truncate().child(label.clone()));
                let row = match step {
                    Some(step) => row
                        .child(stepper("minus", IconName::Minus, -*step, cx))
                        .child(stepper("plus", IconName::Plus, *step, cx)),
                    None => row,
                };
                let shown_value = if editing {
                    div()
                        .w(px(120.0))
                        .child(TextInput::new(&self.field).xsmall())
                        .into_any_element()
                } else {
                    let (pass, key, value) = (pass.clone(), key.clone(), value.clone());
                    let choice = step.is_none();
                    Button::new(("value", index))
                        .ghost()
                        .xsmall()
                        .label(value.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if choice && this.cycle_choice(&pass, &key, cx) {
                                return;
                            }
                            let editing = Editing::Param {
                                pass: pass.clone(),
                                key: key.clone(),
                            };
                            this.begin_editing(editing, &value, window, cx);
                        }))
                        .into_any_element()
                };
                let row = row.child(shown_value);
                if *modified {
                    let (pass, key) = (pass.clone(), key.clone());
                    row.child(
                        Button::new(("revert", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Undo)
                            .tooltip(t!("RenderGraph.Revert").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit("RenderGraph.Edit.Param", cx, |asset| {
                                    crate::model::set_param(asset, &pass, &key, None)
                                });
                            })),
                    )
                } else {
                    row
                }
            }
            Prop::PortName {
                label,
                kind,
                colour,
            } => base
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink_0()
                        .rounded(px(2.0))
                        .bg(colour.map_or(cx.theme().muted_foreground, column_colour)),
                )
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .child(
                    div()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(kind.clone()),
                ),
            Prop::Picker { port, value } => {
                let key = (pass.clone(), *port);
                let open = self.picking.as_ref() == Some(&key);
                let tip = value.clone();
                base.child(
                    h_flex()
                        .id(("picker", index))
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .px_2()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius)
                        .cursor_pointer()
                        .hover(|s| s.bg(cx.theme().secondary))
                        .when(open, |d| d.bg(cx.theme().secondary))
                        .child(div().flex_1().min_w_0().truncate().child(value.clone()))
                        .child(Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        }))
                        .tooltip(move |window, cx| {
                            ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.picking = (!open).then(|| key.clone());
                            cx.notify();
                        })),
                )
            }
            Prop::Option {
                port,
                label,
                column,
                previous,
                current,
            } => {
                let (port, column, previous) = (*port, column.clone(), *previous);
                let pass = pass.clone();
                let tip = label.clone();
                base.pl(px(24.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().secondary))
                    .when(*current, |d| d.bg(cx.theme().secondary))
                    .child(div().truncate().child(label.clone()))
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picking = None;
                        this.wire(&pass, port, column.clone(), previous, cx);
                        cx.notify();
                    }))
            }
            Prop::Output {
                port,
                value,
                column,
            } => {
                let (port, column) = (*port, *column);
                let pick = pass.clone();
                base.child(
                    div()
                        .id(("output", index))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(value.clone())
                        .when_some(column, |d, column| {
                            d.cursor_pointer().on_click(
                                cx.listener(move |this, _, _, cx| this.focus_column(column, cx)),
                            )
                        }),
                )
                .child(
                    Button::new(("pick", index))
                        .ghost()
                        .xsmall()
                        .label(t!("RenderGraph.Port.Change").to_string())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.overlay = Some(Overlay::Pick {
                                pass: pick.clone(),
                                port,
                            });
                            cx.notify();
                        })),
                )
            }
            Prop::Actions => base
                .child(
                    Button::new("reorder")
                        .xsmall()
                        .label(t!("RenderGraph.Toolbar.Reorder").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.open_reorder(cx))),
                )
                .child(
                    Button::new("remove")
                        .xsmall()
                        .danger()
                        .label(t!("RenderGraph.Menu.Remove").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                ),
        }
    }

    fn step_param(&mut self, pass: &str, key: &str, by: f64, cx: &mut Context<Self>) {
        let Some(index) = self.view.pass_index(pass) else {
            return;
        };
        let row = &self.view.passes[index];
        let Some(param) = row
            .descriptor
            .as_ref()
            .and_then(|d| d.params.iter().find(|p| p.key == key))
        else {
            return;
        };
        let current = row.params.get(key).unwrap_or(&param.default);
        let value = match param.ty {
            ParamType::Int { min, max } => current
                .as_i64()
                .map(|v| Value::from(v.saturating_add(by as i64).clamp(min, max))),
            ParamType::Float { min, max } => current.as_f64().map(|v| {
                Value::from(
                    ((v + by) * 1000.0)
                        .round()
                        .clamp(min * 1000.0, max * 1000.0)
                        / 1000.0,
                )
            }),
            _ => None,
        };
        if let Some(value) = value {
            let (pass, key) = (pass.to_string(), key.to_string());
            self.edit("RenderGraph.Edit.Param", cx, |asset| {
                crate::model::set_param(asset, &pass, &key, Some(value))
            });
        }
    }

    /// The next option of a choice parameter; false when `key` is not one.
    fn cycle_choice(&mut self, pass: &str, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.view.pass_index(pass) else {
            return false;
        };
        let row = &self.view.passes[index];
        let Some(param) = row
            .descriptor
            .as_ref()
            .and_then(|d| d.params.iter().find(|p| p.key == key))
        else {
            return false;
        };
        let ParamType::Choice(options) = &param.ty else {
            return false;
        };
        if options.is_empty() {
            return true;
        }
        let current = row.params.get(key).unwrap_or(&param.default).as_str();
        let next = options
            .iter()
            .position(|o| Some(o.as_str()) == current)
            .map_or(0, |at| (at + 1) % options.len());
        let value = Value::from(options[next].clone());
        let (pass, key) = (pass.to_string(), key.to_string());
        self.edit("RenderGraph.Edit.Param", cx, |asset| {
            crate::model::set_param(asset, &pass, &key, Some(value))
        });
        true
    }
}

/// What a port's type holds, in a word.
fn kind_of(ty: &ColumnType) -> String {
    crate::table::kind_label(ty)
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl Render for RenderGraphEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.load.clone() {
            Load::Loading => v_flex()
                .size_full()
                .justify_center()
                .items_center()
                .child(t!("RenderGraph.Loading").to_string())
                .into_any_element(),
            Load::Failed(error) => v_flex()
                .size_full()
                .justify_center()
                .items_center()
                .gap_2()
                .child(t!("RenderGraph.OpenFailed").to_string())
                .child(div().text_color(cx.theme().danger).child(error))
                .into_any_element(),
            Load::Ready => {
                let narrow = f32::from(window.viewport_size().width) < 1350.0;
                let right = if narrow { 320.0 } else { 356.0 };
                let toolbar = self.toolbar(cx).into_any_element();
                let banner = self.banner(cx).map(IntoElement::into_any_element);
                let table = self.table(window, cx).into_any_element();
                let right = self
                    .show_right
                    .then(|| self.right_dock(right, cx).into_any_element());
                let status = self.status_bar(cx).into_any_element();
                let overlays = self.overlays(window, cx);
                v_flex()
                    .size_full()
                    .child(toolbar)
                    .children(banner)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .child(div().flex_1().min_w_0().h_full().child(table))
                            .children(right),
                    )
                    .child(status)
                    .children(overlays)
                    .into_any_element()
            }
        };
        div()
            .key_context("RenderGraphEditor")
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.key_down(event, window, cx)
            }))
            .on_action(cx.listener(|this, _: &plugin_editor_api::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &plugin_editor_api::Redo, _, cx| this.redo(cx)))
            .child(content)
    }
}
