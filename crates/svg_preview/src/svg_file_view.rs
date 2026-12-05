use std::any::{Any, TypeId};
use std::sync::Arc;

use anyhow::Result;
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, AnyEntity, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    Font, IntoElement, ParentElement, Point, Pixels, Render, SharedString, Styled, Subscription,
    Task, Window, div,
};
use language::{Buffer, HighlightedText};
use multi_buffer::MultiBuffer;
use project::{Project, ProjectEntryId, ProjectPath};
use ui::Icon;
use workspace::item::{
    Item, ItemBufferKind, ItemEvent, ProjectItem, SaveOptions, TabContentParams,
};
use workspace::searchable::SearchableItemHandle;
use workspace::{ItemNavHistory, Pane, ToolbarItemLocation, Workspace};

use crate::svg_preview_view::SvgPreviewView;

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

/// A tab for an SVG file that shows its source, its rendering, or both.
pub struct SvgFileView {
    editor: Entity<Editor>,
    _subscriptions: Vec<Subscription>,
}

impl SvgFileView {
    pub fn editor(&self) -> &Entity<Editor> {
        &self.editor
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
        let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
        let editor_subscription =
            cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| cx.emit(event.clone()));
        Self {
            editor,
            _subscriptions: vec![editor_subscription],
        }
    }
}

impl EventEmitter<EditorEvent> for SvgFileView {}

impl Focusable for SvgFileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for SvgFileView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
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
        Some(Box::new(self.editor.clone()))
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
        self.editor
            .update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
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

    use super::SvgFileView;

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
