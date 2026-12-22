#!/usr/bin/env python3
"""Draws the imports between the files of the workspace as one HTML page.

Writes docs/draft/architecture.html. A page that is there stays, unless
--overwrite is given. --new writes a page next to it, with the date as prefix.

Reads the code, and the texts in map.json. It writes no page while the two
disagree; it lists what to correct instead.
"""
import argparse, collections, datetime, json, re, subprocess, sys, tomllib
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument('--new', action='store_true', help='write docs/draft/YYYYmmdd-architecture.html')
parser.add_argument('--overwrite', action='store_true', help='replace the page that is there')
options = parser.parse_args()

HERE = Path(__file__).resolve().parent
git = lambda *a: subprocess.run(['git', *a], text=True, capture_output=True)
ROOT = Path(git('-C', str(HERE), 'rev-parse', '--show-toplevel').stdout.strip())

# The clean hexagon: the layers that each layer may import.
ALLOWED = {
    'domain': set(),
    'application': {'domain'},
    'ui-core': {'application', 'domain'},
    'driving': {'ui-core', 'application', 'domain'},
    'driven': {'domain'},
    'app': {'domain', 'application', 'ui-core', 'driving', 'driven'},
}
LAYERS = [*ALLOWED, 'tests']
GROUPS = ['breaks', 'hidden', 'cycles', 'look']
NUMBERS = 'No One Two Three Four Five Six Seven Eight Nine Ten Eleven Twelve'.split()

problems, notes = [], []


# ----- the code -----

TOKEN = re.compile(r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"'
                   r"|'(?:\\.[^']*|[^\\'])'", re.S)


def clean(text):
    """Blanks comments and literals, and keeps every offset."""
    return TOKEN.sub(lambda m: re.sub(r'[^\n]', ' ', m.group()), text)


def test_regions(s):
    out = []
    for m in re.finditer(r'#\[cfg\(test\)\]', s):
        brace, semicolon = s.find('{', m.end()), s.find(';', m.end())
        if semicolon != -1 and (brace == -1 or semicolon < brace):
            out.append((m.start(), semicolon + 1))
            continue
        depth, end = 0, brace
        while True:
            depth += (s[end] == '{') - (s[end] == '}')
            if depth == 0:
                break
            end += 1
        out.append((m.start(), end + 1))
    return out


def tree(t):
    """The paths of one `use` tree."""
    t = re.sub(r'\s+', ' ', t).strip()
    brace = t.find('{')
    if brace < 0:
        return [tuple(p.strip() for p in t.split(' as ')[0].split('::') if p.strip())]
    prefix = tuple(p.strip() for p in t[:brace].split('::') if p.strip())
    parts, depth, part = [], 0, ''
    for ch in t[brace + 1:t.rfind('}')]:
        if ch == ',' and depth == 0:
            parts.append(part)
            part = ''
            continue
        depth += (ch == '{') - (ch == '}')
        part += ch
    parts.append(part)
    return [prefix + path for p in parts if p.strip() for path in tree(p)]


def uses(s):
    return re.finditer(r'(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);', s)


crate = lambda f: f.split('/')[1]
stem = lambda f: Path(f).stem

files = sorted({f for f in git('-C', str(ROOT), 'ls-files', '-co', '--exclude-standard',
                               'crates/*.rs').stdout.split() if (ROOT / f).exists()})
raw = {f: (ROOT / f).read_text() for f in files}
src = {f: clean(t) for f, t in raw.items()}
crates = sorted({crate(f) for f in files})
manifest = {c: tomllib.loads((ROOT / f'crates/{c}/Cargo.toml').read_text()) for c in crates}
package = {manifest[c]['package']['name'].replace('-', '_'): c for c in crates}

for f in files:
    if '/src/' in f and f.count('/') > 3:
        sys.exit(f'{f}: modules in subfolders are not supported. Extend build.py first.')

mods = {c: {stem(f): f for f in files
            if crate(f) == c and '/src/' in f and stem(f) not in ('lib', 'main')} for c in crates}
root = {c: next((f for f in (f'crates/{c}/src/lib.rs', f'crates/{c}/src/main.rs') if f in src), None)
        for c in crates}
