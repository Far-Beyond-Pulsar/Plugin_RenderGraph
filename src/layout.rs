//! The table's geometry, computed once per edit (or filter or fold change).
//!
//! Scrolling and painting only look things up: the row range of a scroll
//! offset is a binary search, the column range a division, each column's line
//! is one span and its marks a sorted list. Nothing here runs per frame, and
//! nothing is as large as rows times columns.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use helio_core::graph::ports::{ColumnType, Direction};

use crate::model::{self, Mark, Resolved};
use helio_graph_asset::GraphAsset;

/// Narrowest and widest a column is: as wide as its name between them.
pub const COL_MIN: f32 = 44.0;
pub const COL_MAX: f32 = 200.0;
/// Room around a header's name.
pub const COL_PAD: f32 = 18.0;
pub const GPU_W: f32 = 70.0;
pub const BAND_H: f32 = 22.0;
pub const COLS_H: f32 = 38.0;
pub const GROUP_H: f32 = 28.0;
pub const NOTE_H: f32 = 24.0;
pub const PASS_H: f32 = 27.0;
pub const FOOTER_H: f32 = 30.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    NotRunning,
    Costliest,
}

/// How many passes the Costliest filter shows.
pub const COSTLIEST: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub enum RowKind {
    Group(usize),
    /// A note above a pass, by comment id.
    Note {
        id: String,
        text: String,
    },
    Pass(usize),
    Footer,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: RowKind,
    pub y: f32,
    pub h: f32,
}

/// What is shown, beside the document.
#[derive(Clone, Debug)]
pub struct Options {
    pub filter: Filter,
    /// Ids of folded groups.
    pub folded: HashSet<String>,
    /// Show only the passes using this column, and their columns.
    pub only: Option<usize>,
    /// Indices of the selected passes.
    pub selected: HashSet<usize>,
    /// Hide the columns only a folded group's own passes use.
    pub hide_internal: bool,
    /// Columns in the order of first write (else by name).
    pub by_first_write: bool,
    /// A family band above short names.
    pub bands: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            filter: Filter::All,
            folded: HashSet::new(),
            only: None,
            selected: HashSet::new(),
            hide_internal: true,
            by_first_write: true,
            bands: true,
        }
    }
}

/// The name a column's header shows.
pub fn header_name(column: &model::Column, bands: bool) -> &str {
    if bands {
        &column.short
    } else {
        &column.name
    }
}

/// A column's width for a name measuring `text` pixels.
pub fn column_width(text: f32) -> f32 {
    (text.ceil() + COL_PAD).clamp(COL_MIN, COL_MAX)
}

#[derive(Clone, Debug, Default)]
pub struct ColumnCells {
    /// Index into [`Resolved::columns`].
    pub column: usize,
    /// Rows with a mark, ascending.
    pub marks: Vec<(usize, Mark)>,
    /// First and last row the line runs through.
    pub span: Option<(usize, usize)>,
}

#[derive(Clone, Debug, Default)]
pub struct TableLayout {
    pub rows: Vec<Row>,
    pub height: f32,
    /// The columns shown, left to right; every column index below is one here.
    pub columns: Vec<ColumnCells>,
    /// The left edge of each column, and the right edge of the last.
    pub x: Vec<f32>,
    /// Columns hidden as internal to folded groups.
    pub hidden: usize,
    /// Columns a row can be connected to and has no mark in, ascending.
    pub connectable: Vec<Vec<usize>>,
    /// Row of each pass that is shown.
    pub pass_rows: HashMap<usize, usize>,
}

