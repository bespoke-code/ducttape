#!/usr/bin/env python3
"""Draws the imports between the files of the workspace as one HTML page,
docs/draft/architecture.html, from the code and the texts in map.json. It
writes no page while the two disagree; it lists what to correct instead."""
import json, re, subprocess, sys, tomllib
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
git = lambda *a: subprocess.run(['git', '-C', HERE, *a], text=True, capture_output=True).stdout.strip()
ROOT = Path(git('rev-parse', '--show-toplevel'))

# The clean hexagon: the layers that each layer may import.
ALLOWED = {
    'domain': set(),
    'application': {'domain'},
    'ui-core': {'application', 'domain'},
    'driving': {'ui-core', 'application', 'domain'},
    'driven': {'domain'},
    'app': {'domain', 'application', 'ui-core', 'driving', 'driven'},
}
# Crates that may break this rule.
EXCEPTIONS = {('storage', 'application'), ('ui-egui', 'renderer-wgpu')}

config = json.loads((HERE / 'map.json').read_text())
layer = {c: v['layer'] for c, v in config['crates'].items()}
problems = []


def stop_at_problems():
    if problems:
        sys.exit('\n  - '.join(['Correct in map.json:', *problems]) + '\nNo page was written.')


# ----- the files -----

COMMENT_OR_LITERAL = re.compile(r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"'
                                r"|'(?:\\.[^']*|[^\\'])'", re.S)
crate = lambda f: f.split('/')[1]
stem = lambda f: Path(f).stem
short = lambda f: f'{crate(f)}/{stem(f)}'

files = [f for f in sorted(git('ls-files', '-co', '--exclude-standard', '--full-name', f'{ROOT}/crates/*.rs').split())
         if (ROOT / f).exists()]
raw = {f: (ROOT / f).read_text() for f in files}
# Comments and literals become spaces, so every offset stays.
src = {f: COMMENT_OR_LITERAL.sub(lambda m: re.sub(r'[^\n]', ' ', m.group()), t) for f, t in raw.items()}
crates = sorted({crate(f) for f in files})
problems += [f'crates: add {c}, with its layer.' for c in crates if c not in layer]
problems += [f'crates: remove {c}.' for c in layer if c not in crates]
problems += [f'crates: {c} has the unknown layer {l}.' for c, l in layer.items() if l not in {*ALLOWED, 'tests'}]
stop_at_problems()
if deep := [f for f in files if '/src/' in f and f.count('/') > 3]:
    sys.exit(f'{deep}: modules in subfolders are not supported. Extend build.py first.')

manifest = {c: tomllib.loads((ROOT / f'crates/{c}/Cargo.toml').read_text()) for c in crates}
package = {manifest[c]['package']['name'].replace('-', '_'): c for c in crates}
external = {'exif'} | {  # the library name of kamadak-exif
    d.replace('-', '_') for m in manifest.values() for t in [m, *m.get('target', {}).values()]
    for kind in ('dependencies', 'dev-dependencies') for d in t.get(kind, {})} - set(package)
modules = {c: {stem(f): f for f in files if crate(f) == c and '/src/' in f and stem(f) not in ('lib', 'main')}
           for c in crates}
root = {c: next((f for f in (f'crates/{c}/src/lib.rs', f'crates/{c}/src/main.rs') if f in src), None)
        for c in crates}
# A lib.rs is drawn only when it holds all the code of its crate.
hidden = {f for f in files if f.endswith('/src/lib.rs') and modules[crate(f)]}
drawn = [f for f in files if f not in hidden]
by_name = {short(f): f for f in drawn}
if len(by_name) != len(drawn):
    sys.exit('Two files of one crate have the same name. Extend build.py first.')


# The files that their crate declares only for tests.
test_modules = {modules[c][name] for c, f in root.items() if f
                for name in re.findall(r'#\[cfg\(test\)\]\s*mod (\w+);', src[f])}


def is_test_file(f):
    return layer[crate(f)] == 'tests' or '/src/' not in f or f in test_modules


