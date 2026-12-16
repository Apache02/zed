mod image_info;
mod image_viewer_settings;
mod image_viewport;

use std::{any::TypeId, path::Path, sync::Arc};

use anyhow::Context as _;
use editor::{
    Editor, EditorEvent, EditorSettings, RevealInFileManager, actions::SelectAll,
    items::entry_git_aware_label_color,
};
use file_icons::FileIcons;
use gpui::{
    AnyElement, AnyEntity, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Font,
    ImageSource, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Render,
    RenderImage, Size, Styled, Subscription, Task, WeakEntity, Window, actions, div, px, size,
};
use language::File as _;
use persistence::ImageViewerDb;
use project::{
    ImageItem, Project, ProjectPath, git_store::GitStoreEvent, image_store::ImageItemEvent,
};
use settings::Settings;
use theme_settings::ThemeSettings;
use ui::{Tooltip, prelude::*};
use util::{ResultExt as _, paths::PathExt};
use workspace::{
    ItemId, ItemSettings, Pane, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, Workspace,
    WorkspaceId, delete_unloaded_items,
    invalid_item_view::InvalidItemView,
    item::{HighlightedText, Item, ItemHandle, ProjectItem, SerializableItem, TabContentParams},
};

pub use crate::image_info::*;
pub use crate::image_viewer_settings::*;
pub use crate::image_viewport::ImageViewport;
use crate::image_viewport::{MAX_ZOOM, MIN_ZOOM};

actions!(
    image_viewer,
    [
        /// Zoom in the image.
        ZoomIn,
        /// Zoom out the image.
        ZoomOut,
        /// Reset zoom to 100%.
        ResetZoom,
        /// Fit the image to view.
        FitToView,
        /// Zoom to actual size (100%).
        ZoomToActualSize
    ]
);

const ZOOM_EDITOR_MIN_DIGITS: usize = 3; // Reserve room for common values like 100%.
const ZOOM_EDITOR_MAX_DIGITS: usize = 4; // MAX_ZOOM is 2000%.
const ZOOM_EDITOR_APPROX_CHAR_WIDTH: f32 = 8.0; // Approximate width of one small UI digit.
const ZOOM_EDITOR_HORIZONTAL_PADDING: f32 = 12.0; // Extra room for cursor and editor edge padding.

pub struct ImageView {
    image_item: Entity<ImageItem>,
    project: Entity<Project>,
    viewport: Entity<ImageViewport>,
    pending_image: Option<Arc<gpui::Image>>,
    displayed_image: Option<DisplayedImage>,
}

#[derive(Clone)]
struct DisplayedImage {
    source_image: Arc<gpui::Image>,
    render_image: Arc<RenderImage>,
}

impl ImageView {
    pub fn viewport(&self) -> &Entity<ImageViewport> {
        &self.viewport
    }

    fn image_size(image_item: &Entity<ImageItem>, cx: &App) -> Option<Size<Pixels>> {
        image_item
            .read(cx)
            .image_metadata
            .map(|metadata| size(px(metadata.width as f32), px(metadata.height as f32)))
    }

    /// The image to draw: the decoded one once it's ready, the source image until then.
    fn image_source(&mut self, window: &mut Window, cx: &mut Context<Self>) -> ImageSource {
        let image = self.image_item.read(cx).image.clone();
        if let Some(displayed_image) = self
            .displayed_image
            .as_ref()
            .filter(|displayed| displayed.source_image.id() == image.id())
        {
            let render_image = displayed_image.render_image.clone();
            if let Some(pending_image) = self.pending_image.take() {
                pending_image.release_asset(cx);
            }
            return ImageSource::Render(render_image);
        }

        let render_image = image.clone().use_render_image(window, cx);
        self.update_displayed_image(&image, render_image, window, cx);
        match self.displayed_image.as_ref() {
            Some(displayed_image) if displayed_image.source_image.id() == image.id() => {
                ImageSource::Render(displayed_image.render_image.clone())
            }
            _ => ImageSource::Image(image),
        }
    }

    fn update_displayed_image(
        &mut self,
        image: &Arc<gpui::Image>,
        render_image: Option<Arc<RenderImage>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut stale_pending = None;
        if let Some(pending_image) = self.pending_image.take() {
            if pending_image.id() != image.id() {
                pending_image.release_asset(cx);
            } else if render_image.is_none() {
                self.pending_image = Some(pending_image);
            } else {
                stale_pending = Some(pending_image);
            }
        }

        let Some(render_image) = render_image else {
            if self.pending_image.is_none() {
                image.claim_asset(cx);
                self.pending_image = Some(image.clone());
            }
            return;
        };

        if self
            .displayed_image
            .as_ref()
            .is_some_and(|displayed_image| displayed_image.render_image.id == render_image.id)
        {
            if let Some(pending_image) = stale_pending {
                pending_image.release_asset(cx);
            }
            return;
        }

        image.claim_asset(cx);
        if let Some(pending_image) = stale_pending {
            pending_image.release_asset(cx);
        }

        if let Some(previous) = self.displayed_image.take() {
            window.drop_image(previous.render_image).log_err();
            previous.source_image.release_asset(cx);
        }

        self.displayed_image = Some(DisplayedImage {
            source_image: image.clone(),
            render_image,
        });
    }

