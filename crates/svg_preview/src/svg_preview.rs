use gpui::{App, actions};
use workspace::Workspace;

pub mod svg_file_view;
pub mod svg_preview_view;

pub use zed_actions::preview::svg::{OpenPreview, OpenPreviewToTheSide};

actions!(
    svg,
    [
        /// Opens a following SVG preview that syncs with the editor.
        OpenFollowingPreview,
        /// Shows only the source of the SVG file.
        ShowText,
        /// Shows the source and the rendered SVG side by side.
        ShowSplit,
        /// Shows only the rendered SVG.
        ShowRendered
    ]
);

pub fn init(cx: &mut App) {
    workspace::register_project_item::<svg_file_view::SvgFileView>(cx);
    workspace::register_serializable_item::<svg_file_view::SvgFileView>(cx);
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        crate::svg_preview_view::SvgPreviewView::register(workspace, window, cx);
    })
    .detach();
}
