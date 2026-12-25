//! The table's model, layout, undo and reorder behaviour, on graphs of the
//! engine's own nodes. No window and no device.

use std::collections::HashSet;

use helio_graph_asset::NodeRegistry;
use helio_presets::graphs::base_registry;

use crate::dialogs::step;
use crate::document;
use crate::editor::sharing::{from_model, take_back, to_model};
use crate::layout::{Options, RowKind, TableLayout};
use crate::model::{self, Item, Place};

fn kinds(registry: &NodeRegistry) -> Vec<String> {
    registry
        .list()
        .iter()
        .filter(|d| d.kind.starts_with("helio.pass."))
        .map(|d| d.kind.clone())
        .take(3)
        .collect()
}

#[test]
fn passes_keep_their_order_through_the_flow_wires() {
    let registry = base_registry();
    let mut asset = document::new_graph_asset();
    let ids: Vec<String> = kinds(&registry)
        .iter()
        .map(|kind| model::add_pass(&mut asset, kind, &Place::End))
        .collect();
    let order: Vec<Item> = ids.iter().cloned().map(Item::Pass).collect();
    assert_eq!(model::sequence(&asset), order);
    model::move_pass(&mut asset, &ids[2], &Place::Before(ids[0].clone()));
    assert_eq!(model::sequence(&asset)[0], Item::Pass(ids[2].clone()));
}

#[test]
fn groups_hold_passes_and_only_empty_ones_delete() {
    let registry = base_registry();
    let mut asset = document::new_graph_asset();
    let kinds = kinds(&registry);
    let group = model::add_group(&mut asset, "Lighting");
    let pass = model::add_pass(&mut asset, &kinds[0], &Place::Group(group.clone()));
    model::delete_group(&mut asset, &group);
    assert!(
        matches!(&model::sequence(&asset)[0], Item::Group { passes, .. } if passes == &[pass.clone()])
    );
    model::remove_passes(&mut asset, &[pass]);
    model::delete_group(&mut asset, &group);
    assert!(model::sequence(&asset).is_empty());
}

#[test]
fn a_step_leaves_and_enters_groups() {
    let group = |passes: &[&str]| Item::Group {
        id: "g".into(),
        name: "g".into(),
        passes: passes.iter().map(|p| p.to_string()).collect(),
    };
    let mut items = vec![Item::Pass("a".into()), group(&["b"])];
    step(&mut items, "b", true);
    assert_eq!(
        items,
        vec![Item::Pass("a".into()), Item::Pass("b".into()), group(&[])]
    );
    step(&mut items, "b", false);
    assert_eq!(items, vec![Item::Pass("a".into()), group(&["b"])]);
}

#[test]
fn undo_keeps_what_someone_else_changed() {
    let mut asset = document::new_graph_asset();
    let before = to_model(&asset);
    asset.name = "mine".into();
    let after = to_model(&asset);
    asset.description = "theirs".into();
    let mut current = to_model(&asset);
    take_back(&mut current, &after, &before);
    let undone = from_model(&current, &asset);
    assert_eq!(undone.name, "");
    assert_eq!(undone.description, "theirs");
}

#[test]
fn layout_looks_up_only_what_is_in_view() {
    let registry = base_registry();
    let mut asset = document::new_graph_asset();
    let kinds = kinds(&registry);
    for i in 0..300 {
        model::add_pass(&mut asset, &kinds[i % kinds.len()], &Place::End);
    }
    let view = model::resolve(&asset, &registry);
    let layout = TableLayout::build(&asset, &view, &Options::default(), |_| None);
    let rows = layout.rows_in(1000.0, 1500.0);
    assert!(rows.len() < 30, "{rows:?}");
    assert!(layout.rows[rows.start].y <= 1000.0);
    assert_eq!(
        layout.rows.last().map(|r| r.kind.clone()),
        Some(RowKind::Footer)
    );
    let shown = layout.columns_in(760.0, 1520.0);
    assert!(shown.len() <= 760 / 44 + 2, "{shown:?}");
    assert_eq!(layout.column_at(layout.x[1]), Some(1));
    assert_eq!(layout.column_at(layout.width()), None);
}

#[test]
fn columns_follow_first_write_with_families_together() {
    let names = ["depth", "sky_view", "shadow_atlas", "sky_table", "target"];
    let first_write = [Some(0), Some(3), Some(1), Some(2), None];
    let arranged = model::arrange(&names, &first_write);
    let ordered: Vec<&str> = arranged.order.iter().map(|&c| names[c]).collect();
    // Never written first, then by first write; the sky family keeps the place
    // of its first member.
    assert_eq!(
        ordered,
        ["target", "depth", "shadow_atlas", "sky_table", "sky_view"]
    );
    // One name alone is no family; two sharing a prefix are.
    assert_eq!(
        arranged.bands,
        [None, None, None, Some("sky".to_string())]
    );
    assert_eq!(arranged.band, [0, 1, 2, 3, 3]);
    assert_eq!(
        arranged.short,
        ["target", "depth", "shadow_atlas", "table", "view"]
    );
}

#[test]
fn a_column_is_internal_only_to_its_folded_group_and_not_the_selection() {
    let group = |p: usize| (p < 3).then_some(0);
    let none = HashSet::new();
    let folded = |g: usize| g == 0;
    assert!(model::internal_to_folded(&[0, 1], group, folded, &none));
    // Someone outside the group uses it, the group is open, or a selected pass
    // uses it.
    assert!(!model::internal_to_folded(&[0, 4], group, folded, &none));
    assert!(!model::internal_to_folded(&[0, 1], group, |_| false, &none));
    assert!(!model::internal_to_folded(
        &[0, 1],
        group,
        folded,
        &HashSet::from([1])
    ));
    assert!(!model::internal_to_folded(&[], group, folded, &none));
}
