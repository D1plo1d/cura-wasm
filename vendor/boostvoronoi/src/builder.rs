// SPDX-License-Identifier:BSL-1.0

// Boost.Polygon library detail/robust_fpt.hpp header file

//          Copyright Andrii Sydorchuk 2010-2012.
// Distributed under the Boost Software License, Version 1.0.
//    (See accompanying file LICENSE_1_0.txt or copy at
//          http://www.boost.org/LICENSE_1_0.txt)

// See http://www.boost.org for updates, documentation, and revision history of C++ code..

// Ported from C++ boost 1.76.0 to Rust in 2020/2021 by Eadf (github.com/eadf)

//! Contains the builder code.

use crate::beach_line as vb;
use crate::circle_event as vc;
use crate::diagram as vd;
use crate::end_point as vep;
use crate::predicate as vp;
use crate::site_event as vse;
#[cfg(feature = "console_debug")]
use crate::t;
use crate::{
    BvError, InputType,
    geometry::{Line, Point},
    tln,
};

use std::collections::BinaryHeap;

#[cfg(test)]
mod tests;

/// The sweepline algorithm implementation to compute Voronoi diagram of
/// points and non-intersecting segments (excluding endpoints).
/// Complexity - O(N*logN), memory usage - O(N), where N is the total number
/// of input geometries.
///
/// CONTRACT:
/// 1) Input geometries should be of signed integer type (e.g. i32, i64).
/// 2) Input geometries should never intersect except at their endpoints.
///
/// IMPLEMENTATION DETAILS:
/// Each input point creates one input site. Each input segment creates three
/// input sites: two for its endpoints and one for the segment itself (this is
/// made to simplify output construction). All the site objects are constructed
/// and sorted at the algorithm initialization step. Priority queue is used to
/// dynamically hold circle events. At each step of the algorithm execution the
/// leftmost event is retrieved by comparing the current site event and the
/// topmost element from the circle event queue. STL map (red-black tree)
/// container was chosen to hold state of the beach line. The keys of the map
/// correspond to the neighboring sites that form a bisector and values map to
/// the corresponding Voronoi edges in the output data structure.
/// ```
/// # use boostvoronoi::geometry::{Point,Line};
/// # use boostvoronoi::builder::Builder;
/// use boostvoronoi::BvError;
///
/// type I = i32; // this is the integer input type
/// type F = f64; // this is the float output type (circle event coordinates)
///
/// // Points should be unique. Points should not intersect lines
/// let p = vec!(Point{x:9_i32, y:10});
/// // Lines may only intersect at the endpoints.
/// let s = vec!(Line::new(Point{x:10_i32, y:11}, Point{x:12, y:13}));
/// let result = Builder::<I>::default()
///     // You will have to keep track of the input geometry. it will be referenced as
///     // input geometry indices in the output.
///     // `with_vertices()` and `with_segments()` accepts iterators of anything that implements
///     // `Into()` for `Point` and `Line`
///     .with_vertices(p.iter())?
///     .with_segments(s.iter())?
///     // this will generate the list of cells, edges and circle events (aka vertices)
///     .build()?;
/// # Ok::<(), BvError>(())
/// ```
pub struct Builder<I: InputType> {
    pub(crate) site_events_: Vec<vse::SiteEvent<I>>,
    circle_events_: vc::CircleEventQueue<I>,
    end_points_: BinaryHeap<vep::EndPointPair<I>>,
    pub(crate) beach_line_: vb::BeachLine<I>,
    // The number of input sites if points and segments are counted as one.
    // (segments generates two site events so we can't use the length of the list)
    index_: u32,
    how_: vp::lazy_circle_formation::How,
    whole_: bool,
    segments_added_: bool, // make sure eventual vertices are added before segments
    #[cfg(feature = "console_debug")]
    debug_circle_counter_: isize, // Just for debugging purposes
    #[cfg(feature = "console_debug")]
    debug_site_counter_: isize, // Just for debugging purposes
}