    fn register_callbacks(
        image_item: &Entity<ImageItem>,
        project: &Entity<Project>,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe(image_item, Self::on_image_event).detach();
        let git_store = project.read(cx).git_store().clone();
        cx.subscribe(&git_store, |_, _, event, cx| {
            if matches!(event, GitStoreEvent::DiffBaseChanged(_)) {
                cx.emit(ImageViewEvent::TitleChanged);
            }
        })
        .detach();
        cx.on_release(|image_view, cx| {
            if let Some(displayed_image) = image_view.displayed_image.take() {
                displayed_image.source_image.release_asset(cx);
            }
            if let Some(pending_image) = image_view.pending_image.take() {
                pending_image.release_asset(cx);
            }
        })
        .detach();
    }

    pub fn new(
        image_item: Entity<ImageItem>,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Start loading the image to render in the background to prevent the view
        // from flickering in most cases.
        let pending_image = image_item.read(cx).image.clone();
        pending_image.claim_asset(cx);
        let _render_image = pending_image.clone().get_render_image(window, cx);

        Self::register_callbacks(&image_item, &project, cx);
        let viewport = Self::new_viewport(&image_item, cx);

        Self {
            image_item,
            project,
            viewport,
            pending_image: Some(pending_image),
            displayed_image: None,
        }
    }

    fn new_viewport(
        image_item: &Entity<ImageItem>,
        cx: &mut Context<Self>,
    ) -> Entity<ImageViewport> {
        let image_size = Self::image_size(image_item, cx);
        cx.new(|cx| {
            let mut viewport = ImageViewport::new(cx);
            viewport.set_image_size(image_size, cx);
            viewport
        })
    }

    fn on_image_event(
        &mut self,
        _: Entity<ImageItem>,
        event: &ImageItemEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ImageItemEvent::MetadataUpdated
            | ImageItemEvent::FileHandleChanged
            | ImageItemEvent::Reloaded => {
                let image_size = Self::image_size(&self.image_item, cx);
                self.viewport.update(cx, |viewport, cx| {
                    viewport.set_image_size(image_size, cx);
                });
                cx.emit(ImageViewEvent::TitleChanged);
                cx.notify();
            }
            ImageItemEvent::ReloadNeeded => {}
        }
    }

    fn reveal_in_file_manager(
        &mut self,
        _: &RevealInFileManager,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = self.image_item.read(cx).abs_path(cx) {
            self.project
                .update(cx, |project, cx| project.reveal_path(&path, cx));
        }
    }
}

pub enum ImageViewEvent {
    TitleChanged,
}

impl EventEmitter<ImageViewEvent> for ImageView {}

