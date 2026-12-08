use std::{ops::Range, time::Duration};

use gpui::{
    AnyElement, Context, Entity, IntoElement, Pixels, Render, SharedString, Task, WeakEntity,
    Window, anchored, deferred, point, px,
};
use language::{Bias, Buffer, LanguageName, OffsetRangeExt as _, Point, SymbolKind, ToPoint as _};
use markdown::{CopyButtonVisibility, HoveredWord, Markdown, MarkdownElement};
use project::{Project, Symbol, lsp_store::SymbolLocation};
use ui::prelude::*;
use util::ResultExt as _;

use crate::{
    Editor,
    hover_popover::{hide_hover, hover_markdown_style},
};

const RESOLVE_DELAY: Duration = Duration::from_millis(350);
// Gives the mouse time to travel from the word into the nested popover.
const HIDE_DELAY: Duration = Duration::from_millis(300);
const MAX_DECLARATION_LINES: u32 = 25;
const MAX_LEADING_LINES: u32 = 30;
// When a snippet has to be cut, at most this many lines above the declaration
// line are kept, so the declaration itself is always shown.
const MAX_LEADING_LINES_WHEN_TRUNCATED: u32 = 10;
const FALLBACK_DECLARATION_LINES: u32 = 10;

pub struct TypeDeclarationPreview {
    editor: WeakEntity<Editor>,
    project: Entity<Project>,
    hovered_word: Option<WordOccurrence>,
    declaration: Option<Declaration>,
    popover_hovered: bool,
    resolve_task: Option<Task<()>>,
    hide_task: Option<Task<()>>,
}

#[derive(Clone, PartialEq)]
struct WordOccurrence {
    text: SharedString,
    source_range: Range<usize>,
}

impl From<&HoveredWord> for WordOccurrence {
    fn from(word: &HoveredWord) -> Self {
        Self {
            text: word.text.clone(),
            source_range: word.source_range.clone(),
        }
    }
}

struct Declaration {
    word: WordOccurrence,
    markdown: Entity<Markdown>,
    buffer: Entity<Buffer>,
    point: Point,
    location: SharedString,
    // In window coordinates.
    position: gpui::Point<Pixels>,
}

struct ResolvedDeclaration {
    buffer: Entity<Buffer>,
    point: Point,
    code: String,
    language: Option<LanguageName>,
    location: String,
}

impl TypeDeclarationPreview {
    pub fn new(editor: WeakEntity<Editor>, project: Entity<Project>) -> Self {
        Self {
            editor,
            project,
            hovered_word: None,
            declaration: None,
            popover_hovered: false,
            resolve_task: None,
            hide_task: None,
        }
    }

    pub fn hover_word(
        &mut self,
        word: Option<HoveredWord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only words in code spans and code blocks can name a type; resolving
        // prose would send a workspace symbol request for every word.
        let word = word.filter(|word| word.in_code);
        let occurrence = word.as_ref().map(WordOccurrence::from);
        if occurrence == self.hovered_word {
            return;
        }
        self.hovered_word = occurrence.clone();
        self.resolve_task = None;

        // Leaving the word (possibly towards the nested popover): hide after a
        // grace period unless the popover itself gets hovered.
        if self.declaration.is_some() {
            self.schedule_hide(cx);
        }

        let (Some(word), Some(occurrence)) = (word, occurrence) else {
            return;
        };
        if let Some(declaration) = self.declaration.as_mut()
            && declaration.word.text == word.text
        {
            if declaration.word != occurrence {
                declaration.word = occurrence;
                declaration.position = word.position;
                cx.notify();
            }
            self.hide_task = None;
            return;
        }

        let project = self.project.clone();
        self.resolve_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RESOLVE_DELAY).await;
            let Some(resolved) = resolve_declaration(project.clone(), &word.text, cx)
                .await
                .log_err()
                .flatten()
            else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.hovered_word.as_ref() != Some(&occurrence) {
                    return;
                }
                let language_registry = project.read(cx).languages().clone();
                let markdown = cx.new(|cx| {
                    Markdown::new(
                        fenced_code_block(&resolved.code).into(),
                        Some(language_registry),
                        resolved.language,
                        cx,
                    )
                });
                this.declaration = Some(Declaration {
                    word: occurrence,
                    markdown,
                    buffer: resolved.buffer,
                    point: resolved.point,
                    location: resolved.location.into(),
                    position: word.position,
                });
                this.hide_task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn schedule_hide(&mut self, cx: &mut Context<Self>) {
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIDE_DELAY).await;
            this.update(cx, |this, cx| {
                let still_on_word = this.declaration.as_ref().is_some_and(|declaration| {
                    this.hovered_word
                        .as_ref()
                        .is_some_and(|word| word.text == declaration.word.text)
                });
                if !this.popover_hovered && !still_on_word {
                    this.declaration = None;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn open_declaration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(declaration) = self.declaration.take() else {
            return;
        };
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let workspace = editor.update(cx, |editor, cx| {
            hide_hover(editor, cx);
            editor.workspace()
        });
        let Some(workspace) = workspace else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            let target = workspace.open_project_item::<Editor>(
                None,
                declaration.buffer,
                true,
                true,
                true,
                true,
                window,
                cx,
            );
            target.update(cx, |editor, cx| {
                editor.go_to_singleton_buffer_point(declaration.point, window, cx);
            });
        });
    }
}

