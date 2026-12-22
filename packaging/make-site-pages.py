#!/usr/bin/env python3
# Writes the website's text pages from the project's own files, so that each text has one source:
#   website/privacy.html   from PRIVACY.md
#   website/licenses.html  from LICENSE and THIRD-PARTY-NOTICES.md
# Run it after changing one of those: python3 packaging/make-site-pages.py
import html, os, re

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SITE = 'https://viv1810x.github.io/c8-fleet/'
REPO = 'https://github.com/viv1810x/c8-fleet'
PAGES = {'PRIVACY.md': 'privacy.html', 'LICENSE': 'licenses.html#fleet', 'THIRD-PARTY-NOTICES.md': 'licenses.html'}


def inline(t):
    """The few marks the project's texts use: `code`, **bold**, *italic*, [text](link), <link>."""
    keep = []

    def hold(s):
        keep.append(s)
        return '\0%d\0' % (len(keep) - 1)

    t = re.sub(r'`([^`]+)`', lambda m: hold('<code>' + html.escape(m.group(1)) + '</code>'), t)
    t = re.sub(r'<(https?://[^>]+)>', lambda m: hold('<a href="%s">%s</a>' % (html.escape(m.group(1)), html.escape(m.group(1)))), t)
    t = html.escape(t, quote=False)

    def link(m):
        to = m.group(2)
        if not re.match(r'https?://|#', to):
            to = PAGES.get(to, REPO + '/blob/main/' + to)
        return '<a href="%s">%s</a>' % (html.escape(to), m.group(1))

    t = re.sub(r'\[([^\]]+)\]\(([^)]+)\)', link, t)
    t = re.sub(r'\*\*(.+?)\*\*', r'<strong>\1</strong>', t)
    t = re.sub(r'(?<![\w*])\*([^*\n]+?)\*(?![\w*])', r'<i>\1</i>', t)
    return re.sub('\0(\\d+)\0', lambda m: keep[int(m.group(1))], t)


def cells(line):
    return [c.strip() for c in re.split(r'(?<!\\)\|', line.strip().strip('|'))]


def body(md):
    """Markdown as these files use it -> HTML. Returns (title, html)."""
    out, title, lines, i = [], '', md.split('\n'), 0
    while i < len(lines):
        l = lines[i]
        if not l.strip():
            i += 1
        elif l.startswith('```'):
            j = i + 1
            while j < len(lines) and not lines[j].startswith('```'):
                j += 1
            out.append('<pre>' + html.escape('\n'.join(lines[i + 1:j])) + '</pre>')
            i = j + 1
        elif l.startswith('#'):
            n = len(l) - len(l.lstrip('#'))
            text = l[n:].strip()
            if n == 1 and not title:
                title = text
                out.append('<h1>%s</h1>' % inline(text))
            else:
                out.append('<h%d id="%s">%s</h%d>' % (n, re.sub(r'[^a-z0-9]+', '-', text.lower()).strip('-'), inline(text), n))
            i += 1
        elif l.startswith('|') and i + 1 < len(lines) and re.match(r'\|[\s:|-]+\|\s*$', lines[i + 1]):
            rows = ['<tr>' + ''.join('<th>%s</th>' % inline(c) for c in cells(l)) + '</tr>']
            i += 2
            while i < len(lines) and lines[i].startswith('|'):
                rows.append('<tr>' + ''.join('<td>%s</td>' % inline(c) for c in cells(lines[i])) + '</tr>')
                i += 1
            out.append('<div class="tbl"><table>' + ''.join(rows) + '</table></div>')
        elif l.startswith('- '):
            items = []
            while i < len(lines) and (lines[i].startswith('- ') or (lines[i].startswith('  ') and lines[i].strip())):
                if lines[i].startswith('- '):
                    items.append(lines[i][2:])
                else:
                    items[-1] += ' ' + lines[i].strip()
                i += 1
            out.append('<ul>' + ''.join('<li>%s</li>' % inline(x) for x in items) + '</ul>')
        else:
            j = i
            while j < len(lines) and lines[j].strip() and not re.match(r'#|\||- |```', lines[j]):
                j += 1
            out.append('<p>%s</p>' % inline(' '.join(x.strip() for x in lines[i:j])))
            i = j
    return title, '\n'.join(out)


def page(name, title, description, content):
    doc = '''<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>%(title)s · Fleet</title>
<meta name="description" content="%(description)s">
<meta name="theme-color" content="#0b0c0f">
<meta property="og:site_name" content="Fleet">
<meta property="og:title" content="%(title)s · Fleet">
<meta property="og:description" content="%(description)s">
<meta property="og:image" content="%(site)simg/social.png">
<meta property="og:url" content="%(site)s%(name)s">
<link rel="canonical" href="%(site)s%(name)s">
<link rel="icon" href="icon.png">
<link rel="stylesheet" href="site.css">
</head>
<body>
<div class="top on"><div class="wrap"><nav>
  <a class="logo" href="./"><img src="icon.png" alt="" width="34" height="34">Fleet</a>
  <div class="links"><a href="./#features">Features</a><a href="./#download">Download</a><a href="privacy.html">Privacy</a><a href="licenses.html">Licences</a></div>
  <a class="btn pri sm" href="./#download">Get Fleet</a>
</nav></div></div>
<main class="wrap doc">
%(content)s
</main>
<div class="wrap"><footer><div>Fleet. End-to-end encrypted, with keys that stay on your devices.</div><div><a href="./">Home</a> · <a href="privacy.html">Privacy</a> · <a href="licenses.html">Licences</a> · <a href="%(repo)s">GitHub</a></div></footer></div>
</body>
</html>
''' % dict(title=html.escape(title), description=html.escape(description), site=SITE, name=name, content=content, repo=REPO)
    open(os.path.join(ROOT, 'website', name), 'w').write(doc)
    print('website/' + name)


def read(name):
    return open(os.path.join(ROOT, name)).read()


title, content = body(read('PRIVACY.md'))
page('privacy.html', 'Privacy', 'Fleet has no servers, no accounts, no ads and no analytics. This page names every piece of data Fleet touches, where it is kept and where it goes.', content)

title, content = body(read('THIRD-PARTY-NOTICES.md'))
content = content.replace('</h1>', '</h1>\n<h2 id="fleet">Fleet\'s own licence</h2>\n<pre>' + html.escape(read('LICENSE').strip()) + '</pre>', 1)
page('licenses.html', 'Licences', 'Fleet is open source under the MIT licence. This page has that licence and names the open-source software Fleet builds on.', content)
