//! Persistent interval index. Dense revisions store sorted boundaries and
//! subtree summaries contiguously. A later sparse edit expands just the
//! search paths it needs into copy-on-write AVL nodes.
use super::{Arc, BTreeMap, Event, EventChanges, Scheduled, MAX_EVENTS};
use std::ops::Range;

type Key = (u64, bool, u64);
const START: u32 = 1 << 31;
const _: () = assert!(MAX_EVENTS < START as usize);

#[derive(Clone, Default)]
pub(super) struct Timeline {
    root: Tree,
    index: Arc<Index>,
    sources: Sources,
    silent: Arc<[u64]>,
}

/// A packed subtree shares numeric boundaries with every revision descended
/// from it. The revision itself owns the source pages. Removing a hit copies
/// just its page, so no neighboring boundary can retain a retired source.
const PAGE: usize = 128;
type Page = Arc<Vec<Option<Arc<Event>>>>;

#[derive(Clone, Default)]
struct Sources(Arc<Vec<Page>>);

impl Sources {
    fn new(count: usize, mut events: impl Iterator<Item = Arc<Event>>) -> Self {
        let pages = (0..count.div_ceil(PAGE))
            .map(|_| Arc::new(events.by_ref().take(PAGE).map(Some).collect()))
            .collect();
        Self(Arc::new(pages))
    }

    fn set(&mut self, slot: usize, event: Option<Arc<Event>>) {
        let pages = Arc::make_mut(&mut self.0);
        Arc::make_mut(&mut pages[slot / PAGE])[slot % PAGE] = event;
    }
}

#[derive(Clone)]
enum Origin {
    Packed(usize),
    Added(Arc<Event>),
}

impl Scheduled<Origin> {
    fn read<'a>(&'a self, sources: &'a Sources) -> Scheduled<&'a Event> {
        self.with_event(match &self.event {
            Origin::Packed(i) => sources.0[i / PAGE][i % PAGE].as_deref().unwrap(),
            Origin::Added(event) => event.as_ref(),
        })
    }
}

#[derive(Clone, Default)]
enum Tree {
    #[default]
    Empty,
    Packed(Arc<Index>, Range<usize>),
    Branch(Arc<Node>),
}

#[derive(Clone, Copy, Default)]
struct Summary {
    sum: i32,
    peak: i32,
    end: u64,
}

impl Summary {
    fn join(left: Self, stop: Option<u64>, right: Self) -> Self {
        let after = left.sum + if stop.is_some() { 1 } else { -1 };
        Self {
            sum: after + right.sum,
            peak: left.peak.max(after + right.peak),
            end: left.end.max(right.end).max(stop.unwrap_or(0)),
        }
    }
}

/// Boundary codes sort stops before starts, then by hit ID because hits
/// are stored in ID order. Each subrange's middle edge holds its summary.
#[derive(Default)]
struct Index {
    hits: Vec<(u64, Scheduled<()>)>,
    edges: Vec<(u64, u32)>,
    summaries: Vec<Summary>,
}

impl Index {
    fn event(&self, edge: usize) -> Option<Scheduled<Origin>> {
        let code = self.edges[edge].1;
        (code & START != 0).then(|| {
            let slot = (code ^ START) as usize;
            self.hits[slot].1.with_event(Origin::Packed(slot))
        })
    }

    fn key(&self, edge: usize) -> Key {
        let (frame, code) = self.edges[edge];
        (
            frame,
            code & START != 0,
            self.hits[(code & !START) as usize].0,
        )
    }

    fn summarize(&mut self, lo: usize, hi: usize) -> Summary {
        if lo == hi {
            return Summary::default();
        }
        let mid = (lo + hi) / 2;
        let left = self.summarize(lo, mid);
        let right = self.summarize(mid + 1, hi);
        let summary = Summary::join(left, self.event(mid).map(|e| e.stop), right);
        self.summaries[mid] = summary;
        summary
    }

    fn overlapping(
        &self,
        lo: usize,
        hi: usize,
        start: u64,
        stop: u64,
        sources: &Sources,
        visit: &mut impl FnMut(u64, Scheduled<&Event>),
    ) {
        let mid = (lo + hi) / 2;
        if lo == hi || self.summaries[mid].end <= start {
            return;
        }
        self.overlapping(lo, mid, start, stop, sources, visit);
        if self.edges[mid].0 < stop {
            if let Some(e) = self.event(mid).filter(|e| start < e.stop) {
                visit(self.key(mid).2, e.read(sources));
            }
            self.overlapping(mid + 1, hi, start, stop, sources, visit);
        }
    }
}