impl Render for TypeDeclarationPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(declaration) = self.declaration.as_ref() else {
            return div().into_any_element();
        };
        let editor = self.editor.clone();
        let popover: AnyElement = div()
            .id("type-declaration-popover")
            .occlude()
            .elevation_2(cx)
            .max_w(rems(40.))
            .max_h(rems(24.))
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .cursor_pointer()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.popover_hovered = *hovered;
                if *hovered {
                    // On its way here the mouse may have crossed another word,
                    // whose pending lookup would replace this declaration.
                    this.resolve_task = None;
                    this.hide_task = None;
                    this.hovered_word = this
                        .declaration
                        .as_ref()
                        .map(|declaration| declaration.word.clone());
                } else {
                    // Coming back onto the word reports it again and cancels the hide.
                    this.hovered_word = None;
                    this.schedule_hide(cx);
                }
            }))
            // Keep the parent hover popover alive while the mouse is over us,
            // and don't let the move reach the editor (which would dismiss it).
            .on_mouse_move(move |_, _, cx| {
                editor
                    .update(cx, |editor, _| {
                        editor.hover_state.closest_mouse_distance = Some(px(0.));
                        editor.hover_state.hiding_delay_task = None;
                    })
                    .ok();
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, window, cx| {
                // Releasing the mouse after selecting text is not a click.
                let has_selection = this
                    .declaration
                    .as_ref()
                    .is_some_and(|declaration| declaration.markdown.read(cx).has_selection());
                if !has_selection {
                    this.open_declaration(window, cx);
                }
            }))
            .child(
                Label::new(declaration.location.clone())
                    .size(LabelSize::Small)
                    .color(Color::Accent),
            )
            .child(
                MarkdownElement::new(
                    declaration.markdown.clone(),
                    hover_markdown_style(window, cx),
                )
                .code_block_renderer(markdown::CodeBlockRenderer::Default {
                    copy_button_visibility: CopyButtonVisibility::Hidden,
                    wrap_button_visibility: markdown::WrapButtonVisibility::Hidden,
                    border: false,
                }),
            )
            .into_any_element();

        deferred(
            anchored()
                .position(declaration.position + point(px(0.), px(16.)))
                .snap_to_window_with_margin(px(8.))
                .child(popover),
        )
        .with_priority(2)
        .into_any_element()
    }
}

fn is_type_kind(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Interface
            | SymbolKind::Enum
            | SymbolKind::TypeParameter
    )
}

fn pick_type_symbol(symbols: Vec<Symbol>, name: &str) -> Option<Symbol> {
    symbols
        .into_iter()
        .filter(|symbol| symbol.name == name && is_type_kind(symbol.kind))
        .min_by_key(|symbol| !matches!(symbol.path, SymbolLocation::InProject(_)))
}