impl Item for ImageView {
    type Event = ImageViewEvent;

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(workspace::item::ItemEvent)) {
        match event {
            ImageViewEvent::TitleChanged => {
                f(workspace::item::ItemEvent::UpdateTab);
                f(workspace::item::ItemEvent::UpdateBreadcrumbs);
            }
        }
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem),
    ) {
        f(self.image_item.entity_id(), self.image_item.read(cx))
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        let abs_path = self.image_item.read(cx).abs_path(cx)?;
        let file_path = abs_path.compact().to_string_lossy().into_owned();
        Some(file_path.into())
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        let project_path = self.image_item.read(cx).project_path(cx);

        let label_color = if ItemSettings::get_global(cx).git_status {
            let git_status = self
                .project
                .read(cx)
                .git_store()
                .read(cx)
                .display_status_for_project_path(&project_path, cx)
                .map(|status| status.summary())
                .unwrap_or_default();

            self.project
                .read(cx)
                .entry_for_path(&project_path, cx)
                .map(|entry| {
                    entry_git_aware_label_color(git_status, entry.is_ignored, params.selected)
                })
                .unwrap_or_else(|| params.text_color())
        } else {
            params.text_color()
        };

        Label::new(self.tab_content_text(params.detail.unwrap_or_default(), cx))
            .single_line()
            .color(label_color)
            .when(params.preview, |this| this.italic())
            .into_any_element()
    }

    fn tab_content_text(&self, _: usize, cx: &App) -> SharedString {
        self.image_item
            .read(cx)
            .file
            .file_name(cx)
            .to_string()
            .into()
    }

    fn tab_icon(&self, _: &Window, cx: &App) -> Option<Icon> {
        let path = self.image_item.read(cx).abs_path(cx)?;
        ItemSettings::get_global(cx)
            .file_icons
            .then(|| FileIcons::get_icon(&path, cx))
            .flatten()
            .map(Icon::from_path)
    }

    fn breadcrumb_location(&self, cx: &App) -> ToolbarItemLocation {
        let show_breadcrumb = EditorSettings::get_global(cx).toolbar.breadcrumbs;
        if show_breadcrumb {
            ToolbarItemLocation::PrimaryLeft
        } else {
            ToolbarItemLocation::Hidden
        }
    }

    fn breadcrumbs(&self, cx: &App) -> Option<(Vec<HighlightedText>, Option<Font>)> {
        let text = breadcrumbs_text_for_image(self.project.read(cx), self.image_item.read(cx), cx);
        let font = ThemeSettings::get_global(cx).buffer_font.clone();

        Some((
            vec![HighlightedText {
                text: text.into(),
                highlights: vec![],
            }],
            Some(font),
        ))
    }

    fn can_split(&self) -> bool {
        true
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<ImageViewport>() {
            Some(self.viewport.clone().into())
        } else {
            None
        }
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<WorkspaceId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>>
    where
        Self: Sized,
    {
        let image_item = self.image_item.clone();
        let project = self.project.clone();
        let pending_image = self.pending_image.clone();
        let displayed_image = self.displayed_image.clone();
        Task::ready(Some(cx.new(|cx| {
            if let Some(pending_image) = pending_image.as_ref() {
                pending_image.claim_asset(cx);
            }
            if let Some(displayed_image) = displayed_image.as_ref() {
                displayed_image.source_image.claim_asset(cx);
            }
            Self::register_callbacks(&image_item, &project, cx);
            let viewport = Self::new_viewport(&image_item, cx);
            Self {
                image_item,
                project,
                viewport,
                pending_image,
                displayed_image,
            }
        })))
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.image_item.read(cx).file.disk_state().is_deleted()
    }
    fn buffer_kind(&self, _: &App) -> workspace::item::ItemBufferKind {
        workspace::item::ItemBufferKind::Singleton
    }
}

fn breadcrumbs_text_for_image(project: &Project, image: &ImageItem, cx: &App) -> String {
    let mut path = image.file.path().to_rel_path_buf();
    if project.visible_worktrees(cx).count() > 1
        && let Some(worktree) = project.worktree_for_id(image.project_path(cx).worktree_id, cx)
    {
        path = worktree.read(cx).root_name().join(&path);
    }

    path.display(project.path_style(cx)).to_string()
}

impl SerializableItem for ImageView {
    fn serialized_item_kind() -> &'static str {
        "ImageView"
    }

    fn deserialize(
        project: Entity<Project>,
        _workspace: WeakEntity<Workspace>,
        workspace_id: WorkspaceId,
        item_id: ItemId,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        let db = ImageViewerDb::global(cx);
        window.spawn(cx, async move |cx| {
            let image_path = db
                .get_image_path(item_id, workspace_id)?
                .context("No image path found")?;

            let (worktree, relative_path) = project
                .update(cx, |project, cx| {
                    project.find_or_create_worktree(image_path.clone(), false, cx)
                })
                .await
                .context("Path not found")?;
            let worktree_id = worktree.update(cx, |worktree, _cx| worktree.id());

            let project_path = ProjectPath {
                worktree_id,
                path: relative_path,
            };

            let image_item = project
                .update(cx, |project, cx| project.open_image(project_path, cx))
                .await?;

            cx.update(
                |window, cx| Ok(cx.new(|cx| ImageView::new(image_item, project, window, cx))),
            )?
        })
    }

    fn cleanup(
        workspace_id: WorkspaceId,
        alive_items: Vec<ItemId>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        let db = ImageViewerDb::global(cx);
        delete_unloaded_items(alive_items, workspace_id, "image_viewers", &db, cx)
    }

    fn serialize(
        &mut self,
        workspace: &mut Workspace,
        item_id: ItemId,
        _closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<()>>> {
        let workspace_id = workspace.database_id()?;
        let image_path = self.image_item.read(cx).abs_path(cx)?;

        let db = ImageViewerDb::global(cx);
        Some(cx.background_spawn({
            async move {
                log::debug!("Saving image at path {image_path:?}");
                db.save_image_path(item_id, workspace_id, image_path).await
            }
        }))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

impl EventEmitter<()> for ImageView {}
impl Focusable for ImageView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.viewport.read(cx).focus_handle().clone()
    }
}

