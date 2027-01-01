//! Drawing the table, virtualized both ways.
//!
//! The layout ([`TableLayout`]) is computed once per edit. A frame looks up the
//! rows and columns in view and builds only those: a handful of row and header
//! elements, and one canvas that paints the visible cells, lines and marks as
//! quads. The cells are not elements; a click or hover is turned into a row and
//! column by arithmetic. The hatching of cells that cannot connect is a single
//! quad under the whole table.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_core::graph::ports::{ColumnType, Format, Tag};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::input::TextInput;
use ui::scroll::{ScrollHandleOffsetable, Scrollbar};
use ui::{h_flex, v_flex, ActiveTheme as _, IconName, Selectable as _, Sizable as _};

use crate::editor::{Editing, RenderGraphEditor};
use crate::layout::{
    column_width, header_name, Filter, Row, RowKind, TableLayout, BAND_H, COLS_H, GPU_W,
};
use crate::model::{Mark, Resolved, State};

/// The column colours, cycled by band (a family, or a lone column).
const PALETTE: [u32; 10] = [
    0x60a5fa, 0xfbbf24, 0x4ade80, 0xc084fc, 0x22d3ee, 0xf472b6, 0xfb923c, 0xa3e635, 0x818cf8,
    0x2dd4bf,
];

pub(crate) fn column_colour(band: usize) -> Hsla {
    rgb(PALETTE[band % PALETTE.len()]).into()
}

/// Where a column's line runs and its marks sit, from the column's centre: the
/// line beside the marks, never over them, tied to each by a stub, curving
/// into the first and last.
const LINE_X: f32 = 8.0;
const MARK_X: f32 = -9.0;
const RADIUS: f32 = 7.0;

/// The size of a header's name.
const HEADER_TEXT: f32 = 11.5;

/// What a column holds, in a word.
pub(crate) fn kind_label(ty: &ColumnType) -> String {
    match ty {
        ColumnType::Texture(t) if t.tag == Some(Tag::Depth) => "depth".into(),
        ColumnType::Texture(t) => match t.format {
            Format::Exact(format) => format!("{format:?}").to_lowercase(),
            Format::SceneColor => "scene colour".into(),
            Format::Target => "target".into(),
        },
        ColumnType::Buffer(layout) => layout.id.to_string(),
        ColumnType::Value { id, .. } => (*id).to_string(),
    }
}

#[derive(Default)]
struct ScrollInner {
    /// How far the content is scrolled, positive.
    x: f32,
    y: f32,
    /// The size of the table body and of its content, last drawn.
    view: (f32, f32),
    content: (f32, f32),
    /// The names pane's width (not scrolled sideways).
    fixed: f32,
    /// Where the cells area is on screen.
    cells: Option<Bounds<Pixels>>,
}

impl ScrollInner {
    fn clamp(&mut self) {
        self.x = self.x.clamp(0.0, (self.content.0 - self.view.0).max(0.0));
        self.y = self.y.clamp(0.0, (self.content.1 - self.view.1).max(0.0));
    }
}

/// The table's scroll position, shared with the scrollbars.
#[derive(Clone, Default)]
pub struct TableScroll(Rc<RefCell<ScrollInner>>);

impl TableScroll {
    pub fn offsets(&self) -> (f32, f32) {
        let s = self.0.borrow();
        (s.x, s.y)
    }

    fn scroll_by(&self, dx: f32, dy: f32) {
        let mut s = self.0.borrow_mut();
        s.x -= dx;
        s.y -= dy;
        s.clamp();
    }

    pub fn to_top(&self) {
        self.0.borrow_mut().y = 0.0;
    }

    pub fn show_row(&self, row: &Row) {
        let mut s = self.0.borrow_mut();
        if row.y < s.y {
            s.y = row.y;
        } else if row.y + row.h > s.y + s.view.1 {
            s.y = row.y + row.h - s.view.1;
        }
        s.clamp();
    }
}

impl ScrollHandleOffsetable for TableScroll {
    fn offset(&self) -> Point<Pixels> {
        let s = self.0.borrow();
        point(px(-s.x), px(-s.y))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut s = self.0.borrow_mut();
        s.x = -f32::from(offset.x);
        s.y = -f32::from(offset.y);
        s.clamp();
    }

