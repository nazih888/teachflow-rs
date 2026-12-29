---
name: UI design
description: Design clean, usable, accessible interfaces — layout, type, color, states
links: api-design
---

When the task involves designing or building an interface (web page, app
screen, dashboard, form, dialog):

## Before you design
- Name the one main job of the screen and who uses it. Everything else is
  secondary. If a screen tries to do two jobs, split it.
- Look at what already exists in the project (fonts, colors, spacing,
  components) and reuse that system instead of inventing a new one.

## Layout and hierarchy
- One clear visual hierarchy: the most important thing is biggest,
  boldest, or first. Group related items together with space (4pt scale:
  4, 8, 12, 16, 24, 32) — use whitespace before lines and boxes.
- Align things on a visible grid; avoid random offsets. Keep margins and
  padding consistent everywhere.
- Limit the width of reading text (roughly 45–75 characters per line) and
  the number of columns unless the data truly needs them.

## Typography
- At most two families (one for headings if any, one for body) and a small
  size scale (e.g. 12 / 14 / 16 / 20 / 24). Body text at least 14px,
  line-height about 1.5.
- Short lines for numbers align right; labels sit close to their controls.

## Color
- A small palette: background, surface, text, muted text, one accent, and
  semantic colors for success/warning/error. Never pure-black-on-pure-white
  for large areas; soften both.
- Color never carries meaning alone — pair it with text or an icon.
- Text contrast at least 4.5:1 (3:1 for large text). Check muted text too.

## Components and states
- Reuse buttons, inputs, cards and dialogs consistently: same radius,
  padding, hover and focus treatment everywhere.
- Design every state, not just the happy one: default, hover, focus,
  active, disabled, loading, empty, and error. Focus must be visible.
- Touch/click targets at least 40px. Inputs have visible labels, not only
  placeholders. Errors appear next to the field they belong to.

## Feedback and motion
- The interface answers every action immediately: pressed state, spinner
  or progress for anything over ~300ms, and a clear confirmation when a
  thing is done. Never leave the user guessing whether it worked.
- Motion is short (150–300ms), purposeful (shows where something came
  from or went), and respects reduced-motion settings.

## Check your work
- Squint test: can you tell what matters most in two seconds?
- Try it at a small width and with long texts (names, numbers, Arabic or
  other long translations if relevant).
- Remove anything that does not earn its place. Calm beats decorated.
