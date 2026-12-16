use std::{cmp, sync::Arc};

use editor::Editor;
use fuzzy::{StringMatch, StringMatchCandidate};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Task,
    Window, rems,
};
use picker::{Picker, PickerDelegate};
use ui::{Divider, HighlightedLabel, ListItem, ListItemSpacing, prelude::*};
use util::ResultExt as _;

pub(crate) type ToggleFilterValue = Arc<dyn Fn(SharedString, &mut Window, &mut App)>;

pub(crate) struct FilterOption {
    pub value: SharedString,
    pub detail: Option<SharedString>,
    pub icon: IconName,
}

/// Lists `options` once they load and toggles the one confirmed, staying open so
/// several can be picked.
pub(crate) fn multi_select_picker(
    placeholder: &'static str,
    checked: Vec<SharedString>,
    options: Task<Vec<FilterOption>>,
    on_toggle: ToggleFilterValue,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Picker<MultiSelectDelegate>> {
    cx.new(|cx| {
        let delegate = MultiSelectDelegate {
            placeholder: placeholder.into(),
            options: Vec::new(),
            matches: Vec::new(),
            selected_index: 0,
            checked,
            on_toggle,
            is_loading: true,
            _load_options: Task::ready(()),
        };
        let mut picker = Picker::uniform_list(delegate, window, cx)
            .popover()
            .initial_width(rems(24.))
            .max_height(rems(24.));
        picker.delegate._load_options = cx.spawn_in(window, async move |picker, cx| {
            let options = options.await;
            picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.options = options;
                    picker.delegate.is_loading = false;
                    picker.refresh(window, cx);
                })
                .log_err();
        });
        picker.focus(window, cx);
        picker
    })
}

pub(crate) struct MultiSelectDelegate {
    placeholder: Arc<str>,
    options: Vec<FilterOption>,
    matches: Vec<StringMatch>,
    selected_index: usize,
    checked: Vec<SharedString>,
    on_toggle: ToggleFilterValue,
    is_loading: bool,
    _load_options: Task<()>,
}

impl PickerDelegate for MultiSelectDelegate {
    type ListItem = ListItem;

