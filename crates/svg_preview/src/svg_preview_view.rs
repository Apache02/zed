use std::any::TypeId;
use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use file_icons::FileIcons;
use gpui::{
    AnyEntity, App, Context, Entity, EventEmitter, FocusHandle, Focusable, ImageSource,
    IntoElement, ParentElement, Pixels, Render, RenderImage, SMOOTH_SVG_SCALE_FACTOR, Size, Styled,
    Subscription, Task, WeakEntity, Window, div, px, size,
};
use image_viewer::ImageViewport;
use language::{Buffer, BufferEvent};
use multi_buffer::MultiBuffer;
use project::ProjectPath;
use ui::prelude::*;
use workspace::item::Item;
use workspace::notifications::NotifyResultExt;
use workspace::{Pane, Workspace};

use crate::{OpenFollowingPreview, OpenPreview, OpenPreviewToTheSide};

/// Renders the current contents of an SVG buffer, including unsaved edits.
pub struct SvgImage {
    buffer: Option<Entity<Buffer>>,
    current_svg: Option<Result<Arc<RenderImage>, SharedString>>,
    /// The scale `current_svg` was rendered at.
    render_scale: f32,
    /// The image size at 100% zoom.
    image_size: Option<Size<Pixels>>,
    viewport: Entity<ImageViewport>,
    hidden: bool,
    /// The buffer changed while the image was hidden.
    stale: bool,
    _refresh: Task<()>,
    _buffer_subscription: Option<Subscription>,
    _viewport_subscription: Subscription,
}

/// Rendering takes the whole image, so typing and zooming wait for a pause instead of
/// rendering every key or wheel step.
const RENDER_DEBOUNCE: Duration = Duration::from_millis(200);

/// The longest side of the rendered bitmap, in device pixels, so that deep zoom into a
/// large image doesn't ask for a texture the GPU can't hold. Past it the bitmap is stretched.
const MAX_RENDER_SIZE: f32 = 8192.0;

impl SvgImage {
    pub fn new(
        buffer: Option<Entity<Buffer>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let viewport = cx.new(ImageViewport::new);
        let viewport_subscription = cx.observe_in(&viewport, window, |this, _, window, cx| {
            if this.needs_rerender(window, cx) {
                this.render_image(true, window, cx);
            }
        });
        let mut this = Self {
            buffer: None,
            current_svg: None,
            render_scale: 1.0,
            image_size: None,
            viewport,
            hidden: false,
            stale: false,
            _refresh: Task::ready(()),
            _buffer_subscription: None,
            _viewport_subscription: viewport_subscription,
        };
        this.set_buffer(buffer, window, cx);
        this
    }

    pub fn buffer(&self) -> Option<&Entity<Buffer>> {
        self.buffer.as_ref()
    }

    pub fn viewport(&self) -> &Entity<ImageViewport> {
        &self.viewport
    }

    /// The scale to render at for a sharp image at the current zoom, before [`capped_scale`].
    fn zoom_scale(&self, window_scale: f32, cx: &App) -> f32 {
        self.viewport.read(cx).zoom_level() * window_scale
    }

    fn needs_rerender(&self, window: &Window, cx: &App) -> bool {
        let Some(image_size) = self.image_size else {
            return false;
        };
        let target_scale = capped_scale(self.zoom_scale(window.scale_factor(), cx), image_size);
        matches!(self.current_svg, Some(Ok(_)))
            && (target_scale - self.render_scale).abs() > self.render_scale * 0.01
    }

    pub fn set_buffer(
        &mut self,
        buffer: Option<Entity<Buffer>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._buffer_subscription = buffer
            .as_ref()
            .map(|buffer| Self::create_buffer_subscription(buffer, window, cx));
        self.buffer = buffer;
        // Another file: open it the way an image opens, not at the last file's zoom.
        self.image_size = None;
        self.viewport.update(cx, |viewport, cx| {
            viewport.set_image_size(None, cx);
            viewport.fit_on_next_layout(cx);
        });
        if self.buffer.is_some() {
            self.render_image(false, window, cx);
        } else {
            self._refresh = Task::ready(());
            self.set_current(None, window, cx);
        }
    }

    #[cfg(test)]
    pub fn current(&self) -> Option<&Result<Arc<RenderImage>, SharedString>> {
        self.current_svg.as_ref()
    }