/// What a diagram's vertices were made from
pub struct Events<I: InputType>(vc::CircleEventQueue<I>);
impl<I: InputType> Events<I> {
    /// Where Boost has a vertex, to the last bit
    pub fn exact(&mut self, v: &vd::Vertex) -> (f64, f64) {
        if v.error_ == 0.0 { (v.x_, v.y_) } else { self.0.exact(v.event_ as usize) }
    }
}

impl<I: InputType> Default for Builder<I> {
    fn default() -> Self {
        Self {
            site_events_: Vec::new(),
            beach_line_: vb::BeachLine::default(),
            index_: 0,
            end_points_: BinaryHeap::new(),
            circle_events_: vc::CircleEventQueue::default(),
            #[cfg(feature = "console_debug")]
            debug_circle_counter_: 0,
            #[cfg(feature = "console_debug")]
            debug_site_counter_: 0,
            segments_added_: false,
            how_: vp::lazy_circle_formation::How::Quick,
            whole_: false,
        }
    }
}

impl<I: InputType> Builder<I> {
    /// Makes the diagram the way CuraEngine has Boost make it, with vertices cut to whole units. An edge between two on
    /// the same unit is left out.
    pub fn whole(mut self) -> Self {
        self.whole_ = true;
        self
    }

    /// Inserts vertices.
    /// This should be done before inserting segments.
    /// This method accepts iterators of anything that implements `Into<boostvoronoi::prelude::Point>`
    pub fn with_vertices<T, IT>(mut self, vertices: T) -> Result<Self, BvError>
    where
        T: IntoIterator<Item = IT>,
        IT: Copy + Into<Point<I>>,
    {
        if self.segments_added_ {
            return Err(BvError::VerticesGoesFirst(
                "Vertices should be added before segments".to_string(),
            ));
        }
        for v in vertices.into_iter().map(|v| -> Point<I> { v.into() }) {
            let mut s = vse::SiteEvent::<I>::new(vse::Site::Point(v), self.index_);
            s.or_source_category(vd::ColorBits::SINGLE_POINT__BIT);
            self.site_events_.push(s);
            self.index_ += 1;
        }
        Ok(self)
    }

    /// Inserts segments.
    /// This should be done after inserting vertices.
    /// This method accepts iterators of anything that implements `Into<boostvoronoi::prelude::Line>`
    pub fn with_segments<T, IT>(mut self, segments: T) -> Result<Self, BvError>
    where
        T: IntoIterator<Item = IT>,
        IT: Copy + Into<Line<I>>,
    {
        type Cb = vd::ColorBits;
        for line in segments.into_iter().map(|s| -> Line<I> { s.into() }) {
            #[allow(clippy::branches_sharing_code)]
            let exact = matches!(self.how_, vp::lazy_circle_formation::How::Exact);
            let se = if exact && line.start == line.end {
                // Boost has three points then, of which the last still counts as a segment.
                for part in [Cb::SEGMENT_START_POINT__BIT, Cb::SEGMENT_END_POINT__BIT] {
                    let mut s = vse::SiteEvent::<I>::new(vse::Site::Point(line.start), self.index_);
                    s.or_source_category(part);
                    self.site_events_.push(s);
                }
                let mut s = vse::SiteEvent::<I>::new(vse::Site::Point(line.start), self.index_);
                s.or_source_category(Cb::REVERSE_SEGMENT);
                s
            } else if line.start == line.end {
                // take care of the case when a line is actually a point
                let mut se = vse::SiteEvent::<I>::new(vse::Site::Point(line.start), self.index_);
                se.or_source_category(Cb::SINGLE_POINT__BIT);
                se
            } else {
                // the line was a line with unique endpoints
                let mut s1 = vse::SiteEvent::<I>::new(vse::Site::Point(line.start), self.index_);
                s1.or_source_category(Cb::SEGMENT_START_POINT__BIT);

                let mut s2 = vse::SiteEvent::<I>::new(vse::Site::Point(line.end), self.index_);
                s2.or_source_category(Cb::SEGMENT_END_POINT__BIT);

                self.site_events_.push(s1);
                self.site_events_.push(s2);
                let site = vse::Site::from(line);

                if vp::point_comparison::point_comparison(line.start, line.end) {
                    let mut s3 = vse::SiteEvent::<I>::new(site, self.index_);
                    s3.or_source_category(Cb::INITIAL_SEGMENT);
                    s3
                } else {
                    let mut s3 = vse::SiteEvent::<I>::new(site.reverse(), self.index_);
                    s3.or_source_category(Cb::REVERSE_SEGMENT);
                    s3
                }
            };
            self.site_events_.push(se);
            self.index_ += 1;
        }
        self.segments_added_ = true;
        Ok(self)
    }

