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

pub const COL_W: f32 = 76.0;
pub const GPU_W: f32 = 70.0;
pub const HEADER_H: f32 = 58.0;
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

#[derive(Clone, Debug, Default)]
pub struct ColumnCells {
    /// Rows with a mark, ascending.
    pub marks: Vec<(usize, Mark)>,
    /// First and last row the line runs through.
    pub span: Option<(usize, usize)>,
}

#[derive(Clone, Debug, Default)]
pub struct TableLayout {
    pub rows: Vec<Row>,
    pub height: f32,
    pub columns: Vec<ColumnCells>,
    /// Columns a row can be connected to and has no mark in, ascending.
    pub connectable: Vec<Vec<usize>>,
    /// Row of each pass that is shown.
    pub pass_rows: HashMap<usize, usize>,
}

impl TableLayout {
    pub fn build(
        asset: &GraphAsset,
        view: &Resolved,
        filter: Filter,
        folded: &HashSet<String>,
        cost: impl Fn(usize) -> Option<f32>,
    ) -> Self {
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
        let visible = |p: usize| shown.as_ref().map_or(true, |s| s.contains(&p));

        let mut layout = TableLayout {
            columns: vec![ColumnCells::default(); view.columns.len()],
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
                    layout.columns[column].marks.push((row, mark));
                }
                let mut open: Vec<usize> = Vec::new();
                for port in pass
                    .ports
                    .iter()
                    .filter(|port| port.direction != Direction::Output)
                {
                    for (ty, list) in &types {
                        if port.ty.accepts(ty).is_ok() {
                            open.extend(list.iter().copied().filter(|c| !marks.contains_key(c)));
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
                if members.is_empty() && filter != Filter::All {
                    continue;
                }
                let header = push(&mut layout, RowKind::Group(g), GROUP_H);
                if folded.contains(&group.id) && filter == Filter::All {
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
                        layout.columns[column].marks.push((header, mark));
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
        if filter == Filter::All {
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
        layout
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
        let first = ((left / COL_W).floor().max(0.0) as usize).min(count);
        let last = ((right / COL_W).ceil().max(0.0) as usize).min(count);
        first..last.max(first)
    }

    pub fn column_at(&self, x: f32) -> Option<usize> {
        (x >= 0.0)
            .then(|| (x / COL_W) as usize)
            .filter(|&c| c < self.columns.len())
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