#[derive(Clone)]
struct Node {
    key: Key,
    event: Option<Scheduled<Origin>>,
    left: Tree,
    right: Tree,
    height: i32,
    summary: Summary,
}

impl Node {
    fn refresh(&mut self) {
        self.height = 1 + self.left.height().max(self.right.height());
        self.summary = Summary::join(
            self.left.summary(),
            self.event.as_ref().map(|e| e.stop),
            self.right.summary(),
        );
    }
}

impl Timeline {
    pub fn revised(
        &self,
        events: &BTreeMap<u64, Scheduled>,
        delta: &EventChanges,
        count: usize,
    ) -> Self {
        if delta.len() * 4 < events.len() {
            let mut next = self.clone();
            for (&id, new) in delta {
                if let Some(old) = events.get(&id) {
                    next.root.change((old.stop, false, id), None);
                    next.root.change((old.start, true, id), None);
                }
                let slot = self.index.hits.binary_search_by_key(&id, |h| h.0).ok();
                if let Some(i) = slot {
                    next.sources.set(i, new.clone());
                }
                if let Some(e) = new {
                    let event = slot.map_or_else(|| Origin::Added(e.clone()), Origin::Packed);
                    let timed = Scheduled {
                        event,
                        start: e.start,
                        stop: e.stop,
                        release: e.release,
                    };
                    next.root.change((e.stop, false, id), Some(None));
                    next.root.change((e.start, true, id), Some(Some(timed)));
                }
            }
            return next;
        }
        let mut hits = Vec::with_capacity(count);
        let mut prior = events.iter().peekable();
        for (&id, new) in delta {
            while let Some((&key, e)) = prior.next_if(|&(&key, _)| key < id) {
                hits.push((key, e.clone()));
            }
            prior.next_if(|&(&key, _)| key == id);
            if let Some(e) = new {
                hits.push((id, e.clone().into()));
            }
        }
        hits.extend(prior.map(|(&id, e)| (id, e.clone())));
        let times = hits.iter().map(|(id, e)| (*id, e.with_event(()))).collect();
        let sources = Sources::new(count, hits.into_iter().map(|(_, hit)| hit.event));
        Self::pack(times, sources, None)
    }

    /// A beat change often preserves the relative order of the boundaries.
    /// Starting from that order lets the standard sort finish in linear time.
    pub fn retimed(
        &self,
        hits: Vec<(u64, Scheduled<()>)>,
        events: &BTreeMap<u64, Scheduled>,
        streams: &EventChanges,
    ) -> Self {
        let prior = &self.index.hits;
        let same = prior.len() == hits.len() && prior.iter().zip(&hits).all(|(a, b)| a.0 == b.0);
        let mut sources = if same {
            self.sources.clone()
        } else {
            Sources::new(events.len(), events.values().map(|e| e.event.clone()))
        };
        for (&id, stream) in streams {
            let slot = hits.binary_search_by_key(&id, |h| h.0).unwrap();
            sources.set(slot, stream.clone());
        }
        let order = same.then_some(self.index.edges.as_slice());
        Self::pack(hits, sources, order)
    }

    fn pack(
        hits: Vec<(u64, Scheduled<()>)>,
        sources: Sources,
        order: Option<&[(u64, u32)]>,
    ) -> Self {
        if hits.is_empty() {
            return Self::default();
        }
        let size = 2 * hits.len();
        let mut edges = Vec::with_capacity(size);
        if let Some(order) = order {
            for &(_, code) in order {
                let hit = &hits[(code & !START) as usize].1;
                edges.push((
                    if code & START != 0 {
                        hit.start
                    } else {
                        hit.stop
                    },
                    code,
                ));
            }
        } else {
            for (i, (_, hit)) in hits.iter().enumerate() {
                edges.push((hit.start, START | i as u32));
                edges.push((hit.stop, i as u32));
            }
        }
        edges.sort_unstable();
        let mut index = Index {
            hits,
            edges,
            summaries: vec![Summary::default(); size],
        };
        index.summarize(0, size);
        let index = Arc::new(index);
        Self {
            root: Tree::Packed(index.clone(), 0..size),
            index,
            sources,
            silent: Arc::default(),
        }
    }

    pub fn silence(&mut self, ids: Vec<u64>) {
        self.silent = ids.into();
    }

    pub fn is_silent(&self, id: u64) -> bool {
        !self.silent.is_empty() && self.silent.binary_search(&id).is_ok()
    }

