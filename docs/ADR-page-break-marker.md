# ADR: the page-break marker — a comet tail, not a shadow

> **Languages:** English (primary) · [中文](ADR-page-break-marker.zh-CN.md)

Date: 2026-12-04  Status: **accepted, implemented** (frontend only:
`frontend/extension/content.js` `markBoundary`, one setting added)

## Problem

Whole-page paging is defined as `viewport × (1 − overlapPercent)` (default 20%:
on a 1091px viewport the step is 873px and the transition area 218px): the two
screens deliberately share their edge, so the old screen's boundary sits
**inside** the new one. Two things follow, and the second is the problem:

1. The overlap is what keeps the reader oriented — pure replacement loses "where
   was I reading".
2. Nothing on screen says *which* lines are the old ones, or even that anything
   moved. In a fifth of a screen of shared text the eye cannot tell "the
   overlap" from "a page that scrolled a little", and after a fast `D` it cannot
   tell what direction it went.

A marker has to answer two questions in the time it takes the eye to land: *did
this move*, and *which way*. Everything else about it — size, colour, lifetime —
is subordinate to that.

## Decision

Draw one transient band per paging move, and make its geometry say the two
things directly.

- **Placement is measured, never assumed.** `markBoundary(dir, target, before)`
  records `scrollTop` before the move and reads it after; the old edge is
  `before + clientHeight - after` (down) or `before - after` (up). If that falls
  outside the viewport — the scroll was clamped at an end — nothing is drawn. A
  marker computed from the overlap setting alone would claim a boundary that the
  clamping already pushed off screen.
- **The hard edge is at the boundary, one line tall, no more.** 1px of near-full
  colour (`0.85`) marks the exact line where the old screen stopped; the band is
  `1 × lineHeight()` tall (16px at the default type size).
- **The gradient falls on the side the new content came from** — down for
  `pageDown`, up for `pageUp`. That makes the band a comet tail: the hard edge is
  the old screen's edge, the tail points the way the page moved. Direction is
  readable without a word, an arrow or a second frame.
- **It fades and is removed**: 700 ms at full strength, 420 ms fade, then the
  element is gone. A marker that stays becomes furniture; the reader starts
  reading around it.
- **Hue is a setting, alpha is not.** `scroll { markColor "oklch(0.725 0.143 77.7)" }` (flat key
  `pageBreakColor`, also `:set pageBreakColor`) picks the colour; the two alphas
  (0.85 / 0.30) and the line height are fixed. Colour is a judgement about the
  page behind the marker (a warm paper page swallows a pale tint, hence amber by
  default); alpha and height are what keep it from covering the text it indexes.

## Consequences

- The tail covers at most one line of newly arrived text at 0.30 alpha. The
  earlier design put the gradient on the old side precisely to avoid that; at one
  line tall the cost is one line at a third of a tint, while the benefit is that
  the marker states its direction. This is the trade this ADR records.
- Half-page moves use the same marker: their boundary is mid-screen, the tail is
  still one line, and the same reading applies.
- The marker is drawn for the **page's** scroll target, which may be an inner
  scroller (a WebUI page whose content scrolls in a shadow-rooted container), not
  only the document: the box is `innerWidth/innerHeight` for the document
  scroller and the element's rect otherwise.
- No layout is affected (fixed, pointer-events none, `z-index` above content and
  below hints and the bar), and no store or daemon surface changes: the marker is
  frontend-only, the colour arrives through the existing config channel.

## Why not

- **Gradient on the old side** (the first implementation). It reads as a shadow
  and points nowhere: the tail must be where the content came *from*, because
  that is the part the reader has already read.
- **A taller wash (160px, half a screen on a half-page move).** Measured: on a
  half-page scroll it read as a shadow lying across the middle of the page, and
  it tinted the text it was supposed to leave alone. One line answers the
  question; more than that starts competing with the content.
- **A line at the viewport edge.** Cheap and wrong: the boundary is *inside* the
  viewport by construction (that is what the overlap means), and at the end of a
  page it is off screen entirely.
- **A persistent line or a dimmed strip.** Furniture: the marker's whole value is
  that it is news, and news expires.
- **Configurable alpha.** Two levels tuned against each other are the mechanism
  that keeps a coloured line legible over text; exposing them invites a
  configuration that is either invisible or a bar. The hue is the only part a
  reader actually has an opinion about.
- **An arrow, a percentage, a "new content below" label.** Words in the reading
  area cost more than the shape of the band, and the shape is unambiguous once
  the tail points the way the page moved.