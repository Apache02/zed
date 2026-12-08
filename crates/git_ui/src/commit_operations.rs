use anyhow::{Result, anyhow};
use editor::Editor;
use git::{
    Oid, normalize_branch_name,
    repository::{CommitOperation, CommitOperationOutcome, ResetMode},
};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Role, SharedString,
    WeakEntity, Window,
};
use menu::{Cancel, Confirm};
use notifications::status_toast::StatusToast;
use project::git_store::Repository;
use ui::{Checkbox, ChoiceCard, KeyBinding, ToggleState, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace, notifications::DetachAndPromptErr as _};

/// Runs a commit operation and reports the result: a toast when it is done, a toast with an
/// "Abort" button when a cherry-pick or revert stops on conflicts, and an error prompt
/// otherwise.
pub(crate) fn run_commit_operation(
    operation: CommitOperation,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let failure_title = failure_title(&operation);
    let done_message = done_message(&operation);
    let abort_operation = match &operation {
        CommitOperation::CherryPick { .. } => Some(CommitOperation::AbortCherryPick),
        CommitOperation::Revert { .. } => Some(CommitOperation::AbortRevert),
        _ => None,
    };
    let stopped_message = stopped_message(&operation);

    let task = cx.spawn(async move |cx| -> Result<()> {
        let outcome = repository
            .update(cx, |repository, _| {
                repository.run_commit_operation(operation)
            })
            .await
            .map_err(|_| anyhow!("Operation was canceled"))??;

        workspace
            .update(cx, |workspace, cx| {
                let toast = match (outcome, abort_operation) {
                    (CommitOperationOutcome::Stopped, Some(abort_operation)) => {
                        let repository = repository.clone();
                        let workspace = cx.weak_entity();
                        StatusToast::new(stopped_message, cx, move |toast, _| {
                            toast
                                .icon(
                                    Icon::new(IconName::Warning)
                                        .size(IconSize::Small)
                                        .color(Color::Warning),
                                )
                                .auto_dismiss(false)
                                .dismiss_button(true)
                                .action("Abort", move |window, cx| {
                                    run_commit_operation(
                                        abort_operation.clone(),
                                        repository.clone(),
                                        workspace.clone(),
                                        window,
                                        cx,
                                    );
                                })
                        })
                    }
                    _ => StatusToast::new(done_message, cx, |toast, _| toast),
                };
                workspace.toggle_status_toast(toast, cx);
            })
            .log_err();
        Ok(())
    });
    task.detach_and_prompt_err(failure_title, window, cx, |error, _, _| {
        Some(error.to_string())
    });
}

fn short(commit: &str) -> String {
    commit
        .parse::<Oid>()
        .map(|oid| oid.display_short())
        .unwrap_or_else(|_| commit.to_string())
}

fn failure_title(operation: &CommitOperation) -> &'static str {
    match operation {
        CommitOperation::CheckoutRevision { .. } => "Failed to check out the revision",
        CommitOperation::CreateBranch { .. } => "Failed to create the branch",
        CommitOperation::CherryPick { .. } => "Failed to cherry-pick",
        CommitOperation::Revert { .. } => "Failed to revert the commit",
        CommitOperation::AbortCherryPick => "Failed to abort the cherry-pick",
        CommitOperation::AbortRevert => "Failed to abort the revert",
    }
}

fn done_message(operation: &CommitOperation) -> String {
    match operation {
        CommitOperation::CheckoutRevision { commit } => format!("Checked out {}", short(commit)),
        CommitOperation::CreateBranch {
            commit,
            name,
            checkout,
        } => {
            let verb = if *checkout {
                "Created and checked out"
            } else {
                "Created"
            };
            format!("{verb} branch \"{name}\" at {}", short(commit))
        }
        CommitOperation::CherryPick { commit } => format!("Cherry-picked {}", short(commit)),
        CommitOperation::Revert { commit } => format!("Reverted {}", short(commit)),
        CommitOperation::AbortCherryPick => "Cherry-pick aborted".to_string(),
        CommitOperation::AbortRevert => "Revert aborted".to_string(),
    }
}