impl Render for ImageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let image_view = cx.entity();
        div()
            .on_action(cx.listener(Self::reveal_in_file_manager))
            .size_full()
            .child(ImageViewport::render(
                &self.viewport,
                move |window, cx| {
                    image_view.update(cx, |image_view, cx| image_view.image_source(window, cx))
                },
                window,
                cx,
            ))
    }
}

impl ProjectItem for ImageView {
    type Item = ImageItem;

    fn for_project_item(
        project: Entity<Project>,
        _: Option<&Pane>,
        item: Entity<Self::Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized,
    {
        Self::new(item, project, window, cx)
    }

    fn for_broken_project_item(
        abs_path: &Path,
        is_local: bool,
        e: &anyhow::Error,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InvalidItemView>
    where
        Self: Sized,
    {
        Some(InvalidItemView::new(abs_path, is_local, e, window, cx))
    }
}

pub struct ImageViewToolbarControls {
    viewport: Option<WeakEntity<ImageViewport>>,
    _subscription: Option<gpui::Subscription>,
    zoom_editor: Option<Entity<Editor>>,
    _zoom_subscription: Option<Subscription>,
}

impl ImageViewToolbarControls {
    pub fn new() -> Self {
        Self {
            viewport: None,
            _subscription: None,
            zoom_editor: None,
            _zoom_subscription: None,
        }
    }

    fn viewport(&self) -> Option<Entity<ImageViewport>> {
        self.viewport
            .as_ref()
            .and_then(|viewport| viewport.upgrade())
    }

    fn start_editing_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewport) = self.viewport() else {
            return;
        };
        let zoom_level = viewport.read(cx).zoom_level();
        let zoom_percentage = (zoom_level * 100.0).round() as i32;

        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text(zoom_percentage.to_string(), window, cx);
            editor.set_text_style_refinement(gpui::TextStyleRefinement {
                color: Some(cx.theme().colors().text),
                text_align: Some(gpui::TextAlign::Center),
                font_size: Some(TextSize::Small.rems(cx).into()),
                ..Default::default()
            });
            editor.select_all(&SelectAll, window, cx);
            editor
        });

        let subscription = cx.subscribe_in(&editor, window, {
            move |this, editor, event, window, cx| match event {
                EditorEvent::Blurred => this.commit_edit(cx),
                EditorEvent::Edited { .. } => {
                    let text = editor.read(cx).text(cx);
                    let sanitized = text
                        .chars()
                        .filter(|ch| ch.is_ascii_digit())
                        .take(ZOOM_EDITOR_MAX_DIGITS)
                        .collect::<String>();
                    if sanitized != text {
                        editor.update(cx, |editor, cx| editor.set_text(sanitized, window, cx));
                    }
                    cx.notify();
                }
                _ => {}
            }
        });

        editor.focus_handle(cx).focus(window, cx);

        self.zoom_editor = Some(editor);
        self._zoom_subscription = Some(subscription);

        cx.notify();
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.zoom_editor.as_ref() else {
            self.cancel_edit(cx);
            return;
        };

        let input = editor.read(cx).text(cx);
        let parsed = input
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|parsed| *parsed > 0);

        let Some(parsed) = parsed else {
            self.cancel_edit(cx);
            return;
        };

        self._zoom_subscription = None;
        self.zoom_editor = None;

        let new_zoom = (parsed as f32 / 100.0).clamp(MIN_ZOOM, MAX_ZOOM);
        if let Some(viewport) = self.viewport() {
            viewport.update(cx, |viewport, cx| {
                viewport.set_zoom(new_zoom, None, cx);
            });
        }

        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.zoom_editor = None;
        self._zoom_subscription = None;
        cx.notify();
    }
}

impl Render for ImageViewToolbarControls {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(viewport) = self.viewport() else {
            return div().into_any_element();
        };