    /// Works everything out as Boost does from the start. Only lines that cross each other make a difference: with those Boost
    /// comes upon places that are not numbers. This has to come before the lines.
    pub fn as_boost(mut self) -> Self {
        self.how_ = vp::lazy_circle_formation::How::Exact;
        self
    }
    /// As `build_quick`, with all vertices as Boost has them
    pub fn build(self) -> Result<vd::Diagram, BvError> {
        let (mut d, mut events) = self.build_quick()?;
        for v in d.vertices_.iter_mut().filter(|v| v.error_ > 0.0) {
            (v.x_, v.y_) = events.exact(v);
            v.error_ = 0.0;
        }
        Ok(d)
    }

    /// Run sweep-line algorithm and fill output data structure. Vertices may be off by their `error`, but never so much that
    /// they would be rounded to another whole unit than those of Boost.
    pub fn build_quick(mut self) -> Result<(vd::Diagram, Events<I>), BvError> {
        let mut output: vd::Diagram = vd::Diagram::new(self.site_events_.len());
        self.beach_line_.reserve(self.site_events_.len());
        self.circle_events_.reserve(self.site_events_.len());

        let mut site_event_iterator_: vse::SiteEventIndexType = self.init_sites_queue();

        tln!("********************************************************************************");
        tln!("->build()");
        tln!("********************************************************************************");

        self.init_beach_line(&mut site_event_iterator_, &mut output)?;
        #[cfg(feature = "console_debug")]
        let mut i = 0;

        // The algorithm stops when there are no events to process.
        while !self.circle_events_.is_empty()
            || (site_event_iterator_ as usize != self.site_events_.len())
        {
            #[cfg(feature = "console_debug")]
            {
                tln!("################################################");
                tln!(
                    "loop:{} circle_events_:{} num_vertices:{} beach_line:{} debug_site_counter:{} debug_circle_counter:{}",
                    i,
                    self.circle_events_.len(),
                    output.num_vertices(),
                    self.beach_line_.len(),
                    self.debug_site_counter_,
                    self.debug_circle_counter_,
                );
                tln!("################################################");
                if i >= 8 {
                    self.beach_line_.dbgpa_compat_(&self.circle_events_)?;
                    print!("");
                }
                i += 1;
            }
            if self.circle_events_.is_empty() {
                self.process_site_event(&mut site_event_iterator_, &mut output)?;
            } else if site_event_iterator_ as usize == self.site_events_.len() {
                self.process_circle_event(&mut output)?;
            } else if self
                .circle_events_
                .after(crate::cast::<I, f64>(self.site_events_[site_event_iterator_ as usize].x0()))
            {
                self.process_site_event(&mut site_event_iterator_, &mut output)?;
            } else {
                self.process_circle_event(&mut output)?;
            }
            self.circle_events_.pop_inactive_at_top()?;
        }

        // Finish the diagram construction.
        if !output.finish(self.whole_, &mut self.circle_events_) {
            return Err(BvError::SelfIntersecting("the diagram has no order".to_string()));
        }
        Ok((output, Events(self.circle_events_)))
    }