    fn create_buffer_subscription(
        buffer: &Entity<Buffer>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            buffer,
            window,
            move |this, _buffer, event: &BufferEvent, window, cx| match event {
                BufferEvent::Edited { .. } => this.render_image(true, window, cx),
                BufferEvent::Saved | BufferEvent::Reloaded => this.render_image(false, window, cx),
                _ => {}
            },
        )
    }

    pub fn set_hidden(&mut self, hidden: bool, window: &Window, cx: &mut Context<Self>) {
        self.hidden = hidden;
        if !hidden && mem::take(&mut self.stale) {
            self.render_image(false, window, cx);
        }
    }

    fn render_image(&mut self, debounce: bool, window: &Window, cx: &mut Context<Self>) {
        if self.buffer.is_none() {
            return;
        }
        if self.hidden {
            self.stale = true;
            self._refresh = Task::ready(());
            return;
        }
        let renderer = cx.svg_renderer();
        let window_scale = window.scale_factor();
        self._refresh = cx.spawn_in(window, async move |this, cx| {
            if debounce {
                cx.background_executor().timer(RENDER_DEBOUNCE).await;
            }
            let Ok(Some((content, zoom_scale))) = this.read_with(cx, |image, cx| {
                let content = image.buffer.as_ref()?.read(cx).snapshot();
                Some((content, image.zoom_scale(window_scale, cx)))
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let bytes = content.text();
                    let bytes = bytes.as_bytes();
                    let image_size = svg_size(bytes)?;
                    let scale = capped_scale(zoom_scale, image_size);
                    Ok::<_, usvg::Error>(RenderedSvg {
                        image: renderer.render_single_frame(bytes, scale)?,
                        image_size,
                        scale,
                    })
                })
                .await;

            this.update_in(cx, |image, window, cx| {
                let current = result.map_err(|e| e.to_string().into());
                image.set_current(Some(current), window, cx);
            })
            .ok();
        });
    }

    fn set_current(
        &mut self,
        rendered: Option<Result<RenderedSvg, SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = rendered.map(|rendered| {
            rendered.map(|rendered| {
                self.render_scale = rendered.scale;
                self.image_size = Some(rendered.image_size);
                self.viewport.update(cx, |viewport, cx| {
                    viewport.set_image_size(Some(rendered.image_size), cx);
                });
                rendered.image
            })
        });
        if let Some(Ok(image)) = mem::replace(&mut self.current_svg, current) {
            window.drop_image(image).ok();
        }
        cx.notify();
    }
}

struct RenderedSvg {
    image: Arc<RenderImage>,
    /// The image size at 100% zoom.
    image_size: Size<Pixels>,
    scale: f32,
}

/// The size the SVG gives itself. Not taken from the rendered bitmap, whose size is rounded to
/// whole pixels, so that the image doesn't shift when it's rendered again at another zoom.
fn svg_size(bytes: &[u8]) -> Result<Size<Pixels>, usvg::Error> {
    let tree = usvg::Tree::from_data(
        bytes,
        &usvg::Options::default(),
        &usvg::Resolvers::default(),
    )?;
    Ok(size(px(tree.size().width()), px(tree.size().height())))
}

fn capped_scale(scale: f32, image_size: Size<Pixels>) -> f32 {
    // The renderer draws at a multiple of the scale it's given, to smooth edges.
    let longest_side = f32::from(image_size.width.max(image_size.height)) * SMOOTH_SVG_SCALE_FACTOR;
    if longest_side > 0.0 {
        scale.min(MAX_RENDER_SIZE / longest_side)
    } else {
        scale
    }
}

impl EventEmitter<file_preview::PreviewRequest> for SvgImage {}

impl Render for SvgImage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = match self.current_svg.clone() {
            Some(Ok(image)) => {
                return ImageViewport::render(
                    &self.viewport,
                    move |_, _| ImageSource::Render(image),
                    window,
                    cx,
                )
                .into_any_element();
            }
            Some(Err(error)) => error,
            None => "No SVG file selected".into(),
        };
        // Tracks the viewport's focus handle so the tab can still be focused without an image.
        v_flex()
            .track_focus(self.viewport.read(cx).focus_handle())
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .justify_center()
            .items_center()
            .child(div().p_4().child(message))
            .into_any_element()
    }
}

