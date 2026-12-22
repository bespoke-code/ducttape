---
name: architecture-map
description: Draw or update the interactive architecture map of this workspace, an HTML page built from the imports of every file. It has a map and a matrix view, a legend, descriptions on hover, and colors for what deviates from the clean hexagonal architecture. Use it when the user asks for the architecture map, the import map, or a check of the hexagonal architecture.
---

# Architecture map

`build.py` reads the imports from the code. `map.json` has what the code cannot
tell: the layer of each crate, one description per file, and the findings.
`page.html` is the page itself. Do not write the page by hand or change its
design, unless the user asks for that.

If the user asks for a change of the page, keep it easy to review: style, script,
page and data in this order, no `style` attributes, full words as names, and the
rules of the [Google HTML/CSS Style Guide](https://google.github.io/styleguide/htmlcssguide.html).

## Steps

1. Run the generator from the repository root. It needs only Python 3.11 or later:

   ```bash
   python3 .claude/skills/architecture-map/build.py
   ```

   It writes `docs/draft/architecture.html`, which git ignores. If that page
   exists, the generator stops. Ask the user if you may overwrite it or must put
   a new one next to it, and then add one of these:
   - `--overwrite` replaces the page.
   - `--new` keeps it and writes `docs/draft/YYYYmmdd-architecture.html`, with the
     date of today. If that one exists too, ask again before you add
     `--overwrite` to `--new`.

   Do not ask again for a page that you wrote in the same task.

2. If it lists something under "Correct in map.json", it wrote no page. Read the
   code in question, correct `map.json`, and run it again.
   - New file: write a description of one short sentence that says what the file
     does. It shows only on hover.
   - New crate: add it with its layer: `domain`, `application`, `ui-core`,
     `driving` (window, agents), `driven` (imaging, storage), `app` or `tests`.
     The order of `crates` is the order of the boxes on the map from top to
     bottom, and of the matrix from the domain outward.
   - New deviation or cycle: add a finding with its cause and a fix.
   - A finding whose import or cycle is gone: make sure that the code is fixed,
     then remove the finding.

3. Findings under "Read again" have files that changed since the commit in
   `checked`. Compare each one with the current code. Correct or remove what is
   no longer true. The generator cannot see if a text is still right.

4. Look for new problems in the files that changed since `checked`, mostly those
   that imports do not show: rules in the wrong layer, ports without contract
   tests, ports with two jobs, types that leak through a port. Add only what you
   confirmed in the code.

5. Set `checked` to the current commit and run the generator again.

6. Open the page in a browser if you can. Look at the map and the matrix, open
   the findings that you changed, and hover over a new file.

7. Tell the user what changed since the last map: findings that are gone, new, or
   different. Give the full path of the page, and the command that opens it in
   their browser (`open` on macOS, `xdg-open` on Linux). If the user has an
   artifact named "Ducttape import map", or asks for one, update it from the same
   file and keep it private.

Do not fix the code as part of this skill.

## Rule and colors

`ALLOWED` in `build.py` says which layers each layer may import. If the user
changes the architecture rule, change it there.

- Red: an import against this rule, found automatically.
- Red and dashed: also against the rule, but accepted. List the pair of crates
  in `exceptions`, and only when the user or the code documentation accepts it.
- Amber: part of an import cycle between files, found automatically.
- Blue and green: what the selected file imports, and what imports it.

## Findings in map.json

`group` is `breaks`, `hidden` (imports do not show it), `cycles` or `look` (worth
a look). Each finding highlights one of these:

- `edges`: imports, as `storage/config_file>application/config`
- `cycle`: all files of one cycle
- `files`: files, as `domain/roll`
- `crates`: all imports between two crates, as `ui-egui>domain`

With `"tests": true`, the finding also turns on the test code.

Use these in `text` and `fix`, so that numbers stay correct:

- `[[domain/roll|pub struct ImageLocator]]` becomes the file with the line where
  that text is first found. The generator reports a text that is gone.
- `{ui-egui>domain}` becomes the number of imports between two crates.
- `{imports ui-egui/app}` becomes the number of files that a file imports.
- Backticks mark code.

Write in ASD-STE100: short sentences, active voice, no jargon.
