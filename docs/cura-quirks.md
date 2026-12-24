# Oddities of the original that this port repeats

This port aims to write the same G-code as CuraEngine 5.14.0, so it has to repeat its mistakes too. While porting each stage we came across the ones below. All of them are copied on purpose, except for one that can damage a printer. **Please don't fix them here**: a fix would move lines away from Cura's.

Names in `code` are those of the original's functions, classes and settings. "µm" is the unit of all of its coordinates. None of this has been reported to UltiMaker by us, and some of it may be intended.

## The one that is not repeated

**With a raft, a model whose first layer is empty is printed inside the raft.** Some models touch the bed only at points too small to print, so their first layer comes out empty and is taken away (`remove_empty_first_layers`, which is on by default). `FffPolygonGenerator::removeEmptyFirstLayers` then lowers the model by the height of the highest empty layer. That height already includes the raft. For a rabbit 40 mm tall on a Creality Ender-3, CuraEngine 5.14.0 finishes the raft at Z 0.94 and goes on with the first layer of the model at Z 0.05, which drives the nozzle into the raft. Without a raft, or with "Remove Empty First Layers" off, all is well.

*Here:* the model is lowered by the height of its own empty layers only, and stays on top of the raft.

## Where Cura does not agree with itself

These make the original's own output change from run to run, or from machine to machine. Here a port has to choose one of the answers.