impl TableLayout {
    pub fn build(
        asset: &GraphAsset,
        view: &Resolved,
        options: &Options,
        cost: impl Fn(usize) -> Option<f32>,
    ) -> Self {
        let filter = options.filter;
        let folded = &options.folded;
        let users: Option<HashSet<usize>> = options.only.map(|column| {
            (0..view.passes.len())
                .filter(|&p| view.marks(p).contains_key(&column))
                .collect()
        });
        let shown: Option<HashSet<usize>> = match filter {
            Filter::All => None,
            Filter::NotRunning => Some(
                (0..view.passes.len())
                    .filter(|&p| !view.passes[p].state.runs())
                    .collect(),
            ),
            Filter::Costliest => {
                let mut by_cost: Vec<(usize, f32)> = (0..view.passes.len())
                    .filter_map(|p| Some((p, cost(p)?)))
                    .collect();
                by_cost.sort_by(|a, b| b.1.total_cmp(&a.1));
                Some(
                    by_cost
                        .into_iter()
                        .take(COSTLIEST)
                        .map(|(p, _)| p)
                        .collect(),
                )
            }
        };
        let visible = |p: usize| {
            shown.as_ref().map_or(true, |s| s.contains(&p))
                && users.as_ref().map_or(true, |s| s.contains(&p))
        };
        // A filtered table is expanded and has no footer.
        let whole = filter == Filter::All && users.is_none();

        let (order, hidden) = shown_columns(view, options, users.as_ref());
        // Where each view column is shown.
        let mut at: Vec<Option<usize>> = vec![None; view.columns.len()];
        for (shown, &column) in order.iter().enumerate() {
            at[column] = Some(shown);
        }

        let mut layout = TableLayout {
            columns: order
                .iter()
                .map(|&column| ColumnCells {
                    column,
                    ..Default::default()
                })
                .collect(),
            hidden,
            ..Default::default()
        };
        let mut y = 0.0;
        let mut push = |layout: &mut TableLayout, kind: RowKind, h: f32| -> usize {
            layout.rows.push(Row { kind, y, h });
            layout.connectable.push(Vec::new());
            y += h;
            layout.rows.len() - 1
        };

        // Columns a port accepts, by the distinct types in the graph.
        let mut types: Vec<(ColumnType, Vec<usize>)> = Vec::new();
        for (c, column) in view.columns.iter().enumerate() {
            match types.iter_mut().find(|(ty, _)| *ty == column.ty) {
                Some((_, list)) => list.push(c),
                None => types.push((column.ty, vec![c])),
            }
        }

        let at = &at;
        let pass_row =
            |layout: &mut TableLayout,
             p: usize,
             push: &mut dyn FnMut(&mut TableLayout, RowKind, f32) -> usize| {
                let pass = &view.passes[p];
                if let Some(note) = model::note_of(asset, &pass.id) {
                    push(
                        layout,
                        RowKind::Note {
                            id: note.id.clone(),
                            text: note.text.clone(),
                        },
                        NOTE_H,
                    );
                }
                let row = push(layout, RowKind::Pass(p), PASS_H);
                layout.pass_rows.insert(p, row);
                let marks = view.marks(p);
                for (&column, &mark) in &marks {
                    if let Some(c) = at[column] {
                        layout.columns[c].marks.push((row, mark));
                    }
                }
                let mut open: Vec<usize> = Vec::new();
                for port in pass
                    .ports
                    .iter()
                    .filter(|port| port.direction != Direction::Output)
                {
                    for (ty, list) in &types {
                        if port.ty.accepts(ty).is_ok() {
                            open.extend(
                                list.iter()
                                    .filter(|c| !marks.contains_key(c))
                                    .filter_map(|&c| at[c]),
                            );
                        }
                    }
                }
                open.sort_unstable();
                open.dedup();
                layout.connectable[row] = open;
            };

        // Groups are contiguous ranges of passes; walk the run order.
        let mut p = 0;
        let mut group_at = 0;
        loop {
            let group = view.groups.get(group_at).filter(|g| g.passes.start == p);
            if let Some(group) = group {
                let g = group_at;
                group_at += 1;
                let members: Vec<usize> = group.passes.clone().filter(|&m| visible(m)).collect();
                p = group.passes.end;
                if members.is_empty() && !whole {
                    continue;
                }
                let header = push(&mut layout, RowKind::Group(g), GROUP_H);
                if folded.contains(&group.id) && whole {
                    let mut merged: HashMap<usize, Mark> = HashMap::new();
                    for &m in &members {
                        for (column, mark) in view.marks(m) {
                            merged
                                .entry(column)
                                .and_modify(|old| {
                                    if *old == Mark::FirstWrite || mark == Mark::FirstWrite {
                                        *old = Mark::FirstWrite;
                                    } else if old.reads() != mark.reads()
                                        || old.writes() != mark.writes()
                                    {
                                        *old = Mark::ReadWrite;
                                    }
                                })
                                .or_insert(mark);
                        }
                    }
                    for (column, mark) in merged {
                        if let Some(c) = at[column] {
                            layout.columns[c].marks.push((header, mark));
                        }
                    }
                } else {
                    for m in members {
                        pass_row(&mut layout, m, &mut push);
                    }
                }
                continue;
            }
            if p >= view.passes.len() {
                break;
            }
            if visible(p) {
                pass_row(&mut layout, p, &mut push);
            }
            p += 1;
        }
        if whole {
            push(&mut layout, RowKind::Footer, FOOTER_H);
        }
        layout.height = y;

        for column in &mut layout.columns {
            column.marks.sort_by_key(|(row, _)| *row);
            column.span = match (column.marks.first(), column.marks.last()) {
                (Some(a), Some(b)) => Some((a.0, b.0)),
                _ => None,
            };
        }
        let widths: Vec<f32> = order
            .iter()
            .map(|&c| {
                let name = header_name(&view.columns[c], options.bands);
                column_width(name.chars().count() as f32 * 6.6)
            })
            .collect();
        layout.set_widths(&widths);
        layout
    }