    fn content_size(&self) -> Size<Pixels> {
        let s = self.0.borrow();
        size(px(s.content.0), px(s.content.1))
    }
}

struct Colours {
    background: Hsla,
    band: Hsla,
    hover: Hsla,
    line: Hsla,
    hatch: Hsla,
    selected: Hsla,
    missing: Hsla,
}

/// Everything the cell painting needs, taken at render time.
struct Paint {
    layout: Rc<TableLayout>,
    colours: Colours,
    x: f32,
    y: f32,
    hover: Option<(usize, usize)>,
    /// Columns a selected pass reads or writes.
    hot: HashSet<usize>,
    /// Each shown column's colour.
    column_colours: Vec<Hsla>,
    selected_rows: HashSet<usize>,
}

/// Where a comment's text starts, and so the passes under a group.
const NOTE_INDENT: f32 = 22.0;
const MARK: f32 = 11.0;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(x), px(y)),
        size: size(px(w), px(h)),
    }
}

fn paint_mark(window: &mut Window, x: f32, y: f32, mark: Mark, colour: Hsla, c: &Colours) {
    let bounds = rect(x - MARK / 2.0, y - MARK / 2.0, MARK, MARK);
    let round = px(MARK / 2.0);
    let ring = |window: &mut Window, colour: Hsla, style: BorderStyle| {
        window.paint_quad(quad(bounds, round, c.background, px(2.0), colour, style));
    };
    match mark {
        Mark::FirstWrite => window.paint_quad(quad(
            bounds,
            px(2.0),
            colour,
            px(0.0),
            colour,
            BorderStyle::Solid,
        )),
        Mark::Write | Mark::ReadWrite => window.paint_quad(quad(
            bounds,
            px(2.0),
            c.background,
            px(2.0),
            colour,
            BorderStyle::Solid,
        )),
        Mark::Read => ring(window, colour, BorderStyle::Solid),
        Mark::Missing => ring(window, c.missing, BorderStyle::Solid),
        Mark::Previous => ring(window, colour, BorderStyle::Dashed),
    }
}

