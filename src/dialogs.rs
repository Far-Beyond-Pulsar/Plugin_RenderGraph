//! What floats over the editor: menus, search results, the Add pass palette,
//! the column picker and the Reorder dialog. Each list is a `uniform_list`.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_core::graph::ports::Direction;
use helio_graph_asset::core_nodes::{ON_FRAME_START, OUTPUT};
use helio_graph_asset::NodeDescriptor;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::input::TextInput;
use ui::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _,
};

use crate::editor::{Editing, Menu, Overlay, RenderGraphEditor};
use crate::model::{self, Item, Place};
use crate::table::kind_label;

const LINE: f32 = 30.0;

/// One line of a menu or a list of choices.
#[derive(Clone)]
struct Choice {
    label: String,
    detail: String,
    action: Action,
}

#[derive(Clone)]
enum Action {
    Save,
    SaveCopy,
    Reload,
    Undo,
    Redo,
    AddPass(Place),
    AddGroup,
    Comment,
    GroupSelected,
    Remove,
    GoPass(usize),
    GoColumn(usize),
    Add(String, Place),
    /// Wire a port to a column (`None` disconnects).
    Wire {
        pass: String,
        port: &'static str,
        column: Option<(String, String)>,
        previous: bool,
    },
    NameColumn {
        pass: String,
        port: &'static str,
    },
    Nothing,
}

