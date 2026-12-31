//! What an assistant and other tools need to read and write `.rendergraph`
//! files ([`AssetFormat`]): how one is laid out, which passes there are, and
//! what is wrong with one.

use engine_backend::subsystems::render::helio_renderer::pipelines;
use helio_core::graph::ports::{Direction, PortDecl};
use helio_graph_asset::{
    GraphAsset, NodeDescriptor, NodeInstance, NodeRegistry, ParamDesc, ParamType, Severity,
};
use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel,
};
use serde_json::{json, Map, Value};

use crate::document::{self, BOUND_FORMAT};
use crate::editor::RenderGraphEditor;

/// The format, for the plugin's registrations.
pub(crate) fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: crate::EXTENSION,
        title: "Render graph",
        summary: "The passes that draw a frame, their order, their settings and what each reads \
                  and writes.",
        describe: || describe(&pipelines::graph_node_registry()),
        check: |_: &AssetFile, text| check(text, &pipelines::graph_node_registry()),
        editor: Some(AssetEditor::of::<RenderGraphEditor>()),
    }
}

/// The parameter that every node has.
const ENABLED: &str = "enabled";

// ── How it is laid out ──────────────────────────────────────────────────────

fn describe_param(param: &ParamDesc) -> Value {
    let takes = match &param.ty {
        ParamType::Text => json!("text"),
        ParamType::Bool => json!("true or false"),
        ParamType::Int { min, max } => json!({ "whole number": [min, max] }),
        // A pass that states no range has the widest there is.
        ParamType::Float { min, max } if *min == f64::MIN && *max == f64::MAX => json!("number"),
        ParamType::Float { min, max } => json!({ "number": [min, max] }),
        ParamType::Choice(options) => json!({ "one of": options }),
    };
    json!({ "is": param.label, "takes": takes, "default": param.default })
}

fn describe_ports(ports: &[PortDecl], side: impl Fn(Direction) -> bool) -> Map<String, Value> {
    let ports = ports.iter().filter(|port| side(port.direction));
    ports
        .map(|port| {
            let mut told = format!("{}: {}", port.column, port.ty.ty);
            if port.direction == Direction::Modify {
                told.push_str(", read and written");
            }
            for (is, what) in [
                (port.optional, ", optional"),
                (port.previous, ", of the last frame"),
                (port.list, ", a list"),
            ] {
                if is {
                    told.push_str(what);
                }
            }
            (port.label.to_owned(), json!(told))
        })
        .collect()
}

fn describe_node(node: &NodeDescriptor) -> Value {
    let ports = node.ports(&Default::default());
    let params = node.params.iter();
    let params: Map<_, _> = params
        .map(|param| (param.key.clone(), describe_param(param)))
        .collect();
    let mut told = json!({ "title": node.title, "group": node.category, "does": node.description });
    for (name, part) in [
        ("params", params),
        (
            "inputs",
            describe_ports(&ports, |side| side == Direction::Input),
        ),
        (
            "outputs",
            describe_ports(&ports, |side| side != Direction::Input),
        ),
    ] {
        if !part.is_empty() {
            told[name] = Value::Object(part);
        }
    }
    if node.editor_only {
        told["editor_only"] = json!("Left out of a game.");
    }
    if let Some(why) = node.unsupported {
        told["unsupported"] = json!(why);
    }
    told
}

fn describe(registry: &NodeRegistry) -> String {
    let kinds: Map<_, _> = registry
        .list()
        .iter()
        .map(|node| (node.kind.clone(), describe_node(node)))
        .collect();
    json!({
        "file": {
            "format_version": format!("{BOUND_FORMAT}. An older file is converted when it is \
                                       opened in the editor."),
            "name": "For people, as is `description`.",
            "nodes": "A list: the passes. One is core.on_frame_start and one core.output.",
            "nodes[].id": "Unique in the file, also among the nodes of `sections`.",
            "nodes[].kind": "One of `kinds`, or section:<id> for a section.",
            "nodes[].params": "The settings by key, as `kinds` lists them; one left out has its \
                               default. Every node takes `enabled`: false leaves it out of the frame.",
            "nodes[].inputs": "What each input reads, by the input's name: the id of a column; \
                               { column, previous: true } for what it held in the last frame; a list \
                               of ids for a list input; \"\" for nothing. Left out, the input reads \
                               the column of its own name.",
            "nodes[].outputs": "The same for what the pass writes.",
            "nodes[].position": "[x, y], for editors only.",
            "columns": "A list of the buffers that nodes name by id: { id, name, type }. The type \
                        is as in `kinds`. No two have the same name and type.",
            "connections": "The order: a list of { from: { node, pin: \"out\" }, to: { node, pin: \
                            \"in\" } }, one chain from core.on_frame_start to core.output.",
            "comments": "Notes for people: { id, text, position, size, color, nodes }. The editor \
                         shows one above the first of its `nodes`.",
            "sections": "Named groups of passes: { id, name, inputs: [{ name: \"in\" }], outputs: [{ \
                         name: \"out\" }], nodes, connections }. In its connections, node $entry with \
                         the pin in is where the group starts, and $exit with the pin out where it \
                         ends. A node of the kind section:<id> places it in the main chain.",
        },
        "to add a pass": "Add a node, and put it into the chain: change the connection at its place \
                          into two, to it and from it. Leave `inputs` and `outputs` out at first. A \
                          pass must come after those that write what it reads.",
        "kinds": kinds,
        "notes": "In `kinds`, an input or output is told as column: type. Something has to write \
                  the column `target`, which is the screen, unless no pass has any output. \
                  `example` is a new graph, which draws nothing.",
        "example": document::new_graph_asset(),
    })
    .to_string()
}