fn paint_cells(bounds: Bounds<Pixels>, paint: &Paint, window: &mut Window) {
    let layout = &*paint.layout;
    let c = &paint.colours;
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let rows = layout.rows_in(paint.y, paint.y + height);
    let columns = layout.columns_in(paint.x, paint.x + width);
    let row_top = |row: usize| top + layout.rows[row].y - paint.y;
    let column_left = |column: usize| left + layout.x[column] - paint.x;
    let column_w = |column: usize| layout.x[column + 1] - layout.x[column];
    let content_w = (layout.width() - paint.x).min(width);
    let content_h = (layout.height - paint.y).min(height);

    // One hatch under the whole table: every cell not painted over cannot connect.
    window.paint_quad(fill(
        rect(left, top, content_w.max(0.0), content_h.max(0.0)),
        pattern_slash(c.hatch, 1.0, 5.0),
    ));

    for row in rows.clone() {
        let (y, h) = (row_top(row), layout.rows[row].h);
        if !matches!(layout.rows[row].kind, RowKind::Pass(_)) {
            let band = match layout.rows[row].kind {
                RowKind::Group(_) => c.band,
                _ => c.background,
            };
            window.paint_quad(fill(rect(left, y, content_w, h), band));
        } else {
            let open = &layout.connectable[row];
            let first = open.partition_point(|&column| column < columns.start);
            for &column in open[first..]
                .iter()
                .take_while(|&&column| column < columns.end)
            {
                let cell = rect(column_left(column), y, column_w(column), h);
                let hovered = paint.hover == Some((row, column));
                window.paint_quad(fill(cell, if hovered { c.hover } else { c.background }));
                if hovered {
                    window.paint_quad(outline(cell, c.line.opacity(1.0), BorderStyle::Solid));
                }
            }
        }
    }
    // A marked cell is a plain one.
    for column in columns.clone() {
        for &(row, _) in layout.marks_in(column, &rows) {
            if matches!(layout.rows[row].kind, RowKind::Pass(_)) {
                let cell = rect(
                    column_left(column),
                    row_top(row),
                    column_w(column),
                    layout.rows[row].h,
                );
                window.paint_quad(fill(cell, c.background));
            }
        }
    }
    for row in rows.clone() {
        let y = row_top(row) + layout.rows[row].h - 1.0;
        window.paint_quad(fill(rect(left, y, content_w, 1.0), c.line));
        if paint.selected_rows.contains(&row) {
            window.paint_quad(fill(rect(left, row_top(row), content_w, 1.0), c.selected));
            window.paint_quad(fill(rect(left, y, content_w, 1.0), c.selected));
        }
    }
    for column in columns.clone() {
        let x = column_left(column) + column_w(column) - 1.0;
        window.paint_quad(fill(
            rect(x, top, 1.0, content_h.max(0.0)),
            c.line.opacity(0.4),
        ));
    }

    for column in columns.clone() {
        let Some((first, last)) = layout.columns[column].span else {
            continue;
        };
        // The line passes through the view even when both ends are outside it.
        if last < rows.start || first >= rows.end {
            continue;
        }
        let base = paint.column_colours[column];
        let colour = if paint.hot.contains(&column) {
            base
        } else {
            base.opacity(0.6)
        };
        let centre = (column_left(column) + column_w(column) / 2.0).round();
        let (line, mark) = (centre + LINE_X, centre + MARK_X);
        let middle = |row: usize| (row_top(row) + layout.rows[row].h / 2.0).round();
        let tie = |window: &mut Window, row: usize, to: f32| {
            window.paint_quad(fill(rect(mark, middle(row) - 1.0, to - mark, 2.0), colour));
        };
        if first != last {
            let from = (middle(first) + RADIUS - 1.0).max(top);
            let to = (middle(last) - RADIUS + 1.0).min(top + height);
            if to > from {
                window.paint_quad(fill(rect(line - 1.0, from, 2.0, to - from), colour));
            }
            let elbow = |window: &mut Window, row: usize, down: bool| {
                if !rows.contains(&row) {
                    return;
                }
                let y = if down {
                    middle(row) - 1.0
                } else {
                    middle(row) - RADIUS
                };
                let zero = px(0.0);
                let (radii, widths) = if down {
                    (
                        Corners {
                            top_left: zero,
                            top_right: px(RADIUS),
                            bottom_right: zero,
                            bottom_left: zero,
                        },
                        Edges {
                            top: px(2.0),
                            right: px(2.0),
                            bottom: zero,
                            left: zero,
                        },
                    )
                } else {
                    (
                        Corners {
                            top_left: zero,
                            top_right: zero,
                            bottom_right: px(RADIUS),
                            bottom_left: zero,
                        },
                        Edges {
                            top: zero,
                            right: px(2.0),
                            bottom: px(2.0),
                            left: zero,
                        },
                    )
                };
                window.paint_quad(quad(
                    rect(line - RADIUS, y, RADIUS + 1.0, RADIUS + 1.0),
                    radii,
                    transparent_black(),
                    widths,
                    colour,
                    BorderStyle::Solid,
                ));
                tie(window, row, line - RADIUS);
            };
            elbow(window, first, true);
            elbow(window, last, false);
        }
        for &(row, kind) in layout.marks_in(column, &rows) {
            if first != last && row != first && row != last {
                tie(window, row, line);
            }
            paint_mark(window, mark, middle(row), kind, colour, c);
        }
    }
}

impl RenderGraphEditor {
    fn names_width(&self, window: &Window) -> f32 {
        let view = self.scroll.0.borrow().view.0;
        let view = if view > 0.0 {
            view
        } else {
            f32::from(window.viewport_size().width)
        };
        (view * 0.42).clamp(270.0, 380.0)
    }

    fn hot_columns(&self, view: &Resolved) -> HashSet<usize> {
        self.selected
            .iter()
            .filter_map(|id| view.pass_index(id))
            .flat_map(|p| view.marks(p).into_keys())
            .filter_map(|column| self.layout.shown(column))
            .collect()
    }

