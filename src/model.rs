//! The graph as the table shows it, and the edits the table makes. Pure data
//! over [`GraphAsset`] (the only document); no UI.
//!
//! Wiring is decided by Helio's own functions (`from_records`, `bind_defaults`,
//! `check`, `run_set`), so what the table shows is what the renderer builds.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use helio_core::graph::ports::{
    check, run_set, BindErrorKind, Binding, Bindings, ColumnType, Direction, Node, PortDecl, Source,
};
use helio_graph_asset::core_nodes::{ON_FRAME_START, OUTPUT};
use helio_graph_asset::v2::{BindingRecord, ColumnRecord, NodeBindings};
use helio_graph_asset::{
    Connection, GraphAsset, GraphComment, GraphSection, NodeDescriptor, NodeInstance, NodeRegistry,
    PinRef, Severity, SECTION_ENTRY, SECTION_EXIT, SECTION_PREFIX,
};
use serde_json::Value;

use crate::seam;

// ── Order and groups ────────────────────────────────────────────────────────

/// A row of the graph's run order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Pass(String),
    Group {
        id: String,
        name: String,
        passes: Vec<String>,
    },
}

impl Item {
    pub fn passes(&self) -> &[String] {
        match self {
            Item::Pass(id) => std::slice::from_ref(id),
            Item::Group { passes, .. } => passes,
        }
    }
}

fn next_of<'a>(connections: &'a [Connection], node: &str) -> Option<&'a str> {
    connections
        .iter()
        .find(|c| {
            // A section's entry is named for its input port, its exit for the
            // output port.
            let from = c.from.pin == seam::FLOW_OUT
                || (node == SECTION_ENTRY && c.from.pin == seam::FLOW_IN);
            let to = c.to.pin == seam::FLOW_IN || c.to.node == SECTION_EXIT;
            c.from.node == node && from && to
        })
        .map(|c| c.to.node.as_str())
}

fn is_frame_node(node: &NodeInstance) -> bool {
    node.kind == ON_FRAME_START || node.kind == OUTPUT
}

/// The passes of a section in flow order, nested sections flattened into it.
fn section_passes(
    asset: &GraphAsset,
    section: &GraphSection,
    seen: &mut HashSet<String>,
) -> Vec<String> {
    let mut passes = Vec::new();
    let mut at = SECTION_ENTRY.to_string();
    let mut order: Vec<&NodeInstance> = Vec::new();
    let mut visited = HashSet::new();
    while let Some(next) = next_of(&section.connections, &at) {
        if next == SECTION_EXIT || !visited.insert(next.to_string()) {
            break;
        }
        order.extend(section.nodes.iter().find(|n| n.id == next));
        at = next.to_string();
    }
    order.extend(section.nodes.iter().filter(|n| !visited.contains(&n.id)));
    for node in order {
        match node.kind.strip_prefix(SECTION_PREFIX) {
            Some(inner) => {
                if seen.insert(inner.to_string()) {
                    if let Some(inner) = asset.sections.iter().find(|s| s.id == inner) {
                        passes.extend(section_passes(asset, inner, seen));
                    }
                }
            }
            None => passes.push(node.id.clone()),
        }
    }
    passes
}

/// The run order: the flow chain from the frame start, then anything off the
/// chain in the file's order.
pub fn sequence(asset: &GraphAsset) -> Vec<Item> {
    let mut items = Vec::new();
    let mut seen_sections = HashSet::new();
    let mut visited = HashSet::new();
    let start = asset.nodes.iter().find(|n| n.kind == ON_FRAME_START);
    let mut at = start.map(|n| n.id.clone());
    let mut chain: Vec<&NodeInstance> = Vec::new();
    while let Some(next) = at.as_deref().and_then(|at| next_of(&asset.connections, at)) {
        if !visited.insert(next.to_string()) {
            break;
        }
        chain.extend(asset.node(next));
        at = Some(next.to_string());
    }
    chain.extend(asset.nodes.iter().filter(|n| !visited.contains(&n.id)));
    for node in chain.into_iter().filter(|n| !is_frame_node(n)) {
        let Some(section) = node.kind.strip_prefix(SECTION_PREFIX) else {
            items.push(Item::Pass(node.id.clone()));
            continue;
        };
        if let Some(section) = asset.sections.iter().find(|s| s.id == section) {
            if seen_sections.insert(section.id.clone()) {
                items.push(Item::Group {
                    id: section.id.clone(),
                    name: section.name.clone(),
                    passes: section_passes(asset, section, &mut seen_sections),
                });
            }
        }
    }
    items
}

fn wire(from: &str, to: &str) -> Connection {
    Connection {
        from: PinRef::new(from, seam::FLOW_OUT),
        to: PinRef::new(to, seam::FLOW_IN),
    }
}