// ── What is wrong with one ──────────────────────────────────────────────────

/// The fields that a file leaves out when they are empty.
const OPTIONAL: [&str; 3] = ["inputs", "outputs", "zip_ties"];

/// The first field of `given` that is not in `kept`: one this build does not
/// know.
fn unknown(given: &Value, kept: &Value, at: &str) -> Option<String> {
    let empty = |value: &Value| match value {
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    };
    match (given, kept) {
        (Value::Object(given), Value::Object(kept)) => given.iter().find_map(|(name, value)| {
            let at = format!("{at}/{name}");
            match kept.get(name) {
                Some(kept) => unknown(value, kept, &at),
                None if empty(value) && OPTIONAL.contains(&name.as_str()) => None,
                None => Some(at),
            }
        }),
        (Value::Array(given), Value::Array(kept)) => given
            .iter()
            .zip(kept)
            .enumerate()
            .find_map(|(n, (given, kept))| unknown(given, kept, &format!("{at}/{n}"))),
        _ => None,
    }
}

/// What a parameter has to be, when `value` is not that.
fn misfit(ty: &ParamType, value: &Value) -> Option<String> {
    let (fits, wanted) = match ty {
        ParamType::Text => (value.is_string(), "a text".to_owned()),
        ParamType::Bool => (value.is_boolean(), "true or false".to_owned()),
        ParamType::Int { min, max } => (
            value.as_i64().is_some_and(|v| (*min..=*max).contains(&v)),
            format!("a whole number from {min} to {max}"),
        ),
        ParamType::Float { min, max } => (
            value.as_f64().is_some_and(|v| (*min..=*max).contains(&v)),
            format!("a number from {min} to {max}"),
        ),
        ParamType::Choice(options) => (
            value
                .as_str()
                .is_some_and(|v| options.iter().any(|o| o == v)),
            format!("one of {}", options.join(", ")),
        ),
    };
    (!fits).then_some(wanted)
}

fn params_of(node: &NodeInstance, registry: &NodeRegistry, problems: &mut Vec<AssetProblem>) {
    let Some(kind) = registry.get(&node.kind) else {
        return;
    };
    for (key, value) in &node.params {
        let known = kind.params.iter().find(|param| param.key == *key);
        let why = match known.map(|param| &param.ty) {
            Some(ty) => misfit(ty, value).map(|wanted| format!("`{key}` has to be {wanted}")),
            None if key == ENABLED => {
                misfit(&ParamType::Bool, value).map(|wanted| format!("`{key}` has to be {wanted}"))
            }
            None => Some(format!("`{}` has no parameter `{key}`", node.kind)),
        };
        if let Some(why) = why {
            problems.push(AssetProblem {
                level: ProblemLevel::Warning,
                at: node.id.clone(),
                message: format!("{why}."),
            });
        }
    }
}

/// Two of a kind with one id: undo and people who edit together tell them apart
/// by it, and would lose one.
fn repeated(asset: &GraphAsset, problems: &mut Vec<AssetProblem>) {
    let inside = asset.sections.iter().flat_map(|section| &section.nodes);
    let nodes = asset.nodes.iter().chain(inside);
    let lists: [(&str, Vec<&String>); 3] = [
        ("node", nodes.map(|node| &node.id).collect()),
        ("section", asset.sections.iter().map(|s| &s.id).collect()),
        ("comment", asset.comments.iter().map(|c| &c.id).collect()),
    ];
    for (what, mut ids) in lists {
        ids.sort();
        for pair in ids.windows(2).filter(|pair| pair[0] == pair[1]) {
            problems.push(AssetProblem {
                level: ProblemLevel::Error,
                at: pair[0].clone(),
                message: format!("Another {what} has the same id; give each its own."),
            });
        }
    }
}