    /// Replaces the layout's estimated column widths by the names' measured
    /// ones, once per layout.
    fn measure_columns(&mut self, window: &mut Window) {
        if !std::mem::take(&mut self.unmeasured) {
            return;
        }
        let font = window.text_style().font();
        let widths: Vec<f32> = self
            .layout
            .columns
            .iter()
            .map(|cells| {
                let name = header_name(&self.view.columns[cells.column], self.bands);
                let shaped = window.text_system().shape_line(
                    SharedString::from(name.to_string()),
                    px(HEADER_TEXT),
                    &[TextRun {
                        len: name.len(),
                        font: font.clone(),
                        color: gpui::black().into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                        letter_spacing: None,
                    }],
                    None,
                );
                column_width(f32::from(shaped.width))
            })
            .collect();
        Rc::make_mut(&mut self.layout).set_widths(&widths);
    }

    pub(crate) fn table(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.measure_columns(window);
        let layout = self.layout.clone();
        let view = self.view.clone();
        let names = self.names_width(window);
        let fixed = names + GPU_W;
        {
            let mut scroll = self.scroll.0.borrow_mut();
            scroll.fixed = fixed;
            scroll.content = (fixed + layout.width(), layout.height);
            scroll.clamp();
        }
        let (sx, sy) = self.scroll.offsets();
        // Last frame's body size; the window bounds it before the first one.
        let size = self.scroll.0.borrow().view;
        let size = if size.1 > 0.0 {
            size
        } else {
            let window = window.viewport_size();
            (f32::from(window.width), f32::from(window.height))
        };
        let rows = layout.rows_in(sy, sy + size.1 + BAND_H);
        let columns = layout.columns_in(sx, sx + size.0);

        let names_pane = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(fixed))
            .bg(cx.theme().background)
            .border_r_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .children(rows.map(|row| self.name_row(row, sy, names, cx)));

