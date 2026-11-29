# assets/

Textures, atlases, audio and fonts (CLAUDE.md §2). Binary files here are stored with
**git-lfs** (see `.gitattributes`). Run `git lfs install` once per clone.

## Placeholder art

`cargo xtask assets` procedurally draws placeholder sprites and per-theme terrain tiles and
packs them into atlases under `assets/generated/` (gitignored: the output is a pure function of
`xtask/src/assets/`). `cargo xtask assets --check` fails if the files are missing or stale.

| File | Contents |
| --- | --- |
| `generated/sprites.{png,ron}` | worm frames + animations, projectiles, crates, mine, barrel, gravestone, team glyphs, crosshair, particles |
| `generated/terrain.{png,ron}` | `<theme>/fill` and `<theme>/crust` 128² tileable textures for all 8 themes |

Metadata is `tt_proto::atlas::Atlas` serialized as RON. Regions with `tint: true` are drawn in
white/grey to be multiplied by a team colour. Regions with `tile: true` wrap seamlessly and
their extruded border wraps too, so sample them with `fract`.

Real art replaces placeholders by keeping the region names; the metadata format stays the same.