    /// Keep the current gates through retimes and replacements. A deleted
    /// ID must not silence a different hit inserted in a later revision.
    pub fn inherit_gates(&mut self, prior: &Self, delta: &EventChanges, fresh: bool) {
        if fresh {
            self.silent = Arc::default();
        } else if !prior.silent.is_empty() {
            self.silent = if delta
                .iter()
                .any(|(id, hit)| hit.is_none() && prior.silent.binary_search(id).is_ok())
            {
                prior
                    .silent
                    .iter()
                    .copied()
                    .filter(|id| !matches!(delta.get(id), Some(None)))
                    .collect()
            } else {
                prior.silent.clone()
            };
        }
    }

    pub fn peak(&self) -> i32 {
        self.root.summary().peak
    }

    pub fn active(&self, frame: u64, visit: &mut impl FnMut(Scheduled<&Event>)) {
        self.overlapping(frame, frame.saturating_add(1), visit);
    }

    pub fn overlapping(&self, start: u64, stop: u64, visit: &mut impl FnMut(Scheduled<&Event>)) {
        self.root
            .overlapping(start, stop, &self.sources, &mut |id, hit| {
                if !self.is_silent(id) {
                    visit(hit);
                }
            });
    }
}

impl Tree {
    fn slice(index: &Arc<Index>, range: Range<usize>) -> Self {
        if range.is_empty() {
            Self::Empty
        } else {
            Self::Packed(index.clone(), range)
        }
    }

    fn branch(key: Key, event: Option<Scheduled<Origin>>, left: Self, right: Self) -> Self {
        let mut node = Node {
            key,
            event,
            left,
            right,
            height: 0,
            summary: Summary::default(),
        };
        node.refresh();
        Self::Branch(Arc::new(node))
    }

    fn height(&self) -> i32 {
        match self {
            Self::Empty => 0,
            Self::Packed(_, range) => range.len().ilog2() as i32 + 1,
            Self::Branch(n) => n.height,
        }
    }

    fn summary(&self) -> Summary {
        match self {
            Self::Empty => Summary::default(),
            Self::Packed(index, range) => index.summaries[(range.start + range.end) / 2],
            Self::Branch(n) => n.summary,
        }
    }

    fn root(&mut self) -> &mut Node {
        if let Self::Packed(index, range) = self {
            let mid = (range.start + range.end) / 2;
            *self = Self::branch(
                index.key(mid),
                index.event(mid),
                Self::slice(index, range.start..mid),
                Self::slice(index, mid + 1..range.end),
            );
        }
        let Self::Branch(n) = self else {
            unreachable!()
        };
        Arc::make_mut(n)
    }

    fn first(&self) -> (Key, Option<Scheduled<Origin>>) {
        match self {
            Self::Packed(index, range) => (index.key(range.start), index.event(range.start)),
            Self::Branch(n) if matches!(n.left, Self::Empty) => (n.key, n.event.clone()),
            Self::Branch(n) => n.left.first(),
            Self::Empty => unreachable!(),
        }
    }

    fn balance(&self) -> i32 {
        match self {
            Self::Empty => 0,
            Self::Packed(_, range) => i32::from(range.len().is_power_of_two() && range.len() > 1),
            Self::Branch(n) => n.left.height() - n.right.height(),
        }
    }

    fn rotate(&mut self, right: bool) {
        let mut old = std::mem::take(self);
        let node = old.root();
        let child = if right {
            &mut node.left
        } else {
            &mut node.right
        };
        *self = std::mem::take(child);
        let parent = self.root();
        let branch = if right {
            &mut parent.right
        } else {
            &mut parent.left
        };
        *child = std::mem::take(branch);
        node.refresh();
        *branch = old;
        parent.refresh();
    }

    fn change(&mut self, key: Key, value: Option<Option<Scheduled<Origin>>>) {
        if matches!(self, Self::Empty) {
            *self = Self::branch(key, value.unwrap(), Self::Empty, Self::Empty);
            return;
        }
        let n = self.root();
        match key.cmp(&n.key) {
            std::cmp::Ordering::Less => n.left.change(key, value),
            std::cmp::Ordering::Greater => n.right.change(key, value),
            std::cmp::Ordering::Equal => {
                if matches!(n.left, Self::Empty) {
                    *self = std::mem::take(&mut n.right);
                    return;
                }
                if matches!(n.right, Self::Empty) {
                    *self = std::mem::take(&mut n.left);
                    return;
                }
                (n.key, n.event) = n.right.first();
                n.right.change(n.key, None);
            }
        }
        n.refresh();
        if self.balance() > 1 {
            if self.root().left.balance() < 0 {
                self.root().left.rotate(false);
            }
            self.rotate(true);
        } else if self.balance() < -1 {
            if self.root().right.balance() > 0 {
                self.root().right.rotate(true);
            }
            self.rotate(false);
        }
    }

