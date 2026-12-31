//! # Render Graph Editor
//!
//! Builds Helio render pipelines as a table: passes in run order (grouped into
//! collapsible groups) down the side, the buffers they are wired to across the
//! top, and a mark where a pass reads or writes one. The document is a
//! `.rendergraph` [`helio_graph_asset::GraphAsset`].
//!
//! [`model`] is what the table shows and the edits it makes, [`layout`] its
//! precomputed geometry, [`table`] the virtualized drawing, [`panels`] and
//! [`dialogs`] the chrome, [`document`] the file boundary and [`seam`] the
//! Helio API still being converted to typed bindings.
//!
//! A project's `.rendergraph` assets are what the level editor's World Settings
//! asset picker offers as render pipelines, next to the ones providers offer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use plugin_editor_api::*;
use ui::dock::PanelView;

rust_i18n::i18n!("locales", fallback = "en");

#[cfg(any(feature = "builtin", test))]
#[cfg_attr(not(feature = "builtin"), allow(dead_code))]
mod assistant;
mod dialogs;
pub mod document;
pub mod editor;
/// The plugin's example graphs, served as `examples/` in its folder.
mod examples;
pub mod layout;
pub mod model;
mod panels;
mod preview;
mod seam;
mod table;

#[cfg(test)]
mod tests;

/// Extension of a render graph asset.
const EXTENSION: &str = helio_graph_asset::EXTENSION;
const FILE_TYPE: &str = "rendergraph";
const EDITOR: &str = "render-graph-editor";

/// Opens an editor on the render graph at `file_path`.
pub(crate) fn open_editor(
    file_path: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Entity<editor::RenderGraphEditor> {
    cx.new(|cx| editor::RenderGraphEditor::open(file_path, window, cx))
}

pub(crate) fn file_type() -> FileTypeDefinition {
    // A new graph holds an On Frame Start and an Output node and nothing else:
    // pipelines are not implicit, and every pass is added from the palette.
    FileTypeDefinition {
        id: FileTypeId::new(FILE_TYPE),
        extension: EXTENSION.to_string(),
        display_name: "Render Graph".to_string(),
        icon: ui::IconName::Component,
        color: gpui::rgb(0x2B6CB0).into(),
        structure: FileStructure::Standalone,
        default_content: serde_json::from_str(&document::new_graph_asset().to_json())
            .expect("a graph asset is JSON"),
        creation_directory: None,
        cook: plugin_editor_api::file_types::copy_file_for_cook,
        categories: vec!["Rendering".to_string()],
    }
}

/// The Render Graph editor plugin.
pub struct RenderBpsPlugin {
    /// Editors stay alive as long as the plugin; the host holds raw handles.
    editors: std::sync::Mutex<HashMap<usize, Arc<dyn PanelView>>>,
    next_id: std::sync::atomic::AtomicUsize,
}

impl Default for RenderBpsPlugin {
    fn default() -> Self {
        Self {
            editors: Default::default(),
            next_id: Default::default(),
        }
    }
}

impl EditorPlugin for RenderBpsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: PluginId::new("com.pulsar.render-bps"),
            name: "Render Graph Editor".into(),
            version: "0.1.0".into(),
            author: "Pulsar Team".into(),
            description: "Visual editor for Helio render pipelines".into(),
        }
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![file_type()]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR),
            display_name: "Render Graph Editor".into(),
            supported_file_types: vec![FileTypeId::new(FILE_TYPE)],
        }]
    }

    fn on_load(&mut self) {
        log::info!("Render Graph Editor plugin loaded");
    }
}

impl RenderBpsPlugin {
    fn create_editor(
        &'static self,
        file_path: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let panel: Arc<dyn PanelView> = Arc::new(open_editor(file_path, window, cx));
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.editors.lock().unwrap().insert(id, panel.clone());
        Ok(panel)
    }
}

impl EditorPluginEditor for RenderBpsPlugin {
    fn register_editors(&'static self, registry: &mut EditorFactoryRegistry) {
        registry.register_fn(EditorId::new(EDITOR), |file_path, window, cx| {
            self.create_editor(file_path, window, cx)
        });
    }
}

impl EditorPluginStatusbar for RenderBpsPlugin {}
impl EditorPluginAi for RenderBpsPlugin {}
impl EditorPluginComponents for RenderBpsPlugin {
    fn component_definitions(&self) -> Vec<ComponentDefinition> {
        Vec::new()
    }
}

#[cfg(feature = "builtin")]
mod builtin_provider;
#[cfg(feature = "builtin")]
pub use builtin_provider::RenderBpsBuiltinProvider;

// A statically linked build registers through its provider; only the plugin
// DLL exports the loader symbols.
#[cfg(not(feature = "builtin"))]
export_plugin!(RenderBpsPlugin);

// This plugin's descriptor (`pulsar-plugin.toml`): linking the crate installs it.
pulsar_plugins::installed!("pulsar-plugin.toml", build);

/// Everything the plugin registers (the editor provider, with the `builtin`
/// feature).
#[cfg_attr(not(feature = "builtin"), allow(unused_variables))]
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Text registered in English, translated where shown (`locales/`).
    pulsar_plugins::translations!(p);
    // The icon the editor shows beside this plugin (Extensions window).
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    examples::build(p);
    #[cfg(feature = "builtin")]
    builtin_provider::build(p);
}
