#!/usr/bin/env python3
"""Minimal EPUB writer for backup/restore drills (stdlib only).

Writes a small parseable EPUB (mimetype stored first, container, OPF with
title/creator, TOC nav, one page) — the same shape the scanner tests use.
Usage: make-epub.py <out.epub> <title> <creator> <marker>
"""
import sys
import zipfile

CONTAINER = """<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"""


def main() -> int:
    out, title, creator, marker = sys.argv[1:5]
    opf = f"""<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{creator}</dc:creator>
    <dc:language>en</dc:language>
    <dc:subject>Drill</dc:subject>
  </metadata>
  <manifest>
    <item id="t" href="t.xhtml" media-type="application/xhtml+xml"/>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
  </manifest>
  <spine><itemref idref="t"/></spine>
</package>"""
    nav = """<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head><body><nav epub:type="toc"><ol><li><a href="t.xhtml">Chapter 1</a></li></ol></nav></body></html>"""
    page = f"""<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter 1</title></head><body><p>{marker}</p></body></html>"""
    with zipfile.ZipFile(out, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr("META-INF/container.xml", CONTAINER)
        z.writestr("OEBPS/content.opf", opf)
        z.writestr("OEBPS/nav.xhtml", nav)
        z.writestr("OEBPS/t.xhtml", page)
    print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
