// SPDX-License-Identifier:BSL-1.0

// Boost.Polygon library detail/voronoi_structures.hpp header file

//          Copyright Andrii Sydorchuk 2010-2012.
// Distributed under the Boost Software License, Version 1.0.
//    (See accompanying file LICENSE_1_0.txt or copy at
//          http://www.boost.org/LICENSE_1_0.txt)

// See http://www.boost.org for updates, documentation, and revision history of C++ code..

// Ported from C++ boost 1.76.0 to Rust in 2020/2021 by Eadf (github.com/eadf)

use crate::beach_line as vb;
use crate::extended_scalar::extended_exp_fpt as ef;
use crate::BvError;
use crate::InputType;
use crate::predicate::circle_formation_predicate::circle_formation;
use crate::predicate::lazy_circle_formation::{How, on_edge};
use crate::site_event::SiteEvent;
use std::fmt;

/// Type-checked placeholder for usize
/// Hopefully rust zero cost abstractions will flatten this out.
#[derive(Copy, Clone)]
pub struct CircleEventIndex(pub u32);

#[allow(dead_code)]
impl CircleEventIndex {
    #[inline(always)]
    fn increment(&mut self) {
        self.0 += 1;
    }

    pub fn usize(self) -> usize {
        self.0 as usize
    }

    pub fn u32(self) -> u32 {
        self.0
    }
}

impl fmt::Display for CircleEventIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Debug for CircleEventIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CircleEventIndex({})", self.0)
    }
}

/// Circle event type.
/// Occurs when the sweepline sweeps over the rightmost point of the Voronoi
/// circle (with the center at the intersection point of the bisectors).
/// Circle event is made of the two consecutive nodes in the beach line data
/// structure. In case another node was inserted during algorithm execution
/// between the given two nodes circle event becomes inactive.
/// Variables:
///   center_x_ - center x-coordinate;
///   center_y_ - center y-coordinate;
///   lower_x_ - leftmost x-coordinate;
/// NOTE: lower_y coordinate is always equal to center_y.
///
#[derive(Clone)]
pub struct CircleEvent {
    index_: Option<CircleEventIndex>, // the list index inside CircleEventQueue
    center_x_: f64,
    center_y_: f64,
    lower_x_: f64,
    beach_line_index_: Option<vb::BeachLineIndex>, //beach_line_iterator in C++
    is_site_point_: bool,
    /// How well it is worked out, and by how much it may be off at most
    how_: How,
    error_: f64,
    /// See `Builder::whole`
    whole_: bool,
}

impl fmt::Debug for CircleEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "CE(x:{:.12},y:{:.12},lx:{:.12})",
            self.center_x_, self.center_y_, self.lower_x_,
        )
    }
}

impl CircleEvent {
    pub(crate) fn new(bech_line_index: vb::BeachLineIndex, whole: bool) -> CircleEvent {
        Self {
            center_x_: 0_f64,
            center_y_: 0_f64,
            lower_x_: 0_f64,
            beach_line_index_: Some(bech_line_index),
            index_: None,
            is_site_point_: false,
            how_: How::Exact,
            error_: 0.0,
            whole_: whole,
        }
    }

    #[inline]
    pub(crate) fn set_3_ext(
        &mut self,
        x: ef::ExtendedExponentFpt,
        y: ef::ExtendedExponentFpt,
        lower_x: ef::ExtendedExponentFpt,
    ) {
        self.set_3(x.d(), y.d(), lower_x.d());
    }

    pub(crate) fn get_index(&self) -> Option<CircleEventIndex> {
        self.index_
    }

    pub(crate) fn set_index(&mut self, index: CircleEventIndex) {
        self.index_ = Some(index);
    }

    #[allow(dead_code)]
    pub(crate) fn x(&self) -> f64 {
        self.center_x_
    }

    pub(crate) fn x_as_xf(&self) -> ef::ExtendedExponentFpt {
        ef::ExtendedExponentFpt::from(self.center_x_)
    }

    pub(crate) fn set_x(&mut self, x: f64) -> &mut Self {
        self.center_x_ = x;
        self
    }

    pub(crate) fn y(&self) -> f64 {
        self.center_y_
    }

    /// convert self.y() to ExtendedExponentFpt
    #[allow(dead_code)]
    pub(crate) fn y_as_ext(&self) -> ef::ExtendedExponentFpt {
        ef::ExtendedExponentFpt::from(self.center_y_)
    }

    pub(crate) fn set_y(&mut self, y: f64) -> &mut Self {
        self.center_y_ = y;
        self
    }

    #[inline(always)]
    pub(crate) fn lower_x(&self) -> f64 {
        self.lower_x_
    }

