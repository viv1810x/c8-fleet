# Fleet website

A small static site, live at <https://viv1810x.github.io/c8-fleet/>:

| File | What |
| --- | --- |
| `index.html`, `site.css` | The page and its look (the colours and shapes of the app) |
| `privacy.html`, `licenses.html` | Written by `packaging/make-site-pages.py` from `PRIVACY.md`, `LICENSE` and `THIRD-PARTY-NOTICES.md`. Change those, then run the script; do not edit the pages by hand |
| `img/*.webp` | Rendered from the real interface with made-up machines: `packaging/make-shots.sh <folder>`, then `packaging/make-site-images.sh <folder>` |
| `img/social.png` | What a shared link shows: `packaging/make-graphics.sh <folder> <folder for the Play banner>` |
| `robots.txt`, `sitemap.xml`, `404.html` | For search engines and wrong addresses |

The download buttons and install commands point at the latest release on GitHub, so nothing else needs hosting.
The line under the buttons on the first screen asks GitHub which version that is and says so.

It is published from the `gh-pages` branch, which holds a copy of this folder. To update the live site after
changing files here:

```
git fetch origin gh-pages
git push origin $(git commit-tree HEAD:website -p origin/gh-pages -m "Update the website"):refs/heads/gh-pages
```

## A domain of its own

1. Buy the domain from a registrar.
2. At the registrar's DNS: four `A` records for the bare domain, to `185.199.108.153`, `185.199.109.153`,
   `185.199.110.153` and `185.199.111.153`, and a `CNAME` record for `www` to `viv1810x.github.io`.
3. Put the domain into a file named `CNAME` in this folder (one line, for example `www.example.com`), and replace
   `https://viv1810x.github.io/c8-fleet/` with the new address in `index.html`, `404.html` (there also the
   `/c8-fleet/` paths become `/`), `robots.txt`, `sitemap.xml` and `packaging/make-site-pages.py`. Publish.
4. In the repository's settings on GitHub, under Pages, tick *Enforce HTTPS* once the certificate is there.