pub struct SvgPreviewView {
    image: Entity<SvgImage>,
    _workspace_subscription: Option<Subscription>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgPreviewMode {
    /// The preview will always show the contents of the provided editor.
    Default,
    /// The preview will "follow" the last active editor of an SVG file.
    Follow,
}

impl SvgPreviewView {
    pub fn new(
        mode: SvgPreviewMode,
        active_buffer: Entity<MultiBuffer>,
        workspace_handle: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let workspace_subscription = if mode == SvgPreviewMode::Follow
                && let Some(workspace) = workspace_handle.upgrade()
            {
                Some(Self::subscribe_to_workspace(workspace, window, cx))
            } else {
                None
            };

            let buffer = active_buffer.read_with(cx, |buffer, _cx| buffer.as_singleton());
            let image = cx.new(|cx| SvgImage::new(buffer, window, cx));

            Self {
                image,
                _workspace_subscription: workspace_subscription,
            }
        })
    }

    fn buffer<'a>(&self, cx: &'a App) -> Option<&'a Entity<Buffer>> {
        self.image.read(cx).buffer()
    }

    fn subscribe_to_workspace(
        workspace: Entity<Workspace>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            &workspace,
            window,
            move |this: &mut SvgPreviewView, workspace, event: &workspace::Event, window, cx| {
                if let workspace::Event::ActiveItemChanged = event {
                    let workspace = workspace.read(cx);
                    if let Some(active_item) = workspace.active_item(cx)
                        && let Some(buffer) = active_item.downcast::<MultiBuffer>()
                        && Self::is_svg_file(&buffer, cx)
                    {
                        let Some(buffer) = buffer.read(cx).as_singleton() else {
                            return;
                        };
                        if this.buffer(cx) != Some(&buffer) {
                            this.image
                                .update(cx, |image, cx| image.set_buffer(Some(buffer), window, cx));
                            cx.notify();
                        }
                    } else {
                        this.image
                            .update(cx, |image, cx| image.set_buffer(None, window, cx));
                        cx.notify();
                    }
                }
            },
        )
    }

    pub fn open_for_project_path(
        project_path: ProjectPath,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let open_buffer = workspace
            .project()
            .update(cx, |project, cx| project.open_buffer(project_path, cx));

        cx.spawn_in(window, async move |workspace, cx| {
            let Some(buffer) = open_buffer
                .await
                .notify_workspace_async_err(workspace.clone(), cx)
            else {
                return;
            };

            workspace
                .update_in(cx, |workspace, window, cx| {
                    let buffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
                    let pane = workspace.active_pane().clone();
                    Self::open_preview_in_pane(workspace, buffer, pane, window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn find_existing_preview_item_idx(
        pane: &Pane,
        buffer: &Entity<MultiBuffer>,
        cx: &App,
    ) -> Option<usize> {
        let buffer_id = buffer.read(cx).as_singleton()?.entity_id();
        pane.items_of_type::<SvgPreviewView>()
            .find(|view| {
                view.read(cx)
                    .buffer(cx)
                    .is_some_and(|buffer| buffer.entity_id() == buffer_id)
            })
            .and_then(|view| pane.index_for_item(&view))
    }

    pub fn resolve_active_item_as_svg_buffer(
        workspace: &Workspace,
        cx: &mut Context<Workspace>,
    ) -> Option<Entity<MultiBuffer>> {
        workspace
            .active_item(cx)?
            .act_as::<MultiBuffer>(cx)
            .filter(|buffer| Self::is_svg_file(&buffer, cx))
    }

    fn create_svg_view(
        mode: SvgPreviewMode,
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<SvgPreviewView> {
        let workspace_handle = workspace.weak_handle();
        SvgPreviewView::new(mode, buffer, workspace_handle, window, cx)
    }

    pub fn is_svg_path(path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    }

    pub fn is_svg_file(buffer: &Entity<MultiBuffer>, cx: &App) -> bool {
        buffer
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .is_some_and(|file| Self::is_svg_path(Path::new(file.file_name(cx))))
    }

    pub fn open_preview_in_pane(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        Self::activate_or_add_preview(workspace, buffer, pane, true, window, cx);
    }

    pub fn open_preview_to_the_side_of_pane(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        origin_pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let target_pane = workspace.adjacent_pane_of(&origin_pane, window, cx);
        Self::activate_or_add_preview(workspace, buffer, target_pane, false, window, cx);
    }

    fn activate_or_add_preview(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing_view_idx = Self::find_existing_preview_item_idx(pane.read(cx), &buffer, cx);
        if let Some(existing_view_idx) = existing_view_idx {
            pane.update(cx, |pane, cx| {
                pane.activate_item(existing_view_idx, focus, focus, window, cx);
            });
        } else {
            let view =
                Self::create_svg_view(SvgPreviewMode::Default, workspace, buffer, window, cx);
            pane.update(cx, |pane, cx| {
                pane.add_item(Box::new(view), focus, focus, None, window, cx)
            });
        }
        cx.notify();
    }

    pub fn register(workspace: &mut Workspace, _window: &mut Window, _cx: &mut Context<Workspace>) {
        workspace.register_action(move |workspace, _: &OpenPreview, window, cx| {
            if let Some(item) = workspace.item_for_action(window, cx)
                && let Some(buffer) = item.act_as::<MultiBuffer>(cx)
                && Self::is_svg_file(&buffer, cx)
                && let Some(pane) = workspace.pane_for_item_id(item.item_id())
            {
                Self::open_preview_in_pane(workspace, buffer, pane, window, cx);
            }
        });

        workspace.register_action(move |workspace, _: &OpenPreviewToTheSide, window, cx| {
            if let Some(buffer) = Self::resolve_active_item_as_svg_buffer(workspace, cx) {
                let pane = workspace.active_pane().clone();
                Self::open_preview_to_the_side_of_pane(workspace, buffer, pane, window, cx);
            }
        });

        workspace.register_action(move |workspace, _: &OpenFollowingPreview, window, cx| {
            if let Some(editor) = Self::resolve_active_item_as_svg_buffer(workspace, cx)
                && Self::is_svg_file(&editor, cx)
            {
                let view =
                    Self::create_svg_view(SvgPreviewMode::Follow, workspace, editor, window, cx);
                workspace.active_pane().update(cx, |pane, cx| {
                    pane.add_item(Box::new(view), true, true, None, window, cx)
                });
                cx.notify();
            }
        });
    }
}

impl Render for SvgPreviewView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("SvgPreview")
            .key_context("SvgPreview")
            .size_full()
            .child(self.image.clone())
    }
}

impl Focusable for SvgPreviewView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.image
            .read(cx)
            .viewport()
            .read(cx)
            .focus_handle()
            .clone()
    }
}

impl EventEmitter<()> for SvgPreviewView {}

impl Item for SvgPreviewView {
    type Event = ();

    fn tab_icon(&self, _window: &Window, cx: &App) -> Option<Icon> {
        self.buffer(cx)
            .and_then(|buffer| buffer.read(cx).file())
            .and_then(|file| FileIcons::get_icon(file.path().as_std_path(), cx))
            .map(Icon::from_path)
            .or_else(|| Some(Icon::new(IconName::Image)))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        self.buffer(cx)
            .and_then(|svg_path| svg_path.read(cx).file())
            .map(|name| format!("Preview {}", name.file_name(cx)).into())
            .unwrap_or_else(|| "SVG Preview".into())
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("svg preview: open")
    }

    fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(workspace::item::ItemEvent)) {}

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<ImageViewport>() {
            Some(self.image.read(cx).viewport().clone().into())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fs::FakeFs;
    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use language::Buffer;
    use project::{Project, ProjectPath};
    use serde_json::json;
    use util::path;
    use util::rel_path::rel_path;

    use gpui::{px, size};
    use image_viewer::ZoomIn;

    use super::{MAX_RENDER_SIZE, RENDER_DEBOUNCE, SvgImage};

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#;
    const OTHER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#;
    const WIDE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="2"/>"#;

    fn bitmap_width(image: &Entity<SvgImage>, cx: &VisualTestContext) -> i32 {
        cx.read(|cx| match image.read(cx).current() {
            Some(Ok(render_image)) => render_image.size(0).width.0,
            other => panic!(
                "expected a rendered image, got {:?}",
                other.map(|r| r.is_ok())
            ),
        })
    }

    fn zoom_in(image: &Entity<SvgImage>, times: usize, cx: &mut VisualTestContext) {
        let viewport = cx.read(|cx| image.read(cx).viewport().clone());
        for _ in 0..times {
            viewport.update_in(cx, |viewport, window, cx| {
                viewport.zoom_in(&ZoomIn, window, cx)
            });
        }
    }

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(db::AppDatabase::test_new());
            workspace::AppState::test(cx);
        });
    }

    fn image_view(
        buffer: Entity<Buffer>,
        cx: &mut TestAppContext,
    ) -> (Entity<SvgImage>, &mut VisualTestContext) {
        let (image, cx) = cx.add_window_view(|window, cx| SvgImage::new(Some(buffer), window, cx));
        cx.run_until_parked();
        (image, cx)
    }

    fn rendered(image: &Entity<SvgImage>, cx: &VisualTestContext) -> Option<Result<(), ()>> {
        cx.read(|cx| {
            image
                .read(cx)
                .current()
                .map(|current| current.as_ref().map(|_| ()).map_err(|_| ()))
        })
    }

    #[gpui::test]
    async fn test_svg_image_renders_buffer(cx: &mut TestAppContext) {
        init_test(cx);
        let buffer = cx.new(|cx| Buffer::local(SVG, cx));
        let (image, cx) = image_view(buffer, cx);
        assert_eq!(rendered(&image, cx), Some(Ok(())));
    }

    #[gpui::test]
    async fn test_zooming_in_renders_svg_at_higher_scale(cx: &mut TestAppContext) {
        init_test(cx);
        let buffer = cx.new(|cx| Buffer::local(SVG, cx));
        let (image, cx) = image_view(buffer, cx);
        let width_before = bitmap_width(&image, cx);

        zoom_in(&image, 8, cx);
        cx.run_until_parked();
        assert_eq!(
            bitmap_width(&image, cx),
            width_before,
            "waits for a pause in zooming"
        );

        cx.executor().advance_clock(RENDER_DEBOUNCE);
        cx.run_until_parked();
        assert!(
            bitmap_width(&image, cx) > width_before * 2,
            "zooming in 8 steps of 10% should more than double the rendered bitmap"
        );
        assert_eq!(
            cx.read(|cx| image.read(cx).image_size),
            Some(size(px(4.), px(4.))),
            "the image size at 100% zoom doesn't depend on the render scale"
        );
    }

    #[gpui::test]
    async fn test_render_size_is_capped(cx: &mut TestAppContext) {
        init_test(cx);
        let buffer = cx.new(|cx| Buffer::local(WIDE_SVG, cx));
        let (image, cx) = image_view(buffer, cx);

        zoom_in(&image, 10, cx);
        cx.executor().advance_clock(RENDER_DEBOUNCE);
        cx.run_until_parked();
        assert!(bitmap_width(&image, cx) as f32 <= MAX_RENDER_SIZE);
    }

    #[gpui::test]
    async fn test_svg_image_updates_on_edit(cx: &mut TestAppContext) {
        init_test(cx);
        let buffer = cx.new(|cx| Buffer::local(SVG, cx));
        let (image, cx) = image_view(buffer.clone(), cx);

        buffer.update(cx, |buffer, cx| buffer.set_text("not svg", cx));
        cx.run_until_parked();
        assert_eq!(
            rendered(&image, cx),
            Some(Ok(())),
            "waits for a pause in typing"
        );
        cx.executor().advance_clock(RENDER_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(rendered(&image, cx), Some(Err(())));

        buffer.update(cx, |buffer, cx| buffer.set_text(SVG, cx));
        cx.executor().advance_clock(RENDER_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(rendered(&image, cx), Some(Ok(())));
    }

    #[gpui::test]
    async fn test_hidden_svg_image_renders_when_shown(cx: &mut TestAppContext) {
        init_test(cx);
        let buffer = cx.new(|cx| Buffer::local(SVG, cx));
        let (image, cx) = image_view(buffer.clone(), cx);

        image.update_in(cx, |image, window, cx| image.set_hidden(true, window, cx));
        buffer.update(cx, |buffer, cx| buffer.set_text("not svg", cx));
        cx.executor().advance_clock(RENDER_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(rendered(&image, cx), Some(Ok(())), "a hidden image waits");

        image.update_in(cx, |image, window, cx| image.set_hidden(false, window, cx));
        cx.run_until_parked();
        assert_eq!(rendered(&image, cx), Some(Err(())));
    }

    #[gpui::test]
    async fn test_svg_image_updates_on_reload(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/project"), json!({ "a.svg": SVG }))
            .await;
        let project = Project::test(fs.clone(), [path!("/project").as_ref()], cx).await;
        let worktree_id =
            cx.update(|cx| project.read(cx).worktrees(cx).next().unwrap().read(cx).id());
        let buffer = project
            .update(cx, |project, cx| {
                project.open_buffer(
                    ProjectPath {
                        worktree_id,
                        path: rel_path("a.svg").into(),
                    },
                    cx,
                )
            })
            .await
            .unwrap();
        let (image, cx) = image_view(buffer, cx);
        let before = cx.read(|cx| match image.read(cx).current() {
            Some(Ok(image)) => Arc::clone(image),
            other => panic!(
                "expected a rendered image, got {:?}",
                other.map(|r| r.is_ok())
            ),
        });

        fs.insert_file(path!("/project/a.svg"), OTHER_SVG.as_bytes().to_vec())
            .await;
        cx.run_until_parked();

        cx.read(|cx| match image.read(cx).current() {
            Some(Ok(after)) => assert!(!Arc::ptr_eq(&before, after)),
            other => panic!(
                "expected a rendered image, got {:?}",
                other.map(|r| r.is_ok())
            ),
        });
    }
}
