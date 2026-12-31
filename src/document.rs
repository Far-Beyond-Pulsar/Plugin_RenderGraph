//! Reading and writing a `.rendergraph`. The document is Helio's
//! [`GraphAsset`] itself; there is no second form of it.
//!
//! A format 1 file is migrated when it is opened. In a writable folder the
//! file is rewritten and the original kept under
//! `.pulsar/trash/rendergraph-v1/` (the project's trash, a declared location
//! of `engine_fs::disk_budget`). A read-only (plugin) graph is migrated in
//! memory and never written.

use std::path::{Path, PathBuf};

use helio_graph_asset::core_nodes::{ON_FRAME_START, OUTPUT};
use helio_graph_asset::{Connection, GraphAsset, NodeRegistry, PinRef};
use rust_i18n::t;

use crate::seam;

/// The project folder "Save a copy" writes to.
const COPIES_FOLDER: &str = "render_graphs";
/// Where the originals of rewritten format 1 files are kept.
const V1_TRASH: &str = ".pulsar/trash/rendergraph-v1";

/// The format that has column bindings.
pub(crate) const BOUND_FORMAT: u32 = 2;

pub struct Loaded {
    pub asset: GraphAsset,
    /// What migration and reading want the user to know.
    pub notes: Vec<String>,
}

/// An empty graph: the frame start flowing into the output.
pub fn new_graph_asset() -> GraphAsset {
    let mut asset = GraphAsset::default();
    asset.format_version = BOUND_FORMAT;
    asset.nodes = vec![
        seam::new_node("start".into(), ON_FRAME_START),
        seam::new_node("output".into(), OUTPUT),
    ];
    asset.connections = vec![Connection {
        from: PinRef::new("start", seam::FLOW_OUT),
        to: PinRef::new("output", seam::FLOW_IN),
    }];
    asset
}

pub fn to_text(asset: &GraphAsset) -> String {
    let mut text = asset.to_json();
    text.push('\n');
    text
}

pub(crate) fn format_of(text: &str) -> Result<u32, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    Ok(value
        .get("format_version")
        .and_then(serde_json::Value::as_u64)
        .map_or(1, |v| u32::try_from(v).unwrap_or(u32::MAX)))
}

/// The document in `text`, migrated in memory when it is format 1.
pub fn parse(text: &str, registry: &NodeRegistry) -> Result<Loaded, String> {
    if format_of(text)? < BOUND_FORMAT {
        let (asset, notes) = seam::migrate_v1(text, registry)?;
        return Ok(Loaded { asset, notes });
    }
    Ok(Loaded {
        asset: GraphAsset::from_json(text)?,
        notes: Vec::new(),
    })
}

/// Reads `file`. `writable` says whether an old file may be rewritten.
pub fn load(file: &Path, writable: bool, registry: &NodeRegistry) -> Result<Loaded, String> {
    let bytes = engine_fs::virtual_fs::read_file(file)
        .map_err(|error| t!("RenderGraph.Error.Read", error = error.to_string()).to_string())?;
    let text = String::from_utf8(bytes)
        .map_err(|error| t!("RenderGraph.Error.NotUtf8", error = error.to_string()).to_string())?;
    let old = format_of(&text)? < BOUND_FORMAT;
    let mut loaded = parse(&text, registry)?;
    if old && writable {
        match keep_original(file, &text) {
            Ok(Some(kept)) => {
                write(file, &loaded.asset)?;
                loaded.notes.push(
                    t!(
                        "RenderGraph.Status.Migrated",
                        path = kept.display().to_string()
                    )
                    .to_string(),
                );
            }
            // No project to keep it in: leave the file as it is until the user saves.
            Ok(None) => {}
            Err(error) => loaded.notes.push(error),
        }
    }
    Ok(loaded)
}

/// Copies the original text to the project's trash; `None` outside a project.
fn keep_original(file: &Path, text: &str) -> Result<Option<PathBuf>, String> {
    let Some(project) = engine_state::get_project_path() else {
        return Ok(None);
    };
    let folder = Path::new(&project).join(V1_TRASH);
    let stem = file.file_stem().map_or_else(
        || "RenderGraph".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    let path = free_name(&folder, &stem).1;
    engine_fs::virtual_fs::create_dir_all(&folder)
        .map_err(|error| format!("Failed to create {}: {error:#}", folder.display()))?;
    engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes())
        .map_err(|error| format!("Failed to write {}: {error:#}", path.display()))?;
    Ok(Some(path))
}

pub fn write(file: &Path, asset: &GraphAsset) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        engine_fs::virtual_fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create {}: {error:#}", parent.display()))?;
    }
    engine_fs::virtual_fs::write_file_atomically(file, to_text(asset).as_bytes())
        .map_err(|error| format!("Failed to write {}: {error:#}", file.display()))
}

/// The first of `stem`, `stem2`, ... that is free in `folder`.
fn free_name(folder: &Path, stem: &str) -> (String, PathBuf) {
    (1..)
        .map(|n| {
            let name = if n == 1 {
                stem.to_string()
            } else {
                format!("{stem}{n}")
            };
            let path = folder.join(format!("{name}.{}", helio_graph_asset::EXTENSION));
            (name, path)
        })
        .find(|(_, path)| !engine_fs::virtual_fs::exists(path).unwrap_or(false))
        .expect("an unbounded range has a free name")
}

/// Writes `asset` into the open project under `source`'s name.
pub fn save_copy_to_project(source: &Path, asset: &mut GraphAsset) -> Result<PathBuf, String> {
    let project = engine_state::get_project_path()
        .ok_or_else(|| t!("RenderGraph.Error.NoProject").to_string())?;
    let folder = Path::new(&project).join(COPIES_FOLDER);
    let stem = source.file_stem().map_or_else(
        || "RenderGraph".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    let (name, path) = free_name(&folder, &stem);
    asset.name = name;
    write(&path, asset)?;
    Ok(path)
}