# A lib.rs is drawn only when it holds all the code of its crate.
hidden = {f for f in files if f.endswith('/src/lib.rs') and mods[crate(f)]}

reexports = {c: {} for c in crates}
for c, f in root.items():
    for m in uses(src[f]) if f else ():
        for path in tree(m.group(1)):
            reexports[c][path[-1]] = path[:-1]


def resolve(c, path):
    """The file that defines `path` in crate `c`, and the name taken from it."""
    if not path:
        return root[c], '(crate)'
    head = path[0]
    if head == '*':
        return None, None
    if head in mods[c]:
        name = path[1] if len(path) > 1 and path[1] != 'self' else head
        return mods[c][head], name
    source = reexports[c].get(head)
    if source:
        if source[0] in package and package[source[0]] != c:
            return resolve(package[source[0]], source[1:] + (head,))
        if source[0] in mods[c]:
            return mods[c][source[0]], head
    return root[c], head


external = {'exif'}  # the library name of kamadak-exif
for m in manifest.values():
    tables = [m, *m.get('target', {}).values()]
    for t in tables:
        for kind in ('dependencies', 'dev-dependencies'):
            external |= {d.replace('-', '_') for d in t.get(kind, {})}
external -= set(package)

config = json.loads((HERE / 'map.json').read_text())
layer = {c: v['layer'] for c, v in config['crates'].items()}
is_test_file = lambda f: (layer.get(crate(f)) == 'tests' or '/src/' not in f
                          or f in {f'crates/{n.replace("/", "/src/")}.rs' for n in config['test_files']})

edges, ext, left_out = {}, collections.defaultdict(set), 0
for f in files:
    if f in hidden:
        continue
    s, c = src[f], crate(f)
    regions, whole = test_regions(s), is_test_file(f)
    found, spans = [], []
    for m in uses(s):
        spans.append(m.span())
        found += [(m.start(1), path) for path in tree(m.group(1))]
    for m in re.finditer(r'(?<![\w:])([a-z_][a-z_0-9]*)((?:::\w+)+)', s):
        if any(a <= m.start() < b for a, b in spans):
            continue
        if m.group(1) in {'crate', *package, *external} or f == root[c] and m.group(1) in mods[c]:
            found.append((m.start(), tuple(m.group().split('::'))))
    for at, path in found:
        test = whole or any(a <= at < b for a, b in regions)
        line = s.count('\n', 0, at) + 1
        head = path[0]
        if head == 'crate':
            target, name = resolve(c, path[1:])
        elif head in package:
            target, name = resolve(package[head], path[1:])
        elif f == root[c] and head in mods[c]:
            target, name = resolve(c, path)
        else:
            if head == 'super' and not test:
                problems.append(f'{f}:{line}: `super::` outside tests is not read. Extend build.py.')
            if not test and head in external and head not in mods[c]:
                ext[f].add(head)
            continue
        if target is None:
            if not test:
                problems.append(f'{f}:{line}: a glob import hides which file it means. Extend build.py.')
        elif target in hidden:
            left_out += not test
        elif target != f:
            edges.setdefault((f, target, test), {}).setdefault(name, line)

short = lambda f: f'{crate(f)}/{stem(f)}'
drawn = [f for f in files if f not in hidden]
by_name = {short(f): f for f in drawn}
if len(by_name) != len(drawn):
    sys.exit('Two files of one crate have the same name. Extend build.py first.')


def cycles():
    graph = collections.defaultdict(set)
    for s, t, test in edges:
        if not test:
            graph[s].add(t)

    def reach(start):
        seen, todo = set(), [start]
        while todo:
            for n in graph[todo.pop()] - seen:
                seen.add(n)
                todo.append(n)
        return seen
    reached = {f: reach(f) for f in drawn}
    return sorted({tuple(sorted({f} | {g for g in reached[f] if f in reached[g]}))
                   for f in drawn if f in reached[f]})


# ----- the texts -----

for c in crates:
    if c not in layer:
        problems.append(f'crates: add {c}, with its layer ({", ".join(LAYERS)}).')
for c, l in layer.items():
    if c not in crates:
        problems.append(f'crates: remove {c}.')
    if l not in LAYERS:
        problems.append(f'crates: {c} has the unknown layer {l}.')