    fn overlapping(
        &self,
        start: u64,
        stop: u64,
        sources: &Sources,
        visit: &mut impl FnMut(u64, Scheduled<&Event>),
    ) {
        match self {
            Self::Empty => {}
            Self::Packed(index, range) => {
                index.overlapping(range.start, range.end, start, stop, sources, visit)
            }
            Self::Branch(n) if n.summary.end > start => {
                n.left.overlapping(start, stop, sources, visit);
                if n.key.0 < stop {
                    if let Some(e) = n.event.as_ref().filter(|e| start < e.stop) {
                        visit(n.key.2, e.read(sources));
                    }
                    n.right.overlapping(start, stop, sources, visit);
                }
            }
            Self::Branch(_) => {}
        }
    }
}

#[test]
fn gates_follow_retimes_and_replacements_until_the_hit_leaves() -> anyhow::Result<()> {
    use super::{Edit, Hit, Output, Session, Source};

    let mut s = Session::new(48000, 128, Output::Manual)?;
    s.pcm(1, vec![[1.; 2]])?;
    let bus = || Edit::Bus {
        id: 1,
        parent: None,
        level: [1.; 2],
    };
    let hit = |id, start| {
        Edit::Put(Hit {
            id,
            bus: 1,
            start,
            stop: start + 1,
            release: 0,
            source: Source::Media(1),
            offset: 0,
            fade_in: 0,
            fade_out: 0,
            level: [1.; 2],
        })
    };
    let mut edits = vec![bus()];
    edits.extend((0..64).map(|id| hit(id, id)));
    assert!(s
        .submit_gated(0, 1, vec![bus(), hit(0, 0)], vec![1])
        .is_err());
    s.submit_gated(0, 1, edits, (0..64).rev().chain([0]).collect())?;
    assert!(s.gates(0, 2, vec![]).is_err());
    assert!(s.gates(1, 2, vec![0, 64]).is_err());
    s.play(0, vec![[0, 256]], false)?;
    let mut out = [[1.; 2]; 8];
    let engine = s.manual.as_mut().unwrap();
    crate::callback_tests::assert_no_alloc(|| engine.process(&mut out));
    assert_eq!(out, [[0.; 2]; 8]);
    s.gates(1, 2, (0..64).rev().chain([0]).collect())?;
    s.gates(2, 3, (0..64).step_by(2).collect())?;
    s.retime(
        3,
        4,
        (0..64).map(|id| (id, id + 8, id + 9, 0)).collect(),
        None,
    )?;
    let engine = s.manual.as_mut().unwrap();
    crate::callback_tests::assert_no_alloc(|| engine.process(&mut out));
    assert_eq!(out, std::array::from_fn(|i| [(i % 2) as f32; 2]));
    s.submit(4, 5, vec![Edit::Remove(8), hit(10, 18)])?;
    s.submit(5, 6, vec![hit(8, 16)])?;
    assert_eq!(s.pull(4)?, [[1.; 2], [1.; 2], [0.; 2], [1.; 2]]);
    s.gates(6, 7, vec![])?;
    assert_eq!(s.pull(2)?, [[1.; 2]; 2]);
    s.gates(7, 8, vec![14])?;
    s.replace(8, 9, vec![bus(), hit(14, 22)])?;
    assert_eq!(s.pull(2)?, [[1.; 2], [0.; 2]]);
    Ok(())
}

#[test]
fn packed_publication_keeps_hit_order_and_uses_no_render_heap() -> anyhow::Result<()> {
    use super::{Edit, Hit, Output, Session, Source};

    let mut s = Session::new(48000, 128, Output::Manual)?;
    s.pcm(1, vec![[1.; 2]])?;
    let mut edits = vec![Edit::Bus {
        id: 1,
        parent: None,
        level: [1.; 2],
    }];
    edits.extend((0..64).map(|id| {
        let gain = match id {
            0 => 1e17,
            1 => -1e17,
            2 => 1.,
            _ => 0.,
        };
        Edit::Put(Hit {
            id,
            bus: 1,
            start: id,
            stop: id + 1,
            release: 0,
            source: Source::Media(1),
            offset: 0,
            fade_in: 0,
            fade_out: 0,
            level: [gain; 2],
        })
    }));
    s.submit(0, 1, edits)?;
    s.play(0, vec![[0, 128]], false)?;
    s.pull(64)?;
    let moves = (0..64).rev().map(|id| (id, 64, 65, 0)).collect();
    s.retime(1, 2, moves, None)?;
    let engine = s.manual.as_mut().unwrap();
    let mut out = [[0.; 2]; 2];
    crate::callback_tests::assert_no_alloc(|| engine.process(&mut out));
    assert_eq!(out, [[1.; 2], [0.; 2]]);
    Ok(())
}
