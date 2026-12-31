//! The Render Graph editor: one [`GraphAsset`] shown as a table of passes (in
//! run order) by columns (the buffers they are wired to).
//!
//! The asset is the only editable state. Every change goes through
//! [`RenderGraphEditor::edit`], which records an undo step and resolves the
//! table and its layout once; drawing and scrolling only read them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::pipelines;
use gpui::*;
use helio_graph_asset::{GraphAsset, NodeRegistry};
use plugin_editor_api::{
    track_asset, DocumentId, EditsAsset, History, OpenAssetState, SharedHistory, UndoEntry,
    UndoService,
};
use rust_i18n::t;
use serde_json::Value;
use ui::dock::{Panel, PanelEvent};
use ui::input::{InputEvent, InputState};
use ui::scroll::ScrollbarState;

use crate::document;
use crate::layout::{Filter, TableLayout};
use crate::model::{self, Item, Place, Resolved};
use crate::preview::PipelinePreview;
use crate::seam;
use crate::table::TableScroll;

pub(crate) mod sharing;

/// Undo steps kept per document.
const UNDO_LIMIT: usize = 100;
/// How often the GPU times shown in the table are read.
const TIMING_INTERVAL: Duration = Duration::from_millis(500);

/// One undoable edit: the document before and after.
pub struct Command {
    /// A key of the plugin's locale file.
    pub label: &'static str,
    pub before: GraphAsset,
    pub after: GraphAsset,
}

impl Command {
    /// Takes the edit back in `asset`, or makes it again when not `undo`. What
    /// someone else has changed since stays theirs.
    pub(crate) fn step(&self, asset: &mut GraphAsset, undo: bool) {
        let (from, to) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        if asset == from {
            // Whole, with what the keyed JSON leaves out, as the nodes' order.
            asset.clone_from(to);
            return;
        }
        let mut model = sharing::to_model(asset);
        sharing::take_back(&mut model, &sharing::to_model(from), &sharing::to_model(to));
        let ties_are_ours = asset.zip_ties == from.zip_ties;
        *asset = sharing::from_model(&model, asset);
        if ties_are_ours {
            asset.zip_ties.clone_from(&to.zip_ties);
        }
    }
}

impl UndoEntry for Command {
    fn label(&self) -> String {
        t!(self.label).into_owned()
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub is_error: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Load {
    Loading,
    Failed(String),
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compiled {
    Pending,
    Ok { left_out: usize },
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    Edit,
    Problems,
}

/// What a dialog is open for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    AddPass(Place),
    Reorder,
    /// Choosing what a port is wired to.
    Pick {
        pass: String,
        port: &'static str,
    },
}

/// What the inline text field is editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Editing {
    Group(String),
    Note(String),
    Param {
        pass: String,
        key: String,
    },
    /// Naming the column an output writes.
    Column {
        pass: String,
        port: &'static str,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LeftTab {
    #[default]
    Buffers,
    Parameters,
}

/// The GPU times last read from the preview renderer.
#[derive(Clone, Debug, Default)]
pub struct Timings {
    pub total: Option<f32>,
    pub by_name: HashMap<&'static str, f32>,
}

pub struct RenderGraphEditor {
    pub(crate) file: PathBuf,
    /// The mount serving the file when it cannot be written.
    pub(crate) read_only: Option<String>,
    pub(crate) load: Load,
    pub(crate) registry: Arc<NodeRegistry>,
    pub(crate) asset: GraphAsset,
    /// The document as on disk.
    saved: GraphAsset,
    pub(crate) view: Rc<Resolved>,
    pub(crate) layout: Rc<TableLayout>,
    pub(crate) history: SharedHistory<Command>,
    undo_service: Option<UndoService>,
    pub(crate) preview: Option<Entity<PipelinePreview>>,
    _share: ui::collab::ModelShare,
    pub(crate) focus_handle: FocusHandle,

    pub(crate) filter: Filter,
    pub(crate) folded: HashSet<String>,
    pub(crate) selected: Vec<String>,
    pub(crate) hover: Option<(usize, usize)>,
    pub(crate) show_left: bool,
    pub(crate) show_right: bool,
    pub(crate) left_tab: LeftTab,
    pub(crate) menu: Option<Menu>,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) editing: Option<Editing>,
    /// The order being edited in the Reorder dialog.
    pub(crate) draft: Vec<Item>,
    pub(crate) compiled: Compiled,
    pub(crate) status: Option<Status>,
    /// Why the last save failed, until the next one.
    save_error: Option<String>,
    pub(crate) timings: Timings,
    polled: Instant,

    pub(crate) search: Entity<InputState>,
    pub(crate) palette: Entity<InputState>,
    pub(crate) buffer_search: Entity<InputState>,
    pub(crate) field: Entity<InputState>,

    pub(crate) scroll: TableScroll,
    pub(crate) scrollbar: ScrollbarState,
    _subscriptions: Vec<Subscription>,
}

/// How the asset tools read and replace an open graph.
impl EditsAsset for RenderGraphEditor {
    fn asset_path(&self) -> Option<&Path> {
        Some(&self.file)
    }