/// Numbers too large for what holds them, as 1e39: saved as null, the file
/// would not be read again.
fn too_large(asset: &GraphAsset, problems: &mut Vec<AssetProblem>) {
    let mut look = |id: &str, field: &str, numbers: &[f32]| {
        if !numbers.iter().all(|number| number.is_finite()) {
            problems.push(AssetProblem {
                level: ProblemLevel::Error,
                at: id.to_owned(),
                message: format!("A number in its `{field}` is too large."),
            });
        }
    };
    let inside = asset.sections.iter().flat_map(|section| &section.zip_ties);
    for tie in asset.zip_ties.iter().chain(inside) {
        look("", "zip_ties", &tie.position);
        look("", "zip_ties", &[tie.straight_length]);
    }
    let inside = asset.sections.iter().flat_map(|section| &section.nodes);
    for node in asset.nodes.iter().chain(inside) {
        look(&node.id, "position", &node.position);
    }
    for comment in &asset.comments {
        look(&comment.id, "position", &comment.position);
        look(&comment.id, "size", &comment.size);
        look(&comment.id, "color", &comment.color);
    }
}

fn check(text: &str, registry: &NodeRegistry) -> Result<CheckedAsset, String> {
    let format = document::format_of(text)?;
    if format < BOUND_FORMAT {
        return Err(format!(
            "it is of format {format} (`format_version`, 1 when it has none), and this version writes {BOUND_FORMAT}: \
             open the file once in its editor to convert it"
        ));
    }
    let asset = document::parse(text, registry)?.asset;
    let text_kept = document::to_text(&asset);
    let given: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let kept: Value = serde_json::from_str(&text_kept).map_err(|error| error.to_string())?;
    if let Some(at) = unknown(&given, &kept, "") {
        return Err(format!(
            "this version knows no field {at}, and would lose it"
        ));
    }
    Ok(CheckedAsset {
        text: text_kept,
        problems: problems_of(&asset, registry),
    })
}

/// What Helio says of the graph before it builds one, and of the settings.
fn problems_of(asset: &GraphAsset, registry: &NodeRegistry) -> Vec<AssetProblem> {
    let found = helio_graph_asset::validate(asset, registry).diagnostics;
    let mut problems: Vec<_> = found
        .into_iter()
        .map(|found| AssetProblem {
            level: match found.severity {
                Severity::Error => ProblemLevel::Error,
                Severity::Warning => ProblemLevel::Warning,
            },
            at: found.node.unwrap_or_default(),
            message: found.message,
        })
        .collect();
    repeated(asset, &mut problems);
    too_large(asset, &mut problems);
    let inside = asset.sections.iter().flat_map(|section| &section.nodes);
    for node in asset.nodes.iter().chain(inside) {
        params_of(node, registry, &mut problems);
    }
    problems.sort_by_key(|problem| problem.level);
    problems
}

#[cfg(test)]
mod tests {
    use helio_presets::graphs::base_registry;

    use super::*;
    use crate::editor::Command;
    use crate::model::{self, Place};

    /// A graph with a pass that has a setting of `ty`.
    fn with_setting(
        registry: &NodeRegistry,
        ty: impl Fn(&ParamType) -> bool,
    ) -> (GraphAsset, String, String) {
        let kinds = registry.list();
        let mut found = kinds.iter().filter_map(|kind| {
            let param = kind.params.iter().find(|param| ty(&param.ty))?;
            Some((kind.kind.clone(), param.key.clone()))
        });
        let (kind, key) = found.next().expect("a pass with such a setting");
        let mut asset = document::new_graph_asset();
        let id = model::add_pass(&mut asset, &kind, &Place::End);
        (asset, id, key)
    }

    fn value_of(asset: &GraphAsset) -> Value {
        serde_json::to_value(asset).unwrap()
    }

    #[test]
    fn the_example_works_and_every_kind_is_described() {
        let registry = base_registry();
        let layout: Value = serde_json::from_str(&describe(&registry)).unwrap();
        let checked = check(&layout["example"].to_string(), &registry).unwrap();
        assert_eq!(checked.problems, []);
        let kept: Value = serde_json::from_str(&checked.text).unwrap();
        assert_eq!(kept, layout["example"]);
        for kind in registry.list().iter() {
            let told = &layout["kinds"][&kind.kind];
            assert_eq!(told["title"], json!(kind.title), "{}", kind.kind);
        }
    }

