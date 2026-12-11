"""Does the extension turn a file:// .md into a document? (real chromium, real content.js)

The content script is injected the way the extension injects it (at document start), rather than
loading the whole extension: what is being checked is the reader, not the permissions that let a
packed extension reach file:// pages.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# The CDP client is borrowed from reflux (`~/world/reflux/tools/cdp.py`) — the same machine, the
# same author's harness; a second hand-rolled websocket client would be a second thing to rot.
sys.path.insert(0, os.environ.get("MUDRA_CDP_TOOLS", os.path.expanduser("~/world/reflux/tools")))
from cdp import CHROMIUM, Cdp, _page_target, _wait_for_devtools, free_port  # noqa: E402

HERE = Path(__file__).resolve().parent
FRONT = HERE.parent.parent / "frontend"
MD = HERE / "md_reader_fixture.md"

checks: list[tuple[str, bool, str]] = []


def main() -> int:
    profile = tempfile.mkdtemp(prefix="mudra-md-")
    port = free_port()
    proc = subprocess.Popen(
        [
            CHROMIUM,
            "--headless",
            "--disable-gpu",
            "--no-sandbox",
            "--no-first-run",
            "--window-size=1100,1400",
            f"--user-data-dir={profile}",
            f"--remote-debugging-port={port}",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    try:
        _wait_for_devtools(port)
        cdp = Cdp(_page_target(port)["webSocketDebuggerUrl"])
        for domain in ("Page", "Runtime", "Log"):
            cdp.call(f"{domain}.enable")
        # The two globals lib.js provides are stubbed: this probe is about the reader, and
        # content.js refuses to run at all without them (its first line mounts the progress bar).
        cdp.call(
            "Page.addScriptToEvaluateOnNewDocument",
            source="window.MudraProgress={mount(){}};window.MudraBar={mount:async()=>{},render:async()=>{}};",
        )
        cdp.call(
            "Page.addScriptToEvaluateOnNewDocument",
            source=(FRONT / "extension/content.js").read_text(),
        )
        cdp.call("Page.navigate", url=MD.as_uri())

        rendered = False
        deadline = time.time() + 15
        while time.time() < deadline:
            time.sleep(0.3)
            cdp.drain()
            if cdp.eval("document.documentElement.dataset.mudraMd || ''") == "1":
                rendered = True
                break
        print("STATE:", cdp.eval("JSON.stringify({keys: typeof window.__mudraKeys, prog: typeof window.MudraProgress, bar: typeof window.MudraBar, md: document.documentElement.dataset.mudraMd || null, ready: document.readyState})"))
        checks.append(("the document is rendered", rendered, ""))
        for ev in cdp.of("Runtime.exceptionThrown")[:3]:
            d = ev.get("params", {}).get("exceptionDetails", {})
            print("EXC:", d.get("text"), (d.get("exception") or {}).get("description", "")[:300])
        for ev in cdp.of("Log.entryAdded")[:5]:
            e = ev.get("params", {}).get("entry", {})
            print("LOG:", e.get("level"), e.get("text", "")[:200])

        def count(sel: str) -> int:
            return int(cdp.eval(f"document.querySelectorAll({sel!r}).length") or 0)

        checks.append(("the frontmatter is gone", count("article > hr") == 1, f"hr={count('article > hr')}"))
        checks.append(("a heading came through", count("article h1") == 1 and count("article h2") == 1,
                       f"h1={count('article h1')} h2={count('article h2')}"))
        checks.append(("lists kept their items", count("article > ul > li") == 3 and count("article > ol > li") == 3,
                       f"ul={count('article > ul > li')} ol={count('article > ol > li')}"))
        checks.append(("a quote is a quote", count("article blockquote p") >= 1, f"p={count('article blockquote p')}"))
        checks.append(("the fence is code, not markup", count("article pre code") == 1, ""))
        code = cdp.eval("(document.querySelector('article pre code') || {}).textContent || ''")
        checks.append(("a code fence is escaped", "<not markup>" in (code or ""), repr(code)[:60]))
        checks.append(("the table has a head and rows", count("article table th") == 2 and count("article table td") == 4,
                       f"th={count('article table th')} td={count('article table td')}"))
        checks.append(("links survive", count("article a[href^='https']") == 2, f"a={count('article a')}"))
        checks.append(("a nested rung stays inside its parent", count("article ul li ul li") == 1,
                       f"nested={count('article ul li ul li')}"))
        checks.append(("the image survives", count("article img") == 1, ""))
        checks.append(("inline code survives", count("article p code") >= 1 and count("article td code") == 2,
                       f"p_code={count('article p code')} td_code={count('article td code')}"))
        title = cdp.eval("document.title")
        checks.append(("the title comes from the frontmatter", title == "A page about ladders", repr(title)))
        # `M` needs a daemon answer, so what is checked here is the state it reads.
        src = cdp.eval("(function(){const t=document.body.innerText;return (t.match(/ladders/)||[])[0]||'';})()")
        checks.append(("the body no longer carries the frontmatter url", "example.test/a-page" not in
                       (cdp.eval("document.body.innerText") or ""), repr(src)))
        cdp.close()
    finally:
        proc.terminate()
        proc.wait(timeout=10)

    ok = True
    for name, passed, detail in checks:
        print(f"{'PASS' if passed else 'FAIL'}  {name}" + (f"   {detail}" if detail else ""))
        ok = ok and passed
    print("\nMD READER", "PASSED" if ok else "FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())