fn stopped_message(operation: &CommitOperation) -> String {
    match operation {
        CommitOperation::CherryPick { commit } => format!(
            "Cherry-pick of {} stopped: resolve the conflicts and commit, or abort",
            short(commit)
        ),
        CommitOperation::Revert { commit } => format!(
            "Revert of {} stopped: resolve the conflicts and commit, or abort",
            short(commit)
        ),
        _ => String::new(),
    }
}

pub(crate) struct NewBranchModal {
    commit: Oid,
    pub(crate) editor: Entity<Editor>,
    pub(crate) checkout: bool,
    pub(crate) error: Option<SharedString>,
    in_progress: bool,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    _editor_subscription: gpui::Subscription,
}

impl NewBranchModal {
    pub(crate) fn new(
        commit: Oid,
        repository: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Branch name", window, cx);
            editor
        });
        let editor_subscription = cx.subscribe(&editor, |this: &mut Self, _, event, cx| {
            if let editor::EditorEvent::BufferEdited = event {
                this.error = None;
                cx.notify();
            }
        });
        Self {
            commit,
            editor,
            checkout: true,
            error: None,
            in_progress: false,
            repository,
            workspace,
            _editor_subscription: editor_subscription,
        }
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    pub(crate) fn confirm(&mut self, _: &Confirm, _window: &mut Window, cx: &mut Context<Self>) {
        let name = normalize_branch_name(&self.editor.read(cx).text(cx));
        if name.is_empty() || self.in_progress {
            return;
        }

        let operation = CommitOperation::CreateBranch {
            commit: self.commit.to_string(),
            name,
            checkout: self.checkout,
        };
        let done_message = done_message(&operation);
        let receiver = self.repository.update(cx, |repository, _| {
            repository.run_commit_operation(operation)
        });
        self.in_progress = true;
        self.error = None;
        cx.notify();

        // Errors stay in the dialog, so a taken name can be corrected without starting over.
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow!("Operation was canceled"))
                .and_then(|result| result);
            this.update(cx, |this, cx| {
                this.in_progress = false;
                match result {
                    Ok(_) => {
                        this.workspace
                            .update(cx, |workspace, cx| {
                                let toast = StatusToast::new(done_message, cx, |toast, _| toast);
                                workspace.toggle_status_toast(toast, cx);
                            })
                            .log_err();
                        cx.emit(DismissEvent);
                    }
                    Err(error) => {
                        this.error = Some(error.to_string().into());
                        cx.notify();
                    }
                }
            })
            .log_err();
        })
        .detach();
    }
}

impl EventEmitter<DismissEvent> for NewBranchModal {}
impl ModalView for NewBranchModal {}
impl Focusable for NewBranchModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for NewBranchModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = format!("New Branch at {}", self.commit.display_short());
        v_flex()
            .key_context("NewBranchModal")
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_2(cx)
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::GitBranch).size(IconSize::XSmall))
                    .child(Headline::new(title).size(HeadlineSize::XSmall)),
            )
            .child(
                v_flex()
                    .px_3()
                    .pb_3()
                    .w_full()
                    .gap_2()
                    .child(self.editor.clone())
                    .when_some(self.error.clone(), |this, error| {
                        this.child(Label::new(error).size(LabelSize::Small).color(Color::Error))
                    })
                    .child(
                        Checkbox::new("new-branch-checkout", ToggleState::from(self.checkout))
                            .label("Checkout branch")
                            .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                                this.checkout = state.selected();
                                cx.notify();
                            })),
                    ),
            )
    }
}

pub(crate) struct ResetModal {
    commit: Oid,
    /// The branch that moves, or `None` when HEAD is detached.
    branch: Option<SharedString>,
    mode: ResetMode,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
}

