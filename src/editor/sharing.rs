//! Live multi-user editing of the render graph: the main graph, the sections and
//! the file's options replicate field by field. View state (open tabs, pan,
//! zoom, selection, quiet pins) stays on this machine.

use std::path::PathBuf;

use gpui::*;
use graphy::GraphDescription;
use serde_json::{json, Map, Value};
use ui::collab::SharedModel;

use super::RenderGraphEditor;

/// The fields that replicate.
pub(crate) const SHARED_FIELDS: &[&str] = &["name", "description", "space_pins", "graphs/**"];

/// The main graph's name in the model; its id is empty.
const MAIN: &str = "_main";

impl SharedModel for RenderGraphEditor {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        let unshared = self.loading
            || self.load_error.is_some()
            || self.read_only.is_some()
            || self.tabs.is_empty();
        (!unshared).then(|| self.file.clone())
    }

    fn shared_snapshot(&self, cx: &App) -> Option<Value> {
        self.shared_file(cx)?;
        let mut graphs = Map::new();
        for tab in &self.tabs {
            let key = if tab.id.is_empty() { MAIN } else { &tab.id };
            graphs.insert(
                key.to_string(),
                json!({
                    "name": tab.name,
                    "order": tab.order,
                    "graph": graph_to_model(tab.canvas.read(cx).graph())?,
                }),
            );
        }
        Some(json!({
            "name": self.name,
            "description": self.description,
            "space_pins": self.space_pins,
            "graphs": graphs,
        }))
    }

    fn shared_apply(&mut self, model: Value, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = model.get("name").and_then(Value::as_str) {
            self.name = name.to_string();
        }
        if let Some(description) = model.get("description").and_then(Value::as_str) {
            self.description = description.to_string();
        }
        if let Some(on) = model.get("space_pins").and_then(Value::as_bool) {
            if on != self.space_pins {
                self.space_pins = on;
                for tab in &self.tabs {
                    tab.canvas
                        .update(cx, |canvas, cx| canvas.set_space_pins(on, cx));
                }
            }
        }
        for (key, entry) in model
            .get("graphs")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let Some(graph_model) = entry.get("graph") else {
                continue;
            };
            let id = if key == MAIN { "" } else { key.as_str() };
            let name = entry.get("name").and_then(Value::as_str);
            let order: Option<Vec<String>> = entry
                .get("order")
                .and_then(|o| serde_json::from_value(o.clone()).ok());
            if let (false, Some(name)) = (id.is_empty(), name) {
                self.section_names
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.to_string(), name.to_string());
            }
            match self.tab_index(id) {
                Some(index) => {
                    if let Some(name) = name {
                        self.tabs[index].name = name.to_string();
                    }
                    if let Some(order) = order {
                        self.tabs[index].order = order;
                    }
                    self.replace_graph_from_peer(index, graph_model, window, cx);
                }
                // A section someone else made.
                None => {
                    let Some(name) = name else {
                        continue;
                    };
                    let graph = graph_from_model(graph_model, &GraphDescription::new(name));
                    self.add_graph_tab(
                        id.to_string(),
                        name.to_string(),
                        graph,
                        order.unwrap_or_default(),
                        window,
                        cx,
                    );
                }
            }
        }
        // Section names title the nodes that place them.
        for tab in &self.tabs {
            tab.canvas.update(cx, |canvas, cx| canvas.refresh_scene(cx));
        }
        self.options_dirty = true;
        self.peer_revision += 1;
        cx.notify();
    }
}

