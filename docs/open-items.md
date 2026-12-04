# Open Items

Unscheduled items, hardware-only checks, and owner actions as of 2026-11-30.
Active engineering, performance, retrieval, graph, and Ink v2 work is tracked in
[`docs/plan.md`](plan.md). Remove an item here when it lands; record how finished features work
in [`wiki/`](../wiki/Home.md).

## Unscheduled / deferred

- **PDF page-annotation attachments.** Document-level embedded files are listed; page-level
  `/FileAttachment` annotations need a raw `FPDFAnnot_GetFileAttachment` binding, which
  `pdfium-render` does not wrap (and `md-editor-core` enforces `#![forbid(unsafe_code)]`).

## Needs real hardware or a person

- **Pen:** confirm pressure with a Wacom tablet on Wayland (PEN-2), and the barrel-button ring.
- **UI-1:** a burst of layout invalidations seen once in the log; needs the view that was on
  screen when it happened.
- **Wayland clipboard:** pasting a screenshot and copy-pasting files from the file manager on a
  real Wayland session (the e2e harness cannot reach the OS clipboard).

## Owner actions

- Tag `v1.0.0` (the `md-editor` PKGBUILD's checksum is `SKIP` until then) and publish both
  PKGBUILDs to the AUR when ready.
- Submit `vendor/winit/md-editor-patches/0001-wayland-tablet-input.patch` upstream to
  `rust-windowing/winit` so the vendored fork can be dropped once released.
- Report the two `iced_test` 0.14 headless screenshot bugs upstream to `iced-rs/iced`.