def test_regions(s):
    for m in re.finditer(r'#\[cfg\(test\)\]', s):
        end = re.compile('[{;]').search(s, m.end()).start()
        depth = s[end] == '{'
        while depth:
            end += 1
            depth += (s[end] == '{') - (s[end] == '}')
        yield m.start(), end + 1


regions = {f: list(test_regions(s)) for f, s in src.items()}


def description(f):
    """The first sentence of the comment at the top of the file."""
    comment = re.match(r'(?://![^\n]*\n)*', raw[f]).group().replace('//!', '').split('\n\n')[0]
    sentence = re.split(r'(?<=\.)\s', ' '.join(comment.split()))[0]
    if not sentence:
        problems.append(f'{f}: start the file with a //! comment that says what it does.')
    return re.sub(r'[`\[\]]|crate::', '', sentence)


# ----- the imports -----

def tree(t):
    """The paths of one `use` tree."""
    prefix, brace, rest = ' '.join(t.split()).partition('{')
    path = tuple(p.strip() for p in prefix.split(' as ')[0].split('::') if p.strip())
    if not brace:
        return [path]
    parts, depth = [''], 0
    for ch in rest[:rest.rfind('}')]:
        depth += (ch == '{') - (ch == '}')
        if ch == ',' and depth == 0:
            parts.append('')
        else:
            parts[-1] += ch
    return [path + inner for p in parts if p.strip() for inner in tree(p)]


uses = lambda s: re.finditer(r'(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);', s)
reexports = {c: {path[-1]: path[:-1] for m in uses(src[f]) for path in tree(m.group(1))} if f else {}
             for c, f in root.items()}


def resolve(c, path):
    """The file that defines `path` in crate `c`, and the name taken from it."""
    if not path:
        return root[c], '(crate)'
    head = path[0]
    if head == '*':
        return None, None
    if head in modules[c]:
        return modules[c][head], path[1] if len(path) > 1 and path[1] != 'self' else head
    source = reexports[c].get(head)
    if source and package.get(source[0], c) != c:
        return resolve(package[source[0]], source[1:] + (head,))
    if source and source[0] in modules[c]:
        return modules[c][source[0]], head
    return root[c], head


edges, libraries, left_out = {}, defaultdict(set), 0
for f in drawn:
    s, c = src[f], crate(f)
    own = modules[c] if f == root[c] else {}
    spans = [m.span() for m in uses(s)]
    found = [(m.start(1), path) for m in uses(s) for path in tree(m.group(1))]
    found += [(m.start(), tuple(m.group().split('::')))
              for m in re.finditer(r'(?<![\w:])([a-z_][a-z_0-9]*)((?:::\w+)+)', s)
              if (m.group(1) in {'crate', *package, *external, *own})
              and not any(a <= m.start() < b for a, b in spans)]
    for at, path in found:
        test = is_test_file(f) or any(a <= at < b for a, b in regions[f])
        line, head = s.count('\n', 0, at) + 1, path[0]
        if head == 'crate' or head in package:
            target, name = resolve(package.get(head, c), path[1:])
        elif head in own:
            target, name = resolve(c, path)
        else:
            if head == 'super' and not test:
                problems.append(f'{f}:{line}: `super::` outside tests is not read. Extend build.py.')
            if not test and head in external and head not in modules[c]:
                libraries[f].add(head)
            continue
        if target in hidden:
            left_out += not test
        elif target is None and not test:
            problems.append(f'{f}:{line}: a glob import hides which file it means. Extend build.py.')
        elif target and target != f:
            edges.setdefault((f, target, test), {}).setdefault(name, line)


def deviation(s, t):
    a, b = crate(s), crate(t)
    if a == b or layer[b] in ALLOWED.get(layer[a], layer.values()):
        return None
    return 'exception' if (a, b) in EXCEPTIONS else 'rule'


graph = {f: {t for s, t, test in edges if s == f and not test} for f in drawn}
deviations = {(s, t): d for s in drawn for t in graph[s] if (d := deviation(s, t))}


def reach(f):
    seen, todo = set(), [f]
    while todo:
        new = graph[todo.pop()] - seen
        seen |= new
        todo += new
    return seen


