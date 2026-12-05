use std::any::{Any, TypeId};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, AnyEntity, App, AppContext as _, Context, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, Font, Global, IntoElement, ParentElement, Pixels, Point, Render,
    SharedString, Styled, Subscription, Task, WeakEntity, Window, div,
};
use language::{Buffer, HighlightedText, LocalFile as _};
use multi_buffer::MultiBuffer;
use project::{Project, ProjectEntryId, ProjectPath};
use ui::prelude::*;
use workspace::item::{
    Item, ItemBufferKind, ItemEvent, ProjectItem, SaveOptions, SerializableItem, TabContentParams,
};
use workspace::searchable::SearchableItemHandle;
use workspace::{
    ItemId, ItemNavHistory, Pane, ToolbarItemLocation, Workspace, WorkspaceId,
    delete_unloaded_items,
};

use crate::svg_preview_view::{SvgImage, SvgPreviewView};
use crate::{OpenPreview, OpenPreviewToTheSide, ShowRendered, ShowSplit, ShowText};

/// An SVG file opened from the project, before a view is built for it.
pub struct SvgFile {
    buffer: Entity<Buffer>,
}

impl project::ProjectItem for SvgFile {
    fn try_open(
        project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<Result<Entity<Self>>>> {
        if !SvgPreviewView::is_svg_path(path.path.as_std_path()) {
            return None;
        }
        let open_buffer = project.update(cx, |project, cx| project.open_buffer(path.clone(), cx));
        Some(cx.spawn(async move |cx| {
            let buffer = open_buffer.await?;
            Ok(cx.new(|_| SvgFile { buffer }))
        }))
    }

    fn entry_id(&self, cx: &App) -> Option<ProjectEntryId> {
        project::ProjectItem::entry_id(self.buffer.read(cx), cx)
    }

    fn project_path(&self, cx: &App) -> Option<ProjectPath> {
        project::ProjectItem::project_path(self.buffer.read(cx), cx)
    }

    // The pane asks the view's own project items (the buffer) whether they are dirty,
    // and this wrapper has no `App` to read the buffer with.
    fn is_dirty(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgViewMode {
    Text,
    #[default]
    Split,
    Rendered,
}

/// The mode chosen last in any SVG tab; new tabs start in it until Zed restarts.
#[derive(Default)]
struct LastSvgViewMode(SvgViewMode);

impl Global for LastSvgViewMode {}

/// A tab for an SVG file that shows its source, its rendering, or both.
pub struct SvgFileView {
    buffer: Entity<Buffer>,
    editor: Entity<Editor>,
    image: Entity<SvgImage>,
    image_focus_handle: FocusHandle,
    mode: SvgViewMode,
    _subscriptions: Vec<Subscription>,
}

impl SvgFileView {
    fn new(
        project: Entity<Project>,
        buffer: Entity<Buffer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| Editor::for_buffer(buffer.clone(), Some(project), window, cx));
        let mode = cx
            .try_global::<LastSvgViewMode>()
            .map(|last| last.0)
            .unwrap_or_default();
        Self::with_editor(buffer, editor, mode, window, cx)
    }

    fn with_editor(
        buffer: Entity<Buffer>,
        editor: Entity<Editor>,
        mode: SvgViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let image = cx.new(|cx| SvgImage::new(Some(buffer.clone()), window, cx));
        let editor_subscription = cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| {
            cx.emit(event.clone())
        });
        Self {
            buffer,
            editor,
            image,
            image_focus_handle: cx.focus_handle(),
            mode,
            _subscriptions: vec![editor_subscription],
        }
    }

    pub fn editor(&self) -> &Entity<Editor> {
        &self.editor
    }

    pub fn mode(&self) -> SvgViewMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: SvgViewMode, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(LastSvgViewMode(mode));
        if self.mode == mode {
            return;
        }
        let had_focus = self.editor.focus_handle(cx).contains_focused(window, cx)
            || self.image_focus_handle.contains_focused(window, cx);
        self.mode = mode;
        if had_focus {
            let focus_handle = self.focus_handle(cx);
            window.focus(&focus_handle, cx);
        }
        cx.notify();
    }
}