    pub(crate) fn init_sites_queue(&mut self) -> vse::SiteEventIndexType {
        // Sort site events.
        if self.whole_ {
            self.site_events_
                .sort_by(vp::event_comparison_predicate::event_comparison_ii::<I>);
        } else {
            // Which of two corners at the same spot stays depends on GNU's `std::sort`.
            let less = |a: &vse::SiteEvent<I>, b: &vse::SiteEvent<I>| {
                vp::event_comparison_predicate::event_comparison_bii::<I>(a, b)
            };
            crate::utils::sort::sort(&mut self.site_events_, less);
        }

        // Remove duplicates.
        self.site_events_.dedup();

        // Index sites.
        for (cur, s) in self.site_events_.iter_mut().enumerate() {
            s.set_sorted_index(cur as u32);
        }
        #[cfg(feature = "console_debug")]
        {
            tln!("post dedup:");
            self.debug_site_events();
        }
        // Init site iterator.
        let site_event_iterator_: vse::SiteEventIndexType = 0;
        site_event_iterator_
    }

    pub(crate) fn init_beach_line(
        &mut self,
        site_event_iterator_: &mut vse::SiteEventIndexType,
        output: &mut vd::Diagram,
    ) -> Result<(), BvError> {
        if self.site_events_.is_empty() {
            return Ok(());
        }
        if self.site_events_.len() == 1 {
            // Handle single site event case.
            let site = &self.site_events_[0];
            output.process_single_site_(site); //site.sorted_index(), site.initial_index(), site.source_category());
            *site_event_iterator_ += 1;
        } else {
            let mut skip = 0;

            while (*site_event_iterator_ as usize) < self.site_events_.len()
                && vp::is_vertical::<I>(
                    self.site_events_[*site_event_iterator_ as usize].point0(),
                    self.site_events_[0].point0(),
                )
                && self.site_events_[*site_event_iterator_ as usize].is_vertical()
            {
                *site_event_iterator_ += 1;
                skip += 1;
            }

            if skip == 1 {
                // Init beach line with the first two sites.
                self.init_beach_line_default(site_event_iterator_, output)?;
            } else {
                // Init beach line with collinear vertical sites.
                self.init_beach_line_collinear_sites(site_event_iterator_, output)?;
            }
        }
        Ok(())
    }

    /// Init beach line with the two first sites.
    /// The first site is always a point.
    fn init_beach_line_default(
        &mut self,
        site_event_iterator_: &mut vse::SiteEventIndexType,
        output: &mut vd::Diagram,
    ) -> Result<(), BvError> {
        // Get the first and the second site event.
        let first = *site_event_iterator_ - 1;
        let first = self.site_events_[first as usize];
        let second = *site_event_iterator_;
        let second = self.site_events_[second as usize];
        tln!("insert_new_arc init_beach_line_default");
        let _ = self.insert_new_arc(
            first,
            first,
            second,
            None,
            output,
        );

        // The second site was already processed. Move the iterator.
        *site_event_iterator_ += 1;
        Ok(())
    }

    /// Init beach line with collinear sites.
    fn init_beach_line_collinear_sites(
        &mut self,
        site_event_iterator_: &vse::SiteEventIndexType,
        output: &mut vd::Diagram,
    ) -> Result<(), BvError> {
        let mut it_first: vse::SiteEventIndexType = 0;
        let mut it_second: vse::SiteEventIndexType = 1;
        while it_second != *site_event_iterator_ {
            let first = &self.site_events_[it_first as usize];
            let second = &self.site_events_[it_second as usize];

            // Update the output.
            let edge = output.insert_new_edge_2_(*first, *second).0;

            // Insert a new bisector into the beach line.
            self.beach_line_.insert(None, vb::BeachLineNodeKey::<I>::new_2(*first, *second), Some(edge));
            // Update iterators.
            it_first += 1;
            it_second += 1;
        }
        Ok(())
    }

    /// Forgets the circle event of a node.
    #[inline]
    fn deactivate(&mut self, node: vb::BeachLineIndex) {
        let id = self.beach_line_[node].circle.take();
        self.circle_events_.deactivate(id);
    }