reached = {f: reach(f) for f in drawn}
cycles = sorted({tuple(g for g in drawn if g in reached[f] and f in reached[g]) for f in drawn if f in reached[f]})

# ----- the findings -----


def html(text):
    for a, b in (('&', '&amp;'), ('<', '&lt;'), ('>', '&gt;')):
        text = text.replace(a, b)
    return re.sub(r'`(.+?)`', r'<code>\1</code>', text)


production = {f'{short(s)}>{short(t)}' for s in drawn for t in graph[s]}
cycle_names = {tuple(sorted(map(short, c))) for c in cycles}
findings, told = [], set()
for x in config['findings']:
    shown = [k for k in ('edges', 'cycle', 'files', 'crates') if k in x]
    if len(shown) != 1 or x['group'] not in ('breaks', 'hidden', 'cycles', 'look'):
        problems.append(f'{x["title"]}: needs a known group, and one of edges, cycle, files or crates.')
        continue
    kind, items = shown[0], x[shown[0]]
    gone = {'edges': set(items) - production, 'files': set(items) - by_name.keys(),
            'cycle': set() if tuple(sorted(items)) in cycle_names else {'the cycle'},
            'crates': {i for i in items if not set(i.split('>')) <= set(crates)}}[kind]
    if gone:
        problems.append(f'{x["title"]}: gone or different: {", ".join(sorted(gone))}.')
    told |= {tuple(sorted(items))} if kind == 'cycle' else set(items)
    findings.append({'group': x['group'], 'title': html(x['title']), 'kind': kind, 'items': items,
                     'tests': x.get('tests', False), 'text': html(x['text']), 'fix': html(x['fix'])})
new = {f'{short(s)}>{short(t)}' for s, t in deviations} | {' + '.join(c) for c in cycle_names - told}
problems += [f'findings: tell of {n}.' for n in sorted(new - told)]

# ----- the page -----

order = []


def visit(f):
    """Puts a file after the files of its crate that it imports."""
    if f not in seen:
        seen.add(f)
        for t in sorted(graph[f]):
            if crate(t) == crate(f):
                visit(t)
        order.append(f)


seen = set()
for f in sorted(drawn, key=lambda f: list(layer).index(crate(f))):
    visit(f)


def describe(f):
    total = raw[f].count('\n')
    tests = 0 if is_test_file(f) else sum(src[f].count('\n', a, b) + 1 for a, b in regions[f])
    return {'id': f, 'crate': crate(f), 'name': stem(f), 'description': description(f),
            'lines': total - tests, 'testLines': tests, 'externalCrates': sorted(libraries[f]),
            'matrixOrder': order.index(f), 'test': is_test_file(f)}


data = {
    'files': [describe(f) for f in drawn],
    'imports': [{'from': s, 'to': t, 'test': test, 'names': names,
                 **({'deviation': deviations[s, t]} if not test and (s, t) in deviations else {})}
                for (s, t, test), names in edges.items()],
    'cycles': cycles, 'crates': config['crates'], 'findings': findings,
}
stop_at_problems()

bad = sum(d == 'rule' for d in deviations.values())
page = (HERE / 'page.html').read_text()
for key, value in {
    '__TITLE__': f'Imports that break the hexagon’s dependency rule: {bad}' if bad
                 else 'No import breaks the hexagon’s dependency rule',
    '__COMMIT__': git('rev-parse', '--short', 'HEAD')
                  + (' with local changes' if git('status', '--porcelain', '--', f'{ROOT}/crates') else ''),
    '__FILES__': len(drawn), '__IMPORTS__': sum(map(len, graph.values())),
    '__TESTS__': sum(test for _, _, test in edges), '__LEFT_OUT__': left_out,
    '__DATA__': json.dumps(data, ensure_ascii=False, indent=1).replace('<', '\\u003c'),
}.items():
    page = page.replace(key, str(value))
out = ROOT / 'docs/draft/architecture.html'
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(page)
print(f'{out}: {len(drawn)} files, {bad} imports against the rule, {len(cycles)} cycles')
