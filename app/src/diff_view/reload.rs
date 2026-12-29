//! A local status refresh always replaces the file request and all write
//! evidence. Carry at most one read position to the next matching response.
use super::*;

pub(super) struct Reading {
    key: worker::Key,
    change: Change,
    target: DiffTarget,
    options: revgrove_git::DiffOptions,
    proof: actions::FileRead,
    location: Location,
}

enum Location {
    Text(TextView),
    Page(paged_view::Bookmark),
}

struct TextView {
    doc: Arc<DiffDocument>,
    ready: Arc<PreparedView>,
    offset: f32,
    scroll: UniformListScrollHandle,
    cursor: Option<TextPoint>,
    hit: Option<SearchMatch>,
    selection: Option<TextSelection>,
    selection_invalidated: bool,
    folded: Vec<usize>,
}

impl Reading {
    fn capture(t: &Tab) -> Option<Box<Self>> {
        if !t.show_local
            || t.inspecting.is_some()
            || t.diff.dragging.is_some()
            || t.diff.pending.is_some()
        {
            return None;
        }
        let proof = t.file_view.as_ref()?.clone();
        let source = proof.get()?.as_ref().ok()?;
        if !source.reader_source_known() {
            return None;
        }
        let change = t.files.get(t.file?)?.clone();
        let target = t.target.clone()?;
        let location = if let Some(doc) = &t.patch {
            if doc.is_binary() || !doc.issues().is_empty() {
                return None;
            }
            let ready = t.diff.ready.as_ref()?.clone();
            if t.plan(ready.plan.unified) != ready.plan {
                return None;
            }
            Location::Text(TextView {
                doc: doc.clone(),
                ready,
                offset: t.offset,
                scroll: t.diff_scroll.clone(),
                cursor: t.diff.cursor,
                hit: t.diff.hit.clone(),
                selection: t.diff.selection.filter(|s| s.anchor != s.head),
                selection_invalidated: t.diff.selection_invalidated,
                folded: t.diff.folded.clone(),
            })
        } else {
            Location::Page(t.paged.as_ref()?.bookmark()?)
        };
        Some(Box::new(Self {
            key: t.key(Scope::File),
            change,
            target,
            options: t.options,
            proof,
            location,
        }))
    }

    fn matches(&self, t: &Tab) -> bool {
        self.key.0 == t.id
            && t.show_local
            && t.inspecting.is_none()
            && t.file.and_then(|i| t.files.get(i)) == Some(&self.change)
            && t.target.as_ref() == Some(&self.target)
            && t.options == self.options
    }
    fn verify(self, t: &Tab) -> Option<Location> {
        if !self.matches(t) || self.key != t.key(Scope::File) {
            return None;
        }
        let old = self.proof.get()?.as_ref().ok()?;
        let fresh = t.file_view.as_ref()?.get()?.as_ref().ok()?;
        old.same_reader_source(fresh).then_some(self.location)
    }
}

impl Tab {
    pub(crate) fn forget_local_reading(&mut self) {
        self.diff.reload = None;
        self.diff.context = None;
    }
    pub(crate) fn refresh_local_reading(&mut self, jobs: &Jobs) {
        let before = self.diff.reload.take().or_else(|| Reading::capture(self));
        // local() clears row/shift anchors, file approvals, generated ranges,
        // selection menus, old page workers and the old file generation.
        self.local(self.staged, jobs);
        if let Some(mut before) = before.filter(|p| p.matches(self)) {
            before.key = self.key(Scope::File);
            self.diff.reload = Some(before);
        }
    }

    pub(crate) fn install_local_patch(
        &mut self,
        doc: Arc<DiffDocument>,
        unified: bool,
        start: Instant,
    ) {
        let resume = self.diff.reload.take().and_then(|b| b.verify(self));
        self.reset_for_response();
        self.patch = Some(doc.clone());
        let Some(Location::Text(view)) = resume else {
            return;
        };
        if doc.raw() != view.doc.raw() {
            return;
        }
        self.diff.folded = view.folded;
        if self.plan(unified) != view.ready.plan {
            self.diff.folded.clear();
            return;
        }
        self.diff.requested = Some(view.ready.plan.clone());
        self.diff.ready = Some(view.ready);
        self.diff.cursor = view.cursor;
        self.diff.hit = view.hit;
        self.diff.selection = view.selection;
        self.diff.selection_invalidated = view.selection_invalidated;
        self.diff.row_side = view.selection.map(|s| s.side);
        self.diff.row_ambiguous = true;
        self.line = None;
        self.anchor = None;
        self.offset = view.offset;
        self.diff_scroll = view.scroll;
        self.trace_restored("text", start);
    }

    pub(crate) fn install_local_page(
        &mut self,
        data: paged_view::Loaded,
        start: Instant,
    ) -> paged_view::State {
        let resume = self.diff.reload.take().and_then(|b| b.verify(self));
        self.reset_for_response();
        let mut page = paged_view::State::new(data);
        if let Some(Location::Page(saved)) = resume
            && page.restore_verified(saved)
        {
            self.trace_restored("page", start);
        }
        page
    }

    fn trace_restored(&self, kind: &str, start: Instant) {
        if std::env::var_os("REVGROVE_TIMINGS").is_some() {
            trace(
                start,
                &format!(
                    "diff-restored {kind} tab={} generation={} writable={}",
                    self.id,
                    self.key(Scope::File).2,
                    self.selection().is_some()
                ),
            );
        }
    }
}
