//! A live preview of the render graph being edited: a full Helio renderer, in a
//! panel of the editor's right dock, drawing a small built-in test scene
//! through the graph's pipeline.
//!
//! It is an engine render runtime (`engine_backend::services::render_runtimes`)
//! drawing into the panel's surface on the editor's wgpu device, so nothing is
//! duplicated on the GPU and no thread is the preview's own; it draws while the
//! panel is shown and is listed in the Tasks window's Renderers view. The scene is private to the preview (its own SceneDB),
//! so it works with no level open and never touches one. The graph is applied
//! when the author presses Compile or saves, not on every edit: a rebuild
//! compiles shaders, and a half-wired graph never reaches the GPU.
//!
//! The preview owns its test scene, camera controls, and status UI. The surface
//! output and frame pump are shared with the level editor through
//! `ui_helio_viewport`.

use rust_i18n::t;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex};

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::scene::{new_scene, PreparedLevelFile, RuntimeLevel};
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::services::render_runtimes::{
    self, RuntimeDescription, RuntimeHandle, UpdateMode,
};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use gpui::*;
use ui::dock::{Panel, PanelEvent};
use ui::ActiveTheme as _;
use ui_common::in_task::InTask as _;

/// The preview scene, in the level file format: a ground plane, three shapes,
/// a sun and a point light.
const TEST_SCENE: &str = r#"{
  "version": "2.1",
  "objects": [
    { "id": "ground", "name": "Ground", "object_type": { "Mesh": "Plane" },
      "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [14.0, 1.0, 14.0] },
      "parent": null, "visible": true, "locked": false, "props": {} },
    { "id": "sphere", "name": "Sphere", "object_type": { "Mesh": "Sphere" },
      "transform": { "position": [-1.6, 0.5, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
      "parent": null, "visible": true, "locked": false, "props": {} },
    { "id": "cube", "name": "Cube", "object_type": { "Mesh": "Cube" },
      "transform": { "position": [1.6, 0.5, 0.0], "rotation": [0.0, 30.0, 0.0], "scale": [1.0, 1.0, 1.0] },
      "parent": null, "visible": true, "locked": false, "props": {} },
    { "id": "cylinder", "name": "Cylinder", "object_type": { "Mesh": "Cylinder" },
      "transform": { "position": [0.0, 0.5, -1.8], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
      "parent": null, "visible": true, "locked": false, "props": {} },
    { "id": "sun", "name": "Sun", "object_type": { "Light": "Directional" },
      "transform": { "position": [0.0, 6.0, 0.0], "rotation": [-50.0, 30.0, 0.0], "scale": [1.0, 1.0, 1.0] },
      "parent": null, "visible": true, "locked": false,
      "props": { "color_r": 1.0, "color_g": 0.96, "color_b": 0.9, "intensity": 3.0, "range": 50.0 } },
    { "id": "lamp", "name": "Lamp", "object_type": { "Light": "Point" },
      "transform": { "position": [0.0, 2.6, 2.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
      "parent": null, "visible": true, "locked": false,
      "props": { "color_r": 1.0, "color_g": 0.7, "color_b": 0.4, "intensity": 40.0, "range": 12.0 } }
  ],
  "components": {},
  "metadata": {},
  "editor": {}
}"#;

const FOCUS: [f64; 3] = [0.0, 0.8, 0.0];

/// The preview panel.
pub struct PipelinePreview {
    engine: Arc<Mutex<GpuRenderer>>,
    /// The engine runtime drawing `engine` into `surface`.
    runtime: RuntimeHandle,
    /// Keeps the runtime told where its window stands (focus, minimize).
    window_presence: Option<gpui::Subscription>,
    surface: Option<WgpuSurfaceHandle>,
    frames: Arc<AtomicU64>,
    display_refresh_millihertz: Arc<AtomicU32>,
    frame_pump: ui_helio_viewport::PublishedFramePump,
    yaw: f32,
    pitch: f32,
    distance: f32,
    drag_from: Option<Point<Pixels>>,
    /// The pipeline the renderer currently runs, so the next one replaces it.
    pipeline_id: Option<String>,
    /// What the last apply did: `true` is an error.
    status: Option<(bool, String)>,
    focus_handle: FocusHandle,
    _scene_load: Option<Task<()>>,
}

impl PipelinePreview {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let scene = Arc::new(parking_lot::RwLock::new(new_scene()));
        let engine = Arc::new(Mutex::new(
            GpuRendererBuilder::new(1, 1)
                .scene_db(Arc::clone(&scene))
                .build(),
        ));
        let runtime = render_runtimes::global().create(
            RuntimeDescription {
                label: t!("RenderGraph.Preview.Label").to_string(),
                origin: pulsar_plugins::origin!(),
                scene_label: t!("RenderGraph.Preview.SceneLabel").to_string(),
                priority: 0,
                mode: UpdateMode::WhenVisible,
            },
            Arc::clone(&engine),
        );
        let mut preview = Self {
            engine,
            runtime,
            window_presence: None,
            surface: None,
            frames: Arc::new(AtomicU64::new(0)),
            display_refresh_millihertz: Arc::new(AtomicU32::new(0)),
            frame_pump: ui_helio_viewport::PublishedFramePump::new(),
            yaw: 0.0,
            pitch: -0.25,
            distance: 6.0,
            drag_from: None,
            pipeline_id: None,
            status: Some((false, loading_scene())),
            focus_handle: cx.focus_handle(),
            _scene_load: None,
        };
        // Writing, reading and migrating the level (and scanning the project's
        // classes) run in a task; only applying it happens here. The renderer
        // draws an empty scene until then.
        preview._scene_load = Some(cx.in_task(
            TaskDescription::new("Load render preview scene", "render", TaskDuration::Short),
            |ctx| {
                ctx.set_phase("Preparing the preview level");
                prepare_test_scene()
            },
            move |preview, prepared, cx| {
                let applied = prepared.and_then(|prepared| {
                    RuntimeLevel::apply_prepared(prepared, &mut scene.write().world)
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                });
                if preview
                    .status
                    .as_ref()
                    .is_some_and(|(_, s)| *s == loading_scene())
                {
                    preview.status = None;
                }
                if let Err(error) = applied {
                    tracing::warn!("Preview scene did not load: {error}");
                    preview.status = Some((
                        true,
                        t!("RenderGraph.Error.PreviewScene", error = error).to_string(),
                    ));
                }
                cx.notify();
            },
        ));
        preview.apply_camera();
        preview
    }

    /// Runs the graph through the preview renderer, if it is sound. `asset` is the
    /// buildable projection of the editor's document.
    pub fn apply_asset(
        &mut self,
        asset: helio_graph_asset::GraphAsset,
        registry: &helio_graph_asset::NodeRegistry,
        cx: &mut Context<Self>,
    ) {
        if let Some(blocked) = blocked(&asset, registry) {
            self.status = Some((true, blocked));
            cx.notify();
            return;
        }
        let id = pipelines::register_preview_pipeline(asset, self.pipeline_id.as_deref());
        if let Ok(engine) = self.engine.lock() {
            if let Some(mailbox) = engine.editor_mailbox() {
                mailbox.set_render_pipeline(Some(id.clone()));
            }
        }
        self.pipeline_id = Some(id);
        self.status = Some((false, t!("RenderGraph.Preview.Updated").to_string()));
        cx.notify();
    }

    /// The latest measured GPU milliseconds, in total and by pass name;
    /// `None` while the renderer is busy or has not measured.
    pub fn gpu_timings(&self) -> Option<(f32, Vec<(&'static str, f32)>)> {
        self.engine.try_lock().ok()?.gpu_timings()
    }

    /// Draws only while the preview is on screen.
    pub fn set_shown(&self, shown: bool) {
        self.runtime.set_visible(shown);
    }

    fn apply_camera(&self) {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        // The renderer's `direction(yaw, pitch)`.
        let forward = [f64::from(sy * cp), f64::from(sp), f64::from(-cy * cp)];
        let distance = f64::from(self.distance);
        let position = [
            FOCUS[0] - forward[0] * distance,
            FOCUS[1] - forward[1] * distance,
            FOCUS[2] - forward[2] * distance,
        ];
        if let Ok(mut engine) = self.engine.lock() {
            engine.set_editor_camera_state(EditorCameraState {
                position,
                yaw: self.yaw,
                pitch: self.pitch,
            });
        }
    }

    fn create_surface(&mut self, window: &mut Window, refresh_hz: Option<f64>) {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        match window.create_wgpu_surface_with_color_conversion(
            640,
            360,
            format,
            gpui::SurfaceColorConversion::LinearToSrgb,
        ) {
            // On a lost device the window rebuilds and renders this view again.
            Some(surface) if surface.is_device_lost() => {}
            Some(surface) => {
                if let Some(hz) = refresh_hz {
                    self.display_refresh_millihertz
                        .store((hz * 1000.0) as u32, std::sync::atomic::Ordering::Relaxed);
                }
                self.runtime
                    .set_output(Arc::new(ui_helio_viewport::SurfaceTarget::new(
                        surface.clone(),
                        self.frames.clone(),
                        self.display_refresh_millihertz.clone(),
                    )));
                self.surface = Some(surface);
            }
            None => tracing::warn!("Render graph preview: no surface"),
        }
    }

    /// Repaints when the runtime publishes a frame.
    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.frame_pump.start(self.frames.clone(), window, cx);
    }
}

/// Why a graph must not reach the preview renderer: a half-wired graph never
/// gets to the GPU. `None` when it is sound.
pub(crate) fn blocked(
    asset: &helio_graph_asset::GraphAsset,
    registry: &helio_graph_asset::NodeRegistry,
) -> Option<String> {
    let problems: Vec<String> = helio_graph_asset::validate(asset, registry)
        .diagnostics
        .iter()
        .filter(|d| d.severity == helio_graph_asset::Severity::Error)
        .map(ToString::to_string)
        .collect();
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// Status shown while the test scene is being prepared.
fn loading_scene() -> String {
    t!("RenderGraph.Preview.Loading").to_string()
}

/// Write the built-in level, read it as a project level and remove it.
/// Reads and writes files: call it from a task.
fn prepare_test_scene() -> Result<PreparedLevelFile, String> {
    let path = write_test_scene().map_err(|error| error.to_string())?;
    let prepared = RuntimeLevel::prepare_for_project(&path).map_err(|error| error.to_string());
    let _ = engine_fs::virtual_fs::delete_path(&path);
    prepared
}

fn write_test_scene() -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "pulsar_render_preview_{}.level.json",
        std::process::id()
    ));
    engine_fs::virtual_fs::write_file(&path, TEST_SCENE.as_bytes())
        .map_err(std::io::Error::other)?;
    Ok(path)
}

impl EventEmitter<PanelEvent> for PipelinePreview {}

impl Focusable for PipelinePreview {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for PipelinePreview {
    fn panel_name(&self) -> &'static str {
        "render-graph-preview"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        t!("RenderGraph.Preview.Title")
            .to_string()
            .into_any_element()
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, _cx: &mut App) {
        self.runtime.set_visible(active);
    }
}

impl Render for PipelinePreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.window_presence.is_none() {
            // The frame policy draws a background window's preview slowly and
            // a minimized one not at all.
            self.window_presence = Some(ui_helio_viewport::follow_window(
                self.runtime.clone(),
                window,
                cx,
            ));
        }
        if self.surface.is_none() {
            let refresh_hz = window
                .display(cx)
                .or_else(|| cx.primary_display())
                .and_then(|display| display.refresh_rate_millihertz())
                .filter(|millihertz| *millihertz > 0)
                .or_else(|| {
                    cx.displays()
                        .iter()
                        .filter_map(|display| display.refresh_rate_millihertz())
                        .max()
                        .filter(|millihertz| *millihertz > 0)
                })
                .map(|millihertz| millihertz as f64 / 1000.0);
            self.create_surface(window, refresh_hz);
        }
        if self.surface.is_some() {
            self.start_pump(window, cx);
        }

        let view = match self.surface.clone() {
            Some(surface) => wgpu_surface(surface)
                .absolute()
                .inset_0()
                .into_any_element(),
            None => div().into_any_element(),
        };
        let status = self.status.clone().map(|(is_error, text)| {
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .right_0()
                .px_2()
                .py_1()
                .text_xs()
                .bg(cx.theme().background.opacity(0.8))
                .text_color(if is_error {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(text)
        });

        div()
            .id("render-graph-preview")
            .relative()
            .size_full()
            .min_h(px(180.0))
            .overflow_hidden()
            .bg(cx.theme().background)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, _cx| {
                    this.drag_from = Some(event.position);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, _cx| {
                    this.drag_from = None;
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, _cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag_from = None;
                    return;
                }
                if let Some(from) = this.drag_from {
                    let dx = f32::from(event.position.x - from.x);
                    let dy = f32::from(event.position.y - from.y);
                    this.yaw += dx * 0.01;
                    this.pitch = (this.pitch - dy * 0.01).clamp(-1.4, 1.4);
                    this.drag_from = Some(event.position);
                    this.apply_camera();
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _window, _cx| {
                let dy = f32::from(event.delta.pixel_delta(px(16.0)).y);
                this.distance = (this.distance - dy * 0.02).clamp(1.5, 30.0);
                this.apply_camera();
            }))
            .child(view)
            .children(status)
    }
}