    #[test]
    fn a_wrong_file_is_refused_with_the_reason() {
        let registry = base_registry();
        let refused = |change: fn(&mut Value)| {
            let mut value = value_of(&document::new_graph_asset());
            change(&mut value);
            check(&value.to_string(), &registry).unwrap_err()
        };
        for (why, part) in [
            (refused(|v| v["format_version"] = json!(1)), "format 1"),
            (refused(|v| v["format_version"] = json!(99)), "newer"),
            (
                refused(|v| v["nodes"][0]["speed"] = json!(1)),
                "/nodes/0/speed",
            ),
            // One that says nothing is not lost in silence either.
            (
                refused(|v| v["nodes"][0]["speed"] = Value::Null),
                "/nodes/0/speed",
            ),
            (refused(|v| v["passes"] = json!([])), "/passes"),
            (refused(|v| v["space_pins"] = json!(true)), "/space_pins"),
            (refused(|v| v["nodes"][0]["kind"] = json!(1)), "invalid"),
        ] {
            assert!(why.contains(part), "{why}");
        }
    }

    #[test]
    fn what_a_file_leaves_out_may_be_empty() {
        let mut value = value_of(&document::new_graph_asset());
        value["zip_ties"] = json!([]);
        value["nodes"][0]["inputs"] = json!({});
        value["nodes"][0]["outputs"] = json!({});
        assert!(check(&value.to_string(), &base_registry()).is_ok());
    }

    #[test]
    fn numbers_that_cannot_be_saved_are_errors() {
        let registry = base_registry();
        let mut asset = document::new_graph_asset();
        model::add_note(&mut asset, "start", "One");
        let good = value_of(&asset);
        assert!(check(&good.to_string(), &registry).unwrap().works());
        for (list, part) in [
            ("nodes", "position"),
            ("comments", "position"),
            ("comments", "size"),
            ("comments", "color"),
        ] {
            let mut value = good.clone();
            value[list][0][part][0] = json!(1e39);
            let checked = check(&value.to_string(), &registry).unwrap();
            let told =
                |p: &AssetProblem| p.level == ProblemLevel::Error && p.message.contains(part);
            assert!(checked.problems.iter().any(told), "{list} {part}");
        }
    }

    #[test]
    fn a_graph_that_cannot_be_built_does_not_work() {
        let registry = base_registry();
        let mut asset = document::new_graph_asset();
        asset.nodes[1].kind = "helio.pass.nowhere".to_owned();
        let checked = check(&document::to_text(&asset), &registry).unwrap();
        assert!(!checked.works());
        let nowhere = checked.problems.iter().find(|p| p.at == "output").unwrap();
        assert!(nowhere.message.contains("helio.pass.nowhere"));

        // Two comments with one id: undo would keep one of them.
        let mut asset = document::new_graph_asset();
        model::add_note(&mut asset, "start", "One");
        asset.comments.push(asset.comments[0].clone());
        let checked = check(&document::to_text(&asset), &registry).unwrap();
        assert!(!checked.works(), "{:?}", checked.problems);
    }

    #[test]
    fn settings_are_checked_against_the_pass() {
        let registry = base_registry();
        let (mut asset, id, key) = with_setting(&registry, |ty| matches!(ty, ParamType::Choice(_)));
        for (key, value) in [
            (key.as_str(), json!("no such choice")),
            (ENABLED, json!("yes")),
            ("colour_of_magic", json!(8)),
        ] {
            model::set_param(&mut asset, &id, key, Some(value));
        }
        let mut problems = Vec::new();
        params_of(model::node(&asset, &id).unwrap(), &registry, &mut problems);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems.iter().all(|problem| problem.at == id));

        // A setting this build does not know is kept.
        let text = document::to_text(&asset);
        assert_eq!(check(&text, &registry).unwrap().text, text);
    }

    #[test]
    fn a_replaced_graph_is_taken_back_whole() {
        let registry = base_registry();
        let before = document::new_graph_asset();
        let (mut after, ..) = with_setting(&registry, |ty| matches!(ty, ParamType::Choice(_)));
        // What people in a session do not share: the order, and the ties.
        after.nodes.reverse();
        let tie = json!({ "position": [1.0, 2.0], "wires": [] });
        after.zip_ties.push(serde_json::from_value(tie).unwrap());
        let step = Command {
            label: "",
            before: before.clone(),
            after: after.clone(),
        };
        let mut asset = after.clone();
        step.step(&mut asset, true);
        assert_eq!(asset, before);
        step.step(&mut asset, false);
        assert_eq!(asset, after);

        // Someone else named the graph meanwhile.
        asset.name = "Theirs".to_owned();
        step.step(&mut asset, true);
        assert_eq!(asset.name, "Theirs");
        assert_eq!(asset.nodes.len(), before.nodes.len());
        assert!(asset.zip_ties.is_empty());
    }
}