impl ProjectItem for SvgFileView {
    type Item = SvgFile;

    fn for_project_item(
        project: Entity<Project>,
        _pane: Option<&Pane>,
        item: Entity<SvgFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let buffer = item.read(cx).buffer.clone();
        Self::new(project, buffer, window, cx)
    }
}

impl SerializableItem for SvgFileView {
    fn serialized_item_kind() -> &'static str {
        "SvgFileView"
    }

    fn deserialize(
        project: Entity<Project>,
        _workspace: WeakEntity<Workspace>,
        workspace_id: WorkspaceId,
        item_id: ItemId,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        let db = persistence::SvgFileViewDb::global(cx);
        window.spawn(cx, async move |cx| {
            let svg_path = db
                .get_svg_path(item_id, workspace_id)?
                .context("No SVG path found")?;
            let (worktree, relative_path) = project
                .update(cx, |project, cx| {
                    project.find_or_create_worktree(svg_path, false, cx)
                })
                .await
                .context("Path not found")?;
            let project_path = ProjectPath {
                worktree_id: worktree.read_with(cx, |worktree, _| worktree.id()),
                path: relative_path,
            };
            let buffer = project
                .update(cx, |project, cx| project.open_buffer(project_path, cx))
                .await?;
            cx.update(|window, cx| cx.new(|cx| Self::new(project, buffer, window, cx)))
        })
    }

    fn cleanup(
        workspace_id: WorkspaceId,
        alive_items: Vec<ItemId>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let db = persistence::SvgFileViewDb::global(cx);
        delete_unloaded_items(alive_items, workspace_id, "svg_file_views", &db, cx)
    }

    fn serialize(
        &mut self,
        workspace: &mut Workspace,
        item_id: ItemId,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<()>>> {
        // Only the path is stored, not unsaved contents. Returning `None` makes the workspace
        // ask to save instead of treating the dirty tab as restorable on hot exit.
        if closing && self.buffer.read(cx).is_dirty() {
            return None;
        }
        let workspace_id = workspace.database_id()?;
        let svg_path = project::File::from_dyn(self.buffer.read(cx).file())?.abs_path(cx);
        let db = persistence::SvgFileViewDb::global(cx);
        Some(cx.background_spawn(
            async move { db.save_svg_path(item_id, workspace_id, svg_path).await },
        ))
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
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

    pub struct SvgFileViewDb(ThreadSafeConnection);

    impl Domain for SvgFileViewDb {
        const NAME: &str = stringify!(SvgFileViewDb);

        const MIGRATIONS: &[&str] = &[sql!(
            CREATE TABLE svg_file_views (
                workspace_id INTEGER,
                item_id INTEGER UNIQUE,

                svg_path BLOB,

                PRIMARY KEY(workspace_id, item_id),
                FOREIGN KEY(workspace_id) REFERENCES workspaces(workspace_id)
                ON DELETE CASCADE
            ) STRICT;
        )];
    }

    db::static_connection!(SvgFileViewDb, [WorkspaceDb]);

    impl SvgFileViewDb {
        query! {
            pub async fn save_svg_path(
                item_id: ItemId,
                workspace_id: WorkspaceId,
                svg_path: PathBuf
            ) -> Result<()> {
                INSERT OR REPLACE INTO svg_file_views(item_id, workspace_id, svg_path)
                VALUES (?, ?, ?)
            }
        }

        query! {
            pub fn get_svg_path(item_id: ItemId, workspace_id: WorkspaceId) -> Result<Option<PathBuf>> {
                SELECT svg_path
                FROM svg_file_views
                WHERE item_id = ? AND workspace_id = ?
            }
        }
    }
}

impl EventEmitter<EditorEvent> for SvgFileView {}

impl Focusable for SvgFileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.mode {
            SvgViewMode::Text | SvgViewMode::Split => self.editor.focus_handle(cx),
            SvgViewMode::Rendered => self.image_focus_handle.clone(),
        }
    }
}