        h_flex()
            .gap_1()
            .child(
                IconButton::new("zoom-out", IconName::Dash)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Zoom Out", &ZoomOut, cx))
                    .on_click({
                        let viewport = viewport.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = viewport.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_out(&ZoomOut, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(if let Some(editor) = self.zoom_editor.as_ref() {
                // Grow with input, defaulting to 3-digit zoom.
                let editor_width = px((editor
                    .read(cx)
                    .text(cx)
                    .chars()
                    .count()
                    .clamp(ZOOM_EDITOR_MIN_DIGITS, ZOOM_EDITOR_MAX_DIGITS)
                    as f32
                    * ZOOM_EDITOR_APPROX_CHAR_WIDTH)
                    + ZOOM_EDITOR_HORIZONTAL_PADDING);

                h_flex()
                    .w(editor_width)
                    .capture_key_down(|event, _window, cx| {
                        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
                            return;
                        }

                        // Only allow digits to be entered
                        if let Some(text) = event.keystroke.key_char.as_deref()
                            && !text.chars().all(|ch| ch.is_ascii_digit())
                        {
                            cx.stop_propagation();
                        }
                    })
                    .child(editor.clone())
                    .on_action::<menu::Confirm>({
                        move |_: &menu::Confirm, window, cx| {
                            window.blur(cx);
                        }
                    })
                    .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| {
                        this.cancel_edit(cx);
                    }))
                    .into_any_element()
            } else {
                let zoom_level = viewport.read(cx).zoom_level();
                let zoom_percentage = format!("{}%", (zoom_level * 100.0).round() as i32);
                h_flex()
                    .px_1()
                    .cursor_pointer()
                    .child(Label::new(zoom_percentage).size(LabelSize::Small))
                    .id("zoom-label")
                    .tooltip(|_window, cx| {
                        Tooltip::with_meta("Edit Zoom", None, "Right-click to reset to 100%.", cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_editing_zoom(window, cx);
                    }))
                    .on_mouse_down(MouseButton::Right, {
                        let viewport = viewport.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = viewport.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.reset_zoom(&ResetZoom, window, cx);
                                });
                            }
                        }
                    })
                    .into_any_element()
            })
            .child(
                IconButton::new("zoom-in", IconName::Plus)
                    .icon_size(IconSize::Small)
                    .tooltip(|_, cx| Tooltip::for_action("Zoom In", &ZoomIn, cx))
                    .on_click({
                        let viewport = viewport.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = viewport.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_in(&ZoomIn, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                IconButton::new("fit-to-view", IconName::Maximize)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Fit to View", &FitToView, cx))
                    .on_click({
                        let viewport = viewport.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = viewport.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.fit_to_view(&FitToView, window, cx);
                                });
                            }
                        }
                    }),
            )
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for ImageViewToolbarControls {}

impl ToolbarItemView for ImageViewToolbarControls {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.viewport = None;
        self._subscription = None;
        self.zoom_editor = None;
        self._zoom_subscription = None;

        if let Some(viewport) = active_pane_item.and_then(|item| item.act_as::<ImageViewport>(cx)) {
            self._subscription = Some(cx.observe(&viewport, |_, _, cx| {
                cx.notify();
            }));
            self.viewport = Some(viewport.downgrade());
            cx.notify();
            return ToolbarItemLocation::PrimaryRight;
        }

        ToolbarItemLocation::Hidden
    }
}