- **Seams of thin-wall loops.** `SkeletalTrapezoidation::connectJunctions` takes the next place to start from an `unordered_set` of memory addresses. Which one comes first depends on where the memory allocator put things, so with more than one thread (Cura's default) two runs of the same file differ. With Benchy, 16 of 240 layers were not the same between two runs of the official program. The difference is which corner a loop starts from, and sometimes a width in the last micron. *Here:* the order that the set has when no two addresses collide, which is what most layers of the original have. Against any one of its runs, 7 to 11 layers differ: fewer than between two of its own.
- **Tree supports.** Branches are kept in sets sorted by memory address, and are merged in as many groups as the computer has cores, so the trees depend on the machine and on the run. `found_partial_placement` in `TreeSupport::setToModelContact` is read before it has a value. *Here:* the order in which branches were made, eight cores, and `false`.
- **Random numbers.** Fuzzy skin, random seams and lightning infill share the C library's `rand()` between threads. *Here:* the same generator, seeded with the layer's number for each layer, so that a slice can be repeated.
- **Mesh order on the command line.** Models from a settings file are loaded in the order of a hash table. *Here:* in the order given.
- **Places that are equally far away.** The search for the painted spot next to a piece of a model (`SpatialLookup`) and the order in which `MeshMaterialSplitter` goes through its pieces depend on hash tables and threads. With more threads, what is painted changes by a tenth of a millimetre or so. *Here:* the lowest one comes first, by height, then depth, then width, which is what the original gives on one thread.
- **Boost's Voronoi builder** accepts some point–point–segment events that it should not, which gives vertices far away from any part. The upstream of `vendor/boostvoronoi` corrects that; the slicer switches the correction off (feature `whole`).

## Numbers

- Numbers between −1 and 0 are written without their zero (`-.583`), and a plain zero of some values as `0.00` (`writeDoubleToStream`, `PrecisionedDouble`).
- Filament amounts in the header go through a `float`, so the last digits are off.
- The command line program cuts the numbers in its settings file to six decimals. Cura itself does not use that way in.
- `Duration` cannot be less than zero, which makes the slow ramp of the fan at the start of a layer vanish in some cases.
- Penalties for overhanging and unsupported paths are cut to whole numbers.
- Two lines are intersected in single precision (`LinearAlg2D::lineLineIntersection`). `AngleRadians` loses its lowest bits when it wraps around.
- The planner's distances use `sqrtf`.
- `support_wall_thickness` is read as whole millimetres but used as micrometres. Lightning infill is given the number of walls where a thickness in micrometres is expected.
- `handleWallStruts` multiplies in 32 bits and overflows on large parts.
- `initial_bottom_layers` and `cool_fan_full_layer` are read as layer numbers, which begin at 1 for people and at 0 inside, so they come out one less than set.

## Settings, as the desktop app works them out

- A formula that fails counts as 0, without a word. Some printers have words in their profiles that are not in quotes, such as `=zigzag` (AnkerMake M5C) or `concentric` (Eazao M500), and they all come out as 0.
- The text "false" counts as true in a formula.
- An extruder number of -1 as text means the last extruder (`extruderValue`), but -1 as a number the first.
- What an extruder's definition says goes before what the printer's says, and changes to settings that the general definition does not know are left out.
- `nozzle_offsetting_for_disallowed_areas` never does anything. `SliceDataStorage::getMachineBorder` asks the settings of the group of models whether it is there, and it only ever is among those of the printer.

## Slicing and outlines

- Outlines are snapped to a grid of 4 µm.
- Where a triangle is cut, the position is rounded up from three quarters on, not from a half.
- Cells of the search grid around zero are twice as wide as all others, because coordinates are cut towards zero.
- `PossibleStitch::operator<` is not a proper order, so the choice between equally good stitches depends on the queue.
- `Simplify` counts from the number of points at the start in every pass, although it has removed some since.
- `Polygon::makeConvex` skips points.
- Closed brim lines are offset as if they were open.
- `getFirstLayerOutline` smooths copies of the outlines and throws them away.
- Clipper's successor for unions, Wagyu, looks for points that lines pass closely from right to left and never finds any.

- The box around a model grows with "Horizontal Expansion" and with a mold's width. Some steps ask it whether two models touch, so they answer for the grown ones.

## Walls

- `filterCentral` has a condition that can never be true.
- Beading strategies for the outer wall don't pass on the point where the transition is anchored.
- Grouping the dots in the middle of narrow parts forgets to divide the sum by their number.
- Voronoi vertices are cut to whole micrometres.
- `ExtrusionLine::shorterThan` counts the way back to the start for open lines as well.
- `insertSeamPoint` swaps the widths at the two ends.
- Loops are marked as closed after stitching even when a gap remains.
- `bottom_most_surface` looks at the layer above.
- The separate wall settings for the lowest skins are only used when something is being bridged.
- The walls of the topmost and lowest skins are not slowed down on the first layers.
- "None" as preference for the seam's corner counts as "inner".
- The spiral vase works out the area of each layer again and then writes over it.

## Skin and infill

- Skins that are not monotonic use `top_bottom_pattern`, even where the pattern in use is another one, such as for the first layer.
- The total length of a pattern's segments is kept from the first angle and used for all.
- `part_has_sparse_infill` says the opposite of its name.
- Ironing leaves out the end pieces of zigzag lines.
- Sierpinski (cross) infill writes past the end of a list in `getDepthOrdered`.
- `getClosestConnection` uses the same point twice, so the connection is not always the closest.
- `connectLines` works with the index and length of the whole outline where it means a piece, and keeps end points that it has moved.
- A part without infill of its own keeps that. One that has some gets the infill of the models inside it back once the steps of gradual infill are worked out (`generateGradualInfill`), for all that comes later.
- Bridges over sparse infill depend on the order in which the layer below was printed, where its lines end within a few micrometres of each other.
- Outlines are not smoothed where a model has no walls.
- Lightning infill uses the number of a grid cell as if it were a position, and sorts with a comparison that is not an order.

## Supports

- Horizontal expansion runs one step too many.
- The area for cross infill in supports shrinks where it should grow.
- With a cross pattern in supports, a model that is a support loses its settings to those of the extruder for supports (`precomputeCrossInfillTree`). From there on it counts as an ordinary model, which can change the order in which the others are printed.
- The angles of interfaces are added again for every model on the plate.
- The gaps between a raft's surface lines use the width of its interface.
- Raft settings of the middle fall back to those of the base.
- An unknown kind of adhesion counts as a skirt.

Tree supports:

- After the first round of merging, the lists of groups are empty, so merging stops.
- `safeOffset` keeps a sign in an unsigned byte, so the offset is made in one go and not in safe steps.
- The speed of a branch is compared before any has been set (`fast_relative_movement`).
- `setToBuildplateForAllParents` runs before an element has parents.
- `setToModelContact` passes its arguments to `getAvoidance` in the wrong order.
- Parts of roofs that belong to a fraction of a layer are computed and then not used.
- Some comparisons mix signed and unsigned numbers, so that a negative one counts as huge.
- Placeable areas are added up again from layer 1 every time.

## Several extruders, and models that change others

- A blocker and other models that are not printed are taken out of a list, but some things are still looked up by the old numbers. The models after them then get the middle and the box of another one.
- The shield against ooze and the prime tower have their own idea of which extruders are used on a layer, so an extruder can be called up for nothing.
- A layer on which an extruder ends up with nothing to print keeps the time settings of the extruder before.
- Interlocking crashes with some shapes. The port goes on, and there is nothing to compare with.

## Paint

- `MeshMaterialSplitter` works out where on a triangle a spot is with 64 bit numbers that overflow above some 55 mm. On larger triangles the paint ends up in odd places. *In the app,* triangles of painted models are cut until they are smaller, so that this does not happen.
- The command line program looks for the picture of a model beside the model, but for the places on it (`.uv`) in the folder that it was started from.

## Paths, order and speed

- Lines that are printed in order (monotonic) can be printed twice, if two of them follow the same one.

- Parts with equal claims are printed in the order in which a hash table lists them. It is the same on every run, so it is copied.
- With `optimize(false)`, the order of parts measures to the first corner for fixed kinds of seams.
- Combing takes the outside boundary where it means the one of the model (`Comb::getModelBoundary`), and marks a crossing on a path that it then discards.
- Bridging looks up pieces of a wall one index too low, also when it goes backwards.
- Areas with other wall settings go back to their first state when no further crossing follows.
- `was_retracted` is never updated in the estimate of the time.
- The speed planner leaves out the first block when it goes backwards.
- With jerk control on but off for travel, each line gets the jerk of the next one.
- When coasting, and when temperatures are changed on the way, the first piece is measured from the height above the bed as well.
- A change of temperature at the very start of a path is compared with the time spent on the path before.

## Crashes

- The original stops with a memory error for the printer SV02 (Sovol), at least on Linux and with our models. We have not looked for the cause. The port slices for it, but there is nothing to compare with.