impl RenderGraphEditor {
    /// Puts others' version of one graph on its canvas, keeping the selection,
    /// the view and the undo history.
    fn replace_graph_from_peer(
        &mut self,
        index: usize,
        graph_model: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canvas = self.tabs[index].canvas.clone();
        let old = canvas.read(cx).graph().clone();
        if graph_to_model(&old).as_ref() == Some(graph_model) {
            return;
        }
        let new = graph_from_model(graph_model, &old);
        let (nodes, comment_ids) = {
            let selection = &canvas.read(cx).controller().selection;
            let ids: Vec<String> = selection
                .comments
                .iter()
                .filter_map(|&i| old.comments.get(i).map(|c| c.id.clone()))
                .filter(|id| !id.is_empty())
                .collect();
            (selection.nodes.clone(), ids)
        };

        // The comment being renamed may have moved in the list, or be gone.
        if let Some(editing) = self.editing_comment.filter(|_| index == self.active) {
            let found = old.comments.get(editing).and_then(|before| {
                let at = if before.id.is_empty() {
                    (editing < new.comments.len()).then_some(editing)
                } else {
                    new.comments.iter().position(|c| c.id == before.id)
                };
                at.map(|i| (i, before.text != new.comments[i].text))
            });
            match found {
                Some((i, changed)) => {
                    self.editing_comment = Some(i);
                    if changed {
                        let text = new.comments[i].text.clone();
                        self.comment_input
                            .update(cx, |input, cx| input.set_value_silent(text, window, cx));
                    }
                }
                None => self.editing_comment = None,
            }
        }

        let comments: Vec<usize> = new
            .comments
            .iter()
            .enumerate()
            .filter(|(_, c)| comment_ids.contains(&c.id))
            .map(|(i, _)| i)
            .collect();
        canvas.update(cx, |canvas, cx| {
            canvas.set_graph(new, cx);
            let nodes: Vec<String> = nodes
                .into_iter()
                .filter(|id| canvas.graph().nodes.contains_key(id))
                .collect();
            let selection = &mut canvas.controller_mut().selection;
            selection.nodes.extend(nodes);
            selection.comments.extend(comments);
        });
    }
}

/// The graph with its connections keyed by their ends, so that two people
/// wiring different pins both keep their wire.
fn graph_to_model(graph: &GraphDescription) -> Option<Value> {
    let mut model = serde_json::to_value(graph).ok()?;
    let mut connections = Map::new();
    for c in &graph.connections {
        // One string: a connection is never half one and half another.
        let text = serde_json::to_string(c).ok()?;
        connections.insert(
            format!(
                "{}|{}|{}|{}",
                c.source_node, c.source_pin, c.target_node, c.target_pin
            ),
            Value::String(text),
        );
    }
    model
        .as_object_mut()?
        .insert("connections".into(), Value::Object(connections));
    Some(model)
}

/// [`graph_to_model`] read back over `current`, whose connection order is kept.
fn graph_from_model(model: &Value, current: &GraphDescription) -> GraphDescription {
    let mut graph = current.clone();
    if let Some(metadata) = model
        .get("metadata")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
    {
        graph.metadata = metadata;
    }

    graph.nodes.clear();
    for (id, node) in model
        .get("nodes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        // A node without its id was removed while a field of it was written.
        if node.get("id").is_none() {
            continue;
        }
        if let Some(node) = serde_json::from_value(node.clone())
            .ok()
            .or_else(|| current.nodes.get(id).cloned())
        {
            graph.nodes.insert(id.clone(), node);
        }
    }

    let empty = Map::new();
    let mut wires: Map<String, Value> = model
        .get("connections")
        .and_then(Value::as_object)
        .unwrap_or(&empty)
        .clone();
    let mut texts: Vec<Value> = current
        .connections
        .iter()
        .filter_map(|c| {
            wires.remove(&format!(
                "{}|{}|{}|{}",
                c.source_node, c.source_pin, c.target_node, c.target_pin
            ))
        })
        .collect();
    texts.extend(wires.into_iter().map(|(_, text)| text));
    graph.connections = texts
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|text| serde_json::from_str(text).ok())
        .collect();
    let nodes = &graph.nodes;
    graph
        .connections
        .retain(|c| nodes.contains_key(&c.source_node) && nodes.contains_key(&c.target_node));

    graph.comments = model
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| serde_json::from_value(c.clone()).ok())
        .collect();
    graph.zip_ties = model
        .get("zip_ties")
        .and_then(|z| serde_json::from_value(z.clone()).ok())
        .unwrap_or_default();
    graph
}