    pub(crate) fn process_site_event(
        &mut self,
        site_event_iterator_: &mut vse::SiteEventIndexType,
        output: &mut vd::Diagram,
    ) -> Result<(), BvError> {
        let first = *site_event_iterator_ as usize;
        let site_event = self.site_events_[first];
        let mut last_index = first + 1;

        if !site_event.is_segment() {
            // If a new site is an end point of some segment,
            // remove temporary nodes from the beach line data structure.
            while self.end_points_.peek().is_some_and(|e| e.site() == site_event.point0()) {
                let e = self.end_points_.pop().unwrap();
                self.beach_line_.remove(*e.beachline_index());
            }
        } else {
            while self
                .site_events_
                .get(last_index)
                .is_some_and(|s| s.is_segment() && s.point0() == site_event.point0())
            {
                last_index += 1;
            }
        }

        // Find the node in the binary search tree with left arc
        // lying above the new site point.
        let mut right = self.beach_line_.lower_bound(site_event);

        for k in first..last_index {
            let mut site_event = self.site_events_[k];
            // Do further processing depending on the above node position.
            // For any two neighboring nodes the second site of the first node
            // is the same as the first site of the second node.
            let Some(node) = right else {
                // The above arc corresponds to the second arc of the last node.
                let left = self.beach_line_.last().ok_or_else(|| BvError::InternalError("No beach line".to_string()))?;
                let key = self.beach_line_[left].key;
                let site_arc = *key.right_site();

                // Insert new nodes into the beach line. Update the output.
                let new = self.insert_new_arc(site_arc, site_arc, site_event, None, output);

                // Add a candidate circle to the circle event queue.
                // There could be only one new circle event formed by
                // a new bisector and the one on the left.
                self.activate_circle_event(*key.left_site(), site_arc, site_event, new);
                right = Some(new);
                continue;
            };
            let key = self.beach_line_[node].key;
            let Some(left) = self.beach_line_.prev(node) else {
                // The above arc corresponds to the first site of the first node.
                let site_arc = *key.left_site();

                // Insert new nodes into the beach line. Update the output.
                let new = self.insert_new_arc(site_arc, site_arc, site_event, right, output);

                // If the site event is a segment, update its direction.
                if site_event.is_segment() {
                    site_event.inverse();
                }

                // Add a candidate circle to the circle event queue.
                // There could be only one new circle event formed by
                // a new bisector and the one on the right.
                self.activate_circle_event(site_event, site_arc, *key.right_site(), node);
                right = Some(new);
                continue;
            };
            // The above arc corresponds neither to the first,
            // nor to the last site in the beach line.
            let (site_arc2, site3) = (*key.left_site(), *key.right_site());

            // Remove the candidate circle from the event queue.
            self.deactivate(node);

            let before = self.beach_line_[left].key;
            let (site1, site_arc1) = (*before.left_site(), *before.right_site());

            // Insert new nodes into the beach line. Update the output.
            let new = self.insert_new_arc(site_arc1, site_arc2, site_event, right, output);

            // Add candidate circles to the circle event queue.
            // There could be up to two circle events formed by
            // a new bisector and the one on the left or right.
            self.activate_circle_event(site1, site_arc1, site_event, new);

            // If the site event is a segment, update its direction.
            if site_event.is_segment() {
                site_event.inverse();
            }
            self.activate_circle_event(site_event, site_arc2, site3, node);
            right = Some(new);
        }
        *site_event_iterator_ = last_index as vse::SiteEventIndexType;
        Ok(())
    }

