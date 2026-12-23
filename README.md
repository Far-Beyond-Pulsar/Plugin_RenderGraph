# Plugin_RenderGraph

The render graph editor: builds [Helio](https://github.com/Far-Beyond-Pulsar/Helio) render pipelines visually, as `.rendergraph` assets.

`pulsar.render_graph` ("Render Graph") is a plugin of
[Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native), which
vendors this repository as a git submodule at `plugins/vendor/render_bps`. A
project turns it on or off in its `Pulsar.toml` (`[plugins]`).

## What it does

Nodes are render stages and resources; pins are textures, depth, buffers and
host inputs. The document is a `.rendergraph` asset that Helio's
`helio_graph_asset` compiles into a render graph. A project's `.rendergraph`
assets are offered as render pipelines in the level editor's World Settings.

It runs on the shared Graphy canvas and shares no code with the Blueprint
editor. The pipelines the engine ships are not here: they are assets of
[Plugin_DefaultPipelines](https://github.com/Far-Beyond-Pulsar/Plugin_DefaultPipelines).

It is an editor tool (`editor_only`): a game never links it. It is built into
the editor and has no library of its own yet.

## Layout

| Path | What |
|---|---|
| `src/document.rs` | The `.rendergraph` boundary: the canvas document to and from the asset |
| `src/model.rs`, `src/profile.rs` | The node catalogue, Helio's pins, and the profile the canvas runs on |
| `src/editor.rs`, `src/view.rs` | The editor and its chrome |
| `src/sections_panel.rs`, `src/buffers_panel.rs` | The Sections and Buffers panels |
| `src/preview.rs` | The pipeline preview |
| `examples_assets/` | Small teaching graphs, shown read-only in the editor |

## Building and testing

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