pub fn init(cx: &mut App) {
    workspace::register_project_item::<ImageView>(cx);
    workspace::register_serializable_item::<ImageView>(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::{FakeFs, Fs as _};
    use gpui::{TestAppContext, VisualTestContext, point};
    use settings::SettingsStore;
    use util::rel_path::rel_path;

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings_store = SettingsStore::test(cx);
            cx.set_global(settings_store);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
        });
    }

    fn test_image(red: u8) -> Arc<gpui::Image> {
        let bytes = format!("P3\n1 1\n255\n{red} 0 0\n").into_bytes();
        Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNM, bytes))
    }

    async fn open_test_image(cx: &mut TestAppContext) -> (Entity<Project>, Entity<ImageItem>) {
        let fs = FakeFs::new(cx.executor());
        fs.create_dir(Path::new("/root"))
            .await
            .expect("test root should be created");
        fs.insert_file("/root/image.ppm", test_image(0).bytes.clone())
            .await;

        let project = Project::test(fs, [Path::new("/root")], cx).await;
        let worktree_id = cx.update(|cx| {
            project
                .read(cx)
                .worktrees(cx)
                .next()
                .expect("test project should contain a worktree")
                .read(cx)
                .id()
        });
        let image_item = project
            .update(cx, |project, cx| {
                project.open_image(
                    ProjectPath {
                        worktree_id,
                        path: rel_path("image.ppm").into(),
                    },
                    cx,
                )
            })
            .await
            .expect("test image should open");

        (project, image_item)
    }

    fn draw_window(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn displayed_source_id(image_view: &Entity<ImageView>, cx: &VisualTestContext) -> Option<u64> {
        cx.read(|cx| {
            image_view
                .read(cx)
                .displayed_image
                .as_ref()
                .map(|displayed_image| displayed_image.source_image.id())
        })
    }

    fn displayed_render_image(
        image_view: &Entity<ImageView>,
        cx: &VisualTestContext,
    ) -> Option<Arc<RenderImage>> {
        cx.read(|cx| {
            image_view
                .read(cx)
                .displayed_image
                .as_ref()
                .map(|displayed_image| displayed_image.render_image.clone())
        })
    }

    fn replace_image(
        image_item: &Entity<ImageItem>,
        image: Arc<gpui::Image>,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|_window, cx| {
            image_item.update(cx, |image_item, cx| {
                image_item.image = image;
                cx.emit(ImageItemEvent::Reloaded);
            });
        });
    }

    fn replace_image_and_draw(
        image_item: &Entity<ImageItem>,
        image: Arc<gpui::Image>,
        cx: &mut VisualTestContext,
    ) {
        replace_image(image_item, image, cx);
        draw_window(cx);
    }

    fn image_is_cached(image: &Arc<gpui::Image>, cx: &VisualTestContext) -> bool {
        cx.read(|cx| image.is_asset_cached(cx))
    }

    #[gpui::test]
    async fn test_reloading_removes_replaced_image_from_asset_cache(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let original_image = cx.read(|cx| image_item.read(cx).image.clone());

        let (image_view, cx) = cx
            .add_window_view(|window, cx| ImageView::new(image_item.clone(), project, window, cx));

        cx.run_until_parked();
        draw_window(cx);
        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(original_image.id()),
            "the original image should finish decoding and be displayed"
        );

        let reloaded_image = test_image(1);
        replace_image_and_draw(&image_item, reloaded_image.clone(), cx);
        cx.run_until_parked();
        draw_window(cx);

        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(reloaded_image.id()),
            "the reloaded image should replace the original"
        );
        assert!(
            !image_is_cached(&original_image, cx),
            "the replaced image remained in GPUI's asset cache"
        );
    }

    #[gpui::test]
    async fn test_superseded_in_flight_image_is_removed_from_asset_cache(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;

        let (image_view, cx) = cx
            .add_window_view(|window, cx| ImageView::new(image_item.clone(), project, window, cx));

        let superseded_image = test_image(1);
        replace_image_and_draw(&image_item, superseded_image.clone(), cx);
        assert_ne!(
            displayed_source_id(&image_view, cx),
            Some(superseded_image.id()),
            "the superseded image should still be decoding"
        );

        let current_image = test_image(2);
        replace_image_and_draw(&image_item, current_image.clone(), cx);
        assert_ne!(
            displayed_source_id(&image_view, cx),
            Some(current_image.id()),
            "the current image should start decoding before the superseded decode completes"
        );

        cx.run_until_parked();
        draw_window(cx);

        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(current_image.id()),
            "the current image should finish decoding"
        );
        assert!(
            !image_is_cached(&superseded_image, cx),
            "the superseded image remained in GPUI's asset cache"
        );
    }

    #[gpui::test]
    async fn test_superseded_constructor_prefetch_is_removed_from_asset_cache(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let prefetched_image = cx.read(|cx| image_item.read(cx).image.clone());

        let cx = cx.add_empty_window();
        let image_view = cx.update(|window, cx| {
            cx.new(|cx| ImageView::new(image_item.clone(), project, window, cx))
        });

        let current_image = test_image(1);
        replace_image(&image_item, current_image, cx);
        draw_image_view(&image_view, cx);
        cx.run_until_parked();

        assert!(
            !image_is_cached(&prefetched_image, cx),
            "the superseded constructor prefetch remained in GPUI's asset cache"
        );
    }

    #[gpui::test]
    async fn test_releasing_one_split_keeps_shared_atlas_entry(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;

        let cx = cx.add_empty_window();
        let original_image_view = cx.update(|window, cx| {
            cx.new(|cx| ImageView::new(image_item.clone(), project, window, cx))
        });
        let split_image_view = original_image_view
            .update_in(cx, |image_view, window, cx| {
                image_view.clone_on_split(None, window, cx)
            })
            .await
            .expect("image view should support splitting");

        let draw_split_views = |cx: &mut VisualTestContext| {
            cx.draw(point(px(0.), px(0.)), size(px(2.), px(1.)), |_, _| {
                div()
                    .size_full()
                    .child(original_image_view.clone())
                    .child(split_image_view.clone())
            });
        };

        draw_split_views(cx);
        cx.run_until_parked();
        draw_split_views(cx);

        let original_render_image = displayed_render_image(&original_image_view, cx)
            .expect("the original image view should finish decoding");
        let split_render_image = displayed_render_image(&split_image_view, cx)
            .expect("the split image view should finish decoding");
        assert_eq!(
            original_render_image.id, split_render_image.id,
            "both image views should share the decoded render image"
        );
        assert!(
            cx.update(|window, _| window.has_image_atlas_entry(&original_render_image)),
            "the shared image should be present in the window atlas"
        );

        drop(original_image_view);
        cx.update(|_, _| {});
        cx.run_until_parked();

        assert!(
            cx.update(|window, _| window.has_image_atlas_entry(&split_render_image)),
            "releasing one image view removed an atlas entry still used by its split"
        );

        draw_image_view(&split_image_view, cx);
        assert!(
            cx.update(|window, _| window.has_image_atlas_entry(&split_render_image)),
            "the surviving split should keep using its atlas entry without re-decoding"
        );

        let split_render_image_id = split_render_image.id;
        let split_render_image_weak = Arc::downgrade(&split_render_image);
        let original_source_image = cx.read(|cx| image_item.read(cx).image.clone());
        drop(original_render_image);
        drop(split_render_image);
        drop(split_image_view);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();

        assert_eq!(split_render_image_weak.strong_count(), 0);
        assert!(
            !image_is_cached(&original_source_image, cx),
            "releasing the split-created image view should remove the source from GPUI's asset cache"
        );
        assert!(
            !cx.update(|window, _| window.has_image_frame_atlas_entry(split_render_image_id, 0)),
            "releasing the last split should remove the atlas entry from the current window"
        );
    }

    #[gpui::test]
    async fn test_returning_to_displayed_image_cleans_up_pending_image(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let original_image = cx.read(|cx| image_item.read(cx).image.clone());

        let (image_view, cx) = cx
            .add_window_view(|window, cx| ImageView::new(image_item.clone(), project, window, cx));

        cx.run_until_parked();
        draw_window(cx);
        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(original_image.id())
        );

        let pending_image = test_image(1);
        replace_image_and_draw(&image_item, pending_image.clone(), cx);
        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(original_image.id())
        );
        assert!(image_is_cached(&pending_image, cx));

        replace_image_and_draw(&image_item, original_image, cx);
        assert!(
            !image_is_cached(&pending_image, cx),
            "returning to the displayed image should remove the superseded pending image from GPUI's asset cache"
        );
    }

    #[gpui::test]
    async fn test_releasing_with_pending_reload_cleans_up_displayed_and_pending_sources(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let original_image = cx.read(|cx| image_item.read(cx).image.clone());

        let cx = cx.add_empty_window();
        let image_view = cx.update(|window, cx| {
            cx.new(|cx| ImageView::new(image_item.clone(), project, window, cx))
        });

        draw_image_view(&image_view, cx);
        cx.run_until_parked();
        draw_image_view(&image_view, cx);
        assert_eq!(
            displayed_source_id(&image_view, cx),
            Some(original_image.id())
        );

        let pending_image = test_image(1);
        replace_image(&image_item, pending_image.clone(), cx);
        draw_image_view(&image_view, cx);
        assert!(image_is_cached(&original_image, cx));
        assert!(image_is_cached(&pending_image, cx));

        drop(image_view);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();

        assert!(
            !image_is_cached(&original_image, cx),
            "releasing the image view should remove its older displayed source from GPUI's asset cache"
        );
        assert!(
            !image_is_cached(&pending_image, cx),
            "releasing the image view should remove its pending source from GPUI's asset cache"
        );
    }

    #[gpui::test]
    async fn test_closing_window_removes_decoded_image_from_asset_cache(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let original_image = cx.read(|cx| image_item.read(cx).image.clone());

        let (image_view, window_cx) = cx
            .add_window_view(|window, cx| ImageView::new(image_item.clone(), project, window, cx));

        window_cx.run_until_parked();
        draw_window(window_cx);
        let render_image = displayed_render_image(&image_view, window_cx)
            .expect("image view should finish decoding");
        let render_image_weak = Arc::downgrade(&render_image);
        drop(render_image);
        assert!(image_is_cached(&original_image, window_cx));

        window_cx.update(|window, _| window.remove_window());
        drop(image_view);
        cx.update(|_| {});
        cx.run_until_parked();

        assert!(
            !cx.read(|cx| original_image.is_asset_cached(cx)),
            "closing the window should remove the image source from GPUI's asset cache"
        );
        assert_eq!(render_image_weak.strong_count(), 0);
    }

    #[gpui::test]
    async fn test_releasing_last_image_view_evicts_atlas_entry(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;

        let cx = cx.add_empty_window();
        let image_view = cx.update(|window, cx| {
            cx.new(|cx| ImageView::new(image_item.clone(), project, window, cx))
        });

        draw_image_view(&image_view, cx);
        cx.run_until_parked();
        draw_image_view(&image_view, cx);

        let render_image =
            displayed_render_image(&image_view, cx).expect("image view should finish decoding");
        let render_image_id = render_image.id;
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&render_image)));

        drop(render_image);
        drop(image_view);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();

        assert!(
            !cx.update(|window, _| window.has_image_frame_atlas_entry(render_image_id, 0)),
            "releasing the last image view should remove the atlas entry from the current window"
        );
    }

    #[gpui::test]
    async fn test_closing_split_does_not_strand_surviving_pending_decode(cx: &mut TestAppContext) {
        init_test(cx);
        for (iteration, close_original_first) in [true, false].into_iter().enumerate() {
            let (project, image_item) = open_test_image(cx).await;
            let original_image = cx.read(|cx| image_item.read(cx).image.clone());

            let window_cx = cx.add_empty_window();
            let original_view = window_cx.update(|window, cx| {
                cx.new(|cx| ImageView::new(image_item.clone(), project, window, cx))
            });
            let split_view = original_view
                .update_in(window_cx, |image_view, window, cx| {
                    image_view.clone_on_split(None, window, cx)
                })
                .await
                .expect("image view should support splitting");

            let draw_both = |window_cx: &mut VisualTestContext| {
                window_cx.draw(point(px(0.), px(0.)), size(px(2.), px(1.)), |_, _| {
                    div()
                        .size_full()
                        .child(original_view.clone())
                        .child(split_view.clone())
                });
            };

            window_cx.run_until_parked();
            draw_both(window_cx);

            let reloaded_image = test_image((iteration + 1) as u8);
            replace_image(&image_item, reloaded_image.clone(), window_cx);
            draw_both(window_cx);

            assert_eq!(
                displayed_source_id(&original_view, window_cx),
                Some(original_image.id())
            );
            assert_eq!(
                displayed_source_id(&split_view, window_cx),
                Some(original_image.id())
            );
            assert!(image_is_cached(&reloaded_image, window_cx));

            let survivor = if close_original_first {
                drop(original_view);
                split_view
            } else {
                drop(split_view);
                original_view
            };
            window_cx.update(|_, _| {});
            assert!(
                image_is_cached(&reloaded_image, window_cx),
                "closing one viewer while decoding must not evict the shared pending asset"
            );

            window_cx.run_until_parked();
            draw_image_view(&survivor, window_cx);
            assert_eq!(
                displayed_source_id(&survivor, window_cx),
                Some(reloaded_image.id()),
                "the surviving viewer should finish decoding after the other viewer closes"
            );

            drop(survivor);
            window_cx.update(|window, cx| window.draw(cx).clear(cx));
            window_cx.run_until_parked();
            assert!(!image_is_cached(&original_image, window_cx));
            assert!(!image_is_cached(&reloaded_image, window_cx));
        }
    }

    fn draw_image_view(image_view: &Entity<ImageView>, cx: &mut VisualTestContext) {
        cx.draw(point(px(0.), px(0.)), size(px(1.), px(1.)), |_, _| {
            image_view.clone().into_any_element()
        });
    }

    #[gpui::test]
    async fn test_toolbar_finds_viewport_of_image_view(cx: &mut TestAppContext) {
        init_test(cx);
        let (project, image_item) = open_test_image(cx).await;
        let (image_view, cx) = cx
            .add_window_view(|window, cx| ImageView::new(image_item.clone(), project, window, cx));

        cx.update(|_window, cx| {
            let item: Box<dyn ItemHandle> = Box::new(image_view.clone());
            assert_eq!(
                item.act_as::<ImageViewport>(cx),
                Some(image_view.read(cx).viewport().clone())
            );
        });
    }
}