async fn resolve_declaration(
    project: Entity<Project>,
    name: &str,
    cx: &mut gpui::AsyncApp,
) -> anyhow::Result<Option<ResolvedDeclaration>> {
    let symbols = project
        .update(cx, |project, cx| project.symbols(name, cx))
        .await?;
    let Some(symbol) = pick_type_symbol(symbols, name) else {
        return Ok(None);
    };
    let buffer = project
        .update(cx, |project, cx| {
            project.open_buffer_for_symbol(&symbol, cx)
        })
        .await?;
    // A buffer that was just opened may not be parsed yet, and without a
    // syntax tree there is no outline to take the item's extent from.
    buffer
        .read_with(cx, |buffer, _| buffer.parsing_idle())
        .await;
    let path_style = project.read_with(cx, |project, cx| project.path_style(cx));
    Ok(Some(buffer.read_with(cx, |opened_buffer, _| {
        let snapshot = opened_buffer.snapshot();
        let position = snapshot.clip_point_utf16(symbol.range.start, Bias::Left);
        let point = snapshot.point_utf16_to_point(position);

        // The outline knows the item's full extent; without one (e.g. no outline
        // query for the language) we fall back to a fixed number of lines.
        let items = snapshot.symbols_containing(point, None);
        let item = items
            .iter()
            .rev()
            .find(|item| {
                let selection = item.selection_range.to_point(&snapshot);
                selection.start.row <= point.row && point.row <= selection.end.row
            })
            .or(items.last());
        let item_rows = item.map(|item| {
            let range = item.range.to_point(&snapshot);
            let start = item
                .annotation_range
                .as_ref()
                .map_or(range.start.row, |annotation| {
                    annotation
                        .start
                        .to_point(&snapshot)
                        .row
                        .min(range.start.row)
                });
            start..range.end.row
        });
        let rows = item_rows.unwrap_or(point.row..point.row + FALLBACK_DECLARATION_LINES - 1);
        let rows = leading_annotation_start(rows.start, |row| {
            snapshot
                .text_for_range(Point::new(row, 0)..Point::new(row, snapshot.line_len(row)))
                .collect()
        })..rows.end;
        let (rows, truncated_start, truncated_end) =
            snippet_rows(rows, point.row, snapshot.max_point().row);
        let end = Point::new(rows.end, snapshot.line_len(rows.end));
        let mut code = dedent(
            &snapshot
                .text_for_range(Point::new(rows.start, 0)..end)
                .collect::<String>(),
        );
        if truncated_start {
            code.insert_str(0, "…\n");
        }
        if truncated_end {
            code.push_str("\n…");
        }

        let location = match &symbol.path {
            SymbolLocation::InProject(path) => path.path.display(path_style).into_owned(),
            SymbolLocation::OutsideProject { abs_path, .. } => {
                abs_path.to_string_lossy().into_owned()
            }
        };
        ResolvedDeclaration {
            buffer: buffer.clone(),
            point,
            code,
            language: opened_buffer.language().map(|language| language.name()),
            location: format!("{location}:{}", point.row + 1),
        }
    })))
}

