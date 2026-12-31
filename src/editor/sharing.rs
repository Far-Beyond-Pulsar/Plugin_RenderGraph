//! The document as keyed JSON: what replicates between people in a session and
//! what undo records. Every node, column, section, wire and comment has its
//! own key, so two people editing different things both keep their change, and
//! an undo takes back only what is still as this edit left it.

use std::path::PathBuf;

use gpui::*;
use helio_graph_asset::{Connection, GraphAsset, GraphSection};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use ui::collab::SharedModel;

use super::RenderGraphEditor;
use crate::seam;

pub(crate) const SHARED_FIELDS: &[&str] = &[
    "name",
    "description",
    "columns/**",
    "nodes/**",
    "sections/**",
    "wires/**",
    "comments/**",
];

fn value_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn read<T: DeserializeOwned>(value: &Value) -> Option<T> {
    serde_json::from_value(value.clone()).ok()
}

fn wire_key(section: &str, c: &Connection) -> String {
    format!(
        "{section}|{}|{}|{}|{}",
        c.from.node, c.from.pin, c.to.node, c.to.pin
    )
}

pub(crate) fn to_model(asset: &GraphAsset) -> Value {
    let mut columns = Map::new();
    for column in seam::columns(asset) {
        columns.insert(column.id.clone(), value_of(column));
    }
    let mut nodes = Map::new();
    let mut wires = Map::new();
    let mut sections = Map::new();
    for node in &asset.nodes {
        nodes.insert(
            node.id.clone(),
            json!({ "section": "", "node": value_of(node) }),
        );
    }
    for c in &asset.connections {
        wires.insert(
            wire_key("", c),
            json!({ "section": "", "wire": value_of(c) }),
        );
    }
    for section in &asset.sections {
        sections.insert(
            section.id.clone(),
            json!({
                "name": section.name,
                "inputs": value_of(&section.inputs),
                "outputs": value_of(&section.outputs),
            }),
        );
        for node in &section.nodes {
            nodes.insert(
                node.id.clone(),
                json!({ "section": section.id, "node": value_of(node) }),
            );
        }
        for c in &section.connections {
            wires.insert(
                wire_key(&section.id, c),
                json!({ "section": section.id, "wire": value_of(c) }),
            );
        }
    }
    let mut comments = Map::new();
    for comment in &asset.comments {
        comments.insert(comment.id.clone(), value_of(comment));
    }
    json!({
        "name": asset.name,
        "description": asset.description,
        "columns": columns,
        "nodes": nodes,
        "sections": sections,
        "wires": wires,
        "comments": comments,
    })
}

fn entries<'a>(model: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    model
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

/// `model` read over `current`, which supplies what the model does not hold.
pub(crate) fn from_model(model: &Value, current: &GraphAsset) -> GraphAsset {
    let mut asset = current.clone();
    let text = |key: &str| model.get(key).and_then(Value::as_str).map(str::to_string);
    asset.name = text("name").unwrap_or_default();
    asset.description = text("description").unwrap_or_default();
    *seam::columns_mut(&mut asset) = entries(model, "columns")
        .filter_map(|(_, v)| read(v))
        .collect();
    asset.comments = entries(model, "comments")
        .filter_map(|(_, v)| read(v))
        .collect();
    asset.sections = entries(model, "sections")
        .map(|(id, v)| GraphSection {
            id: id.clone(),
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            inputs: v.get("inputs").and_then(read).unwrap_or_default(),
            outputs: v.get("outputs").and_then(read).unwrap_or_default(),
            nodes: Vec::new(),
            connections: Vec::new(),
            zip_ties: current
                .sections
                .iter()
                .find(|section| section.id == *id)
                .map(|section| section.zip_ties.clone())
                .unwrap_or_default(),
        })
        .collect();
    asset.nodes = Vec::new();
    asset.connections = Vec::new();
    let section_of = |v: &Value| {
        v.get("section")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    for (_, v) in entries(model, "nodes") {
        // A node without its body was removed while a field of it was written.
        let Some(node) = v.get("node").and_then(read) else {
            continue;
        };
        match asset.sections.iter_mut().find(|s| s.id == section_of(v)) {
            Some(section) => section.nodes.push(node),
            None => asset.nodes.push(node),
        }
    }
    for (_, v) in entries(model, "wires") {
        let Some(wire) = v.get("wire").and_then(read) else {
            continue;
        };
        match asset.sections.iter_mut().find(|s| s.id == section_of(v)) {
            Some(section) => section.connections.push(wire),
            None => asset.connections.push(wire),
        }
    }
    asset
}

/// Changes `current` from `from` to `to` wherever it still says `from`: what
/// someone else has since changed stays theirs.
pub(crate) fn take_back(current: &mut Value, from: &Value, to: &Value) {
    let (Value::Object(current), Value::Object(from), Value::Object(to)) = (current, from, to)
    else {
        return;
    };
    let keys: std::collections::BTreeSet<&String> = from.keys().chain(to.keys()).collect();
    for key in keys {
        let (before, after) = (from.get(key), to.get(key));
        if before == after {
            continue;
        }
        if current.get(key) == before {
            match after {
                Some(value) => {
                    current.insert(key.clone(), value.clone());
                }
                None => {
                    current.remove(key);
                }
            }
        } else if let (Some(now), Some(before), Some(after)) = (current.get_mut(key), before, after)
        {
            take_back(now, before, after);
        }
    }
}

impl SharedModel for RenderGraphEditor {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        (self.is_ready() && self.read_only.is_none()).then(|| self.file.clone())
    }

    fn shared_snapshot(&self, cx: &App) -> Option<Value> {
        self.shared_file(cx)?;
        Some(to_model(&self.asset))
    }

    fn shared_apply(&mut self, model: Value, _window: &mut Window, cx: &mut Context<Self>) {
        self.asset = from_model(&model, &self.asset);
        self.refresh(cx);
    }
}