impl ResetModal {
    pub(crate) fn new(
        commit: Oid,
        repository: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch = repository
            .read(cx)
            .branch
            .as_ref()
            .map(|branch| SharedString::from(branch.name().to_string()));
        Self {
            commit,
            branch,
            mode: ResetMode::Mixed,
            repository,
            workspace,
            focus_handle: cx.focus_handle(),
        }
    }

    fn target_label(&self) -> String {
        match &self.branch {
            Some(branch) => format!("\"{branch}\""),
            None => "HEAD".to_string(),
        }
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = self.repository.update(cx, |repository, cx| {
            repository.reset(self.commit.to_string(), self.mode, cx)
        });
        let done_message = format!(
            "Reset {} to {}",
            self.target_label(),
            self.commit.display_short()
        );
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| -> Result<()> {
            receiver
                .await
                .map_err(|_| anyhow!("Operation was canceled"))??;
            workspace
                .update(cx, |workspace, cx| {
                    let toast = StatusToast::new(done_message, cx, |toast, _| toast);
                    workspace.toggle_status_toast(toast, cx);
                })
                .log_err();
            Ok(())
        })
        .detach_and_prompt_err("Failed to reset", window, cx, |error, _, _| {
            Some(error.to_string())
        });
        cx.emit(DismissEvent);
    }

    fn render_choice(
        &self,
        mode: ResetMode,
        label: &'static str,
        description: &'static str,
        cx: &mut Context<Self>,
    ) -> ChoiceCard {
        let this = cx.weak_entity();
        ChoiceCard::radio(label, label, self.mode == mode)
            .description(description)
            .on_click(move |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.mode = mode;
                    cx.notify();
                })
                .log_err();
            })
    }
}

impl EventEmitter<DismissEvent> for ResetModal {}
impl ModalView for ResetModal {}
impl Focusable for ResetModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResetModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = format!(
            "Reset {} to {}",
            self.target_label(),
            self.commit.display_short()
        );
        let focus_handle = self.focus_handle.clone();
        v_flex()
            .key_context("ResetModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_2(cx)
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::Undo).size(IconSize::XSmall))
                    .child(Headline::new(title).size(HeadlineSize::XSmall)),
            )
            .child(
                v_flex()
                    .id("reset-modes")
                    .role(Role::RadioGroup)
                    .aria_label("Reset mode")
                    .px_3()
                    .gap_1()
                    .child(self.render_choice(
                        ResetMode::Soft,
                        "Soft",
                        "Changes from the later commits stay staged.",
                        cx,
                    ))
                    .child(self.render_choice(
                        ResetMode::Mixed,
                        "Mixed",
                        "Changes from the later commits stay in the working tree, unstaged.",
                        cx,
                    ))
                    .child(self.render_choice(
                        ResetMode::Hard,
                        "Hard",
                        "The working tree and index match the commit.",
                        cx,
                    ))
                    .child(self.render_choice(
                        ResetMode::Keep,
                        "Keep",
                        "Like Hard, but uncommitted changes are kept; fails if they conflict.",
                        cx,
                    )),
            )
            .when(self.mode == ResetMode::Hard, |this| {
                this.child(
                    h_flex()
                        .px_3()
                        .pt_2()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Error),
                        )
                        .child(
                            Label::new("All uncommitted changes and the later commits are lost.")
                                .size(LabelSize::Small)
                                .color(Color::Error),
                        ),
                )
            })
            .child(
                h_flex()
                    .p_3()
                    .gap_1()
                    .justify_end()
                    .child(
                        Button::new("reset-cancel", "Cancel")
                            .key_binding(KeyBinding::for_action_in(&Cancel, &focus_handle, cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel(&Cancel, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("reset-confirm", "Reset")
                            .style(ButtonStyle::Filled)
                            .key_binding(KeyBinding::for_action_in(&Confirm, &focus_handle, cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm(&Confirm, window, cx)
                            })),
                    ),
            )
    }
}
