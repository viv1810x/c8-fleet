# Fleet website

A single static page (`index.html`, `icon.png`, `img/`), live at <https://viv1810x.github.io/c8-fleet/>.
The download buttons and install commands point at the latest release on GitHub, so nothing else needs hosting.
The pictures in `img/` are rendered from the real interface with made-up machines.

It is published from the `gh-pages` branch, which holds a copy of this folder. To update the live site after
changing files here:

```
git fetch origin gh-pages
git push origin $(git commit-tree HEAD:website -p origin/gh-pages -m "Update the website"):refs/heads/gh-pages
```