    #[inline(always)]
    pub(crate) fn set_lower_x(&mut self, x: f64) -> &mut Self {
        self.lower_x_ = x;
        self
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub(crate) fn lower_y(&self) -> f64 {
        self.center_y_
    }

    #[inline(always)]
    pub(crate) fn set_3(&mut self, x: f64, y: f64, lower_x: f64) {
        let _ = self.set_x(x);
        let _ = self.set_y(y);
        let _ = self.set_lower_x(lower_x);
    }

    #[inline(always)]
    pub(crate) fn whole(&self) -> bool {
        self.whole_
    }
    #[inline(always)]
    pub(crate) fn how(&self) -> How {
        self.how_
    }
    #[inline(always)]
    pub(crate) fn error(&self) -> f64 {
        self.error_
    }
    #[inline(always)]
    pub(crate) fn set_error(&mut self, how: How, error: f64) {
        (self.how_, self.error_) = (how, error);
    }

    #[inline(always)]
    pub(crate) fn is_site_point(&self) -> bool {
        self.is_site_point_
    }

    #[inline(always)]
    pub(crate) fn set_is_site_point(&mut self) {
        self.is_site_point_ = true
    }

    #[cfg(any(feature = "ce_corruption_check", feature = "console_debug"))]
    #[allow(dead_code)]
    pub fn dbg(&self) {
        println!("[{},{}]", self.x(), self.y());
    }

    #[inline]
    /// sets the x coordinates inside the Cell.
    pub(crate) fn set_x_xf(&mut self, x: ef::ExtendedExponentFpt) {
        let _ = self.set_x(x.d());
    }

    #[inline]
    /// sets the y coordinate inside the Cell.
    pub(crate) fn set_y_xf(&mut self, y: ef::ExtendedExponentFpt) {
        let _ = self.set_y(y.d());
    }

    #[inline]
    /// sets the y coordinate inside the Cell.
    pub(crate) fn set_lower_x_xf(&mut self, x: ef::ExtendedExponentFpt) {
        let _ = self.set_lower_x(x.d());
    }

    #[inline]
    /// Returns the beach line index
    pub(crate) fn beach_line_index(&self) -> Option<vb::BeachLineIndex> {
        self.beach_line_index_
    }
}

/// An event in the queue
#[derive(Clone, Copy)]
struct Entry {
    lower_x: f64,
    y: f64,
    /// By how much they may be off
    error: f32,
    id: u32,
}

/// Holds circle events. Some of them become inactive while the algorithm runs, and are passed over
/// once they reach the top.
///
/// Changed for cura-wasm: a heap like that of GNU's `std::priority_queue`. Where a drawing is
/// symmetrical, events fall on the very same spot, and which of them comes first shows. There the
/// last bits count, so events that are too close to tell are worked out better, and in the end as Boost does.
pub(crate) struct CircleEventQueue<I: InputType> {
    all: Vec<CircleEvent>,
    inactive: Vec<bool>,
    /// The first event on top
    heap: Vec<Entry>,
    /// The sites of the events
    sites: Vec<[SiteEvent<I>; 3]>,
}
impl<I: InputType> Default for CircleEventQueue<I> {
    fn default() -> Self {
        Self { all: Vec::new(), inactive: Vec::new(), heap: Vec::new(), sites: Vec::new() }
    }
}

impl<I: InputType> CircleEventQueue<I> {
    pub(crate) fn reserve(&mut self, sites: usize) {
        self.all.reserve(sites * 3);
        self.sites.reserve(sites * 3);
        self.inactive.reserve(sites * 3);
    }
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    #[inline(always)]
    pub(crate) fn peek(&self) -> Option<&CircleEvent> {
        self.heap.first().map(|e| &self.all[e.id as usize])
    }

    /// Whether the first event comes after a site at `x`
    pub(crate) fn after(&mut self, x: f64) -> bool {
        use crate::predicate::ULPSX2;
        use crate::utils::ctypes::ulp_comparison;
        let k = self.heap[0].id as usize;
        if self.all[k].is_site_point() && self.all[k].lower_x() == x {
            return false;
        }
        // The original takes them for equal if they are nearly so, and that has to be told from not quite.
        while self.all[k].how() != How::Exact
            && (self.all[k].lower_x() - x).abs() <= self.all[k].error() + x.abs() * 4e-14
        {
            self.better(k);
        }
        ulp_comparison(x, self.all[k].lower_x(), ULPSX2) == std::cmp::Ordering::Less
    }

    pub(crate) fn pop_inactive_at_top(&mut self) -> Result<(), BvError> {
        while self.heap.first().is_some_and(|e| self.inactive[e.id as usize]) {
            self.pop_and_destroy()?;
        }
        Ok(())
    }

