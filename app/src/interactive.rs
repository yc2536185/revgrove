//! Structured linear rebase. Plans are typed and revalidated by revgrove-operations.
//! No editable command list or shell text crosses this boundary.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_operations::{
    Operations,
    interactive::{Edit, Preview, Range, Step},
};
use std::collections::VecDeque;

#[path = "interactive_view.rs"]
mod view;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Pick,
    Reword,
    Squash,
    Fixup,
    Drop,
}

impl Choice {
    fn tag(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Reword => "reword",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pick => "保留",
            Self::Reword => "改说明",
            Self::Squash => "合并说明",
            Self::Fixup => "仅合入修改",
            Self::Drop => "删除",
        }
    }
    fn explanation(self) -> &'static str {
        match self {
            Self::Pick => "按当前顺序保留修改、提交说明和作者。",
            Self::Reword => "保留修改和作者，使用下方的新说明。仅在确认后写入。",
            Self::Squash => "Squash · 将修改和说明合入前一条保留的提交，沿用其作者。",
            Self::Fixup => "Fixup · 只合入修改，不保留本条说明。沿用前一条保留提交的作者。",
            Self::Drop => "此提交的修改和说明将从新历史移除。若其他提交依赖它，预演可能出现冲突。",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Row {
    source: usize,
    choice: Choice,
}

#[derive(Clone, Default)]
struct Order {
    rows: Vec<Row>,
    selected: usize,
}

impl Order {
    fn original(count: usize) -> Self {
        Self {
            rows: (0..count)
                .map(|source| Row {
                    source,
                    choice: Choice::Pick,
                })
                .collect(),
            selected: 0,
        }
    }

    fn predecessor(&self) -> bool {
        self.rows
            .iter()
            .take(self.selected)
            .any(|row| row.choice != Choice::Drop)
    }

    fn allows(&self, choice: Choice) -> bool {
        self.selected < self.rows.len()
            && (!matches!(choice, Choice::Squash | Choice::Fixup) || self.predecessor())
    }

    fn shift(&mut self, delta: isize) {
        let next = self.selected.saturating_add_signed(delta);
        if next < self.rows.len() {
            self.rows.swap(next, self.selected);
            self.selected = next;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Review {
    Results,
    Removed,
    Paths,
}

/// The same tab, selection and preview target can all recur. Give every
/// transition its own identity, including undo, back and reopening the dialog.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision(usize);

impl Revision {
    fn fresh() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

pub(crate) struct Dialog {
    tab: u64,
    revision: Revision,
    repo: Repository,
    base: String,
    source: Option<Arc<Range>>,
    order: Order,
    undo: VecDeque<Order>,
    drafts: Vec<Option<Entity<TextInput>>>,
    proposal: Option<Arc<Preview>>,
    approval: Entity<TextInput>,
    review: Review,
    output: usize,
    request: Request,
    loading: bool,
    writing: bool,
    error: String,
    scroll: UniformListScrollHandle,
    review_scroll: UniformListScrollHandle,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.request.token.cancel();
    }
}

enum Query {
    Load(String),
    Preview(Arc<Range>, Vec<Step>),
}
enum Answer {
    Source(Arc<Range>),
    Preview(Arc<Preview>),
}

impl Dialog {
    fn editable(&self) -> bool {
        !self.loading && !self.writing && self.source.is_some() && self.proposal.is_none()
    }

    fn editor(&self) -> Option<&Entity<TextInput>> {
        let row = self.order.rows.get(self.order.selected)?;
        if row.choice != Choice::Reword || self.proposal.is_some() {
            return None;
        }
        self.drafts.get(row.source)?.as_ref()
    }

    fn composing(&self, cx: &App) -> bool {
        if self.proposal.is_some() {
            self.approval.read(cx).is_composing()
        } else {
            self.editor().is_some_and(|e| e.read(cx).is_composing())
        }
    }

    fn new_approval(cx: &mut Context<Shell>) -> Entity<TextInput> {
        let approval = TextInput::create("按左侧提示输入确认文本", cx);
        cx.observe(&approval, |s, field, cx| {
            if s.interactive.as_ref().is_some_and(|d| d.approval == field) {
                cx.notify();
            }
        })
        .detach();
        approval
    }

    fn push_undo(&mut self) {
        while self.undo.len() >= 64 {
            self.undo.pop_front();
        }
        self.undo.push_back(self.order.clone());
        self.error.clear();
    }

    fn steps(&self, cx: &App) -> Option<Vec<Step>> {
        let range = self.source.as_ref()?;
        let mut steps = Vec::with_capacity(self.order.rows.len());
        for row in &self.order.rows {
            let source = range.commits().get(row.source)?;
            let edit = match row.choice {
                Choice::Pick => Edit::Pick,
                Choice::Reword => {
                    let editor = self.drafts.get(row.source)?.as_ref()?.read(cx);
                    if editor.is_composing() {
                        return None;
                    }
                    Edit::Reword(editor.content.to_string())
                }
                Choice::Squash => Edit::Squash,
                Choice::Fixup => Edit::Fixup,
                Choice::Drop => Edit::Drop,
            };
            steps.push(Step {
                id: source.id.clone(),
                edit,
            });
        }
        Some(steps)
    }

    fn approved(&self, cx: &App) -> bool {
        let input = self.approval.read(cx);
        !self.loading
            && !self.writing
            && !input.is_composing()
            && self
                .proposal
                .as_ref()
                .is_some_and(|p| p.confirmation() == input.content.as_ref())
    }

    fn transition(&mut self, event: &str) {
        self.revision = Revision::fresh();
        self.report(event);
    }

    fn report(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_REWRITE_TRACE") else {
            return;
        };
        let selected = self.order.rows.get(self.order.selected);
        let data = serde_json::json!({
            "event":event,"rows":self.order.rows.len(),"selected":self.order.selected,
            "revision": self.revision.0, "source":selected.map(|r|r.source),
            "choice":selected.map(|r|r.choice.tag()),
            "dropped":self.order.rows.iter().filter(|r|r.choice==Choice::Drop).count(),
            "target":self.proposal.as_ref().map(|p|p.target()),
            "outputs":self.proposal.as_ref().map(|p|p.outputs().len()),
            "files":self.proposal.as_ref().map(|p|p.affected().len()),
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{data}");
        }
    }
}

impl Shell {
    pub fn open_interactive_rebase(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy || self.plan.is_some() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone().filter(|r| !r.bare && r.branch.is_some()) else {
            return;
        };
        self.menu = None;
        self.interactive = Some(Dialog {
            tab: t.id,
            revision: Revision::fresh(),
            repo,
            base: id.clone(),
            source: None,
            order: Order::default(),
            undo: VecDeque::new(),
            drafts: Vec::new(),
            proposal: None,
            approval: Dialog::new_approval(cx),
            review: Review::Results,
            output: 0,
            request: Request::default(),
            loading: false,
            writing: false,
            error: String::new(),
            scroll: UniformListScrollHandle::new(),
            review_scroll: UniformListScrollHandle::new(),
        });
        self.focus.focus(w, cx);
        self.rewrite_request(Query::Load(id), cx);
    }

    fn rewrite_request(&mut self, query: Query, cx: &mut Context<Self>) {
        let Some(d) = &mut self.interactive else {
            return;
        };
        if self.actions.readonly || self.actions.busy || d.writing || d.loading {
            return;
        }
        d.request.next();
        d.revision = Revision::fresh();
        d.loading = true;
        d.error.clear();
        let token = d.request.token.clone();
        let generation = d.request.generation;
        let revision = d.revision;
        let tab = d.tab;
        let repo = d.repo.clone();
        cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let ops = Operations::new(&repo, &worker);
                    match query {
                        Query::Load(id) => {
                            ops.interactive_range(&id).map(Arc::new).map(Answer::Source)
                        }
                        Query::Preview(source, steps) => ops
                            .interactive_preview(&source, &steps)
                            .map(Arc::new)
                            .map(Answer::Preview),
                    }
                })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(d) = &mut s.interactive else {
                    return;
                };
                if d.tab != tab
                    || d.revision != revision
                    || d.request.generation != generation
                    || s.tabs.get(s.active).is_none_or(|t| t.id != tab)
                {
                    return;
                }
                d.loading = false;
                match result {
                    Ok(Answer::Source(range)) => {
                        d.order = Order::original(range.commits().len());
                        d.drafts = vec![None; d.order.rows.len()];
                        d.source = Some(range);
                        d.transition("loaded");
                    }
                    Ok(Answer::Preview(plan)) => {
                        if d.steps(cx).as_deref() != Some(plan.steps()) {
                            d.error = "预演期间提交说明已变化，请重新预演。".into();
                            d.transition("rejected");
                            cx.notify();
                            return;
                        }
                        d.review = if plan.steps().iter().any(|s| s.edit == Edit::Drop) {
                            Review::Removed
                        } else {
                            Review::Results
                        };
                        d.output = 0;
                        d.review_scroll = UniformListScrollHandle::new();
                        d.approval = Dialog::new_approval(cx);
                        d.proposal = Some(plan);
                        d.transition("preview");
                    }
                    Err(err) => {
                        d.error = err.to_string();
                        d.transition("rejected");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn rewrite_select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self
            .interactive
            .as_mut()
            .filter(|d| d.editable() && index < d.order.rows.len())
        else {
            return;
        };
        d.order.selected = index;
        d.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        d.error.clear();
        self.focus.focus(w, cx);
        d.transition("selected");
        cx.notify();
    }

    fn rewrite_move(&mut self, delta: isize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.editable()) else {
            return;
        };
        let next = d.order.selected.saturating_add_signed(delta);
        if next == d.order.selected || next >= d.order.rows.len() {
            return;
        }
        d.push_undo();
        d.order.shift(delta);
        d.scroll
            .scroll_to_item(d.order.selected, ScrollStrategy::Nearest);
        d.transition("moved");
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn rewrite_choice(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.editable()) else {
            return;
        };
        if !d.order.allows(choice) {
            d.error = "前面没有保留的提交，无法合并。".into();
            cx.notify();
            return;
        }
        let row = d.order.rows[d.order.selected];
        if row.choice != choice {
            d.push_undo();
            d.order.rows[d.order.selected].choice = choice;
        }
        if choice == Choice::Reword {
            let Some(source) = d.source.as_ref() else {
                return;
            };
            let message = &source.commits()[row.source].message;
            let editor = d.drafts[row.source].get_or_insert_with(|| {
                let field = TextInput::prefilled("新的提交说明", message, 6, cx);
                cx.observe(&field, |s, field, cx| {
                    if s.interactive.as_ref().and_then(Dialog::editor) == Some(&field) {
                        cx.notify();
                    }
                })
                .detach();
                field
            });
            editor.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        d.transition("choice");
        cx.notify();
    }

    fn rewrite_message(&mut self, restore: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.editable()) else {
            return;
        };
        let (Some(editor), Some(source)) = (d.editor(), &d.source) else {
            return;
        };
        let original = &source.commits()[d.order.rows[d.order.selected].source];
        editor.update(cx, |input, cx| {
            if restore {
                input.set_value(original.message.clone(), w, cx);
            } else {
                input.reset(w, cx);
            }
        });
        editor.focus_handle(cx).focus(w, cx);
        d.transition(if restore { "restored" } else { "cleared" });
        cx.notify();
    }

    fn rewrite_undo(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.editable()) else {
            return;
        };
        if let Some(previous) = d.undo.pop_back() {
            d.order = previous;
            d.scroll
                .scroll_to_item(d.order.selected, ScrollStrategy::Nearest);
            d.error.clear();
            d.transition("undo");
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    fn rewrite_preview(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.editable()) else {
            return;
        };
        let (Some(source), Some(steps)) = (d.source.clone(), d.steps(cx)) else {
            return;
        };
        self.focus.focus(w, cx);
        self.rewrite_request(Query::Preview(source, steps), cx);
    }

    fn rewrite_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut().filter(|d| !d.writing) else {
            return;
        };
        d.request.next();
        d.loading = false;
        d.proposal = None;
        d.approval.update(cx, |f, cx| f.reset(w, cx));
        d.error.clear();
        d.transition("editing");
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn confirm_rewrite(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.interactive.as_mut() else {
            return;
        };
        if self.actions.busy || self.actions.readonly || !d.approved(cx) {
            return;
        }
        let Some(plan) = d.proposal.clone() else {
            return;
        };
        if d.steps(cx).as_deref() != Some(plan.steps()) {
            d.proposal = None;
            d.error = "提交说明已变化，请重新预演。".into();
            d.transition("write-error");
            cx.notify();
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| t.id == d.tab && t.repo.as_ref() == Some(&d.repo))
        else {
            d.proposal = None;
            d.error = "活动分支或仓库已经变化，请关闭并刷新。".into();
            d.transition("write-error");
            cx.notify();
            return;
        };
        let approval = d.approval.read(cx).content.to_string();
        let repo = d.repo.clone();
        self.actions.busy = true;
        d.writing = true;
        d.error.clear();
        d.transition("confirmed");
        self.jobs.write(tab.key(Scope::Load), move || {
            let token = revgrove_git::CancelToken::new();
            Operations::new(&repo, &token).interactive_execute(&plan, &approval)
        });
        cx.notify();
    }

    pub fn finish_interactive_rebase(&mut self, result: &Result<String, String>) {
        let Some(d) = self.interactive.as_mut().filter(|d| d.writing) else {
            return;
        };
        d.writing = false;
        if let Err(err) = result {
            d.proposal = None;
            d.error = err.clone();
            d.transition("write-error");
        } else {
            d.report("published");
            self.interactive = None;
        }
    }

    fn close_interactive_rebase(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy {
            return;
        }
        if let Some(d) = self.interactive.take() {
            d.report("closed");
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub fn interactive_rebase_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.interactive.as_ref() else {
            return false;
        };
        if d.writing || d.composing(cx) {
            return true;
        }
        let key = &event.keystroke;
        if key.key == "escape" {
            if d.source.is_some() && (d.loading || d.proposal.is_some()) {
                self.rewrite_back(w, cx);
            } else {
                self.close_interactive_rebase(w, cx);
            }
        } else if d.proposal.is_some() {
            if key.key == "tab" {
                d.approval.focus_handle(cx).focus(w, cx);
            }
        } else if d.editable() {
            let editing = d.editor().is_some_and(|e| e.focus_handle(cx).is_focused(w));
            match key.key.as_str() {
                "up" | "down" if key.modifiers.alt => {
                    self.rewrite_move(if key.key == "up" { -1 } else { 1 }, w, cx)
                }
                "up" | "down" if !editing => {
                    let index = d.order.selected.saturating_add_signed(if key.key == "up" {
                        -1
                    } else {
                        1
                    });
                    self.rewrite_select(index, w, cx);
                }
                "z" if key.modifiers.control && !editing => self.rewrite_undo(w, cx),
                "enter" if key.modifiers.control && !event.is_held => self.rewrite_preview(w, cx),
                _ => {}
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Choice, Order};

    #[test]
    fn merging_follows_the_selected_position_after_reordering_and_drops() {
        let mut order = Order::original(5);
        order.selected = 1;
        order.shift(-1);
        order.rows[0].choice = Choice::Reword;
        assert_eq!(order.rows[order.selected].source, 1);
        assert!(!order.allows(Choice::Squash));
        assert!(!order.allows(Choice::Fixup));
        order.selected = 1;
        assert_eq!(order.rows[order.selected].source, 0);
        assert!(order.allows(Choice::Squash));
        assert!(order.allows(Choice::Fixup));
        order.rows[0].choice = Choice::Drop;
        assert!(!order.allows(Choice::Squash));
        assert!(!order.allows(Choice::Fixup));
        assert!(order.allows(Choice::Reword));
    }

    #[test]
    fn moving_and_dropping_rows_preserves_the_explicit_action() {
        let mut order = Order::original(4);
        order.rows[1].choice = Choice::Reword;
        order.selected = 1;
        order.shift(-1);
        assert_eq!(order.selected, 0);
        assert!(order.rows[0].choice == Choice::Reword && order.rows[0].source == 1);
        order.rows[0].choice = Choice::Drop;
        order.selected = 1;
        assert!(!order.predecessor());
        order.shift(1);
        assert!(order.predecessor());
        order.shift(100);
        assert_eq!(order.selected, 2);
    }
}