/// Makes the asset run `items`, in that order: nodes move between the main
/// graph and their group's section, and the flow chain is written again.
/// Passes left out of `items` are removed.
pub fn write_sequence(asset: &mut GraphAsset, items: &[Item]) {
    let mut pool: HashMap<String, NodeInstance> = HashMap::new();
    let mut frame = Vec::new();
    for node in std::mem::take(&mut asset.nodes) {
        if is_frame_node(&node) {
            frame.push(node);
        } else {
            pool.insert(node.id.clone(), node);
        }
    }
    for section in std::mem::take(&mut asset.sections) {
        for node in section.nodes {
            pool.insert(node.id.clone(), node);
        }
    }
    let take_frame = |frame: &mut Vec<NodeInstance>, kind: &str, id: &str| match frame
        .iter()
        .position(|n| n.kind == kind)
    {
        Some(at) => frame.remove(at),
        None => seam::new_node(id.to_string(), kind),
    };
    let start = take_frame(&mut frame, ON_FRAME_START, "start");
    let output = take_frame(&mut frame, OUTPUT, "output");

    let mut chain = vec![start.id.clone()];
    let mut connections = Vec::new();
    let mut nodes = vec![start];
    for item in items {
        match item {
            Item::Pass(id) => {
                if let Some(node) = pool.remove(id) {
                    chain.push(node.id.clone());
                    nodes.push(node);
                }
            }
            Item::Group { id, name, passes } => {
                let placement = pool
                    .values()
                    .find(|n| n.kind.strip_prefix(SECTION_PREFIX) == Some(id.as_str()))
                    .map(|n| n.id.clone());
                let placement = match placement.and_then(|p| pool.remove(&p)) {
                    Some(node) => node,
                    None => seam::new_node(id.clone(), &format!("{SECTION_PREFIX}{id}")),
                };
                let inner: Vec<NodeInstance> =
                    passes.iter().filter_map(|p| pool.remove(p)).collect();
                let mut inner_wires = Vec::new();
                let mut last = SECTION_ENTRY.to_string();
                for node in &inner {
                    // The entry's output is named for the section's input port.
                    let from_pin = if last == SECTION_ENTRY {
                        seam::FLOW_IN
                    } else {
                        seam::FLOW_OUT
                    };
                    inner_wires.push(Connection {
                        from: PinRef::new(&last, from_pin),
                        to: PinRef::new(&node.id, seam::FLOW_IN),
                    });
                    last = node.id.clone();
                }
                let from_pin = if last == SECTION_ENTRY {
                    seam::FLOW_IN
                } else {
                    seam::FLOW_OUT
                };
                inner_wires.push(Connection {
                    from: PinRef::new(&last, from_pin),
                    to: PinRef::new(SECTION_EXIT, seam::FLOW_OUT),
                });
                asset.sections.push(GraphSection {
                    id: id.clone(),
                    name: name.clone(),
                    inputs: vec![seam::flow_port(seam::FLOW_IN)],
                    outputs: vec![seam::flow_port(seam::FLOW_OUT)],
                    nodes: inner,
                    connections: inner_wires,
                    zip_ties: Vec::new(),
                });
                chain.push(placement.id.clone());
                nodes.push(placement);
            }
        }
    }
    chain.push(output.id.clone());
    nodes.push(output);
    connections.extend(chain.windows(2).map(|pair| wire(&pair[0], &pair[1])));
    asset.nodes = nodes;
    asset.connections = connections;
    asset.zip_ties.clear();
    let alive: HashSet<&str> = items
        .iter()
        .flat_map(|i| i.passes())
        .map(String::as_str)
        .collect();
    for comment in &mut asset.comments {
        comment.nodes.retain(|n| alive.contains(n.as_str()));
    }
}

// ── Nodes by id, wherever they are ──────────────────────────────────────────

pub fn node<'a>(asset: &'a GraphAsset, id: &str) -> Option<&'a NodeInstance> {
    asset.node(id).or_else(|| {
        asset
            .sections
            .iter()
            .flat_map(|s| &s.nodes)
            .find(|n| n.id == id)
    })
}

pub fn node_mut<'a>(asset: &'a mut GraphAsset, id: &str) -> Option<&'a mut NodeInstance> {
    if asset.nodes.iter().any(|n| n.id == id) {
        return asset.nodes.iter_mut().find(|n| n.id == id);
    }
    asset
        .sections
        .iter_mut()
        .flat_map(|s| s.nodes.iter_mut())
        .find(|n| n.id == id)
}

// ── Resolved view ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    /// Runs, but reads a blank for some input.
    Partly,
    /// A required input has no producer.
    Idle,
    /// Turned off.
    Off,
    /// No node of this kind here, or the platform cannot build it.
    NotBuilt,
}

impl State {
    pub fn runs(self) -> bool {
        matches!(self, State::Running | State::Partly)
    }
}