for n in sorted(by_name.keys() - config['files'].keys()):
    problems.append(f'files: describe {n}.')
for n in sorted(config['files'].keys() - by_name.keys()):
    problems.append(f'files: remove {n}.')

exceptions = set(config['exceptions'])


def deviation(s, t, test):
    a, b = crate(s), crate(t)
    if test or a == b or a not in layer or b not in layer or layer[b] in ALLOWED.get(layer[a], LAYERS):
        return None
    return 'exc' if f'{a}>{b}' in exceptions else 'bad'


dev = {(s, t): d for s, t, test in edges if (d := deviation(s, t, test))}
for x in exceptions - {f'{crate(s)}>{crate(t)}' for s, t in dev}:
    problems.append(f'exceptions: remove {x}, no import needs it.')
scc = cycles()


def text(value, where):
    """Escapes a text, and fills in line numbers and counts from the code."""
    def line_of(m):
        name, needle = m.groups()
        f = by_name.get(name)
        at = raw[f].find(needle) if f else -1
        if at < 0:
            problems.append(f'{where}: “{needle}” is not in {name}.')
            return ''
        return f'`{name}.rs:{raw[f].count(chr(10), 0, at) + 1}`'

    def count(m):
        a, b = m.groups()
        return str(sum(crate(s) == a and crate(t) == b for s, t, test in edges if not test))

    def fan_out(m):
        return str(sum(short(s) == m.group(1) for s, t, test in edges if not test))
    value = re.sub(r'\[\[([\w/-]+)\|(.+?)\]\]', line_of, value)
    value = re.sub(r'\{([\w-]+)>([\w-]+)\}', count, value)
    value = re.sub(r'\{imports ([\w/-]+)\}', fan_out, value)
    for a, b in (('&', '&amp;'), ('<', '&lt;'), ('>', '&gt;')):
        value = value.replace(a, b)
    return re.sub(r'`(.+?)`', r'<code>\1</code>', value)


production = {(short(s), short(t)) for s, t, test in edges if not test}
covered, told = set(), set()
findings = []
changed = git('-C', str(ROOT), 'diff', '--name-only', config['checked'], '--', 'crates')
changed_files = set(changed.stdout.split()) if changed.returncode == 0 else set(files)
for x in config['findings']:
    title = x['title']
    if x['group'] not in GROUPS:
        problems.append(f'{title}: unknown group {x["group"]}.')
    show = {k: x[k] for k in ('edges', 'cycle', 'files', 'crates') if k in x}
    if len(show) != 1:
        problems.append(f'{title}: needs exactly one of edges, cycle, files or crates.')
        continue
    (kind, items), = show.items()
    names = {n for i in items for n in i.split('>')} if kind == 'edges' else set(items)
    if kind != 'crates':
        for n in sorted(names - by_name.keys()):
            problems.append(f'{title}: {n} does not exist.')
    if kind == 'edges':
        for e in items:
            if tuple(e.split('>')) not in production:
                problems.append(f'{title}: the import {e} is gone. Fixed?')
            covered.add(e)
    if kind == 'cycle':
        if tuple(sorted(by_name.get(n, n) for n in items)) not in scc:
            problems.append(f'{title}: this is not a cycle any more, or it has other files.')
        told.add(tuple(sorted(items)))
    touched = sorted(n for n in names if by_name.get(n) in changed_files)
    if touched:
        notes.append(f'{title}: read again, changed since {config["checked"]}: {", ".join(touched)}')
    findings.append({'group': x['group'], 'title': text(title, title), 'kind': kind, 'items': items,
                     'tests': x.get('tests', False),
                     'text': text(x['text'], title), 'fix': text(x['fix'], title)})
for (s, t), d in sorted(dev.items()):
    if f'{short(s)}>{short(t)}' not in covered:
        problems.append(f'findings: no finding tells of the deviation {short(s)}>{short(t)}.')
for c in scc:
    if tuple(sorted(map(short, c))) not in told:
        problems.append(f'findings: no finding tells of the cycle {", ".join(map(short, c))}.')

