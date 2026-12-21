# Changes compared to upstream

What this fork does differently from [zed-industries/zed](https://github.com/zed-industries/zed).
When a change is added, altered or dropped (for example because upstream now has it),
update this file in the same branch. The exact commits are in `git log upstream-sync..main`.

## Git blame

- Coloring of blame entries by commit age: `"git": { "blame": { "age_coloring": … } }`,
  one of `"none"` (default), `"commit"`, `"heatmap"`, `"gradient"`.
  - Based on [zed-industries/zed#61520](https://github.com/zed-industries/zed/pull/61520) by Ruslan Semagin.
  - Added here: the `gradient` mode and the missing dropdown in the Settings UI.
- The short commit SHA can be hidden: `"git": { "blame": { "show_sha": false } }`.
- "Close Git Blame" in the context menu of the blame gutter.

## Git history

- "View History for Selection" in the editor context menu (`git: file history for selection`):
  the commits that changed the selected lines (`git log -L`), shown in the Git Graph.
  Unsaved and uncommitted edits are mapped back to the committed lines.
  - Based on [zed-industries/zed#62810](https://github.com/zed-industries/zed/pull/62810)
    by Sergey Afonin, open upstream.
  - Added here: this action and "View File History" are unavailable in ignored and
    untracked files, which have no history.

## Show diff

- New action `workspace::ShowDiff` picks what to compare from the selection in the focused panel.
  The JetBrains keymap for Linux and Windows binds `ctrl-d` to it in both panels.
  - Project panel: a changed file is compared with the last commit, two selected files with each
    other, and of three or more each changed one with the last commit. Without changes a short
    message is shown. Also "Show Diff" in the context menu of a changed file.
  - Git panel: the same as "Open File Diff" in its context menu.
- `project_panel::CompareMarkedFiles` works only with exactly two marked files. Upstream compares
  the last two when more are marked.
  - Written here. Upstream has only a Discussion,
    [zed-industries/zed#67757](https://github.com/zed-industries/zed/discussions/67757).

## Jump to source

- New action `editor::JumpToSource` opens the file shown in any diff at the line under the cursor,
  in a regular tab. The JetBrains keymaps bind `f4` to it in diff views (key context `DiffEditor`,
  new on `SplittableEditor`).
  - Diffs of changes: the working file; from the left side, at the corresponding line.
  - Comparing two files: each side opens its own file. Comparing with the clipboard: only the
    right side opens.
  - Commit and stash views: the file as it is now, with the line followed through the changes
    made since the commit, unsaved ones included. A changed or deleted line lands next to where
    it was. A file that no longer exists shows a message; renames are not followed.
  - `editor::OpenExcerpts` and "Open File in Project" are unchanged.
  - Written here. Upstream [zed-industries/zed#66332](https://github.com/zed-industries/zed/pull/66332)
    (open) opens the project file from a commit at the same line number, without following later
    changes.

## Hover popovers

- Resting the mouse on a type name inside a hover popover opens a nested popover with
  that type's declaration, including doc comments and attributes. Clicking it jumps to
  the declaration. Types the language server doesn't return from `workspace/symbol`
  get no preview.
  - Taken from [zed-industries/zed#66593](https://github.com/zed-industries/zed/pull/66593)
    by makivlach, closed upstream.
  - Changed here: only words in code spans and code blocks are looked up, not prose; a
    long doc comment is cut so the declaration line stays visible; text in the preview
    can be selected without jumping away.

## Editing

- Duplicating a selection (`editor: duplicate selection`, `ctrl-d` in the JetBrains keymap)
  inserts the copy before the selection, so the selection moves with the original text and
  the duplication is visible, as in JetBrains IDEs. Whole-line duplication is unchanged.
  - Written here, sent upstream as
    [zed-industries/zed#68054](https://github.com/zed-industries/zed/pull/68054)
    (fixes zed-industries/zed#46353). Drop it from this list once that is merged.

## Git Graph

- Branch filter in the graph toolbar: a searchable list of local and remote branches where
  several can be checked; the graph then shows only commits reachable from them. The filter
  is kept with the graph tab, and a `×` button shows all branches again.
  - Taken from [zed-industries/zed#63851](https://github.com/zed-industries/zed/pull/63851)
    by Viacheslav Solomin, open upstream.
  - Added here: "Show Only This Branch" in the context menu of a branch label; branches that
    no longer exist are skipped, and when none is left the graph shows all branches.
- User, Date and Paths filters next to the branch filter, as in JetBrains IDEs. They combine
  with each other and with the branch filter, and are kept with the graph tab.
  - User: the authors of the history, the current user first and then by commit count; several
    can be checked. Not shown in remote projects, which have no request to list authors.
  - Date: Last 24 Hours / 7 Days / 30 Days / Year, or Since and Until in any form git reads,
    such as `2026-11-01` or `2 weeks ago`; presets stay relative after a restart.
  - Paths: the project's files and folders; several can be checked.
  - Hidden commits are collapsed: each shown commit is linked to its nearest shown ancestors,
    so the graph stays connected (`git log --author` alone would leave the lines broken).
    A filtered graph loads at once instead of streaming.
  - Written here. Upstream has only Discussions (#59144, #66834); an `author:` search query,
    zed-industries/zed#61443, was closed. `GitLogSource` gains a `filtered` oneof field (7).
- The commit context menu, in the Git Graph and in the Git panel's history, runs git on the
  commit, as in JetBrains IDEs: Checkout Revision (detached HEAD), New Branch… (optionally
  checked out), Cherry-Pick, Revert Commit, and Reset Current Branch to Here… with Soft, Mixed,
  Hard or Keep. A merge commit is cherry-picked or reverted against its first parent. When a
  cherry-pick or revert stops on conflicts, a toast offers to abort it.
  - Inspired by [zed-industries/zed#53316](https://github.com/zed-industries/zed/pull/53316),
    closed upstream; written here.
  - The new `GitCommitOperation` proto message uses ids 10001–10002, far from upstream's.

## Search Everywhere

- One picker for classes, files, symbols, actions and text, with tabs to narrow the scope
  (`search_everywhere: toggle`). An empty query lists recently opened files.
  The JetBrains keymap binds double Shift to it instead of the command palette.
  - Taken from [zed-industries/zed#66592](https://github.com/zed-industries/zed/pull/66592)
    by makivlach, open upstream.
- A single-line selection in the focused editor or terminal becomes the query when it
  opens. Multi-line selections are ignored, and the word under the cursor is not used.
- A toggle in the query field (`search::ToggleIncludeIgnored`, `ctrl-shift-i`) also searches
  gitignored files in the Files and Text tabs. The toggle is remembered until Zed restarts.
- The query field has a border, like the project search query field.
- The result list shows a scrollbar.

## SVG and Markdown files

- They open in a single tab with Text, Split and Rendered modes, switched from the
  quick action bar or with the `file_preview: show text`, `show split` and
  `show rendered` actions.
- SVG files start in Split mode. Markdown files start in Text mode, or in Rendered
  mode when `open_markdown_files_in_preview` is on. New tabs then use the mode chosen last.
- In Split mode the rendered Markdown follows the editor's scroll position.
- In Rendered mode the editor buttons of the quick action bar are disabled, except the
  search button for Markdown, which searches the rendered text.
- The shared tab lives in the `file_preview` crate; `editor` and `workspace` have
  small changes so that these tabs are restored after a restart.

## Image viewer

- An image can be dragged (with the mouse or the scroll wheel) only along an axis on which
  it is larger than the tab. It stops at its edges, so no empty space appears next to it.
  Along an axis on which it fits, it stays centered, also after zooming out or resizing.
- Scrollbars appear along those axes and follow the editor's `scrollbar.show` setting.
- The hand cursor is shown only when there is somewhere to drag.
- The rendered SVG (Rendered and Split modes, and the SVG preview tab) zooms and scrolls
  the same way, with the same toolbar controls, keys and checkerboard background. After a
  zoom it is rendered again at that zoom, so it stays sharp; the bitmap is capped at 8192
  pixels on its longest side. Addresses
  [zed-industries/zed#54802](https://github.com/zed-industries/zed/issues/54802).
  - The zoom and scroll handling is shared: `ImageViewport` in the `image_viewer` crate.
    Items return it from `act_as_type`, which is how the toolbar finds it.

## Project panel

- Optional toolbar to expand all, collapse all and reveal the active file:
  `"project_panel": { "show_toolbar": true }`.
  - Based on [zed-industries/zed#64487](https://github.com/zed-industries/zed/pull/64487)
    by MikeLINGxZ, closed upstream without review.
  - Added here: the buttons are split into a left and a right group.
- Alternative navigation mode: `"project_panel": { "navigation_mode": "alternative" }`.
  No preview tabs; a click only moves the cursor, a double click or Enter opens;
  left and right collapse, expand and move through folders.
  - The cursor is drawn like a marked entry, also when the panel isn't focused. The active tab
    neither moves it nor is highlighted, so `auto_reveal_entries` has no effect.
  - Collapsing a folder collapses all folders inside it, as asked for in
    [zed-industries/zed#56369](https://github.com/zed-industries/zed/discussions/56369).

## Repository

- Own `README.md`.
- Removed from `AGENTS.md` the rule that made agents add a notice to `README.md`.
- A Claude Code skill, `.claude/skills/sync-upstream`, for merging upstream into the fork.
- Nightly Linux build published as the `latest` and `prev` releases
  (`.github/workflows/build_personal.yml`), installed with `script/install-fork`.
- `script/install-fork` makes the desktop entry use the `zed` icon of the system icon theme.
  The bundled image is copied to `~/.local/share/icons/hicolor` for themes without one.
  The window icon the app sets itself and the About window always use the bundled one.
- Removed all upstream GitHub Actions workflows; `build_personal.yml` is the only one.
  Disabling them did not last: some became enabled again when a pull request was opened.