    /// In general case circle event is made of the three consecutive sites
    /// that form two bisectors in the beach line data structure.
    /// Let circle event sites be A, B, C, two bisectors that define
    /// circle event are (A, B), (B, C). During circle event processing
    /// we remove (A, B), (B, C) and insert (A, C). As beach line comparison
    /// works correctly only if one of the nodes is a new one we remove
    /// (B, C) bisector and change (A, B) bisector to the (A, C). That's
    /// why we use replace_key() there and take all the responsibility that
    /// map data structure keeps correct ordering.
    pub(crate) fn process_circle_event(&mut self, output: &mut vd::Diagram) -> Result<(), BvError> {
        let wrong = |what: &str| BvError::InternalError(format!("{what} missing at a circle event"));
        // Get the topmost circle event.
        self.circle_events_.place_top();
        let circle_event = self.circle_events_.top()?.ok_or_else(|| wrong("event"))?;
        let second = circle_event.beach_line_index().ok_or_else(|| wrong("node"))?;

        // Get the C site.
        let mut site3 = *self.beach_line_[second].key.right_site();
        // Get the half-edge corresponding to the second bisector - (B, C).
        let bisector2 = self.beach_line_[second].edge.ok_or_else(|| wrong("second bisector"))?;

        // Get the half-edge corresponding to the first bisector - (A, B).
        let first = self.beach_line_.prev(second).ok_or_else(|| wrong("node before"))?;
        let bisector1 = self.beach_line_[first].edge.ok_or_else(|| wrong("first bisector"))?;

        // Get the A site.
        let site1 = *self.beach_line_[first].key.left_site();
        #[allow(clippy::suspicious_operation_groupings)]
        if !site1.is_segment() && site3.is_segment() && site3.point1() == site1.point0() {
            site3.inverse();
        }

        // Change the (A, B) bisector node to the (A, C) bisector node.
        self.beach_line_.set_right_site(first, site3);

        // Insert the new bisector into the beach line.
        let edge = output.insert_new_edge_5_(site1, site3, circle_event, bisector1, bisector2).0;
        self.beach_line_[first].edge = Some(edge);

        // Remove the (B, C) bisector node from the beach line.
        self.beach_line_.remove(second);

        // Pop the topmost circle event from the event queue.
        self.circle_events_.pop_and_destroy()?;

        // Check new triplets formed by the neighboring arcs
        // to the left for potential circle events.
        if let Some(before) = self.beach_line_.prev(first) {
            self.deactivate(first);
            let site_l1 = *self.beach_line_[before].key.left_site();
            self.activate_circle_event(site_l1, site1, site3, first);
        }

        // Check the new triplet formed by the neighboring arcs
        // to the right for potential circle events.
        if let Some(after) = self.beach_line_.next(first) {
            self.deactivate(after);
            let site_r1 = *self.beach_line_[after].key.right_site();
            self.activate_circle_event(site1, site3, site_r1, after);
        }
        Ok(())
    }

    /// Insert new nodes into the beach line, before `position` or at its end. Update the output.
    fn insert_new_arc(
        &mut self,
        site_arc1: vse::SiteEvent<I>,
        site_arc2: vse::SiteEvent<I>,
        site_event: vse::SiteEvent<I>,
        position: Option<vb::BeachLineIndex>,
        output: &mut vd::Diagram,
    ) -> vb::BeachLineIndex {
        // Create two new bisectors with opposite directions.
        let mut other_side = site_event;
        if site_event.is_segment() {
            // Set correct orientation for the first site of the second node.
            other_side.inverse();
        }
        // Update the output.
        let edges = output.insert_new_edge_2_(site_arc2, site_event);
        let key = vb::BeachLineNodeKey::<I>::new_2;
        let mut next = self.beach_line_.insert(position, key(other_side, site_arc2), Some(edges.1));
        if site_event.is_segment() {
            // Update the beach line with temporary bisector, that will
            // disappear after processing site event corresponding to the
            // second endpoint of the segment site.
            next = self.beach_line_.insert(Some(next), key(site_event, other_side), None);
            // Update the data structure that holds temporary bisectors.
            self.end_points_.push(vep::EndPointPair::new(site_event.point1(), next));
        }
        self.beach_line_.insert(Some(next), key(site_arc1, site_event), Some(edges.0))
    }

    /// Add a new circle event to the event queue.
    /// bisector_node corresponds to the (site2, site3) bisector.
    fn activate_circle_event(
        &mut self,
        site1: vse::SiteEvent<I>,
        site2: vse::SiteEvent<I>,
        site3: vse::SiteEvent<I>,
        bisector_node: vb::BeachLineIndex,
    ) {
        // Check if the three input sites create a circle event.
        let how = self.how_;
        if let Some(c) =
            vp::circle_formation_predicate::circle_formation::<I>(&site1, &site2, &site3, bisector_node, how, self.whole_)
        {
            // Add the new circle event to the circle events queue.
            // Update bisector's circle event iterator to point to the
            // new circle event in the circle event queue.
            let id = self.circle_events_.associate_and_push(c, [site1, site2, site3]);
            self.beach_line_[bisector_node].circle = Some(id);
        }
    }
}