        let selected_rows = self
            .selected
            .iter()
            .filter_map(|id| view.pass_index(id))
            .filter_map(|p| layout.pass_rows.get(&p).copied())
            .collect();
        let paint = Paint {
            layout: layout.clone(),
            colours: Colours {
                background: cx.theme().background,
                band: cx.theme().secondary,
                hover: cx.theme().secondary,
                line: cx.theme().border,
                hatch: cx.theme().foreground.opacity(0.11),
                selected: cx.theme().info,
                missing: cx.theme().danger,
            },
            x: sx,
            y: sy,
            hover: self.hover,
            hot: self.hot_columns(&view),
            column_colours: layout
                .columns
                .iter()
                .map(|c| column_colour(view.columns[c.column].band))
                .collect(),
            selected_rows,
        };
        let scroll = self.scroll.clone();
        let editor = cx.entity().downgrade();
        let painter = canvas(
            move |bounds, window, cx| {
                let (cells_w, cells_h) =
                    (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let grew = {
                    let mut s = scroll.0.borrow_mut();
                    let view = (cells_w + s.fixed, cells_h);
                    let grew = s.view != view;
                    s.view = view;
                    s.cells = Some(bounds);
                    grew
                };
                // The first frame and a resize were built from an old size.
                if grew {
                    let editor = editor.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = editor.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            move |bounds, (), window, _cx| paint_cells(bounds, &paint, window),
        )
        .size_full();

        let cells = div()
            .id("render-graph-cells")
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .left(px(fixed))
            .overflow_hidden()
            .child(painter)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus_handle.focus(window, cx);
                    this.cell_down(event, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let at = this.cell_at(event.position);
                if at != this.hover {
                    this.hover = at;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.hover.take().is_some() {
                    cx.notify();
                }
            }));

        let body = div()
            .id("render-graph-table-body")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(20.0));
                let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
                if event.modifiers.shift && dx == 0.0 {
                    std::mem::swap(&mut dx, &mut dy);
                }
                this.scroll.scroll_by(dx, dy);
                this.hover = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(names_pane)
            .child(cells)
            .children(self.cell_tooltip(sx, sy, fixed, cx))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::both(&self.scrollbar, &self.scroll)),
            );

        v_flex()
            .size_full()
            .min_w_0()
            .child(self.header(columns, sx, names, cx))
            .child(body)
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(usize, usize)> {
        let s = self.scroll.0.borrow();
        let cells = s.cells.filter(|b| b.contains(&position))?;
        let x = f32::from(position.x - cells.origin.x) + s.x;
        let y = f32::from(position.y - cells.origin.y) + s.y;
        Some((self.layout.row_at(y)?, self.layout.column_at(x)?))
    }

    fn cell_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some((row, column)) = self.cell_at(event.position) else {
            return;
        };
        match self.layout.rows[row].kind.clone() {
            RowKind::Pass(pass) => {
                let id = self.view.passes[pass].id.clone();
                let modifiers = event.modifiers;
                let plain = !modifiers.secondary() && !modifiers.shift;
                let actionable = self.layout.is_connectable(row, column)
                    || self.layout.mark_at(column, row).is_some_and(Mark::reads);
                // Named before the selection moves the columns shown.
                let column = self.layout.columns[column].column;
                self.select_with(&id, modifiers, cx);
                if plain && actionable {
                    self.click_cell(pass, column, cx);
                }
            }
            RowKind::Group(group) => {
                let id = self.view.groups[group].id.clone();
                if self.folded.contains(&id) {
                    self.toggle_group(&id, cx);
                }
            }
            RowKind::Note { .. } | RowKind::Footer => {}
        }
    }

    fn cell_tooltip(&self, sx: f32, sy: f32, fixed: f32, cx: &Context<Self>) -> Option<Div> {
        let (row, column) = self.hover?;
        let RowKind::Pass(pass) = self.layout.rows.get(row)?.kind else {
            return None;
        };
        let title = &self.view.passes.get(pass)?.title;
        let col = self
            .view
            .columns
            .get(self.layout.columns.get(column)?.column)?;
        let text = match self.layout.mark_at(column, row) {
            Some(Mark::FirstWrite) => {
                t!(
                    "RenderGraph.Cell.WritesFirst",
                    pass = title,
                    column = col.name
                )
            }
            Some(Mark::Write) => t!("RenderGraph.Cell.Writes", pass = title, column = col.name),
            Some(Mark::Read) => t!("RenderGraph.Cell.Reads", pass = title, column = col.name),
            Some(Mark::ReadWrite) => t!("RenderGraph.Cell.Both", pass = title, column = col.name),
            Some(Mark::Previous) => {
                t!("RenderGraph.Cell.Previous", pass = title, column = col.name)
            }
            Some(Mark::Missing) => t!("RenderGraph.Cell.Missing", pass = title, column = col.name),
            None if self.layout.is_connectable(row, column) => {
                t!("RenderGraph.Cell.Connect", pass = title, column = col.name)
            }
            None => t!("RenderGraph.Cell.Cannot", pass = title, column = col.name),
        }
        .to_string();
        let x = fixed + self.layout.x[column] - sx + 8.0;
        let y = self.layout.rows[row].y - sy + self.layout.rows[row].h + 2.0;
        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .px_2()
                .py_1()
                .text_xs()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .shadow_md()
                .child(text),
        )
    }

    fn header(
        &mut self,
        columns: std::ops::Range<usize>,
        sx: f32,
        names: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter = |this: &Self,
                      id: &'static str,
                      label: String,
                      which: Filter,
                      cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .label(label)
                .selected(this.filter == which)
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(which, cx)))
        };
        let all = filter(
            self,
            "filter-all",
            t!("RenderGraph.Filter.All").to_string(),
            Filter::All,
            cx,
        );
        let off = filter(
            self,
            "filter-off",
            t!("RenderGraph.Filter.NotRunning").to_string(),
            Filter::NotRunning,
            cx,
        );
        let cost = filter(
            self,
            "filter-cost",
            t!("RenderGraph.Filter.Costliest").to_string(),
            Filter::Costliest,
            cx,
        );
        let total = self
            .timings
            .total
            .map_or_else(|| "–".to_string(), |ms| format!("{ms:.2}"));
        let layout = self.layout.clone();
        let bands = self.bands;
        let top = if bands { BAND_H } else { 0.0 };
        let mut headers: Vec<AnyElement> = Vec::new();
        for at in columns.clone() {
            let c = layout.columns[at].column;
            let column = &self.view.columns[c];
            let tip = format!("{} ({})", column.name, column.ty);
            let filtered = self.only_column() == Some(c);
            let left = layout.x[at] - sx;
            let width = layout.x[at + 1] - layout.x[at];
            headers.push(
                div()
                    .id(("column-header", c))
                    .absolute()
                    .top(px(top))
                    .h(px(COLS_H))
                    .left(px(left))
                    .w(px(width))
                    .px_1()
                    .border_r_1()
                    .border_color(cx.theme().border.opacity(0.4))
                    .cursor_pointer()
                    .when(filtered, |d| d.bg(cx.theme().secondary))
                    .hover(|s| s.bg(cx.theme().secondary))
                    .child(
                        h_flex().size_full().justify_center().child(
                            div()
                                .max_w_full()
                                .text_size(px(HEADER_TEXT))
                                .truncate()
                                .child(header_name(column, bands).to_string()),
                        ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(3.0))
                            .bg(column_colour(column.band)),
                    )
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_only(c, cx)))
                    .into_any_element(),
            );
        }
        if bands {
            // Runs of one band among the shown columns, over the visible ones.
            let band_of = |at: usize| self.view.columns[layout.columns[at].column].band;
            let mut at = columns.start;
            while at > 0 && at < layout.columns.len() && band_of(at - 1) == band_of(at) {
                at -= 1;
            }
            while at < columns.end {
                let band = band_of(at);
                let mut end = at + 1;
                while end < layout.columns.len() && band_of(end) == band {
                    end += 1;
                }
                let colour = column_colour(band);
                let label = self.view.bands[band].as_deref().map(|family| {
                    let mut chars = family.chars();
                    chars.next().map_or_else(String::new, |first| {
                        first.to_uppercase().chain(chars).collect()
                    })
                });
                headers.push(
                    div()
                        .absolute()
                        .top_0()
                        .h(px(BAND_H))
                        .left(px(layout.x[at] - sx))
                        .w(px(layout.x[end] - layout.x[at]))
                        .border_b_2()
                        .border_color(colour)
                        .when_some(label, |d, label| {
                            d.bg(colour.opacity(0.15))
                                .px_1()
                                .text_size(px(HEADER_TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(div().truncate().child(label))
                        })
                        .into_any_element(),
                );
                at = end;
            }
        }
        h_flex()
            .w_full()
            .h(px(top + COLS_H))
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .w(px(names))
                    .flex_shrink_0()
                    .px_2()
                    .gap_1()
                    .child(all)
                    .child(off)
                    .child(cost)
                    .child(div().flex_1())
                    .child(
                        Button::new("fold-all")
                            .ghost()
                            .xsmall()
                            .icon(IconName::List)
                            .tooltip(t!("RenderGraph.Group.FoldAll").to_string())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all_groups(cx))),
                    ),
            )
            .child(
                v_flex()
                    .w(px(GPU_W))
                    .flex_shrink_0()
                    .h_full()
                    .justify_center()
                    .items_end()
                    .pr_2()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .child(t!("RenderGraph.GpuMs").to_string())
                    .child(div().text_color(cx.theme().muted_foreground).child(total)),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .relative()
                    .overflow_hidden()
                    .children(headers),
            )
    }

    /// The fixed part of one row: the name and its GPU time.
    fn name_row(&self, row: usize, sy: f32, names: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let Row { kind, y, h } = self.layout.rows[row].clone();
        let base = h_flex()
            .id(("name-row", row))
            .absolute()
            .left_0()
            .top(px(y - sy))
            .h(px(h))
            .w_full()
            .border_b_1()
            .border_color(cx.theme().border);
        match kind {
            RowKind::Pass(pass) => self.pass_name_row(base, pass, names, cx),
            RowKind::Group(group) => self.group_name_row(base, group, names, cx),
            RowKind::Note { id, text } => {
                let editing = self.editing == Some(Editing::Note(id.clone()));
                let delete = id.clone();
                base.pl(px(NOTE_INDENT))
                    .pr_2()
                    .gap_1()
                    .text_xs()
                    .bg(cx.theme().warning.opacity(0.12))
                    .child(if editing {
                        div()
                            .flex_1()
                            .child(TextInput::new(&self.field).xsmall())
                            .into_any_element()
                    } else {
                        let id = id.clone();
                        let shown = text.clone();
                        div()
                            .id(("note-text", row))
                            .flex_1()
                            .truncate()
                            .child(shown)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.begin_editing(Editing::Note(id.clone()), &text, window, cx)
                            }))
                            .into_any_element()
                    })
                    .child(
                        Button::new(("note-delete", row))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip(t!("RenderGraph.Note.Delete").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit("RenderGraph.Edit.Note", cx, |asset| {
                                    crate::model::set_note(asset, &delete, None)
                                });
                            })),
                    )
            }
            RowKind::Footer => base
                .px_2()
                .gap_2()
                .child(
                    Button::new("footer-add-pass")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .label(t!("RenderGraph.Toolbar.AddPass").to_string())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_add_pass(crate::model::Place::End, window, cx)
                        })),
                )
                .child(
                    Button::new("footer-add-group")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Group)
                        .label(t!("RenderGraph.Toolbar.AddGroup").to_string())
                        .on_click(cx.listener(|this, _, window, cx| this.add_group(window, cx))),
                ),
        }
    }

    fn pass_name_row(
        &self,
        base: Stateful<Div>,
        pass: usize,
        names: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let row = &self.view.passes[pass];
        let id = row.id.clone();
        let selected = self.selected.contains(&row.id);
        // How this row relates to the selected ones: feeds them, or reads them.
        let selection: Vec<usize> = self
            .selected
            .iter()
            .filter_map(|s| self.view.pass_index(s))
            .collect();
        let shares = |writes_here: bool| {
            selection.iter().any(|&s| {
                s != pass
                    && self.view.marks(s).iter().any(|(&c, m)| {
                        let theirs = self.view.marks(pass).get(&c).copied();
                        theirs.is_some_and(|t| {
                            if writes_here {
                                t.writes() && m.reads() && pass < s
                            } else {
                                t.reads() && m.writes() && pass > s
                            }
                        })
                    })
            })
        };
        let edge = if shares(true) {
            Some(cx.theme().info)
        } else if shares(false) {
            Some(cx.theme().success)
        } else {
            None
        };
        let state = match row.state {
            State::Running => div().size(px(8.0)).rounded_full().bg(cx.theme().success),
            State::Partly => div().size(px(8.0)).rounded_full().bg(cx.theme().warning),
            State::Idle => div()
                .size(px(8.0))
                .rounded_full()
                .border_1()
                .border_color(cx.theme().muted_foreground),
            State::Off => div().size(px(8.0)).bg(cx.theme().muted_foreground),
            State::NotBuilt => div().size(px(8.0)).rounded(px(1.0)).bg(cx.theme().warning),
        };
        let dim = !row.state.runs();
        let ms = self
            .pass_ms(pass)
            .filter(|_| row.state.runs())
            .map_or_else(|| "–".to_string(), |ms| format!("{ms:.2}"));
        let off = row.state == State::Off;
        let group = SharedString::from(format!("pass-row-{pass}"));
        let toggle = id.clone();
        let above = id.clone();
        let select = id.clone();
        base.group(group.clone())
            .when(selected, |d| {
                d.bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().info)
            })
            .hover(|s| s.bg(cx.theme().secondary))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus_handle.focus(window, cx);
                this.select_with(&select, event.modifiers(), cx);
            }))
            .child(
                h_flex()
                    .w(px(names))
                    .flex_shrink_0()
                    .h_full()
                    .gap_2()
                    // Indented under the group, to where a comment's text starts
                    // (the note row's padding, less the edge border).
                    .pl(px(NOTE_INDENT - 3.0))
                    .pr_2()
                    .border_l(px(3.0))
                    .border_color(edge.unwrap_or_else(transparent_black))
                    .child(state)
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .when(dim, |d| d.text_color(cx.theme().muted_foreground))
                            .child(row.title.clone()),
                    )
                    .when(row.editor_only, |d| {
                        d.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("RenderGraph.EditorOnly").to_string()),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(row.why.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .when(!off && !selected, |d| {
                                d.invisible().group_hover(group.clone(), |s| s.visible())
                            })
                            .child(
                                Button::new(("eye", pass))
                                    .ghost()
                                    .xsmall()
                                    .icon(if off { IconName::EyeOff } else { IconName::Eye })
                                    .tooltip(t!("RenderGraph.Toggle").to_string())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_enabled(&toggle, cx)
                                    })),
                            ),
                    )
                    .when(self.filter == Filter::All, |d| {
                        d.child(
                            div()
                                .invisible()
                                .group_hover(group.clone(), |s| s.visible())
                                .child(
                                    Button::new(("insert", pass))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .tooltip(t!("RenderGraph.AddAbove").to_string())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            let place = crate::model::Place::Before(above.clone());
                                            this.open_add_pass(place, window, cx)
                                        })),
                                ),
                        )
                    }),
            )
            .child(
                h_flex()
                    .w(px(GPU_W))
                    .flex_shrink_0()
                    .h_full()
                    .justify_end()
                    .pr_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(ms),
            )
    }

    fn group_name_row(
        &self,
        base: Stateful<Div>,
        group: usize,
        names: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let info = &self.view.groups[group];
        let members = info.passes.clone();
        let count = members.len();
        let running = members
            .clone()
            .filter(|&p| self.view.passes[p].state.runs())
            .count();
        let unbuilt = members
            .clone()
            .filter(|&p| self.view.passes[p].state == State::NotBuilt)
            .count();
        let total: Option<f32> = members
            .filter(|&p| self.view.passes[p].state.runs())
            .filter_map(|p| self.pass_ms(p))
            .fold(None, |sum, ms| Some(sum.unwrap_or(0.0) + ms));
        let folded = self.folded.contains(&info.id);
        let editing = self.editing == Some(Editing::Group(info.id.clone()));
        let note = if count == 0 {
            t!("RenderGraph.Group.Empty").to_string()
        } else {
            t!(
                "RenderGraph.Group.Running",
                running = running,
                count = count
            )
            .to_string()
        };
        let (toggle, rename, add, delete) = (
            info.id.clone(),
            info.id.clone(),
            info.id.clone(),
            info.id.clone(),
        );
        let name = info.name.clone();
        base.bg(cx.theme().secondary)
            .child(
                h_flex()
                    .w(px(names))
                    .flex_shrink_0()
                    .h_full()
                    .gap_2()
                    .px_2()
                    .child(
                        Button::new(("fold", group))
                            .ghost()
                            .xsmall()
                            .icon(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_group(&toggle, cx)),
                            ),
                    )
                    .child(if editing {
                        div()
                            .w(px(160.0))
                            .child(TextInput::new(&self.field).xsmall())
                            .into_any_element()
                    } else {
                        let current = name.clone();
                        div()
                            .id(("group-name", group))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(name)
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if event.click_count() == 2 {
                                    this.begin_editing(
                                        Editing::Group(rename.clone()),
                                        &current,
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .into_any_element()
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(note),
                    )
                    .when(unbuilt > 0, |d| {
                        d.child(
                            div().text_xs().text_color(cx.theme().warning).child(
                                t!("RenderGraph.Group.NotBuilt", count = unbuilt).to_string(),
                            ),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new(("group-add", group))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t!("RenderGraph.Toolbar.AddPass").to_string())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_add_pass(
                                    crate::model::Place::Group(add.clone()),
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .when(count == 0, |d| {
                        d.child(
                            Button::new(("group-delete", group))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip(t!("RenderGraph.Group.Delete").to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.edit("RenderGraph.Edit.DeleteGroup", cx, |asset| {
                                        crate::model::delete_group(asset, &delete)
                                    });
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .w(px(GPU_W))
                    .flex_shrink_0()
                    .h_full()
                    .justify_end()
                    .pr_2()
                    .text_xs()
                    .child(total.map_or_else(|| "–".to_string(), |ms| format!("{ms:.2}"))),
            )
    }
}