/// What a node's ports read and write, by column name.
fn summary(descriptor: &NodeDescriptor) -> String {
    let ports = descriptor.ports(&Default::default());
    let side = |writes: bool| {
        ports
            .iter()
            .filter(|p| (p.direction != Direction::Input) == writes)
            .map(|p| p.column)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (reads, writes) = (side(false), side(true));
    t!(
        "RenderGraph.Palette.Summary",
        reads = reads,
        writes = writes
    )
    .to_string()
}

impl RenderGraphEditor {
    pub(crate) fn open_add_pass(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.overlay = Some(Overlay::AddPass(place));
        self.palette.update(cx, |input, cx| {
            input.set_value_silent("", window, cx);
            input.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_reorder(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.draft = self.view.items.clone();
        self.overlay = Some(Overlay::Reorder);
        cx.notify();
    }

    fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match action {
            Action::Save => self.save(cx),
            Action::SaveCopy => self.save_copy(cx),
            Action::Reload => self.reload(window, cx),
            Action::Undo => self.undo(cx),
            Action::Redo => self.redo(cx),
            Action::AddPass(place) => self.open_add_pass(place, window, cx),
            Action::AddGroup => self.add_group(window, cx),
            Action::Comment => self.add_comment(window, cx),
            Action::GroupSelected => self.group_selected(window, cx),
            Action::Remove => self.remove_selected(cx),
            Action::GoPass(pass) => {
                self.clear_search(window, cx);
                self.reveal(pass, cx);
            }
            Action::GoColumn(column) => {
                self.clear_search(window, cx);
                self.buffer_search
                    .update(cx, |input, cx| input.set_value_silent("", window, cx));
                self.focus_column(column, cx);
            }
            Action::Add(kind, place) => {
                self.clear_search(window, cx);
                self.add_pass(&kind, place, cx);
            }
            Action::Wire {
                pass,
                port,
                column,
                previous,
            } => {
                self.overlay = None;
                self.wire(&pass, port, column, previous, cx);
            }
            Action::NameColumn { pass, port } => {
                self.overlay = None;
                self.begin_editing(Editing::Column { pass, port }, "", window, cx);
            }
            Action::Nothing => {}
        }
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value_silent("", window, cx));
    }

    /// A virtualized list of choices, at most `rows` lines tall.
    fn choice_list(
        &self,
        id: &'static str,
        choices: Vec<Choice>,
        rows: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = choices.len();
        let height = px(count.min(rows) as f32 * LINE);
        let choices = Rc::new(choices);
        uniform_list(
            id,
            count,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let choice = choices[i].clone();
                        let action = choice.action.clone();
                        let inert = matches!(action, Action::Nothing);
                        h_flex()
                            .id((id, i))
                            .h(px(LINE))
                            .w_full()
                            .px_3()
                            .gap_3()
                            .text_sm()
                            .when(inert, |d| d.text_color(cx.theme().muted_foreground))
                            .when(!inert, |d| {
                                d.cursor_pointer().hover(|s| s.bg(cx.theme().secondary))
                            })
                            .child(div().flex_shrink_0().child(choice.label))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(choice.detail),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run(action.clone(), window, cx)
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(height)
        .w_full()
    }

    fn menu_choices(&self, menu: Menu) -> Vec<Choice> {
        let item = |key: &str, action: Action| Choice {
            label: t!(key).to_string(),
            detail: String::new(),
            action,
        };
        match menu {
            Menu::File => {
                let mut list = Vec::new();
                if !self.read_only() {
                    list.push(item("RenderGraph.Toolbar.Save", Action::Save));
                }
                list.push(item("RenderGraph.Toolbar.SaveCopy", Action::SaveCopy));
                list.push(item("RenderGraph.Menu.Reload", Action::Reload));
                list
            }
            Menu::Edit => {
                let place = self
                    .selected
                    .last()
                    .cloned()
                    .map_or(Place::End, Place::After);
                vec![
                    item("RenderGraph.Menu.Undo", Action::Undo),
                    item("RenderGraph.Menu.Redo", Action::Redo),
                    item("RenderGraph.Toolbar.AddPass", Action::AddPass(place)),
                    item("RenderGraph.Toolbar.AddGroup", Action::AddGroup),
                    item("RenderGraph.Toolbar.Comment", Action::Comment),
                    item("RenderGraph.Menu.GroupSelected", Action::GroupSelected),
                    item("RenderGraph.Menu.Remove", Action::Remove),
                ]
            }
            Menu::Problems => self
                .view
                .problems
                .iter()
                .map(|p| Choice {
                    label: p.text.clone(),
                    detail: String::new(),
                    action: p.pass.map_or(Action::Nothing, Action::GoPass),
                })
                .collect(),
        }
    }

    fn search_hits(&self, query: &str) -> Vec<Choice> {
        let has = |text: &str| text.to_lowercase().contains(query);
        let passes = self
            .view
            .passes
            .iter()
            .enumerate()
            .filter(|(_, p)| has(&p.title))
            .map(|(i, p)| Choice {
                label: p.title.clone(),
                detail: t!("RenderGraph.Search.Pass").to_string(),
                action: Action::GoPass(i),
            });
        let columns = self
            .view
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| has(&c.name))
            .map(|(i, c)| Choice {
                label: c.name.clone(),
                detail: kind_label(&c.ty),
                action: Action::GoColumn(i),
            });
        let used: std::collections::HashSet<&str> =
            self.view.passes.iter().map(|p| p.kind.as_str()).collect();
        let catalogue: Vec<Arc<NodeDescriptor>> = self.registry.list();
        let new = catalogue
            .iter()
            .filter(|d| addable(d) && !used.contains(d.kind.as_str()) && has(&d.title))
            .map(|d| Choice {
                label: d.title.clone(),
                detail: t!("RenderGraph.Search.Add").to_string(),
                action: Action::Add(d.kind.clone(), Place::End),
            });
        passes.chain(columns).chain(new).collect()
    }

    /// The buffers matching what is typed into "Find a buffer".
    fn buffer_hits(&self, query: &str) -> Vec<Choice> {
        self.view
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name.to_lowercase().contains(query))
            .map(|(i, c)| Choice {
                label: c.name.clone(),
                detail: kind_label(&c.ty),
                action: Action::GoColumn(i),
            })
            .collect()
    }

    fn palette_choices(&self, place: &Place, query: &str) -> Vec<Choice> {
        let used: std::collections::HashSet<&str> =
            self.view.passes.iter().map(|p| p.kind.as_str()).collect();
        self.registry
            .list()
            .into_iter()
            .filter(|d| {
                addable(d)
                    && (d.title.to_lowercase().contains(query)
                        || d.category.to_lowercase().contains(query))
            })
            .map(|d| {
                let mut detail = format!("{} · {}", d.category, summary(&d));
                if let Some(reason) = d.unsupported {
                    detail = format!("{} {reason} · {detail}", t!("RenderGraph.Palette.NotBuilt"));
                }
                if used.contains(d.kind.as_str()) {
                    detail = format!("{} · {detail}", t!("RenderGraph.Palette.InGraph"));
                }
                Choice {
                    label: d.title.clone(),
                    detail,
                    action: Action::Add(d.kind.clone(), place.clone()),
                }
            })
            .collect()
    }

    fn pick_choices(&self, pass: &str, port: &'static str) -> Vec<Choice> {
        let Some(index) = self.view.pass_index(pass) else {
            return Vec::new();
        };
        let Some(decl) = self.view.passes[index]
            .ports
            .iter()
            .find(|p| p.label == port)
        else {
            return Vec::new();
        };
        let input = decl.direction == Direction::Input;
        let mut choices = Vec::new();
        for (c, column) in self.view.columns.iter().enumerate() {
            let fits = if input {
                decl.ty.accepts(&column.ty).is_ok()
            } else {
                column.ty == decl.ty.ty
            };
            if !fits {
                continue;
            }
            // Read before anything writes it: only last frame's value.
            let previous =
                input && !self.view.writes_before(c, index) && !self.view.writers[c].is_empty();
            let mut detail = kind_label(&column.ty);
            if previous {
                detail = format!("{detail} · {}", t!("RenderGraph.Port.Previous"));
            }
            choices.push(Choice {
                label: column.name.clone(),
                detail,
                action: Action::Wire {
                    pass: pass.to_string(),
                    port,
                    column: Some((column.name.clone(), column.ty.to_string())),
                    previous,
                },
            });
        }
        if input {
            choices.push(Choice {
                label: t!("RenderGraph.Port.None").to_string(),
                detail: String::new(),
                action: Action::Wire {
                    pass: pass.to_string(),
                    port,
                    column: None,
                    previous: false,
                },
            });
        } else {
            choices.push(Choice {
                label: t!("RenderGraph.Port.NewName").to_string(),
                detail: decl.ty.ty.to_string(),
                action: Action::NameColumn {
                    pass: pass.to_string(),
                    port,
                },
            });
        }
        choices
    }

    /// The panel of a dialog over a dimmed backdrop; a click outside closes it.
    fn dialog(
        &self,
        id: &'static str,
        content: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::black().opacity(0.55))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(80.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.overlay = None;
                    this.focus_handle.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(
                v_flex()
                    .w(px(620.0))
                    .max_h(px(760.0))
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius_lg)
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(content),
            )
            .into_any_element()
    }

    fn popup(&self, x: f32, y: f32, width: f32, cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .occlude()
            .py_1()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .shadow_lg()
    }

    pub(crate) fn overlays(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut layers = Vec::new();
        let width = f32::from(window.viewport_size().width);
        if let Some(menu) = self.menu {
            let choices = self.menu_choices(menu);
            let x = match menu {
                Menu::File => 8.0,
                Menu::Edit => 100.0,
                Menu::Problems => (width - 540.0).max(8.0),
            };
            let w = if menu == Menu::Problems { 520.0 } else { 260.0 };
            let list = self.choice_list("render-graph-menu", choices, 14, cx);
            layers.push(self.popup(x, 40.0, w, cx).child(list).into_any_element());
        }
        let query = self.search.read(cx).value().trim().to_lowercase();
        if !query.is_empty() {
            let hits = self.search_hits(&query);
            let list = self.choice_list("render-graph-search", hits, 12, cx);
            layers.push(
                self.popup((width / 2.0 - 240.0).max(8.0), 40.0, 480.0, cx)
                    .child(list)
                    .into_any_element(),
            );
        }
        let query = self.buffer_search.read(cx).value().trim().to_lowercase();
        if !query.is_empty() && self.buffer_list {
            let hits = self.buffer_hits(&query);
            let list = self.choice_list("render-graph-buffers", hits, 12, cx);
            layers.push(
                self.popup((width / 2.0 - 240.0).max(8.0), 40.0, 360.0, cx)
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.buffer_list = false;
                        cx.notify();
                    }))
                    .child(list)
                    .into_any_element(),
            );
        }
        match self.overlay.clone() {
            Some(Overlay::AddPass(place)) => {
                let query = self.palette.read(cx).value().trim().to_lowercase();
                let choices = self.palette_choices(&place, &query);
                let list = self.choice_list("render-graph-palette", choices, 16, cx);
                let content = v_flex()
                    .w_full()
                    .child(div().p_2().child(TextInput::new(&self.palette)))
                    .child(list);
                layers.push(self.dialog("dialog-add-pass", content, cx));
            }
            Some(Overlay::Pick { pass, port }) => {
                let choices = self.pick_choices(&pass, port);
                let title = t!("RenderGraph.Port.PickTitle", port = port).to_string();
                let list = self.choice_list("render-graph-pick", choices, 16, cx);
                let content = v_flex()
                    .w_full()
                    .child(div().p_2().text_sm().child(title))
                    .child(list);
                layers.push(self.dialog("dialog-pick", content, cx));
            }
            Some(Overlay::Reorder) => {
                let content = self.reorder(cx).into_any_element();
                layers.push(self.dialog("dialog-reorder", content, cx));
            }
            None => {}
        }
        layers
    }

    // ── Reorder ─────────────────────────────────────────────────────────────

    /// Moves a pass one step in the draft order if no read breaks.
    fn move_in_draft(&mut self, pass: &str, up: bool, cx: &mut Context<Self>) {
        let mut draft = self.draft.clone();
        step(&mut draft, pass, up);
        if model::order_is_legal(&self.view, &draft) {
            self.draft = draft;
            cx.notify();
        }
    }

    fn apply_draft(&mut self, cx: &mut Context<Self>) {
        let draft = std::mem::take(&mut self.draft);
        self.overlay = None;
        self.edit("RenderGraph.Edit.Reorder", cx, |asset| {
            model::write_sequence(asset, &draft)
        });
    }

    fn reorder(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        // (label, pass id, grouped)
        let mut lines: Vec<(String, Option<String>, bool)> = Vec::new();
        let title = |id: &str| {
            self.view
                .pass_index(id)
                .map_or_else(|| id.to_string(), |i| self.view.passes[i].title.clone())
        };
        for item in &self.draft {
            match item {
                Item::Pass(id) => lines.push((title(id), Some(id.clone()), false)),
                Item::Group { name, passes, .. } => {
                    lines.push((name.clone(), None, false));
                    lines.extend(passes.iter().map(|p| (title(p), Some(p.clone()), true)));
                }
            }
        }
        let chosen = self.selected.first().cloned();
        let range = chosen
            .as_ref()
            .and_then(|id| self.view.pass_index(id))
            .map(|at| {
                let (low, high) = model::legal_range(&self.view, at);
                let after = low.checked_sub(1).map_or_else(
                    || t!("RenderGraph.Reorder.Start").to_string(),
                    |p| self.view.passes[p].title.clone(),
                );
                let before = self.view.passes.get(high + 1).map_or_else(
                    || t!("RenderGraph.Reorder.End").to_string(),
                    |p| p.title.clone(),
                );
                t!("RenderGraph.Reorder.Range", after = after, before = before).to_string()
            })
            .unwrap_or_else(|| t!("RenderGraph.Reorder.Pick").to_string());
        let count = lines.len();
        let lines = Rc::new(lines);
        let list = uniform_list(
            "render-graph-reorder",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let (label, pass, grouped) = lines[i].clone();
                        let row = h_flex()
                            .id(("reorder-row", i))
                            .h(px(LINE))
                            .w_full()
                            .px_3()
                            .gap_2()
                            .text_sm();
                        let Some(pass) = pass else {
                            return row
                                .bg(cx.theme().secondary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label);
                        };
                        let selected = this.selected.first() == Some(&pass);
                        let (up, down) = (pass.clone(), pass.clone());
                        let pick = pass.clone();
                        row.when(grouped, |d| d.pl(px(28.0)))
                            .when(selected, |d| d.bg(cx.theme().secondary))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .when(selected, |d| {
                                d.child(
                                    Button::new(("up", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ArrowUp)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.move_in_draft(&up, true, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("down", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ArrowDown)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.move_in_draft(&down, false, cx)
                                        })),
                                )
                            })
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.select(pick.clone(), cx)),
                            )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px((count.min(18) as f32) * LINE))
        .w_full();
        let unchanged = self.draft == self.view.items;
        v_flex()
            .w_full()
            .child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .child(t!("RenderGraph.Toolbar.Reorder").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(range),
                    ),
            )
            .child(list)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(
                        Button::new("reorder-reset")
                            .ghost()
                            .small()
                            .label(t!("RenderGraph.Reorder.Reset").to_string())
                            .disabled(unchanged)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.draft = this.view.items.clone();
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("reorder-cancel")
                            .ghost()
                            .small()
                            .label(t!("RenderGraph.Reorder.Cancel").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.overlay = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("reorder-apply")
                            .primary()
                            .small()
                            .selected(!unchanged)
                            .label(t!("RenderGraph.Reorder.Apply").to_string())
                            .disabled(unchanged)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_draft(cx))),
                    ),
            )
    }
}

