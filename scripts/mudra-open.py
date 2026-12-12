#!/usr/bin/env python3
"""The session's external opener: a link from another application is filed, not shown.

Point `$BROWSER` (and the .desktop handler, if one asks) here instead of at a browser.
Whatever asks the desktop to "open this link" gets a closed row in the library, with its
title and picture taken in the background — no window, on any workspace, over the
reader's work.

    mudra open --background <url>

is the whole of it: the same act as `mudra collect`, which is what a lone
`mudra <url>` already means. Everything that is not a link goes to `xdg-open`
untouched — this script replaces a browser, not the desktop, and it must not become
the thing that swallows every file the desktop tries to open.

Usage as a browser:   BROWSER=/path/to/mudra-open.py
"""
import os
import shutil
import subprocess
import sys

LINKS = ("http://", "https://")


def main(argv):
    links = [a for a in argv if a.startswith(LINKS)]
    if not links:
        # Not a link: a file, a mailto:, a magnet. Hand it to the desktop's own
        # opener rather than pretending to understand it.
        fallback = shutil.which("xdg-open")
        if not fallback:
            print("mudra-open: nothing to open and no xdg-open", file=sys.stderr)
            return 1
        return subprocess.call([fallback, *argv])

    mudra = shutil.which("mudra")
    if not mudra:
        print("mudra-open: mudra is not on PATH", file=sys.stderr)
        return 1

    code = 0
    for link in links:
        # --background: the row is written now, the window never is. The call
        # returns as soon as the daemon has the link, which is what a desktop
        # opener owes the application waiting on it.
        r = subprocess.run([mudra, "open", "--background", link], check=False,
                           stdout=subprocess.DEVNULL)
        code = code or r.returncode
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