// Outline items don't include the doc comments, attributes and decorators
// attached to them, so walk up over those lines too.
fn leading_annotation_start(item_start: u32, line: impl Fn(u32) -> String) -> u32 {
    let is_annotation = |text: &str| {
        let text = text.trim_start();
        // Inner docs (`//!`, `/*!`) describe the enclosing module, not the item.
        if text.starts_with("//!") || text.starts_with("/*!") {
            return false;
        }
        // Bare `#` is left out: it starts C preprocessor lines, not annotations.
        ["//", "/*", "*/", "* ", "#[", "@"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
            || text == "*"
    };
    let mut start = item_start;
    while start > 0 && item_start - start < MAX_LEADING_LINES && is_annotation(&line(start - 1)) {
        start -= 1;
    }
    start
}

/// Caps `rows` at [`MAX_DECLARATION_LINES`] while keeping `symbol_row` in view.
/// Returns the rows to show and whether lines were cut from the start and the end.
fn snippet_rows(rows: Range<u32>, symbol_row: u32, max_row: u32) -> (Range<u32>, bool, bool) {
    let end = rows.end.max(symbol_row).min(max_row);
    let mut start = rows.start.min(symbol_row);
    let truncated_start = end - start + 1 > MAX_DECLARATION_LINES
        && symbol_row - start > MAX_LEADING_LINES_WHEN_TRUNCATED;
    if truncated_start {
        start = symbol_row - MAX_LEADING_LINES_WHEN_TRUNCATED;
    }
    let last_allowed = start + MAX_DECLARATION_LINES - 1;
    if end > last_allowed {
        (start..last_allowed, truncated_start, true)
    } else {
        (start..end, truncated_start, false)
    }
}

fn dedent(code: &str) -> String {
    let indent = code
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    code.lines()
        .map(|line| line.get(indent..).unwrap_or(line.trim_start()))
        .collect::<Vec<_>>()
        .join("\n")
}

// The fence must be longer than any backtick run in the code, or the code
// could close it early.
fn fenced_code_block(code: &str) -> String {
    let longest_run = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest_run + 1).max(3));
    format!("{fence}\n{code}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editor_tests::init_test, test::editor_lsp_test_context::EditorLspTestContext};
    use gpui::TestAppContext;
    use indoc::indoc;

    fn word(text: &str) -> Option<HoveredWord> {
        word_at(text, 0, true)
    }

    fn word_at(text: &str, source_start: usize, in_code: bool) -> Option<HoveredWord> {
        Some(HoveredWord {
            text: text.to_string().into(),
            source_range: source_start..source_start + text.len(),
            position: point(px(10.), px(10. + source_start as f32)),
            in_code,
        })
    }

    #[allow(deprecated)]
    fn lsp_symbol(
        name: &str,
        kind: lsp::SymbolKind,
        uri: &lsp::Uri,
        range: lsp::Range,
    ) -> lsp::SymbolInformation {
        lsp::SymbolInformation {
            name: name.to_string(),
            kind,
            tags: None,
            deprecated: None,
            container_name: None,
            location: lsp::Location::new(uri.clone(), range),
        }
    }

    #[gpui::test]
    async fn test_type_declaration_preview(cx: &mut TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorLspTestContext::new_rust(
            lsp::ServerCapabilities {
                workspace_symbol_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        cx.set_state(indoc! {"
            fn unrelated() {}

            /// A foo.
            #[derive(Debug)]
            pub struct Foo {
                a: u32,
            }

            fn bar() {}ˇ
        "});

        let uri = cx.buffer_lsp_url.clone();
        let foo_range = cx.lsp_range(indoc! {"
            fn unrelated() {}

            /// A foo.
            #[derive(Debug)]
            pub struct «Foo» {
                a: u32,
            }

            fn bar() {}
        "});
        let bar_range = cx.lsp_range(indoc! {"
            fn unrelated() {}

            /// A foo.
            #[derive(Debug)]
            pub struct Foo {
                a: u32,
            }

            fn «bar»() {}
        "});
        let symbols = vec![
            lsp_symbol("Foo", lsp::SymbolKind::STRUCT, &uri, foo_range),
            // A fuzzy match the server might return, which must be ignored.
            lsp_symbol("FooBar", lsp::SymbolKind::STRUCT, &uri, foo_range),
            lsp_symbol("bar", lsp::SymbolKind::FUNCTION, &uri, bar_range),
        ];
        cx.set_request_handler::<lsp::WorkspaceSymbolRequest, _, _>(move |_, _, _| {
            let symbols = symbols.clone();
            async move { Ok(Some(lsp::WorkspaceSymbolResponse::Flat(symbols))) }
        });

        let project = cx.update_editor(|editor, _, _| editor.project.clone().unwrap());
        let editor = cx.editor.downgrade();
        let preview = (**cx).new(|_| TypeDeclarationPreview::new(editor, project));

        // Resting on a type shows its declaration, with docs and attributes.
        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.hover_word(word("Foo"), window, cx)
        });
        cx.executor().advance_clock(RESOLVE_DELAY * 2);
        cx.run_until_parked();
        preview.read_with(&**cx, |preview, cx| {
            let declaration = preview.declaration.as_ref().expect("declaration shown");
            assert_eq!(declaration.location.as_ref(), "dir/file.rs:5");
            assert_eq!(declaration.point, Point::new(4, 11));
            assert_eq!(
                declaration.markdown.read(cx).source().as_ref(),
                "```\n/// A foo.\n#[derive(Debug)]\npub struct Foo {\n    a: u32,\n}\n```"
            );
        });

        // A function is not a type: the preview goes away after the grace period.
        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.hover_word(word("bar"), window, cx)
        });
        cx.executor().advance_clock(RESOLVE_DELAY * 2);
        cx.run_until_parked();
        preview.read_with(&**cx, |preview, _| assert!(preview.declaration.is_none()));

        // Leaving the word briefly (e.g. towards the popover) keeps it visible
        // as long as the mouse comes back within the grace period.
        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.hover_word(word("Foo"), window, cx)
        });
        cx.executor().advance_clock(RESOLVE_DELAY * 2);
        cx.run_until_parked();
        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.hover_word(None, window, cx);
            preview.popover_hovered = true;
        });
        cx.executor().advance_clock(HIDE_DELAY * 2);
        cx.run_until_parked();
        preview.read_with(&**cx, |preview, _| assert!(preview.declaration.is_some()));

        // The same type elsewhere in the hover moves the preview there.
        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.popover_hovered = false;
            preview.hover_word(word_at("Foo", 40, true), window, cx)
        });
        preview.read_with(&**cx, |preview, _| {
            let declaration = preview.declaration.as_ref().expect("declaration shown");
            assert_eq!(declaration.word.source_range, 40..43);
            assert_eq!(declaration.position, point(px(10.), px(50.)));
        });
    }

    #[gpui::test]
    async fn test_type_declaration_preview_ignores_prose(cx: &mut TestAppContext) {
        init_test(cx, |_| {});
        let mut cx = EditorLspTestContext::new_rust(
            lsp::ServerCapabilities {
                workspace_symbol_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            cx,
        )
        .await;
        let mut requests =
            cx.set_request_handler::<lsp::WorkspaceSymbolRequest, _, _>(|_, _, _| async move {
                Ok(Some(lsp::WorkspaceSymbolResponse::Flat(Vec::new())))
            });

        let project = cx.update_editor(|editor, _, _| editor.project.clone().unwrap());
        let editor = cx.editor.downgrade();
        let preview = (**cx).new(|_| TypeDeclarationPreview::new(editor, project));

        preview.update_in(&mut **cx, |preview, window, cx| {
            preview.hover_word(word_at("returns", 0, false), window, cx)
        });
        cx.executor().advance_clock(RESOLVE_DELAY * 2);
        cx.run_until_parked();
        assert!(requests.try_recv().is_err(), "no symbol request for prose");
        preview.read_with(&**cx, |preview, _| {
            assert!(preview.hovered_word.is_none());
            assert!(preview.resolve_task.is_none());
        });
    }

    #[test]
    fn snippet_rows_uses_item_extent_and_caps_it() {
        assert_eq!(snippet_rows(3..7, 3, 100), (3..7, false, false));
        assert_eq!(
            snippet_rows(0..200, 0, 300),
            (0..MAX_DECLARATION_LINES - 1, false, true)
        );
        // Clamped to the buffer.
        assert_eq!(snippet_rows(5..14, 5, 7), (5..7, false, false));
        // Long docs above the declaration: the declaration line stays in view.
        assert_eq!(
            snippet_rows(0..40, 28, 100),
            (28 - MAX_LEADING_LINES_WHEN_TRUNCATED..40, true, false)
        );
        // Docs that fit are kept whole.
        assert_eq!(snippet_rows(0..20, 15, 100), (0..20, false, false));
    }

    #[test]
    fn leading_annotations_are_included() {
        let lines = [
            "fn other() {}",
            "",
            "/// Docs.",
            "#[derive(Debug)]",
            "pub struct Foo {",
        ];
        let line = |row: u32| lines[row as usize].to_string();
        assert_eq!(leading_annotation_start(4, line), 2);
        // Stops at a blank line / code; nothing above row 0.
        assert_eq!(leading_annotation_start(0, line), 0);
        let java = [
            "}",
            "  /**",
            "   * Docs.",
            "   */",
            "  @Entity",
            "  class Foo {",
        ];
        assert_eq!(
            leading_annotation_start(5, |row| java[row as usize].to_string()),
            1
        );
        let c_header = ["#include <a.h>", "#define X 1", "struct Foo {"];
        assert_eq!(
            leading_annotation_start(2, |row| c_header[row as usize].to_string()),
            2
        );
        let rust_module = ["//! Module docs.", "/// Docs.", "pub struct Foo;"];
        assert_eq!(
            leading_annotation_start(2, |row| rust_module[row as usize].to_string()),
            1
        );
        let pointer_code = ["*pointer = 0;", "struct Foo {"];
        assert_eq!(
            leading_annotation_start(1, |row| pointer_code[row as usize].to_string()),
            1
        );
    }

    #[test]
    fn dedent_removes_common_indentation() {
        assert_eq!(
            dedent("    struct Foo {\n        a: u32,\n\n    }"),
            "struct Foo {\n    a: u32,\n\n}"
        );
    }

    #[test]
    fn fence_survives_backticks_in_code() {
        assert_eq!(fenced_code_block("a"), "```\na\n```");
        assert_eq!(
            fenced_code_block("/// ```\n/// x\n/// ```"),
            "````\n/// ```\n/// x\n/// ```\n````"
        );
    }
}
