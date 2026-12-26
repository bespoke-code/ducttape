---
name: architecture-map
description: Draw or update the interactive architecture map of this workspace, an HTML page built from the imports of every file. It has a map and a matrix view, a legend, descriptions on hover, and colors for what deviates from the clean hexagonal architecture. Use it when the user asks for the architecture map, the import map, or a check of the hexagonal architecture.
---

# Architecture map

`build.py` reads the imports and the first sentence of the `//!` comment of each
file. `map.json` has what the code cannot tell: the layer of each crate, and the
findings. `page.html` is the page; do not change it unless the user asks.

## Steps

1. Run the generator. It needs Python 3.11 or later, and replaces the last page,
   `docs/draft/architecture.html`, which git ignores:

   ```bash
   python3 .claude/skills/architecture-map/build.py
   ```

2. If it lists something under "Correct in map.json", it wrote no page. Look at
   the code first: a new cycle or a new import against the rule is often better
   fixed than told. Then correct what it names and run it again.
3. If the user asked for the map, compare the findings with the current code.
   Remove what is fixed, and add only what you confirmed. Open the page and look
   at what you changed.
4. Tell the user what changed since the last map, the full path of the page and
   the command that opens it (`open` on macOS, `xdg-open` on Linux). If the user
   has an artifact named "Ducttape import map", update it and keep it private.

Do not fix code when the user asked only for the map.

## map.json

- `crates`: the order is from top to bottom on the map. The layers are `domain`,
  `application`, `ui-core`, `driving`, `driven`, `app` and `tests`. The rule for
  them, and its exceptions, are at the top of `build.py`.
- `findings`: `group` is `breaks`, `hidden` (imports do not show it), `cycles` or
  `look` (worth a look). Each one highlights either `edges` (imports, as
  `storage/config_file>application/config`), a `cycle` (all its files), `files`
  (as `domain/roll`) or `crates` (as `ui-egui>domain`). `"tests": true` also turns
  on the test code. Backticks mark code.