/// What a pass does to a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The first write of the column (a filled square).
    FirstWrite,
    /// A later write over it (a hollow square).
    Write,
    Read,
    ReadWrite,
    /// Reads last frame's value.
    Previous,
    /// Reads it, but nothing writes it before this pass.
    Missing,
}

impl Mark {
    pub fn reads(self) -> bool {
        !matches!(self, Mark::Write | Mark::FirstWrite)
    }

    pub fn writes(self) -> bool {
        matches!(self, Mark::FirstWrite | Mark::Write | Mark::ReadWrite)
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    /// The name without its family's prefix.
    pub short: String,
    /// Which of [`Resolved::bands`] it belongs to.
    pub band: usize,
    pub ty: ColumnType,
    pub source: Source,
}

impl Column {
    pub fn is_screen(&self) -> bool {
        self.source == Source::Host && self.name == "target"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub column: usize,
    pub previous: bool,
}

#[derive(Clone)]
pub struct Pass {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub descriptor: Option<Arc<NodeDescriptor>>,
    pub params: helio_graph_asset::Params,
    pub ports: Vec<PortDecl>,
    /// Parallel to `ports`; `column` indexes [`Resolved::columns`].
    pub bound: Vec<Option<Bound>>,
    pub group: Option<usize>,
    pub state: State,
    pub why: String,
    pub editor_only: bool,
}

impl Pass {
    /// This pass's mark in each column it touches, by column.
    pub fn marks(&self, writers_before: impl Fn(usize) -> bool) -> BTreeMap<usize, Mark> {
        let mut marks: BTreeMap<usize, Mark> = BTreeMap::new();
        for (port, bound) in self.ports.iter().zip(&self.bound) {
            let Some(bound) = bound else { continue };
            let mark = match (port.direction, bound.previous) {
                (Direction::Output | Direction::Modify, _) if !writers_before(bound.column) => {
                    Mark::FirstWrite
                }
                (Direction::Output, _) => Mark::Write,
                (Direction::Modify, _) => Mark::ReadWrite,
                (Direction::Input, true) => Mark::Previous,
                (Direction::Input, false) if writers_before(bound.column) => Mark::Read,
                (Direction::Input, false) => Mark::Missing,
            };
            marks
                .entry(bound.column)
                .and_modify(|m| {
                    if *m == Mark::FirstWrite || mark == Mark::FirstWrite {
                        *m = Mark::FirstWrite;
                    } else if *m != mark {
                        *m = Mark::ReadWrite;
                    }
                })
                .or_insert(mark);
        }
        marks
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// The passes of the group, as indices into [`Resolved::passes`]; empty
    /// groups sit at their place in the order.
    pub passes: std::ops::Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub pass: Option<usize>,
    pub text: String,
    pub error: bool,
}

#[derive(Clone, Default)]
pub struct Resolved {
    pub items: Vec<Item>,
    pub passes: Vec<Pass>,
    pub groups: Vec<Group>,
    /// In order of first write, each family together ([`arrange`]).
    pub columns: Vec<Column>,
    /// The family of each band; `None` for a column that stands alone.
    pub bands: Vec<Option<String>>,
    /// Passes that write each column, ascending.
    pub writers: Vec<Vec<usize>>,
    /// Passes that read each column, ascending.
    pub readers: Vec<Vec<usize>>,
    pub problems: Vec<Problem>,
}

impl Resolved {
    pub fn writes_before(&self, column: usize, pass: usize) -> bool {
        let source_given = self
            .columns
            .get(column)
            .is_some_and(|c| c.source != Source::Passes);
        source_given || self.writers[column].first().is_some_and(|&w| w < pass)
    }

    pub fn marks(&self, pass: usize) -> BTreeMap<usize, Mark> {
        self.passes[pass].marks(|column| self.writes_before(column, pass))
    }

