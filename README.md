# Render Graph

See and edit how a frame is drawn: which passes run, in what order and with which data. The result is a `.rendergraph` file that a level can use as its render pipeline.

## Getting started

1. In **Files**, right-click, choose **New** and pick **Render Graph**, or open a shipped pipeline and save a copy to the project.
2. Edit it in the editor that opens.
3. Pick it as the level's pipeline in **World Settings**.

## What you need

Pulsar. The plugin comes with the engine and is on by default, so there is nothing to install. A project can turn it off in its `Pulsar.toml`:

```toml
[plugins]
"pulsar.render_graph" = false
```

## What it does

A `.rendergraph` is shown as a table: passes in run order, grouped, against the buffers they are
wired to. Clicking a cell wires or unwires a pass; passes, groups, comments, order and values are
edited with undo, saved to the file, compiled and previewed. A project's `.rendergraph` assets
are offered as render pipelines in the level editor's World Settings. The design is
`mockups/render_graph_editor_v2.html` in Pulsar-Native.

It shares no code with the Blueprint editor. The pipelines the engine ships are not here: they
are assets of [Plugin_DefaultPipelines](https://github.com/Far-Beyond-Pulsar/Plugin_DefaultPipelines).

It is an editor tool (`editor_only`): a game never links it. It is built into
the editor and has no library of its own yet.

## Known gaps

- Depends on Helio work not built yet (see `src/seam.rs`): format 2 fields on `GraphAsset`,
  v1 migration, and an explicit "disconnected" binding.
- GPU times are matched to nodes by pass name; run states are computed from the wiring, not from
  the running frame.

## For developers

`pulsar.render_graph` ("Render Graph") is a plugin of
[Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native), which
vendors this repository as a git submodule at `plugins/vendor/render_bps`. A
project turns it on or off in its `Pulsar.toml` (`[plugins]`).

### Layout

| Path | What |
|---|---|
| `src/model.rs` | Order, groups, the resolved table and the edits, over `GraphAsset` |
| `src/layout.rs`, `src/table.rs` | Precomputed geometry and the virtualized table |
| `src/editor.rs`, `src/panels.rs`, `src/dialogs.rs` | State, chrome, dialogs |
| `src/document.rs` | Load, migrate, save, copy |
| `src/seam.rs` | Helio APIs still being converted to typed bindings |
| `src/preview.rs` | The pipeline preview |
| `examples_assets/` | Small teaching graphs, shown read-only in the editor |

### Building and testing

This plugin's crates are members of Pulsar-Native's workspace (their
dependencies are `workspace = true`), so it builds only inside a Pulsar-Native
checkout:

```bash
git clone --recursive https://github.com/Far-Beyond-Pulsar/Pulsar-Native
cd Pulsar-Native
cargo check -p render_bps_plugin --tests
cargo test -p render_bps_plugin
```

A change that spans this plugin and Pulsar-Native merges dependency-first:
merge here, re-pin `plugins/vendor/render_bps` in Pulsar-Native to this
repository's `main`, then merge the Pulsar-Native PR (Pulsar-Native's
`.agents/CRATES.md`, "Submodule pins").
