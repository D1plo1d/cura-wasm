# Licence

This is a port of UltiMaker Cura, and PrusaSlicer's engine compiled for the browser. Each part keeps the licence of what it came from.

| Part | Ported from | Licence |
|---|---|---|
| `crates/cura-engine`, `crates/cura-web`, `crates/gcode-pack`, `tools/cura-cli` | [CuraEngine](https://github.com/Ultimaker/CuraEngine) | [AGPL-3.0-or-later](LICENSE-AGPL-3.0) |
| `crates/cura-settings`, `web`, `printers` | [Cura](https://github.com/Ultimaker/Cura) | [LGPL-3.0](LICENSE-LGPL-3.0) |
| `prusa`, `crates/pack-web`, `crates/prusa-engine`, and what `prusa/build.sh` makes | [PrusaSlicer](https://github.com/prusa3d/PrusaSlicer) | [AGPL-3.0-or-later](LICENSE-AGPL-3.0) |

The web app contains the engines, so the app as a whole is under the AGPL: whoever offers it to others, over a network
too, has to offer them its source.

Cura and CuraEngine are copyright UltiMaker and their contributors. This port is not made or supported by UltiMaker.
PrusaSlicer is copyright Prusa Research and its contributors, and those of Slic3r. This is not made or supported by Prusa Research.
Its source is not in here: `prusa/get.sh` fetches it and applies `prusa/patches`, which are all the changes that were made to it.

Also included:

- `vendor/boostvoronoi`: [boostvoronoi](https://codeberg.org/eadf/boostvoronoi_rs), under the Boost Software License 1.0.
- `crates/cura-engine/src/clipper.rs`: ported from [Clipper](http://www.angusj.com/delphi/clipper.php) 6 by Angus Johnson, as changed for
  CuraEngine, under the Boost Software License 1.0. `clipper.rs` and `offset.rs` in `crates/prusa-engine/src` are ported from the same, as changed for
  PrusaSlicer.
- `crates/cura-engine/src/wagyu.rs`: ported from [Wagyu](https://github.com/mapbox/wagyu) by Mapbox, under the Boost Software License 1.0 ([text](LICENSE-WAGYU)).
- In PrusaSlicer's module, all fetched by `prusa/get.sh`: Boost and Clipper (Boost Software License 1.0), CGAL (GPL-3.0-or-later and LGPL-3.0-or-later),
  Eigen (MPL 2.0), Qhull (its own licence), Cereal and heatshrink (BSD and ISC), libbgcode (AGPL-3.0-or-later), zlib and NanoSVG (zlib licence),
  expat and nlohmann/json (MIT), and the maths functions of glibc 2.39 (LGPL-2.1-or-later).
- `web/src/fonts`: Barlow, under the SIL Open Font License 1.1.
- The libraries named in `Cargo.lock`, under MIT, Apache-2.0 and similar licences.