used = {crate(s): set() for s in files}
for f, s in src.items():
    used[crate(f)] |= {n for n in package if re.search(rf'\b{n}\b', s)}
for c in crates:
    for d in manifest[c].get('dependencies', {}):
        d = d.replace('-', '_')
        if d in package and d not in used[c]:
            notes.append(f'{c}: the dependency {d} is not used.')

for title, items in (('Read again', notes), ('Correct in map.json', problems)):
    if items:
        print(f'{title}:', *(f'  - {i}' for i in items), sep='\n')
if problems:
    sys.exit('No page was written.')
prefix = f'{datetime.date.today():%Y%m%d}-' if options.new else ''
out = ROOT / f'docs/draft/{prefix}architecture.html'
if out.exists() and not options.overwrite:
    sys.exit(f'No page was written: {out} exists. Ask the user: --overwrite replaces it'
             + ('.' if options.new else ', --new writes one next to it.'))


# ----- the page -----

order, seen = [], set()
inside = collections.defaultdict(list)
for s, t, test in sorted(edges):
    if not test and crate(s) == crate(t):
        inside[s].append(t)


def visit(f):
    if f not in seen:
        seen.add(f)
        for t in inside[f]:
            visit(t)
        order.append(f)


for c in layer:
    for f in drawn:
        if crate(f) == c:
            visit(f)


def lines(f):
    test = sum(src[f].count('\n', a, b) + 1 for a, b in test_regions(src[f]))
    total = raw[f].count('\n')
    return [total, 0] if is_test_file(f) else [total - test, test]


def describe_file(f):
    code, tests = lines(f)
    return {'id': f, 'crate': crate(f), 'name': stem(f), 'description': config['files'][short(f)],
            'lines': code, 'testLines': tests, 'externalCrates': sorted(ext[f]),
            'matrixOrder': order.index(f), 'test': is_test_file(f)}


def describe_import(s, t, test):
    kind = None if test else {'bad': 'rule', 'exc': 'exception'}.get(dev.get((s, t)))
    return {'from': s, 'to': t, 'test': test, **({'deviation': kind} if kind else {}),
            'names': edges[s, t, test]}


data = {
    'files': [describe_file(f) for f in drawn],
    'imports': [describe_import(*e) for e in edges],
    'cycles': scc, 'crates': config['crates'], 'findings': findings,
}


def pretty(tables):
    """JSON with one entry on each line."""
    compact = lambda v: json.dumps(v, ensure_ascii=False)
    out = []
    for name, table in tables.items():
        if isinstance(table, dict):
            rows, ends = [f'{compact(k)}: {compact(v)}' for k, v in table.items()], '{}'
        else:
            rows, ends = map(compact, table), '[]'
        body = ',\n'.join(f'        {row}' for row in rows)
        out.append(f'      {compact(name)}: {ends[0]}\n{body}\n      {ends[1]}')
    return '    {\n' + ',\n'.join(out) + '\n    }'


bad = sum(d == 'bad' for d in dev.values())
number = NUMBERS[bad] if bad < len(NUMBERS) else str(bad)
imports = sum(not test for _, _, test in edges)
commit = git('-C', str(ROOT), 'rev-parse', '--short', 'HEAD').stdout.strip()
if git('-C', str(ROOT), 'status', '--porcelain', '--', 'crates').stdout:
    commit += ' with local changes'
page = (HERE / 'page.html').read_text()
for key, value in {
    '__TITLE__': f'{number} import{"" if bad == 1 else "s"} break{"s" if bad < 2 else ""} '
                 'the hexagon’s dependency rule' if bad else 'No import breaks the hexagon’s dependency rule',
    '__COMMIT__': commit, '__FILES__': str(len(drawn)), '__IMPORTS__': str(imports),
    '__TESTS__': str(len(edges) - imports), '__LEFT_OUT__': str(left_out),
    '__DATA__': pretty(data).replace('<', '\\u003c'),
}.items():
    page = page.replace(key, value)
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(page)
print(f'{out}: {len(drawn)} files, {imports} imports, {len(edges) - imports} in tests, '
      f'{bad} against the rule, {len(dev) - bad} allowed exceptions, {len(scc)} cycles')
