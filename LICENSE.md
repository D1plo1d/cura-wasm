# Licence

This is a port of UltiMaker Cura, and each part keeps the licence of what it was ported from.

| Part | Ported from | Licence |
|---|---|---|
| `crates/cura-engine`, `crates/cura-web`, `crates/gcode-pack`, `tools/cura-cli` | [CuraEngine](https://github.com/Ultimaker/CuraEngine) | [AGPL-3.0-or-later](LICENSE-AGPL-3.0) |
| `crates/cura-settings`, `web`, `printers` | [Cura](https://github.com/Ultimaker/Cura) | [LGPL-3.0](LICENSE-LGPL-3.0) |

The web app contains the engine, so the app as a whole is under the AGPL: whoever offers it to others, over a network
too, has to offer them its source.

Cura and CuraEngine are copyright UltiMaker and their contributors. This port is not made or supported by UltiMaker.

Also included:

- `vendor/boostvoronoi`: [boostvoronoi](https://codeberg.org/eadf/boostvoronoi_rs), under the Boost Software License 1.0.
- `crates/cura-engine/src/clipper.rs`: ported from [Clipper](http://www.angusj.com/delphi/clipper.php) 6 by Angus Johnson, as changed for
  CuraEngine, under the Boost Software License 1.0.
- `crates/cura-engine/src/wagyu.rs`: ported from [Wagyu](https://github.com/mapbox/wagyu) by Mapbox, under the Boost Software License 1.0 ([text](LICENSE-WAGYU)).
- `web/src/fonts`: Barlow, under the SIL Open Font License 1.1.
- The libraries named in `Cargo.lock`, under MIT, Apache-2.0 and similar licences.