    pub fn pass_index(&self, id: &str) -> Option<usize> {
        self.passes.iter().position(|p| p.id == id)
    }
}

/// The column ids a record names.
fn record_keys(record: &BindingRecord) -> &[String] {
    match record {
        BindingRecord::Current(column) | BindingRecord::Previous { column, .. } => {
            std::slice::from_ref(column)
        }
        BindingRecord::List(entries) => entries,
    }
}

/// The table Helio would build for `ids` (in run order): the file's wiring
/// (disconnections included), the rest by default.
fn wiring(asset: &GraphAsset, ids: &[String], ports: &[Vec<PortDecl>]) -> (Bindings, Vec<String>) {
    let records: BTreeMap<String, NodeBindings> = ids
        .iter()
        .filter_map(|id| {
            let node = node(asset, id)?;
            Some((
                id.clone(),
                NodeBindings {
                    inputs: seam::records(node, true).clone(),
                    outputs: seam::records(node, false).clone(),
                },
            ))
        })
        .collect();
    let wired = helio_graph_asset::wire(
        ids.to_vec(),
        ports.to_vec(),
        &records,
        seam::columns(asset),
        &[],
    );
    (wired.table, wired.problems)
}

/// Builds the table's view of `asset` against `registry`.
pub fn resolve(asset: &GraphAsset, registry: &NodeRegistry) -> Resolved {
    let items = sequence(asset);
    let mut ids = Vec::new();
    let mut groups = Vec::new();
    let mut group_of = Vec::new();
    for item in &items {
        match item {
            Item::Pass(id) => {
                ids.push(id.clone());
                group_of.push(None);
            }
            Item::Group { id, name, passes } => {
                let start = ids.len();
                for pass in passes {
                    ids.push(pass.clone());
                    group_of.push(Some(groups.len()));
                }
                groups.push(Group {
                    id: id.clone(),
                    name: name.clone(),
                    passes: start..ids.len(),
                });
            }
        }
    }

    let descriptors: Vec<Option<Arc<NodeDescriptor>>> = ids
        .iter()
        .map(|id| node(asset, id).and_then(|n| registry.get(&n.kind)).cloned())
        .collect();
    let ports: Vec<Vec<PortDecl>> = ids
        .iter()
        .zip(&descriptors)
        .map(|(id, d)| match (node(asset, id), d) {
            (Some(node), Some(d)) => d.ports(&node.params),
            _ => Vec::new(),
        })
        .collect();
    let (table, wiring_problems) = wiring(asset, &ids, &ports);
    let nodes: Vec<Node<'_>> = ids
        .iter()
        .zip(&ports)
        .map(|(id, ports)| Node { id, ports })
        .collect();

    // Columns in order of first use, writes of a pass before its reads.
    let mut order: Vec<usize> = Vec::new();
    let mut ui_of = vec![None; table.columns.len()];
    for (n, node_ports) in ports.iter().enumerate() {
        for writes in [true, false] {
            for (p, port) in node_ports.iter().enumerate() {
                if (port.direction != Direction::Input) != writes {
                    continue;
                }
                if let Some(binding) = table.ports[n][p] {
                    ui_of[binding.column].get_or_insert_with(|| {
                        order.push(binding.column);
                        order.len() - 1
                    });
                }
            }
        }
    }
    let mut columns: Vec<Column> = order
        .iter()
        .map(|&c| Column {
            short: table.columns[c].name.clone(),
            band: 0,
            name: table.columns[c].name.clone(),
            ty: table.columns[c].ty,
            source: table.columns[c].source,
        })
        .collect();

    let member: Vec<bool> = ids
        .iter()
        .zip(&descriptors)
        .map(|(id, d)| {
            d.as_ref().is_some_and(|d| d.unsupported.is_none())
                && node(asset, id)
                    .and_then(|n| n.params.get("enabled"))
                    .and_then(Value::as_bool)
                    != Some(false)
        })
        .collect();
    let present = vec![true; table.columns.len()];
    let run = run_set(&table, &nodes, &member, &present);

    let mut writers = vec![Vec::new(); columns.len()];
    let mut readers = vec![Vec::new(); columns.len()];
    let mut passes = Vec::with_capacity(ids.len());
    for (n, id) in ids.iter().enumerate() {
        let Some(node) = node(asset, id) else {
            continue;
        };
        let descriptor = descriptors[n].clone();
        let bound: Vec<Option<Bound>> = table.ports[n]
            .iter()
            .map(|b| {
                b.and_then(|Binding { column, previous }| {
                    Some(Bound {
                        column: ui_of[column]?,
                        previous,
                    })
                })
            })
            .collect();
        for (port, b) in ports[n].iter().zip(&bound) {
            let Some(b) = b else { continue };
            let list = if port.direction == Direction::Input {
                &mut readers
            } else {
                &mut writers
            };
            if list[b.column].last() != Some(&n) {
                list[b.column].push(n);
            }
            if port.direction == Direction::Modify && readers[b.column].last() != Some(&n) {
                readers[b.column].push(n);
            }
        }
        let (state, why) = if let Some(d) = &descriptor {
            if let Some(reason) = d.unsupported {
                (State::NotBuilt, reason.to_string())
            } else if !member[n] {
                (State::Off, String::new())
            } else if !run.active[n] {
                let why = run.off.iter().find(|s| s.node == *id);
                (
                    State::Idle,
                    why.map_or_else(String::new, |s| needs(s.port, &s.column)),
                )
            } else if let Some(blank) = run.blank.iter().find(|s| s.node == *id) {
                (State::Partly, needs(blank.port, &blank.column))
            } else {
                (State::Running, String::new())
            }
        } else {
            let why = registry
                .absence(&node.kind)
                .map_or_else(|| format!("unknown node `{}`", node.kind), str::to_string);
            (State::NotBuilt, why)
        };
        passes.push(Pass {
            id: id.clone(),
            kind: node.kind.clone(),
            title: descriptor
                .as_ref()
                .map_or_else(|| node.kind.clone(), |d| d.title.clone()),
            editor_only: descriptor.as_ref().is_some_and(|d| d.editor_only),
            descriptor,
            params: node.params.clone(),
            ports: ports[n].clone(),
            bound,
            group: group_of[n],
            state,
            why,
        });
    }

    let mut problems = Vec::new();
    for error in check(&table, &nodes) {
        let text = match error.kind {
            BindErrorKind::Refused(mismatch) => {
                format!("{}: {:?} does not fit", error.port, mismatch)
            }
            BindErrorKind::NoWriter => format!("{}: read before anything writes it", error.port),
            BindErrorKind::Conflict => format!("{}: sampled and written by one pass", error.port),
            BindErrorKind::Attachments => {
                format!("{}: attachment size or samples differ", error.port)
            }
        };
        problems.push(Problem {
            pass: ids.iter().position(|id| *id == error.node),
            text,
            error: true,
        });
    }
    for text in wiring_problems {
        problems.push(Problem {
            pass: None,
            text,
            error: false,
        });
    }
    for diagnostic in helio_graph_asset::validate(asset, registry).diagnostics {
        problems.push(Problem {
            pass: diagnostic
                .node
                .as_deref()
                .and_then(|id| ids.iter().position(|p| p == id)),
            text: diagnostic.message,
            error: diagnostic.severity == Severity::Error,
        });
    }
    for (n, pass) in passes.iter().enumerate() {
        if matches!(pass.state, State::Idle | State::NotBuilt) {
            problems.push(Problem {
                pass: Some(n),
                text: format!("{}: {}", pass.title, pass.why),
                error: false,
            });
        }
    }

    let bands = arrange_columns(&mut columns, &mut writers, &mut readers, &mut passes);

    Resolved {
        items,
        passes,
        groups,
        columns,
        bands,
        writers,
        readers,
        problems,
    }
}

fn needs(port: &str, column: &str) -> String {
    if column.is_empty() {
        format!("{port} is not connected")
    } else {
        format!("nothing writes {column} for {port}")
    }
}

/// Writes the binding of every port the table bound by default, so the file
/// says what is wired and a later edit cannot rewire it.
pub fn materialize(asset: &mut GraphAsset, registry: &NodeRegistry) {
    let resolved = resolve(asset, registry);
    for pass in &resolved.passes {
        for (port, bound) in pass.ports.iter().zip(&pass.bound) {
            let Some(bound) = bound else { continue };
            let input = port.direction == Direction::Input;
            let recorded = node(asset, &pass.id)
                .is_some_and(|n| seam::records(n, input).contains_key(port.label));
            if !recorded {
                let column = &resolved.columns[bound.column];
                let (name, ty) = (column.name.clone(), column.ty.to_string());
                set_record(
                    asset,
                    &pass.id,
                    port.label,
                    input,
                    Some((&name, &ty)),
                    bound.previous,
                );
            }
        }
    }
}

/// The id of the column `(name, type)`, adding its record when new.
fn column_id(asset: &mut GraphAsset, name: &str, ty: &str) -> String {
    if let Some(found) = seam::columns(asset)
        .iter()
        .find(|c| c.name == name && c.ty == ty)
    {
        return found.id.clone();
    }
    let next = seam::columns(asset)
        .iter()
        .filter_map(|c| c.id.strip_prefix('c')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("c{next}");
    seam::columns_mut(asset).push(ColumnRecord {
        id: id.clone(),
        name: name.to_string(),
        ty: ty.to_string(),
    });
    id
}

/// Binds `port` of `pass` to the column `(name, type)`, or disconnects it.
pub fn set_record(
    asset: &mut GraphAsset,
    pass: &str,
    port: &str,
    input: bool,
    column: Option<(&str, &str)>,
    previous: bool,
) {
    let id = column.map(|(name, ty)| column_id(asset, name, ty));
    let record = match id {
        None => BindingRecord::Current(seam::UNBOUND.to_string()),
        Some(column) if previous => BindingRecord::Previous { column, previous },
        Some(column) => BindingRecord::Current(column),
    };
    if let Some(node) = node_mut(asset, pass) {
        seam::records_mut(node, input).insert(port.to_string(), record);
    }
}

/// Drops column records no port names.
pub fn prune_columns(asset: &mut GraphAsset) {
    let used: BTreeSet<String> = asset
        .nodes
        .iter()
        .chain(asset.sections.iter().flat_map(|s| &s.nodes))
        .flat_map(|n| {
            seam::records(n, true)
                .values()
                .chain(seam::records(n, false).values())
        })
        .flat_map(|r| record_keys(r).iter().cloned())
        .collect();
    seam::columns_mut(asset).retain(|c| used.contains(&c.id));
}

// ── Edits ───────────────────────────────────────────────────────────────────

/// Where a pass goes in the order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    End,
    /// Above the pass, in its group.
    Before(String),
    /// Below the pass, in its group.
    After(String),
    /// The end of the group.
    Group(String),
}

fn insert_at(items: &mut Vec<Item>, pass: String, place: &Place) {
    match place {
        Place::End => items.push(Item::Pass(pass)),
        Place::Group(group) => {
            for item in items.iter_mut() {
                if let Item::Group { id, passes, .. } = item {
                    if id == group {
                        passes.push(pass);
                        return;
                    }
                }
            }
            items.push(Item::Pass(pass));
        }
        Place::Before(anchor) | Place::After(anchor) => {
            let after = matches!(place, Place::After(_));
            for i in 0..items.len() {
                match &mut items[i] {
                    Item::Pass(id) if id == anchor => {
                        items.insert(i + usize::from(after), Item::Pass(pass));
                        return;
                    }
                    Item::Group { passes, .. } => {
                        if let Some(at) = passes.iter().position(|p| p == anchor) {
                            passes.insert(at + usize::from(after), pass);
                            return;
                        }
                    }
                    Item::Pass(_) => {}
                }
            }
            items.push(Item::Pass(pass));
        }
    }
}

fn remove_from(items: &mut Vec<Item>, pass: &str) {
    items.retain(|i| !matches!(i, Item::Pass(id) if id == pass));
    for item in items.iter_mut() {
        if let Item::Group { passes, .. } = item {
            passes.retain(|p| p != pass);
        }
    }
}

fn free_id(asset: &GraphAsset, stem: &str) -> String {
    let taken = |id: &str| node(asset, id).is_some() || asset.sections.iter().any(|s| s.id == id);
    (1..)
        .map(|n| format!("{stem}-{n}"))
        .find(|id| !taken(id))
        .expect("an unbounded range has a free id")
}

/// Adds a node of `kind` at `place`; returns its id.
pub fn add_pass(asset: &mut GraphAsset, kind: &str, place: &Place) -> String {
    let id = free_id(asset, kind.rsplit('.').next().unwrap_or(kind));
    let mut items = sequence(asset);
    insert_at(&mut items, id.clone(), place);
    asset.nodes.push(seam::new_node(id.clone(), kind));
    write_sequence(asset, &items);
    id
}

pub fn remove_passes(asset: &mut GraphAsset, passes: &[String]) {
    let mut items = sequence(asset);
    for pass in passes {
        remove_from(&mut items, pass);
    }
    write_sequence(asset, &items);
    prune_columns(asset);
}

pub fn move_pass(asset: &mut GraphAsset, pass: &str, place: &Place) {
    if matches!(place, Place::Before(p) | Place::After(p) if p == pass) {
        return;
    }
    let mut items = sequence(asset);
    remove_from(&mut items, pass);
    insert_at(&mut items, pass.to_string(), place);
    write_sequence(asset, &items);
}

pub fn add_group(asset: &mut GraphAsset, name: &str) -> String {
    let id = free_id(asset, "group");
    let mut items = sequence(asset);
    items.push(Item::Group {
        id: id.clone(),
        name: name.to_string(),
        passes: Vec::new(),
    });
    write_sequence(asset, &items);
    id
}

pub fn rename_group(asset: &mut GraphAsset, group: &str, name: &str) {
    if let Some(section) = asset.sections.iter_mut().find(|s| s.id == group) {
        section.name = name.to_string();
    }
}

/// Deletes the group only while it is empty.
pub fn delete_group(asset: &mut GraphAsset, group: &str) {
    let mut items = sequence(asset);
    items.retain(
        |i| !matches!(i, Item::Group { id, passes, .. } if id == group && passes.is_empty()),
    );
    write_sequence(asset, &items);
}

/// Moves `passes` (in their order) into a new group at the place of the
/// first. The group they are taken from keeps what came before; the rest of
/// it continues after the new group.
pub fn group_passes(asset: &mut GraphAsset, passes: &[String], name: &str) -> String {
    let id = free_id(asset, "group");
    let chosen: HashSet<&str> = passes.iter().map(String::as_str).collect();
    let mut items = Vec::new();
    let mut moved = Vec::new();
    let mut at = None;
    for item in sequence(asset) {
        match item {
            Item::Pass(pass) if chosen.contains(pass.as_str()) => {
                at.get_or_insert(items.len());
                moved.push(pass);
            }
            Item::Pass(pass) => items.push(Item::Pass(pass)),
            Item::Group {
                id: from,
                name: from_name,
                passes: inside,
            } => {
                let first = inside.iter().position(|p| chosen.contains(p.as_str()));
                let (taken, left): (Vec<_>, Vec<_>) = inside
                    .iter()
                    .cloned()
                    .partition(|p| chosen.contains(p.as_str()));
                let split = first.filter(|_| at.is_none());
                match split {
                    Some(first) => {
                        let before = left[..first].to_vec();
                        let after = left[first..].to_vec();
                        if !before.is_empty() {
                            items.push(Item::Group {
                                id: from.clone(),
                                name: from_name.clone(),
                                passes: before,
                            });
                        }
                        at = Some(items.len());
                        if !after.is_empty() {
                            let rest_id = if items
                                .iter()
                                .any(|i| matches!(i, Item::Group { id, .. } if *id == from))
                            {
                                free_id(asset, &format!("{from}-continued"))
                            } else {
                                from.clone()
                            };
                            items.push(Item::Group {
                                id: rest_id,
                                name: from_name.clone(),
                                passes: after,
                            });
                        }
                    }
                    None => items.push(Item::Group {
                        id: from,
                        name: from_name,
                        passes: left,
                    }),
                }
                moved.extend(taken);
            }
        }
    }
    let at = at.unwrap_or(items.len());
    items.insert(
        at,
        Item::Group {
            id: id.clone(),
            name: name.to_string(),
            passes: moved,
        },
    );
    write_sequence(asset, &items);
    id
}

pub fn set_param(asset: &mut GraphAsset, pass: &str, key: &str, value: Option<Value>) {
    if let Some(node) = node_mut(asset, pass) {
        match value {
            Some(value) => {
                node.params.insert(key.to_string(), value);
            }
            None => {
                node.params.remove(key);
            }
        }
    }
}

/// The note shown above `pass`.
pub fn note_of<'a>(asset: &'a GraphAsset, pass: &str) -> Option<&'a GraphComment> {
    asset
        .comments
        .iter()
        .find(|c| c.nodes.first().is_some_and(|n| n == pass))
}

pub fn add_note(asset: &mut GraphAsset, pass: &str, text: &str) -> String {
    let id = (1..)
        .map(|n| format!("note-{n}"))
        .find(|id| !asset.comments.iter().any(|c| c.id == *id))
        .expect("an unbounded range has a free id");
    asset.comments.push(GraphComment {
        id: id.clone(),
        text: text.to_string(),
        position: [0.0, 0.0],
        size: [0.0, 0.0],
        color: [0.92, 0.70, 0.03, 0.2],
        nodes: vec![pass.to_string()],
    });
    id
}

pub fn set_note(asset: &mut GraphAsset, id: &str, text: Option<&str>) {
    match text {
        Some(text) => {
            if let Some(comment) = asset.comments.iter_mut().find(|c| c.id == id) {
                comment.text = text.to_string();
            }
        }
        None => asset.comments.retain(|c| c.id != id),
    }
}

// ── Ordering ────────────────────────────────────────────────────────────────

/// The inclusive range of positions (pass indices) `pass` can run at without
/// breaking a read: after the first writer of everything it reads, and before
/// the first reader that only it feeds.
pub fn legal_range(resolved: &Resolved, pass: usize) -> (usize, usize) {
    let count = resolved.passes.len();
    let (mut low, mut high) = (0, count.saturating_sub(1));
    let Some(this) = resolved.passes.get(pass) else {
        return (low, high);
    };
    for (port, bound) in this.ports.iter().zip(&this.bound) {
        let Some(bound) = bound else { continue };
        let column = &resolved.columns[bound.column];
        if port.direction == Direction::Input && !bound.previous && column.source == Source::Passes
        {
            if let Some(&w) = resolved.writers[bound.column].iter().find(|&&w| w != pass) {
                // Moved above `w`, it would read nothing.
                if w < pass {
                    low = low.max(w + 1);
                }
            }
        }
        if port.direction != Direction::Input && column.source == Source::Passes {
            let other_earlier = resolved.writers[bound.column]
                .iter()
                .any(|&w| w != pass && w < pass);
            if other_earlier {
                continue;
            }
            let next_writer = resolved.writers[bound.column]
                .iter()
                .find(|&&w| w > pass)
                .copied();
            let needy = resolved.readers[bound.column].iter().copied().find(|&r| {
                r > pass
                    && next_writer.map_or(true, |w| r <= w)
                    && resolved.passes[r]
                        .bound
                        .iter()
                        .zip(&resolved.passes[r].ports)
                        .any(|(b, p)| {
                            p.direction != Direction::Output
                                && b.is_some_and(|b| b.column == bound.column && !b.previous)
                        })
            });
            if let Some(reader) = needy {
                high = high.min(reader - 1);
            }
        }
    }
    (low, high)
}

/// Whether `items` keeps every current read of the graph after a writer.
pub fn order_is_legal(resolved: &Resolved, items: &[Item]) -> bool {
    let position: HashMap<&str, usize> = items
        .iter()
        .flat_map(|i| i.passes())
        .enumerate()
        .map(|(n, id)| (id.as_str(), n))
        .collect();
    let at = |pass: usize| position.get(resolved.passes[pass].id.as_str()).copied();
    resolved.passes.iter().enumerate().all(|(n, pass)| {
        pass.ports.iter().zip(&pass.bound).all(|(port, bound)| {
            let Some(bound) = bound else { return true };
            let column = &resolved.columns[bound.column];
            if port.direction != Direction::Input
                || bound.previous
                || column.source != Source::Passes
            {
                return true;
            }
            // Only reads that are satisfied now must stay satisfied.
            if !resolved.writes_before(bound.column, n) {
                return true;
            }
            resolved.writers[bound.column]
                .iter()
                .any(|&w| w != n && at(w) < at(n))
        })
    })
}

// ── Columns: order and families ─────────────────────────────────────────────

/// What a name starts with up to its first separator: the family it could be
/// part of.
fn prefix(name: &str) -> &str {
    name.split(['_', '.']).next().unwrap_or(name)
}

/// The columns' order and families, from their names and first writers alone.
pub struct Arranged {
    /// `order[new]` is the old index.
    pub order: Vec<usize>,
    /// The family of each band, in the order the bands appear.
    pub bands: Vec<Option<String>>,
    /// The band of each column, by new index.
    pub band: Vec<usize>,
    /// Each column's name without its family's prefix, by new index.
    pub short: Vec<String>,
}

/// Orders columns by the pass that first writes them (ones no pass writes come
/// first; ties keep the order given), then brings each family together at the
/// place of its first member. A family is a prefix shared by two or more
/// names; any other column stands alone in its own band.
pub fn arrange(names: &[&str], first_write: &[Option<usize>]) -> Arranged {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&c| first_write[c].map_or(0, |w| w + 1));
    let mut members: HashMap<&str, usize> = HashMap::new();
    for name in names {
        *members.entry(prefix(name)).or_default() += 1;
    }
    let family = |c: usize| Some(prefix(names[c])).filter(|p| !p.is_empty() && members[p] > 1);
    let mut first: HashMap<&str, usize> = HashMap::new();
    for (at, &c) in order.iter().enumerate() {
        if let Some(family) = family(c) {
            first.entry(family).or_insert(at);
        }
    }
    let place: Vec<usize> = order
        .iter()
        .enumerate()
        .map(|(at, &c)| family(c).map_or(at, |f| first[f]))
        .collect();
    let mut positions: Vec<usize> = (0..order.len()).collect();
    positions.sort_by_key(|&at| place[at]);
    let order: Vec<usize> = positions.iter().map(|&at| order[at]).collect();