fn addable(descriptor: &NodeDescriptor) -> bool {
    descriptor.kind != ON_FRAME_START && descriptor.kind != OUTPUT
}

/// One step up or down: within a group by swapping; at a group's edge out of
/// it; beside a group into it.
pub(crate) fn step(items: &mut Vec<Item>, pass: &str, up: bool) {
    for i in 0..items.len() {
        match &mut items[i] {
            Item::Pass(id) if id == pass => {
                let Some(other) = (if up {
                    i.checked_sub(1)
                } else {
                    (i + 1 < items.len()).then_some(i + 1)
                }) else {
                    return;
                };
                if matches!(items[other], Item::Pass(_)) {
                    items.swap(i, other);
                    return;
                }
                let Item::Pass(moved) = items.remove(i) else {
                    return;
                };
                let group = if up { other } else { i };
                if let Item::Group { passes, .. } = &mut items[group] {
                    if up {
                        passes.push(moved);
                    } else {
                        passes.insert(0, moved);
                    }
                }
                return;
            }
            Item::Group { passes, .. } => {
                let Some(at) = passes.iter().position(|p| p == pass) else {
                    continue;
                };
                if up && at > 0 {
                    passes.swap(at, at - 1);
                } else if !up && at + 1 < passes.len() {
                    passes.swap(at, at + 1);
                } else {
                    let moved = passes.remove(at);
                    let to = if up { i } else { i + 1 };
                    items.insert(to, Item::Pass(moved));
                }
                return;
            }
            Item::Pass(_) => {}
        }
    }
}
