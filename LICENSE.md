# Licence

This is a port of UltiMaker Cura, and each part keeps the licence of what it was ported from.

| Part | Ported from | Licence |
|---|---|---|
| `crates/cura-engine`, `crates/cura-web`, `tools/cura-cli` | [CuraEngine](https://github.com/Ultimaker/CuraEngine) | [AGPL-3.0-or-later](LICENSE-AGPL-3.0) |
| `crates/cura-settings`, `web`, `printers` | [Cura](https://github.com/Ultimaker/Cura) | [LGPL-3.0](LICENSE-LGPL-3.0) |

The web app contains the engine, so the app as a whole is under the AGPL: whoever offers it to others, over a network
too, has to offer them its source.

Cura and CuraEngine are copyright UltiMaker and their contributors. This port is not made or supported by UltiMaker.

Also included:

- `vendor/boostvoronoi`: [boostvoronoi](https://codeberg.org/eadf/boostvoronoi_rs), under the Boost Software License 1.0.
- `web/src/fonts`: Barlow, under the SIL Open Font License 1.1.
- The libraries named in `Cargo.lock`, under MIT, Apache-2.0 and similar licences.