impl Render for SvgFileView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let image = div()
            .id("svg-file-view-image")
            .track_focus(&self.image_focus_handle)
            .size_full()
            .child(self.image.clone());

        h_flex()
            .key_context("SvgFileView")
            .size_full()
            .on_action(cx.listener(|this, _: &ShowText, window, cx| {
                this.set_mode(SvgViewMode::Text, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowSplit, window, cx| {
                this.set_mode(SvgViewMode::Split, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowRendered, window, cx| {
                this.set_mode(SvgViewMode::Rendered, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenPreview, window, cx| {
                this.set_mode(SvgViewMode::Rendered, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenPreviewToTheSide, window, cx| {
                this.set_mode(SvgViewMode::Split, window, cx)
            }))
            .map(|this| match self.mode {
                SvgViewMode::Text => this.child(self.editor.clone()),
                SvgViewMode::Rendered => this.child(image),
                SvgViewMode::Split => this
                    .child(div().flex_1().h_full().child(self.editor.clone()))
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .border_l_1()
                            .border_color(cx.theme().colors().border)
                            .child(image),
                    ),
            })
    }
}

impl Item for SvgFileView {
    type Event = EditorEvent;

    fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement {
        self.editor.read(cx).tab_content(params, window, cx)
    }

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        self.editor.read(cx).tab_content_text(detail, cx)
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.editor.read(cx).suggested_filename(cx)
    }

    fn tab_icon(&self, window: &Window, cx: &App) -> Option<Icon> {
        self.editor.read(cx).tab_icon(window, cx)
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        self.editor.read(cx).tab_tooltip_text(cx)
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        <Editor as Item>::to_item_events(event, f)
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn navigate(
        &mut self,
        data: Arc<dyn Any + Send>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.editor
            .update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("svg file view: open")
    }

    fn for_each_project_item(
        &self,
        cx: &App,
        f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem),
    ) {
        self.editor.read(cx).for_each_project_item(cx, f)
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        self.editor.read(cx).buffer_kind(cx)
    }

    fn set_nav_history(
        &mut self,
        history: ItemNavHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            Item::set_nav_history(editor, history, window, cx)
        });
    }

    fn can_split(&self) -> bool {
        true
    }

    fn clone_on_split(
        &self,
        workspace_id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<Self>>> {
        let editor_clone = self.editor.update(cx, |editor, cx| {
            editor.clone_on_split(workspace_id, window, cx)
        });
        let buffer = self.buffer.clone();
        let mode = self.mode;
        cx.spawn_in(window, async move |_, cx| {
            let editor = editor_clone.await?;
            cx.update(|window, cx| cx.new(|cx| Self::with_editor(buffer, editor, mode, window, cx)))
                .ok()
        })
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.editor.read(cx).is_dirty(cx)
    }

    fn capability(&self, cx: &App) -> language::Capability {
        self.editor.read(cx).capability(cx)
    }

    fn read_only_toggle_buffer(&self, cx: &App) -> Option<Entity<Buffer>> {
        self.editor.read(cx).read_only_toggle_buffer(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.editor.read(cx).has_deleted_file(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.editor.read(cx).has_conflict(cx)
    }

    fn can_save(&self, cx: &App) -> bool {
        self.editor.read(cx).can_save(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.editor.read(cx).can_save_as(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.editor
            .update(cx, |editor, cx| editor.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.editor
            .update(cx, |editor, cx| editor.save_as(project, path, window, cx))
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.editor
            .update(cx, |editor, cx| editor.reload(project, window, cx))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.editor.clone().into())
        } else if type_id == TypeId::of::<MultiBuffer>() {
            Some(self.editor.read(cx).buffer().clone().into())
        } else {
            None
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        match self.mode {
            SvgViewMode::Text | SvgViewMode::Split => Some(Box::new(self.editor.clone())),
            SvgViewMode::Rendered => None,
        }
    }

    fn breadcrumb_location(&self, cx: &App) -> ToolbarItemLocation {
        self.editor.read(cx).breadcrumb_location(cx)
    }

    fn breadcrumbs(&self, cx: &App) -> Option<(Vec<HighlightedText>, Option<Font>)> {
        self.editor.read(cx).breadcrumbs(cx)
    }

    fn added_to_workspace(
        &mut self,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.added_to_workspace(workspace, window, cx)
        });
    }

    fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>> {
        self.editor.read(cx).pixel_position_of_cursor(cx)
    }

    fn preserve_preview(&self, cx: &App) -> bool {
        self.editor.read(cx).preserve_preview(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use editor::Editor;
    use fs::{FakeFs, Fs as _};
    use gpui::{App, Entity, TestAppContext, WindowHandle};
    use project::{Project, ProjectPath};
    use serde_json::json;
    use util::path;
    use util::rel_path::rel_path;
    use workspace::item::ItemHandle;
    use workspace::{AppState, CloseActiveItem, MultiWorkspace, SaveIntent, Workspace};

    use super::{SvgFileView, SvgViewMode};
    use workspace::item::{Item as _, SerializableItem as _};

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#;

    fn init_test(cx: &mut TestAppContext) -> Arc<AppState> {
        cx.update(|cx| {
            cx.set_global(db::AppDatabase::test_new());
            let state = AppState::test(cx);
            editor::init(cx);
            crate::init(cx);
            state
        })
    }

    async fn svg_workspace(
        cx: &mut TestAppContext,
    ) -> (
        Arc<FakeFs>,
        Entity<Project>,
        Entity<Workspace>,
        WindowHandle<MultiWorkspace>,
    ) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({ "a.svg": SVG, "B.SVG": SVG, "main.rs": "fn main() {}\n" }),
        )
        .await;
        let project = Project::test(fs.clone(), [path!("/project").as_ref()], cx).await;
        let multi_workspace =
            cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = multi_workspace
            .update(cx, |multi_workspace, _, _| {
                multi_workspace.workspace().clone()
            })
            .unwrap();
        (fs, project, workspace, multi_workspace)
    }

    fn project_path(project: &Entity<Project>, path: &str, cx: &App) -> ProjectPath {
        let worktree_id = project.read(cx).worktrees(cx).next().unwrap().read(cx).id();
        ProjectPath {
            worktree_id,
            path: rel_path(path).into(),
        }
    }

    async fn open(
        cx: &mut TestAppContext,
        project: &Entity<Project>,
        multi_workspace: &WindowHandle<MultiWorkspace>,
        path: &str,
    ) -> Box<dyn ItemHandle> {
        let open = multi_workspace
            .update(cx, |multi_workspace, window, cx| {
                multi_workspace.workspace().update(cx, |workspace, cx| {
                    workspace.open_path(project_path(project, path, cx), None, true, window, cx)
                })
            })
            .unwrap();
        let item = open.await.unwrap();
        cx.run_until_parked();
        item
    }

    #[gpui::test]
    async fn test_svg_opens_in_svg_file_view(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "a.svg").await;
        assert!(item.downcast::<SvgFileView>().is_some());
        cx.update(|cx| assert!(item.act_as::<Editor>(cx).is_some()));
    }

    #[gpui::test]
    async fn test_uppercase_svg_extension(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "B.SVG").await;
        assert!(item.downcast::<SvgFileView>().is_some());
    }

    #[gpui::test]
    async fn test_other_files_open_in_editor(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "main.rs").await;
        assert!(item.downcast::<Editor>().is_some());
        assert!(item.downcast::<SvgFileView>().is_none());
    }

    #[gpui::test]
    async fn test_reopen_activates_existing_tab(cx: &mut TestAppContext) {
        let (_fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let first = open(cx, &project, &multi_workspace, "a.svg").await;
        let second = open(cx, &project, &multi_workspace, "a.svg").await;
        assert_eq!(first.item_id(), second.item_id());
        cx.update(|cx| {
            assert_eq!(workspace.read(cx).active_pane().read(cx).items_len(), 1);
        });
    }

    #[gpui::test]
    async fn test_save_through_view(cx: &mut TestAppContext) {
        let (fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "a.svg").await;
        let view = item.downcast::<SvgFileView>().unwrap();
        multi_workspace
            .update(cx, |_, window, cx| {
                let editor = view.read(cx).editor().clone();
                editor.update(cx, |editor, cx| editor.insert("<!-- x -->", window, cx));
            })
            .unwrap();
        cx.update(|cx| assert!(item.is_dirty(cx)));

        let save = multi_workspace
            .update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.save_active_item(SaveIntent::Save, window, cx)
                })
            })
            .unwrap();
        save.await.unwrap();
        cx.run_until_parked();

        cx.update(|cx| assert!(!item.is_dirty(cx)));
        let saved = fs.load(Path::new(path!("/project/a.svg"))).await.unwrap();
        assert!(saved.contains("<!-- x -->"));
    }

    async fn open_view(
        cx: &mut TestAppContext,
        project: &Entity<Project>,
        multi_workspace: &WindowHandle<MultiWorkspace>,
        path: &str,
    ) -> Entity<SvgFileView> {
        open(cx, project, multi_workspace, path)
            .await
            .downcast::<SvgFileView>()
            .unwrap()
    }

    fn set_mode(
        view: &Entity<SvgFileView>,
        mode: SvgViewMode,
        multi_workspace: &WindowHandle<MultiWorkspace>,
        cx: &mut TestAppContext,
    ) {
        multi_workspace
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.set_mode(mode, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn mode(view: &Entity<SvgFileView>, cx: &TestAppContext) -> SvgViewMode {
        cx.read(|cx| view.read(cx).mode())
    }

    #[gpui::test]
    async fn test_default_mode_is_split(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;
        assert_eq!(mode(&view, cx), SvgViewMode::Split);
    }

    #[gpui::test]
    async fn test_mode_is_remembered_for_new_views(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let first = open_view(cx, &project, &multi_workspace, "a.svg").await;
        set_mode(&first, SvgViewMode::Text, &multi_workspace, cx);

        let second = open_view(cx, &project, &multi_workspace, "B.SVG").await;
        assert_eq!(mode(&second, cx), SvgViewMode::Text);

        set_mode(&second, SvgViewMode::Rendered, &multi_workspace, cx);
        assert_eq!(mode(&first, cx), SvgViewMode::Text);
    }

    #[gpui::test]
    async fn test_switching_modes_keeps_unsaved_text(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;
        let editor = cx.read(|cx| view.read(cx).editor().clone());
        multi_workspace
            .update(cx, |_, window, cx| {
                editor.update(cx, |editor, cx| editor.insert("<!-- x -->", window, cx))
            })
            .unwrap();
        let (text_before, cursor_before) = cx.read(|cx| {
            let editor = editor.read(cx);
            (editor.text(cx), editor.selections.newest_anchor().head())
        });

        set_mode(&view, SvgViewMode::Rendered, &multi_workspace, cx);
        set_mode(&view, SvgViewMode::Text, &multi_workspace, cx);

        cx.read(|cx| {
            let editor = editor.read(cx);
            assert_eq!(editor.text(cx), text_before);
            assert_eq!(editor.selections.newest_anchor().head(), cursor_before);
            assert!(view.read(cx).is_dirty(cx));
        });
    }

    #[gpui::test]
    async fn test_actions_switch_mode(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;

        cx.dispatch_action(multi_workspace.into(), crate::ShowRendered);
        cx.run_until_parked();
        assert_eq!(mode(&view, cx), SvgViewMode::Rendered);

        cx.dispatch_action(multi_workspace.into(), crate::ShowText);
        cx.run_until_parked();
        assert_eq!(mode(&view, cx), SvgViewMode::Text);

        cx.dispatch_action(multi_workspace.into(), crate::OpenPreviewToTheSide);
        cx.run_until_parked();
        assert_eq!(mode(&view, cx), SvgViewMode::Split);

        cx.dispatch_action(multi_workspace.into(), crate::OpenPreview);
        cx.run_until_parked();
        assert_eq!(mode(&view, cx), SvgViewMode::Rendered);

        cx.dispatch_action(multi_workspace.into(), crate::ShowSplit);
        cx.run_until_parked();
        assert_eq!(mode(&view, cx), SvgViewMode::Split);
    }

    #[gpui::test]
    async fn test_not_searchable_in_rendered(cx: &mut TestAppContext) {
        let (_fs, project, _workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "a.svg").await;
        let view = item.downcast::<SvgFileView>().unwrap();

        set_mode(&view, SvgViewMode::Text, &multi_workspace, cx);
        cx.update(|cx| assert!(item.to_searchable_item_handle(cx).is_some()));

        set_mode(&view, SvgViewMode::Rendered, &multi_workspace, cx);
        cx.update(|cx| assert!(item.to_searchable_item_handle(cx).is_none()));
    }

    #[gpui::test]
    async fn test_serialize_roundtrip(cx: &mut TestAppContext) {
        let (_fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;
        let workspace_id = multi_workspace
            .update(cx, |_, _, cx| {
                workspace.update(cx, |workspace, _| {
                    workspace.set_random_database_id();
                    workspace.database_id().unwrap()
                })
            })
            .unwrap();
        let flush = multi_workspace
            .update(cx, |multi_workspace, window, cx| {
                multi_workspace.flush_all_serialization(window, cx)
            })
            .unwrap();
        for task in flush {
            task.await;
        }

        let item_id = view.entity_id().as_u64();
        let serialize = multi_workspace
            .update(cx, |_, _, cx| {
                workspace.update(cx, |workspace, cx| {
                    view.update(cx, |view, cx| view.serialize(workspace, item_id, false, cx))
                        .unwrap()
                })
            })
            .unwrap();
        serialize.await.unwrap();

        let deserialize = multi_workspace
            .update(cx, |_, window, cx| {
                SvgFileView::deserialize(
                    project.clone(),
                    workspace.downgrade(),
                    workspace_id,
                    item_id,
                    window,
                    cx,
                )
            })
            .unwrap();
        let restored = deserialize.await.unwrap();
        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(
                restored.read(cx).active_project_path(cx),
                Some(project_path(&project, "a.svg", cx))
            );
            assert_eq!(restored.read(cx).mode(), SvgViewMode::Split);
        });
    }

    #[gpui::test]
    async fn test_dirty_view_is_not_hot_exit_serialized(cx: &mut TestAppContext) {
        let (_fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;
        multi_workspace
            .update(cx, |_, window, cx| {
                let editor = view.read(cx).editor().clone();
                editor.update(cx, |editor, cx| editor.insert("x", window, cx));
                workspace.update(cx, |workspace, cx| {
                    workspace.set_random_database_id();
                    let item_id = view.entity_id().as_u64();
                    view.update(cx, |view, cx| {
                        assert!(view.serialize(workspace, item_id, true, cx).is_none());
                        assert!(view.serialize(workspace, item_id, false, cx).is_some());
                    });
                });
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_split_clones_view(cx: &mut TestAppContext) {
        let (_fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let view = open_view(cx, &project, &multi_workspace, "a.svg").await;
        set_mode(&view, SvgViewMode::Rendered, &multi_workspace, cx);

        let split = multi_workspace
            .update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    let pane = workspace.active_pane().clone();
                    workspace.split_and_clone(pane, workspace::SplitDirection::Right, window, cx)
                })
            })
            .unwrap();
        let new_pane = split.await.unwrap();
        cx.run_until_parked();

        cx.update(|cx| {
            let clone = new_pane
                .read(cx)
                .active_item()
                .and_then(|item| item.downcast::<SvgFileView>())
                .unwrap();
            assert_ne!(clone.entity_id(), view.entity_id());
            assert_eq!(clone.read(cx).mode(), SvgViewMode::Rendered);
            assert_eq!(
                clone.read(cx).buffer.entity_id(),
                view.read(cx).buffer.entity_id()
            );
        });
    }

    #[gpui::test]
    async fn test_close_dirty_asks_to_save(cx: &mut TestAppContext) {
        let (_fs, project, workspace, multi_workspace) = svg_workspace(cx).await;
        let item = open(cx, &project, &multi_workspace, "a.svg").await;
        let view = item.downcast::<SvgFileView>().unwrap();
        multi_workspace
            .update(cx, |_, window, cx| {
                let editor = view.read(cx).editor().clone();
                editor.update(cx, |editor, cx| editor.insert("x", window, cx));
                let pane = workspace.read(cx).active_pane().clone();
                pane.update(cx, |pane, cx| {
                    pane.close_active_item(&CloseActiveItem::default(), window, cx)
                })
                .detach();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
    }
}
