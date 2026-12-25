//! Every Helio API the editor needs that is still being converted to typed
//! bindings (`docs/architecture/typed-bindings.md`), in one place. The rest of
//! the plugin calls these; when Helio's final names differ, only this file
//! changes.
//!
//! Present in Helio today: `NodeDescriptor::ports` / `params`,
//! `helio_core::graph::ports`, `helio_graph_asset::v2`.
//!
//! Assumed (graph-asset step G0 and engine step J, not built yet):
//! * `GraphAsset::columns: Vec<v2::ColumnRecord>`,
//! * `NodeInstance::{inputs, outputs}: BTreeMap<String, v2::BindingRecord>`,
//! * `helio_graph_asset::migrate_v1(text, registry)`,
//! * a binding record of `""` means "disconnected": keep the port unbound and
//!   do not wire it by default (today `set_bindings` wires every unbound port),
//! * the flow ports of a section are still `SectionPort`s named `in` / `out`.

use std::collections::BTreeMap;

use helio_graph_asset::v2::{BindingRecord, ColumnRecord};
use helio_graph_asset::{GraphAsset, NodeInstance, NodeRegistry, SectionPort};

/// The flow pins every pass is chained by.
pub const FLOW_IN: &str = "in";
pub const FLOW_OUT: &str = "out";

/// The binding record that keeps a port unbound.
pub const UNBOUND: &str = "";

pub fn columns(asset: &GraphAsset) -> &[ColumnRecord] {
    &asset.columns
}

pub fn columns_mut(asset: &mut GraphAsset) -> &mut Vec<ColumnRecord> {
    &mut asset.columns
}

pub fn records(node: &NodeInstance, input: bool) -> &BTreeMap<String, BindingRecord> {
    if input {
        &node.inputs
    } else {
        &node.outputs
    }
}

pub fn records_mut(node: &mut NodeInstance, input: bool) -> &mut BTreeMap<String, BindingRecord> {
    if input {
        &mut node.inputs
    } else {
        &mut node.outputs
    }
}

pub fn new_node(id: String, kind: &str) -> NodeInstance {
    NodeInstance {
        id,
        kind: kind.to_string(),
        params: Default::default(),
        position: [0.0, 0.0],
        inputs: Default::default(),
        outputs: Default::default(),
    }
}

pub fn flow_port(name: &str) -> SectionPort {
    SectionPort {
        name: name.to_string(),
    }
}

/// A format 1 file as format 2, and what the migration wants the user to know.
pub fn migrate_v1(
    text: &str,
    registry: &NodeRegistry,
) -> Result<(GraphAsset, Vec<String>), String> {
    helio_graph_asset::migrate_v1(text, registry)
}

/// The name the renderer's GPU timings report a node's pass under, when the
/// kind says it. Helio has no node-to-pass mapping; see the report of this
/// gap in the README.
pub fn timing_name(kind: &str) -> &str {
    kind.strip_prefix("helio.pass.").unwrap_or(kind)
}