    #[inline(always)]
    fn later(&mut self, a: &mut Entry, b: &mut Entry) -> bool {
        if (a.lower_x - b.lower_x).abs() <= a.error as f64 + b.error as f64 + a.lower_x.abs() * 2e-14 {
            return self.close(a, b);
        }
        b.lower_x < a.lower_x
    }
    /// `later` for those that are too close to tell
    #[cold]
    fn close(&mut self, a: &mut Entry, b: &mut Entry) -> bool {
        loop {
            for e in [&mut *a, &mut *b] {
                *e = self.entry(e.id);
            }
            if (a.lower_x - b.lower_x).abs() > a.error as f64 + b.error as f64 + a.lower_x.abs() * 2e-14 {
                return b.lower_x < a.lower_x;
            }
            // The one that is worse first
            let (i, j) = (a.id as usize, b.id as usize);
            let (p, q) = (self.all[i].how() as u8, self.all[j].how() as u8);
            if p.min(q) == How::Exact as u8 {
                return if a.lower_x != b.lower_x { b.lower_x < a.lower_x } else { b.y < a.y };
            }
            self.better(if p <= q { i } else { j });
        }
    }
    #[inline]
    fn entry(&self, id: u32) -> Entry {
        let c = &self.all[id as usize];
        // Rounded up
        Entry { lower_x: c.lower_x(), y: c.y(), error: (c.error() * 1.000001) as f32, id }
    }
    /// Works an event out one step better.
    fn better(&mut self, k: usize) {
        let how = if self.all[k].how() == How::Quick { How::Fine } else { How::Exact };
        let s = &self.sites[k];
        let c = &mut self.all[k];
        if let Some(again) = circle_formation::<I>(&s[0], &s[1], &s[2], c.beach_line_index_.unwrap(), how, c.whole_) {
            c.set_3(again.x(), again.y(), again.lower_x());
            c.set_error(again.how(), again.error());
        } else {
            c.set_error(How::Exact, 0.0);
        }
    }
    /// Makes sure that the first event has its place on the right whole unit.
    pub(crate) fn place_top(&mut self) {
        if let Some(e) = self.heap.first() {
            let k = e.id as usize;
            let c = &self.all[k];
            if c.how() == How::Quick && on_edge(c) {
                self.better(k);
            }
        }
    }

    /// Where the vertex of an event is, in the same steps as Boost
    pub(crate) fn exact(&mut self, k: usize) -> (f64, f64) {
        while self.all[k].how() != How::Exact {
            self.better(k);
        }
        (self.all[k].center_x_, self.all[k].center_y_)
    }

    /// Was named pop in C++, but it was never used to actually get the item, only to destroy it
    pub(crate) fn pop_and_destroy(&mut self) -> Result<(), BvError> {
        let Some(&Entry { id, .. }) = self.heap.first() else {
            return Ok(());
        };
        self.inactive[id as usize] = true;
        let x = self.heap.pop().unwrap();
        let mut v = std::mem::take(&mut self.heap);
        let n = v.len();
        if n == 0 {
            return Ok(());
        }
        // `std::__adjust_heap`
        let (mut hole, mut child) = (0, 0);
        while child < (n - 1) / 2 {
            child = 2 * (child + 1);
            let (a, b) = v.split_at_mut(child);
            if self.later(&mut b[0], &mut a[child - 1]) {
                child -= 1;
            }
            v[hole] = v[child];
            hole = child;
        }
        if n % 2 == 0 && child == (n - 2) / 2 {
            child = 2 * (child + 1);
            v[hole] = v[child - 1];
            hole = child - 1;
        }
        self.raise(&mut v, hole, x);
        self.heap = v;
        Ok(())
    }

    /// `std::__push_heap`
    #[inline]
    fn raise(&mut self, v: &mut [Entry], mut hole: usize, mut x: Entry) {
        while hole > 0 {
            let up = (hole - 1) / 2;
            if !self.later(&mut v[up], &mut x) {
                break;
            }
            v[hole] = v[up];
            hole = up;
        }
        v[hole] = x;
    }

    /// Take ownership of the circle event,
    /// Update index
    /// return the `CircleEventIndex` of the inserted element
    pub(crate) fn associate_and_push(&mut self, mut ce: CircleEvent, sites: [SiteEvent<I>; 3]) -> CircleEventIndex {
        let id = CircleEventIndex(self.all.len() as u32);
        ce.set_index(id);
        self.sites.push(sites);
        self.all.push(ce);
        let x = self.entry(id.0);
        self.inactive.push(false);
        let mut v = std::mem::take(&mut self.heap);
        v.push(x);
        let last = v.len() - 1;
        self.raise(&mut v, last, x);
        self.heap = v;
        id
    }

    #[inline(always)]
    pub(crate) fn is_active(&self, circle_event_id: CircleEventIndex) -> bool {
        !self.inactive[circle_event_id.usize()]
    }

    pub(crate) fn deactivate(&mut self, circle_event_id: Option<CircleEventIndex>) {
        if let Some(id) = circle_event_id {
            self.inactive[id.usize()] = true;
        }
    }

    pub(crate) fn top(&self) -> Result<Option<&CircleEvent>, BvError> {
        let c = self.peek();
        if c.and_then(|c| c.index_).is_some_and(|id| !self.is_active(id)) {
            return Err(BvError::InternalError(format!(
                "Tried to use an inactive circle event, {}:{}",
                file!(),
                line!()
            )));
        }
        Ok(c)
    }
}
