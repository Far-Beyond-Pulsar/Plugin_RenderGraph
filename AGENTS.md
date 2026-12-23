# Plugin_RenderGraph

`pulsar.render_graph`: the render graph editor (`.rendergraph`) over Helio's graph assets.
Pulsar-Native vendors this repository at `plugins/vendor/render_bps`; it builds only
inside a Pulsar-Native checkout (see `README.md`).

## Required for every agent

Before reading, designing, editing, reviewing or briefing any change here,
load the **`helio-architecture`** skill. Its single source is Helio's
[`.agents/skills/helio-architecture/SKILL.md`](https://github.com/Far-Beyond-Pulsar/Helio/blob/main/.agents/skills/helio-architecture/SKILL.md); in a Pulsar-Native
checkout it is at `crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`.
That applies to bug fixes, perf work, tests and small changes too.

Follow the skill's steps in order and end with its report section (Design,
AAA comparison, Deleted, Verified). Anything you brief (a subagent, another
session or another agent) must load the skill too. The skill is the single
source of these rules: this file only points to it, so change the skill
rather than copying rules here.

## Docs

| File | What |
|---|---|
| Pulsar-Native `.agents/RENDER_GRAPH.md` | Render pipelines, `.rendergraph` assets, pin shapes, this plugin |
| Pulsar-Native `.agents/GRAPH_CANVAS.md` | The shared Graphy canvas |
| Pulsar-Native `AGENTS.md`, `.agents/PLUGIN_SYSTEM.md`, `.agents/CRATES.md` | Plugin descriptors, the installed set, submodule pins |

## Key commands (from the Pulsar-Native root)

```
cargo check -p render_bps_plugin --tests
cargo test -p render_bps_plugin
cargo test -p installed_plugins  the installed set and absent plugins
```
