// SPDX-License-Identifier:BSL-1.0

// Boost.Polygon library detail/voronoi_structures.hpp header file

//          Copyright Andrii Sydorchuk 2010-2012.
// Distributed under the Boost Software License, Version 1.0.
//    (See accompanying file LICENSE_1_0.txt or copy at
//          http://www.boost.org/LICENSE_1_0.txt)

// See http://www.boost.org for updates, documentation, and revision history of C++ code.

// Ported from C++ boost 1.76.0 to Rust in 2020/2021, 2025 by Eadf (github.com/eadf)

//! The data structures needed for the beachline.
//!
//! Changed for cura-wasm: Boost keeps the beach line in a `std::map`. All that is asked of it is what comes before and
//! after a node, and where a new site falls. So it is a list whose nodes also stand in one sorted row.

use crate::InputType;
use crate::circle_event::CircleEventIndex;
use crate::diagram::EdgeIndex;
use crate::predicate::node_comparison_predicate::node_comparison;
use crate::site_event as vse;
use std::fmt;

/// The number of a node. It never changes, and is not used again.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct BeachLineIndex(pub(crate) u32);

impl fmt::Display for BeachLineIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Represents a bisector node made by two arcs that correspond to the left
/// and right sites. Arc is defined as a curve with points equidistant from
/// the site and from the sweep line. If the site is a point then arc is
/// a parabola, otherwise it's a line segment. A segment site event will
/// produce different bisectors based on its direction.
/// In general case two sites will create two opposite bisectors. That's
/// why the order of the sites is important to define the unique bisector.
/// The one site is considered to be newer than the other one if it was
/// processed by the algorithm later (has greater index).
#[derive(Copy, Clone)]
pub struct BeachLineNodeKey<I: InputType> {
    left_site_: vse::SiteEvent<I>,
    right_site_: vse::SiteEvent<I>,
}

impl<I: InputType> BeachLineNodeKey<I> {
    pub fn new_1(new_site: vse::SiteEvent<I>) -> Self {
        Self::new_2(new_site, new_site)
    }
    pub fn new_2(left_site: vse::SiteEvent<I>, right_site: vse::SiteEvent<I>) -> Self {
        Self { left_site_: left_site, right_site_: right_site }
    }
    #[inline(always)]
    pub(crate) fn left_site(&self) -> &vse::SiteEvent<I> {
        &self.left_site_
    }
    #[inline(always)]
    pub(crate) fn right_site(&self) -> &vse::SiteEvent<I> {
        &self.right_site_
    }
}

impl<I: InputType> fmt::Debug for BeachLineNodeKey<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "L:{:?},R:{:?}", self.left_site(), self.right_site())
    }
}

const NONE: u32 = u32::MAX;

/// A bisector, with the half-edge of the diagram that belongs to it
pub struct Node<I: InputType> {
    pub key: BeachLineNodeKey<I>,
    /// None for the temporary one between both sides of a segment
    pub edge: Option<EdgeIndex>,
    /// The circle event in which it is the right bisector
    pub circle: Option<CircleEventIndex>,
    prev: u32,
    next: u32,
    /// Goes up along the line
    place: u64,
}

pub(crate) struct BeachLine<I: InputType> {
    nodes: Vec<Node<I>>,
    /// Those that are in the line, in their order, with their places
    row: Vec<(u64, u32)>,
}

impl<I: InputType> Default for BeachLine<I> {
    fn default() -> Self {
        Self { nodes: Vec::new(), row: Vec::new() }
    }
}

impl<I: InputType> std::ops::Index<BeachLineIndex> for BeachLine<I> {
    type Output = Node<I>;
    #[inline(always)]
    fn index(&self, i: BeachLineIndex) -> &Node<I> {
        &self.nodes[i.0 as usize]
    }
}
impl<I: InputType> std::ops::IndexMut<BeachLineIndex> for BeachLine<I> {
    #[inline(always)]
    fn index_mut(&mut self, i: BeachLineIndex) -> &mut Node<I> {
        &mut self.nodes[i.0 as usize]
    }
}

impl<I: InputType> BeachLine<I> {
    pub(crate) fn reserve(&mut self, sites: usize) {
        self.nodes.reserve(sites * 2);
    }
    #[inline(always)]
    pub(crate) fn last(&self) -> Option<BeachLineIndex> {
        self.row.last().map(|r| BeachLineIndex(r.1))
    }
    #[inline(always)]
    pub(crate) fn next(&self, i: BeachLineIndex) -> Option<BeachLineIndex> {
        let n = self[i].next;
        (n != NONE).then_some(BeachLineIndex(n))
    }
    #[inline(always)]
    pub(crate) fn prev(&self, i: BeachLineIndex) -> Option<BeachLineIndex> {
        let n = self[i].prev;
        (n != NONE).then_some(BeachLineIndex(n))
    }
    /// Where a node is in the row
    #[inline]
    fn at(&self, i: BeachLineIndex) -> usize {
        let place = self[i].place;
        self.row.partition_point(|r| r.0 < place)
    }

    /// Puts a node right before another, or at the end.
    pub(crate) fn insert(
        &mut self,
        before: Option<BeachLineIndex>,
        key: BeachLineNodeKey<I>,
        edge: Option<EdgeIndex>,
    ) -> BeachLineIndex {
        let at = before.map_or(self.row.len(), |b| self.at(b));
        let i = self.nodes.len() as u32;
        let low = if at > 0 { self.row[at - 1].0 } else { 0 };
        let mut high = self.row.get(at).map_or(u64::MAX, |r| r.0);
        if high == u64::MAX {
            // Many are put at the end one after the other.
            high = low.saturating_add(1 << 33);
        }
        let place = low + (high - low) / 2;
        let next = self.row.get(at).map_or(NONE, |r| r.1);
        let prev = if at > 0 { self.row[at - 1].1 } else { NONE };
        self.nodes.push(Node { key, edge, circle: None, prev, next, place });
        self.row.insert(at, (place, i));
        if prev != NONE {
            self.nodes[prev as usize].next = i;
        }
        if next != NONE {
            self.nodes[next as usize].prev = i;
        }
        if place == low {
            self.spread();
        }
        BeachLineIndex(i)
    }
    /// Makes room between all of them.
    #[cold]
    fn spread(&mut self) {
        let step = (1 << 62) / (self.row.len() as u64 + 1);
        for (k, r) in (1..).zip(&mut self.row) {
            r.0 = k * step;
            self.nodes[r.1 as usize].place = r.0;
        }
    }
    pub(crate) fn remove(&mut self, i: BeachLineIndex) {
        let at = self.at(i);
        self.row.remove(at);
        let (prev, next) = (self[i].prev, self[i].next);
        if prev != NONE {
            self.nodes[prev as usize].next = next;
        }
        if next != NONE {
            self.nodes[next as usize].prev = prev;
        }
    }
    #[inline(always)]
    pub(crate) fn set_right_site(&mut self, i: BeachLineIndex, site: vse::SiteEvent<I>) {
        self[i].key.right_site_ = site;
    }

    /// The first node that is not below a new site
    pub(crate) fn lower_bound(&self, site: vse::SiteEvent<I>) -> Option<BeachLineIndex> {
        let key = BeachLineNodeKey::new_1(site);
        let k = self.row.partition_point(|r| node_comparison::<I>(&self.nodes[r.1 as usize].key, &key));
        self.row.get(k).map(|r| BeachLineIndex(r.1))
    }
}