    fn asset_state(&self, _cx: &App) -> OpenAssetState {
        match &self.load {
            Load::Loading => OpenAssetState::Reading,
            Load::Failed(why) => OpenAssetState::Unreadable(why.clone()),
            Load::Ready => OpenAssetState::Ready {
                text: document::to_text(&self.asset),
                saved: !self.is_dirty(),
                save_failed: self.save_error.clone(),
            },
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.is_ready() {
            return Err("its editor has not read it".to_owned());
        }
        if let Some(mount) = &self.read_only {
            return Err(t!("RenderGraph.Status.ReadOnly", mount = mount).to_string());
        }
        let asset = document::parse(text, &self.registry)?.asset;
        // What a dialog or a field was about may be gone.
        self.overlay = None;
        self.editing = None;
        self.take_asset("RenderGraph.Edit.Replace", asset, cx);
        self.save(cx);
        Ok(())
    }
}

impl EventEmitter<PanelEvent> for RenderGraphEditor {}

impl Focusable for RenderGraphEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for RenderGraphEditor {
    fn panel_name(&self) -> &'static str {
        "Render Graph Editor"
    }

    fn panel_file_path(&self, _cx: &App) -> Option<PathBuf> {
        Some(self.file.clone())
    }

    fn tab_unsaved(&self, _cx: &App) -> bool {
        self.is_dirty()
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        let title = self.file.file_stem().map_or_else(
            || t!("RenderGraph.Title").to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        div().text_sm().child(title).into_any_element()
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut App) {
        let shown = active && self.show_right;
        if let Some(preview) = &self.preview {
            preview.update(cx, |preview, _| preview.set_shown(shown));
        }
    }
}

fn text_input(
    window: &mut Window,
    cx: &mut Context<RenderGraphEditor>,
    placeholder: &str,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

impl RenderGraphEditor {
    /// Opens the graph at `file`; it loads in the background.
    pub fn open(file: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = text_input(window, cx, &t!("RenderGraph.Search.Placeholder"));
        let palette = text_input(window, cx, &t!("RenderGraph.Palette.Placeholder"));
        let buffer_search = text_input(window, cx, &t!("RenderGraph.Buffers.Search"));
        let field = text_input(window, cx, "");
        let mut subscriptions = Vec::new();
        // The searches only filter what is drawn.
        for input in [&search, &palette, &buffer_search] {
            subscriptions.push(cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        subscriptions.push(cx.subscribe(&field, |editor, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                editor.commit_editing(cx);
            }
        }));
        let read_only = engine_fs::virtual_fs::mount_of(&file);
        let share = ui::collab::share_model(sharing::SHARED_FIELDS, window, cx);
        let status = read_only.as_ref().map(|mount| Status {
            is_error: false,
            text: t!("RenderGraph.Status.ReadOnly", mount = mount).to_string(),
        });
        let editor = Self {
            file: file.clone(),
            read_only: read_only.clone(),
            load: Load::Loading,
            registry: Arc::new(NodeRegistry::new()),
            asset: GraphAsset::default(),
            saved: GraphAsset::default(),
            view: Rc::default(),
            layout: Rc::default(),
            history: Arc::new(Mutex::new(History::with_capacity(UNDO_LIMIT))),
            undo_service: None,
            preview: None,
            _share: share,
            focus_handle: cx.focus_handle(),
            filter: Filter::All,
            folded: HashSet::new(),
            selected: Vec::new(),
            hover: None,
            show_left: true,
            show_right: true,
            left_tab: LeftTab::default(),
            menu: None,
            overlay: None,
            editing: None,
            draft: Vec::new(),
            compiled: Compiled::Pending,
            status,
            save_error: None,
            timings: Timings::default(),
            polled: Instant::now(),
            search,
            palette,
            buffer_search,
            field,
            scroll: TableScroll::default(),
            scrollbar: ScrollbarState::default(),
            _subscriptions: subscriptions,
        };
        track_asset(cx);
        editor.read_file(window, cx);
        editor
    }

    fn read_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.file.clone();
        let writable = self.read_only.is_none();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let registry = pipelines::graph_node_registry();
                    let loaded = document::load(&file, writable, &registry);
                    (registry, loaded)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (registry, loaded) = loaded;
                this.finish_load(registry, loaded, window, cx);
            });
        })
        .detach();
    }

    fn finish_load(
        &mut self,
        registry: NodeRegistry,
        loaded: Result<document::Loaded, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match loaded {
            Ok(loaded) => {
                self.registry = Arc::new(registry);
                self.asset = loaded.asset;
                self.saved = self.asset.clone();
                if !loaded.notes.is_empty() {
                    self.status = Some(Status {
                        is_error: false,
                        text: loaded.notes.join("; "),
                    });
                }
                self.history = Arc::new(Mutex::new(History::with_capacity(UNDO_LIMIT)));
                self.adopt_history();
                if self.preview.is_none() {
                    let preview = cx.new(PipelinePreview::new);
                    self._subscriptions
                        .push(cx.observe(&preview, |editor, _, cx| editor.poll_timings(cx)));
                    self.preview = Some(preview);
                }
                self.load = Load::Ready;
                self.compiled = Compiled::Pending;
                self.refresh(cx);
            }
            Err(error) => {
                tracing::error!("Failed to open render graph {:?}: {error}", self.file);
                self.load = Load::Failed(error);
                cx.notify();
            }
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.load == Load::Ready
    }

    pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load = Load::Loading;
        self.read_file(window, cx);
        cx.notify();
    }

    fn adopt_history(&self) {
        if let Some(service) = &self.undo_service {
            service.adopt(&DocumentId::for_path(&self.file), &self.history);
        }
    }

    pub fn set_undo_service(&mut self, service: UndoService) {
        self.undo_service = Some(service);
        self.adopt_history();
    }

    pub fn is_dirty(&self) -> bool {
        self.is_ready() && self.asset != self.saved
    }

    // ── Editing ─────────────────────────────────────────────────────────────

    /// Resolves the document again. Call after it changes.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.view = Rc::new(model::resolve(&self.asset, &self.registry));
        let view = self.view.clone();
        self.selected.retain(|id| view.pass_index(id).is_some());
        self.hover = None;
        self.relayout(cx);
    }

    /// Lays the table out again (the filter or a fold changed).
    pub(crate) fn relayout(&mut self, cx: &mut Context<Self>) {
        let view = self.view.clone();
        let timings = &self.timings;
        let cost = |p: usize| {
            timings
                .by_name
                .get(seam::timing_name(&view.passes[p].kind))
                .copied()
        };
        self.layout = Rc::new(TableLayout::build(
            &self.asset,
            &view,
            self.filter,
            &self.folded,
            cost,
        ));
        cx.notify();
    }

    /// Applies `change` to the document as one undo step, writing the bindings
    /// it leaves to default.
    pub(crate) fn edit<R>(
        &mut self,
        label: &'static str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut GraphAsset) -> R,
    ) -> Option<R> {
        if !self.is_ready() {
            return None;
        }
        // Wiring the file left to default is written first, so this edit
        // cannot rewire it.
        let mut asset = self.asset.clone();
        model::materialize(&mut asset, &self.registry);
        let unchanged = sharing::to_model(&asset);
        let result = change(&mut asset);
        model::materialize(&mut asset, &self.registry);
        let after = sharing::to_model(&asset);
        if unchanged == after {
            return Some(result);
        }
        self.take_asset(label, asset, cx);
        Some(result)
    }

    /// Holds `asset` instead, as one undo step when it says anything else.
    fn take_asset(&mut self, label: &'static str, asset: GraphAsset, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.asset, asset);
        if before != self.asset {
            let mut history = plugin_editor_api::undo::lock(&self.history);
            history.push(Command {
                label,
                before,
                after: self.asset.clone(),
            });
            history.seal();
        }
        self.compiled = Compiled::Pending;
        self.status = None;
        self.refresh(cx);
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    pub(crate) fn redo(&mut self, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn step(&mut self, undo: bool, cx: &mut Context<Self>) {
        let history = self.history.clone();
        let asset = &mut self.asset;
        let apply = |command: &mut Command| {
            command.step(asset, undo);
            true
        };
        let mut history = plugin_editor_api::undo::lock(&history);
        let done = if undo {
            history.undo(apply)
        } else {
            history.redo(apply)
        };
        drop(history);
        if done.is_some() {
            self.compiled = Compiled::Pending;
            self.refresh(cx);
        }
    }

    pub(crate) fn can_undo(&self) -> bool {
        plugin_editor_api::undo::lock(&self.history).can_undo()
    }

    pub(crate) fn can_redo(&self) -> bool {
        plugin_editor_api::undo::lock(&self.history).can_redo()
    }

    pub(crate) fn read_only(&self) -> bool {
        self.read_only.is_some()
    }

    // ── Actions ─────────────────────────────────────────────────────────────

    pub(crate) fn add_pass(&mut self, kind: &str, place: Place, cx: &mut Context<Self>) {
        let kind = kind.to_string();
        if let Some(id) = self.edit("RenderGraph.Edit.AddPass", cx, |asset| {
            model::add_pass(asset, &kind, &place)
        }) {
            self.select(id, cx);
        }
        self.overlay = None;
    }

    pub(crate) fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected.clone();
        if !selected.is_empty() {
            self.edit("RenderGraph.Edit.Remove", cx, |asset| {
                model::remove_passes(asset, &selected)
            });
        }
    }

    pub(crate) fn add_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = t!("RenderGraph.Group.New").to_string();
        if let Some(id) = self.edit("RenderGraph.Edit.AddGroup", cx, |asset| {
            model::add_group(asset, &name)
        }) {
            self.begin_editing(Editing::Group(id), &name, window, cx);
        }
    }

    pub(crate) fn group_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected: Vec<String> = self
            .view
            .passes
            .iter()
            .filter(|p| self.selected.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if selected.is_empty() {
            return;
        }
        // Gathering scattered passes must not break a read.
        let name = t!("RenderGraph.Group.New").to_string();
        let mut trial = self.asset.clone();
        model::group_passes(&mut trial, &selected, &name);
        if !model::order_is_legal(&self.view, &model::sequence(&trial)) {
            self.say(true, t!("RenderGraph.Status.GroupBreaks").to_string(), cx);
            return;
        }
        if let Some(id) = self.edit("RenderGraph.Edit.AddGroup", cx, |asset| {
            model::group_passes(asset, &selected, &name)
        }) {
            self.begin_editing(Editing::Group(id), &name, window, cx);
        }
    }

    pub(crate) fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pass = self
            .selected
            .first()
            .cloned()
            .or_else(|| self.view.passes.first().map(|p| p.id.clone()));
        let Some(pass) = pass else {
            return;
        };
        if let Some(note) = model::note_of(&self.asset, &pass) {
            let (id, text) = (note.id.clone(), note.text.clone());
            self.begin_editing(Editing::Note(id), &text, window, cx);
            return;
        }
        if let Some(id) = self.edit("RenderGraph.Edit.AddNote", cx, |asset| {
            model::add_note(asset, &pass, "")
        }) {
            self.begin_editing(Editing::Note(id), "", window, cx);
        }
    }

    pub(crate) fn toggle_enabled(&mut self, pass: &str, cx: &mut Context<Self>) {
        let Some(index) = self.view.pass_index(pass) else {
            return;
        };
        let on = self.view.passes[index]
            .params
            .get("enabled")
            .and_then(Value::as_bool)
            != Some(false);
        let pass = pass.to_string();
        self.edit("RenderGraph.Edit.Toggle", cx, |asset| {
            model::set_param(asset, &pass, "enabled", on.then_some(Value::from(false)));
        });
    }

    /// Wires `port` of `pass` to column `column` (`None` disconnects it).
    pub(crate) fn wire(
        &mut self,
        pass: &str,
        port: &'static str,
        column: Option<(String, String)>,
        previous: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.view.pass_index(pass) else {
            return;
        };
        let Some(decl) = self.view.passes[index]
            .ports
            .iter()
            .find(|p| p.label == port)
        else {
            return;
        };
        let input = decl.direction == helio_core::graph::ports::Direction::Input;
        let pass = pass.to_string();
        self.edit("RenderGraph.Edit.Wire", cx, |asset| {
            model::set_record(
                asset,
                &pass,
                port,
                input,
                column.as_ref().map(|(n, t)| (n.as_str(), t.as_str())),
                previous,
            );
            model::prune_columns(asset);
        });
    }

    /// The click on a cell: disconnects a read, or connects the port that
    /// fits best. Writing only selects the column in the preview.
    pub(crate) fn click_cell(&mut self, pass: usize, column: usize, cx: &mut Context<Self>) {
        let view = self.view.clone();
        let (Some(row), Some(col)) = (view.passes.get(pass), view.columns.get(column)) else {
            return;
        };
        let marks = view.marks(pass);
        let reading = marks.get(&column).is_some_and(|m| m.reads());
        let inputs = row
            .ports
            .iter()
            .zip(&row.bound)
            .filter(|(p, _)| p.direction != helio_core::graph::ports::Direction::Output);
        if reading {
            let bound = inputs
                .filter(|(_, b)| b.is_some_and(|b| b.column == column))
                .map(|(p, _)| p.label)
                .next();
            if let Some(port) = bound {
                self.wire(&row.id, port, None, false, cx);
            }
            return;
        }
        if marks.contains_key(&column) {
            return;
        }
        // Prefer an unconnected port of the column's name.
        let best = inputs
            .filter(|(p, _)| p.ty.accepts(&col.ty).is_ok())
            .min_by_key(|(p, b)| (b.is_some(), p.column != col.name))
            .map(|(p, _)| p.label);
        match best {
            Some(port) => {
                let previous =
                    !view.writes_before(column, pass) && !view.writers[column].is_empty();
                let column = (col.name.clone(), col.ty.to_string());
                self.wire(&row.id, port, Some(column), previous, cx);
            }
            None => self.say(true, t!("RenderGraph.Status.CannotConnect").to_string(), cx),
        }
    }

    pub(crate) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = vec![id];
        cx.notify();
    }

    /// Ctrl adds or removes, shift takes the range from the last selected.
    pub(crate) fn select_with(&mut self, id: &str, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers.secondary() {
            match self.selected.iter().position(|s| s == id) {
                Some(at) => {
                    self.selected.remove(at);
                }
                None => self.selected.push(id.to_string()),
            }
        } else if modifiers.shift {
            let from = self
                .selected
                .last()
                .and_then(|last| self.view.pass_index(last));
            let to = self.view.pass_index(id);
            if let (Some(from), Some(to)) = (from, to) {
                self.selected = (from.min(to)..=from.max(to))
                    .map(|p| self.view.passes[p].id.clone())
                    .collect();
            }
        } else {
            self.selected = vec![id.to_string()];
        }
        cx.notify();
    }

    /// Selects a pass and scrolls to it, opening its group.
    pub(crate) fn reveal(&mut self, pass: usize, cx: &mut Context<Self>) {
        let Some(row) = self.view.passes.get(pass) else {
            return;
        };
        let id = row.id.clone();
        let group = row.group.map(|g| self.view.groups[g].id.clone());
        if group.is_some_and(|g| self.folded.remove(&g)) || self.filter != Filter::All {
            self.filter = Filter::All;
            self.relayout(cx);
        }
        if let Some(&at) = self.layout.pass_rows.get(&pass) {
            self.scroll.show_row(&self.layout.rows[at]);
        }
        self.select(id, cx);
    }

    pub(crate) fn reveal_column(&mut self, column: usize, cx: &mut Context<Self>) {
        self.scroll.show_column(column);
        cx.notify();
    }

    pub(crate) fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(group) {
            self.folded.insert(group.to_string());
        }
        self.relayout(cx);
    }

    pub(crate) fn toggle_all_groups(&mut self, cx: &mut Context<Self>) {
        if self.folded.is_empty() {
            self.folded = self.view.groups.iter().map(|g| g.id.clone()).collect();
        } else {
            self.folded.clear();
        }
        self.relayout(cx);
    }

    pub(crate) fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.scroll.to_top();
        self.relayout(cx);
    }

    // ── Inline text ─────────────────────────────────────────────────────────

    pub(crate) fn begin_editing(
        &mut self,
        editing: Editing,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.to_string();
        self.editing = Some(editing);
        self.field.update(cx, |field, cx| {
            field.set_value_silent(text, window, cx);
            field.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn commit_editing(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        let text = self.field.read(cx).value().to_string();
        match editing {
            Editing::Group(group) => {
                if !text.trim().is_empty() {
                    self.edit("RenderGraph.Edit.RenameGroup", cx, |asset| {
                        model::rename_group(asset, &group, text.trim())
                    });
                }
            }
            Editing::Note(note) => {
                let text = (!text.trim().is_empty()).then(|| text.clone());
                self.edit("RenderGraph.Edit.Note", cx, |asset| {
                    model::set_note(asset, &note, text.as_deref())
                });
            }
            Editing::Param { pass, key } => {
                let value = self.parse_param(&pass, &key, &text);
                match value {
                    Some(value) => {
                        self.edit("RenderGraph.Edit.Param", cx, |asset| {
                            model::set_param(asset, &pass, &key, Some(value))
                        });
                    }
                    None => self.say(true, t!("RenderGraph.Status.BadValue").to_string(), cx),
                }
            }
            Editing::Column { pass, port } => {
                let ty = self.view.pass_index(&pass).and_then(|i| {
                    let row = &self.view.passes[i];
                    row.ports.iter().find(|p| p.label == port).map(|p| p.ty.ty)
                });
                if let Some(ty) = ty {
                    if !text.trim().is_empty() {
                        let column = (text.trim().to_string(), ty.to_string());
                        self.wire(&pass, port, Some(column), false, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn parse_param(&self, pass: &str, key: &str, text: &str) -> Option<Value> {
        use helio_graph_asset::ParamType;
        let index = self.view.pass_index(pass)?;
        let descriptor = self.view.passes[index].descriptor.as_ref()?;
        let param = descriptor.params.iter().find(|p| p.key == key)?;
        match &param.ty {
            ParamType::Text => Some(Value::from(text)),
            ParamType::Int { min, max } => {
                let v: i64 = text.trim().parse().ok()?;
                Some(Value::from(v.clamp(*min, *max)))
            }
            ParamType::Float { min, max } => {
                let v: f64 = text.trim().parse().ok().filter(|v: &f64| v.is_finite())?;
                Some(Value::from(v.clamp(*min, *max)))
            }
            ParamType::Bool => text.trim().parse::<bool>().ok().map(Value::from),
            ParamType::Choice(options) => {
                options.iter().any(|o| o == text).then(|| Value::from(text))
            }
        }
    }

    // ── Saving and compiling ────────────────────────────────────────────────

    pub(crate) fn say(&mut self, is_error: bool, text: String, cx: &mut Context<Self>) {
        self.status = Some(Status { is_error, text });
        cx.notify();
    }

    /// Checks the graph and, when it is sound, runs it in the preview.
    pub(crate) fn compile(&mut self, cx: &mut Context<Self>) {
        let errors: Vec<&str> = self
            .view
            .problems
            .iter()
            .filter(|p| p.error)
            .map(|p| p.text.as_str())
            .collect();
        if !errors.is_empty() {
            let text = errors.join("; ");
            self.compiled = Compiled::Failed;
            self.say(true, text, cx);
            return;
        }
        let left_out = self.view.passes.iter().filter(|p| !p.state.runs()).count();
        self.compiled = Compiled::Ok { left_out };
        self.apply_to_preview(cx);
        cx.notify();
    }

    fn apply_to_preview(&mut self, cx: &mut Context<Self>) {
        let (asset, registry) = (self.asset.clone(), self.registry.clone());
        if let Some(preview) = &self.preview {
            preview.update(cx, |preview, cx| preview.apply_asset(asset, &registry, cx));
        }
    }

    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if !self.is_ready() {
            return;
        }
        if self.read_only() {
            self.save_copy(cx);
            return;
        }
        let written = document::write(&self.file, &self.asset);
        self.save_error = written.as_ref().err().cloned();
        match written {
            Ok(()) => {
                self.mark_saved();
                self.say(false, t!("RenderGraph.Status.Saved").to_string(), cx);
                self.compile(cx);
            }
            Err(error) => {
                tracing::error!("Render graph save failed: {error}");
                self.say(true, error, cx);
            }
        }
    }

    fn mark_saved(&mut self) {
        self.saved = self.asset.clone();
        plugin_editor_api::undo::lock(&self.history).mark_saved();
    }

    /// Writes the graph into the project and goes on editing that file.
    pub(crate) fn save_copy(&mut self, cx: &mut Context<Self>) {
        if !self.is_ready() {
            return;
        }
        let mut asset = self.asset.clone();
        match document::save_copy_to_project(&self.file, &mut asset) {
            Ok(path) => {
                let shown = engine_state::get_project_path()
                    .and_then(|root| {
                        path.strip_prefix(root)
                            .ok()
                            .map(|p| p.display().to_string())
                    })
                    .unwrap_or_else(|| path.display().to_string());
                self.file = path;
                self.read_only = None;
                self.asset = asset;
                self.mark_saved();
                self.adopt_history();
                self.say(
                    false,
                    t!("RenderGraph.Status.SavedCopy", path = shown).to_string(),
                    cx,
                );
            }
            Err(error) => {
                tracing::error!("Render graph copy failed: {error}");
                self.say(true, error, cx);
            }
        }
    }

    /// Takes back every change made to a read-only graph.
    pub(crate) fn discard_changes(&mut self, cx: &mut Context<Self>) {
        self.asset = self.saved.clone();
        self.history = Arc::new(Mutex::new(History::with_capacity(UNDO_LIMIT)));
        self.adopt_history();
        self.compiled = Compiled::Pending;
        self.refresh(cx);
    }

    /// Reads the preview's GPU times, at most twice a second.
    fn poll_timings(&mut self, cx: &mut Context<Self>) {
        if self.polled.elapsed() < TIMING_INTERVAL {
            return;
        }
        self.polled = Instant::now();
        let measured = self
            .preview
            .as_ref()
            .and_then(|preview| preview.read(cx).gpu_timings());
        let Some((total, passes)) = measured else {
            return;
        };
        let mut by_name: HashMap<&'static str, f32> = HashMap::new();
        for (name, ms) in passes {
            *by_name.entry(name).or_default() += ms;
        }
        self.timings = Timings {
            total: Some(total),
            by_name,
        };
        if self.filter == Filter::Costliest {
            self.relayout(cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn pass_ms(&self, pass: usize) -> Option<f32> {
        self.timings
            .by_name
            .get(seam::timing_name(&self.view.passes[pass].kind))
            .copied()
    }

    // ── Keys ────────────────────────────────────────────────────────────────

    pub(crate) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.menu = None;
            self.overlay = None;
            self.editing = None;
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        if event.keystroke.modifiers.secondary() && key == "s" {
            self.save(cx);
            cx.stop_propagation();
            return;
        }
        // The rest belong to the table: a text field has its own keys.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        match key {
            "/" => {
                let search = self.search.clone();
                search.update(cx, |input, cx| input.focus_handle(cx).focus(window, cx));
                cx.stop_propagation();
            }
            "delete" | "backspace" => self.remove_selected(cx),
            "up" | "down" => {
                let count = self.view.passes.len();
                let at = self.selected.last().and_then(|id| self.view.pass_index(id));
                let next = match (at, key) {
                    (Some(at), "up") => at.saturating_sub(1),
                    (Some(at), _) => (at + 1).min(count.saturating_sub(1)),
                    (None, _) => 0,
                };
                if next < count {
                    self.reveal(next, cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};
    use helio_presets::graphs::base_registry;
    use plugin_editor_api::AssetEditor;

    use core::prelude::v1::test;

    use super::*;

    #[gpui::test]
    fn an_open_graph_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
        cx.update(ui::init);
        let folder = std::env::temp_dir().join(format!("render_graph_open_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("frame.rendergraph");
        let before = document::new_graph_asset();
        document::write(&path, &before).unwrap();

        // In no window, and given what reading the file gives it: that would
        // also start the preview, which needs a GPU. So nothing here lets the
        // read finish.
        let opened = path.clone();
        let cx = cx.add_empty_window();
        let editor =
            cx.update(|window, cx| cx.new(|cx| RenderGraphEditor::open(opened, window, cx)));
        editor.update(cx, |editor, cx| {
            editor.registry = Arc::new(base_registry());
            editor.asset = before.clone();
            editor.saved = before.clone();
            editor.load = Load::Ready;
            editor.refresh(cx);
        });

        let tools = AssetEditor::of::<RenderGraphEditor>();
        let look = |cx: &mut VisualTestContext| match cx.update(|_, cx| (tools.look)(&path, cx)) {
            Some(OpenAssetState::Ready { text, saved, .. }) => (text, saved),
            other => panic!("{other:?}"),
        };
        let first = document::to_text(&before);
        assert_eq!(look(cx), (first.clone(), true));

        // Another pass, and what only the file shows: the order of the nodes.
        let kinds = base_registry().list();
        let kind = kinds
            .iter()
            .find(|kind| kind.kind.starts_with("helio.pass."));
        let mut after = before.clone();
        model::add_pass(&mut after, &kind.unwrap().kind, &Place::End);
        after.nodes.reverse();
        let after = document::parse(&document::to_text(&after), &base_registry());
        let next = document::to_text(&after.unwrap().asset);
        cx.update(|_, cx| (tools.replace)(&path, &next, cx))
            .unwrap();
        assert_eq!(look(cx), (next.clone(), true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);

        editor.update(cx, |editor, cx| editor.undo(cx));
        assert_eq!(look(cx), (first, false));
        assert!(
            !editor.read_with(cx, |editor, _| editor.can_undo()),
            "one step"
        );
        editor.update(cx, |editor, cx| editor.redo(cx));
        assert_eq!(look(cx), (next, true));
        // Gone before the test's end lets the read finish.
        drop(editor);
        cx.update(|_, _| {});
        std::fs::remove_dir_all(&folder).ok();
    }
}