mod persistence {
    use std::path::PathBuf;

    use db::{
        query,
        sqlez::{domain::Domain, thread_safe_connection::ThreadSafeConnection},
        sqlez_macros::sql,
    };
    use workspace::{ItemId, WorkspaceDb, WorkspaceId};

    pub struct ImageViewerDb(ThreadSafeConnection);

    impl Domain for ImageViewerDb {
        const NAME: &str = stringify!(ImageViewerDb);

        const MIGRATIONS: &[&str] = &[sql!(
                CREATE TABLE image_viewers (
                    workspace_id INTEGER,
                    item_id INTEGER UNIQUE,

                    image_path BLOB,

                    PRIMARY KEY(workspace_id, item_id),
                    FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
                    ON DELETE CASCADE
                ) STRICT;
        )];
    }

    db::static_connection!(ImageViewerDb, [WorkspaceDb]);

    impl ImageViewerDb {
        query! {
            pub async fn save_image_path(
                item_id: ItemId,
                workspace_id: WorkspaceId,
                image_path: PathBuf
            ) -> Result<()> {
                INSERT OR REPLACE INTO image_viewers(item_id, workspace_id, image_path)
                VALUES (?, ?, ?)
            }
        }

        query! {
            pub fn get_image_path(item_id: ItemId, workspace_id: WorkspaceId) -> Result<Option<PathBuf>> {
                SELECT image_path
                FROM image_viewers
                WHERE item_id = ? AND workspace_id = ?
            }
        }
    }
}