    fn name() -> &'static str {
        "git graph filter"
    }

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        self.placeholder.clone()
    }

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some(if self.is_loading {
            "Loading…".into()
        } else {
            "No matches".into()
        })
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(
        &mut self,
        index: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) {
        self.selected_index = index;
    }

    fn update_matches(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<()> {
        let candidates = self
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| StringMatchCandidate::new(index, &option.value))
            .collect::<Vec<_>>();
        cx.spawn_in(window, async move |picker, cx| {
            let matches = if query.is_empty() {
                candidates
                    .into_iter()
                    .map(|candidate| StringMatch {
                        candidate_id: candidate.id,
                        string: candidate.string,
                        positions: Vec::new(),
                        score: 0.0,
                    })
                    .collect()
            } else {
                fuzzy::match_strings(
                    Arc::new(candidates),
                    &query,
                    true,
                    true,
                    10000,
                    Default::default(),
                    cx.background_executor().clone(),
                )
                .await
            };
            picker
                .update(cx, |picker, _| {
                    let delegate = &mut picker.delegate;
                    delegate.matches = matches;
                    delegate.selected_index = cmp::min(
                        delegate.selected_index,
                        delegate.matches.len().saturating_sub(1),
                    );
                })
                .log_err();
        })
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(option) = self
            .matches
            .get(self.selected_index)
            .and_then(|hit| self.options.get(hit.candidate_id))
        else {
            return;
        };
        let value = option.value.clone();
        if let Some(index) = self.checked.iter().position(|checked| *checked == value) {
            self.checked.remove(index);
        } else {
            self.checked.push(value.clone());
        }
        (self.on_toggle)(value, window, cx);
        cx.notify();
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        index: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let hit = self.matches.get(index)?;
        let option = self.options.get(hit.candidate_id)?;
        let is_checked = self.checked.contains(&option.value);

        Some(
            ListItem::new(("git-graph-filter-option", index))
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .start_slot(
                    Icon::new(if is_checked {
                        IconName::Check
                    } else {
                        option.icon
                    })
                    .size(IconSize::Small)
                    .color(if is_checked {
                        Color::Accent
                    } else {
                        Color::Muted
                    }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_between()
                        .child(
                            HighlightedLabel::new(hit.string.clone(), hit.positions.clone())
                                .truncate(),
                        )
                        .when_some(option.detail.clone(), |this, detail| {
                            this.child(
                                Label::new(detail)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                        }),
                ),
        )
    }
}

pub(crate) type ApplyDateFilter =
    Arc<dyn Fn(Option<SharedString>, Option<SharedString>, &mut Window, &mut App)>;

const DATE_PRESETS: [(&str, &str); 4] = [
    ("Last 24 Hours", "24 hours ago"),
    ("Last 7 Days", "7 days ago"),
    ("Last 30 Days", "30 days ago"),
    ("Last Year", "1 year ago"),
];

/// Takes the dates as git reads them, so a preset is just `--since` with a relative
/// date and stays relative across sessions.
pub(crate) struct DateFilterPopover {
    since: Entity<Editor>,
    until: Entity<Editor>,
    on_apply: ApplyDateFilter,
    focus_handle: FocusHandle,
}

impl DateFilterPopover {
    pub(crate) fn new(
        since: Option<SharedString>,
        until: Option<SharedString>,
        on_apply: ApplyDateFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let date_editor = |placeholder: &str,
                           text: Option<SharedString>,
                           window: &mut Window,
                           cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(placeholder, window, cx);
                if let Some(text) = text {
                    editor.set_text(text.as_ref(), window, cx);
                }
                editor
            })
        };
        let since = date_editor("2026-11-01 or 2 weeks ago", since, window, cx);
        let until = date_editor("Now", until, window, cx);
        since.focus_handle(cx).focus(window, cx);
        Self {
            since,
            until,
            on_apply,
            focus_handle: cx.focus_handle(),
        }
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let date = |editor: &Entity<Editor>, cx: &App| {
            let text = editor.read(cx).text(cx);
            let text = text.trim();
            (!text.is_empty()).then(|| SharedString::from(text.to_owned()))
        };
        let since = date(&self.since, cx);
        let until = date(&self.until, cx);
        (self.on_apply)(since, until, window, cx);
        cx.emit(DismissEvent);
    }

    fn apply_preset(&mut self, since: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        (self.on_apply)(Some(since.into()), None, window, cx);
        cx.emit(DismissEvent);
    }

    fn render_date_field(
        label: &'static str,
        editor: &Entity<Editor>,
        cx: &App,
    ) -> impl IntoElement {
        v_flex()
            .gap_1()
            .child(Label::new(label).size(LabelSize::Small).color(Color::Muted))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().editor_background)
                    .child(editor.clone()),
            )
    }
}

impl EventEmitter<DismissEvent> for DateFilterPopover {}

impl Focusable for DateFilterPopover {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DateFilterPopover {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("GitGraphDateFilter")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| this.apply(window, cx)))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .w(rems(18.))
            .p_1()
            .gap_1()
            .elevation_2(cx)
            .children(DATE_PRESETS.iter().map(|(label, since)| {
                ListItem::new(*label)
                    .inset(true)
                    .spacing(ListItemSpacing::Sparse)
                    .child(Label::new(*label))
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.apply_preset(since, window, cx)
                        }),
                    )
            }))
            .child(Divider::horizontal())
            .child(
                v_flex()
                    .p_1()
                    .gap_2()
                    .child(Self::render_date_field("Since", &self.since, cx))
                    .child(Self::render_date_field("Until", &self.until, cx))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("git-graph-apply-date-filter", "Apply").on_click(
                                cx.listener(|this, _, window, cx| this.apply(window, cx)),
                            ),
                        ),
                    ),
            )
    }
}