    let mut bands: Vec<Option<String>> = Vec::new();
    let mut band = Vec::with_capacity(order.len());
    let mut short = Vec::with_capacity(order.len());
    let mut last: Option<&str> = None;
    for &c in &order {
        let family = family(c);
        if family.is_none() || family != last {
            bands.push(family.map(str::to_string));
        }
        last = family;
        band.push(bands.len() - 1);
        let rest = family
            .and_then(|f| names[c].strip_prefix(f))
            .map(|rest| rest.trim_start_matches(['_', '.']))
            .filter(|rest| !rest.is_empty());
        short.push(rest.unwrap_or(names[c]).to_string());
    }
    Arranged {
        order,
        bands,
        band,
        short,
    }
}

/// Puts the resolved columns in [`arrange`]'s order, moving every index that
/// names one; returns the bands.
fn arrange_columns(
    columns: &mut Vec<Column>,
    writers: &mut Vec<Vec<usize>>,
    readers: &mut Vec<Vec<usize>>,
    passes: &mut [Pass],
) -> Vec<Option<String>> {
    let names: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let first_write: Vec<Option<usize>> = writers.iter().map(|w| w.first().copied()).collect();
    let arranged = arrange(&names, &first_write);
    let mut new_of = vec![0; columns.len()];
    for (new, &old) in arranged.order.iter().enumerate() {
        new_of[old] = new;
    }
    *columns = arranged
        .order
        .iter()
        .enumerate()
        .map(|(new, &old)| Column {
            short: arranged.short[new].clone(),
            band: arranged.band[new],
            ..columns[old].clone()
        })
        .collect();
    *writers = arranged.order.iter().map(|&c| writers[c].clone()).collect();
    *readers = arranged.order.iter().map(|&c| readers[c].clone()).collect();
    for pass in passes {
        for bound in pass.bound.iter_mut().flatten() {
            bound.column = new_of[bound.column];
        }
    }
    arranged.bands
}

/// Whether a column is internal to a folded group: only passes of one folded
/// group use it, and no selected pass does.
pub fn internal_to_folded(
    users: &[usize],
    group_of: impl Fn(usize) -> Option<usize>,
    folded: impl Fn(usize) -> bool,
    selected: &HashSet<usize>,
) -> bool {
    let Some(group) = users.first().and_then(|&p| group_of(p)) else {
        return false;
    };
    folded(group)
        && users
            .iter()
            .all(|&p| group_of(p) == Some(group) && !selected.contains(&p))
}