    /// Sets each shown column's width (the estimate is replaced once the text
    /// is measured).
    pub fn set_widths(&mut self, widths: &[f32]) {
        let mut x = 0.0;
        self.x = std::iter::once(0.0)
            .chain(widths.iter().map(|w| {
                x += w;
                x
            }))
            .collect();
    }

    /// The width of all shown columns.
    pub fn width(&self) -> f32 {
        self.x.last().copied().unwrap_or(0.0)
    }

    /// The shown column of a view column.
    pub fn shown(&self, column: usize) -> Option<usize> {
        self.columns.iter().position(|c| c.column == column)
    }

    /// The rows overlapping `top..bottom`.
    pub fn rows_in(&self, top: f32, bottom: f32) -> Range<usize> {
        let first = self.rows.partition_point(|r| r.y + r.h <= top);
        let last = self.rows.partition_point(|r| r.y < bottom);
        first..last.max(first)
    }

    pub fn row_at(&self, y: f32) -> Option<usize> {
        let at = self.rows.partition_point(|r| r.y + r.h <= y);
        self.rows.get(at).filter(|r| r.y <= y).map(|_| at)
    }

    /// The columns overlapping `left..right`.
    pub fn columns_in(&self, left: f32, right: f32) -> Range<usize> {
        let count = self.columns.len();
        let first = self.x[1..].partition_point(|&end| end <= left).min(count);
        let last = self.x[..count].partition_point(|&start| start < right);
        first..last.max(first)
    }

    pub fn column_at(&self, x: f32) -> Option<usize> {
        if x < 0.0 {
            return None;
        }
        let at = self.x[1..].partition_point(|&end| end <= x);
        (at < self.columns.len()).then_some(at)
    }

    /// The marks of `column` in `rows`.
    pub fn marks_in(&self, column: usize, rows: &Range<usize>) -> &[(usize, Mark)] {
        let marks = &self.columns[column].marks;
        let first = marks.partition_point(|(r, _)| *r < rows.start);
        let last = marks.partition_point(|(r, _)| *r < rows.end);
        &marks[first..last]
    }

    pub fn mark_at(&self, column: usize, row: usize) -> Option<Mark> {
        let marks = &self.columns[column].marks;
        marks
            .binary_search_by_key(&row, |(r, _)| *r)
            .ok()
            .map(|i| marks[i].1)
    }

    pub fn is_connectable(&self, row: usize, column: usize) -> bool {
        self.connectable[row].binary_search(&column).is_ok()
    }
}

/// The view columns shown under `options`, and how many are hidden as internal
/// to folded groups.
fn shown_columns(
    view: &Resolved,
    options: &Options,
    users: Option<&HashSet<usize>>,
) -> (Vec<usize>, usize) {
    let mut of_column: Vec<Vec<usize>> = vec![Vec::new(); view.columns.len()];
    for p in 0..view.passes.len() {
        for column in view.marks(p).into_keys() {
            of_column[column].push(p);
        }
    }
    let mut hidden = 0;
    let mut columns: Vec<usize> = (0..view.columns.len())
        .filter(|&c| match users {
            Some(users) => of_column[c].iter().any(|p| users.contains(p)),
            None => {
                let internal = options.hide_internal
                    && options.filter == Filter::All
                    && model::internal_to_folded(
                        &of_column[c],
                        |p| view.passes[p].group,
                        |g| options.folded.contains(&view.groups[g].id),
                        &options.selected,
                    );
                hidden += usize::from(internal);
                !internal
            }
        })
        .collect();
    if !options.by_first_write {
        columns.sort_by(|&a, &b| view.columns[a].name.cmp(&view.columns[b].name));
    }
    (columns, hidden)
}
