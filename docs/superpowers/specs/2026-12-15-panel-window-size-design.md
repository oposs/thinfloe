# Settings and FloeStore windows: no log, width limited to the page

Date: 2026-12-15. Approved by the owner in conversation.

## Intent
The Settings and FloeStore windows show only their page. Today the lower
part of each window is a copy of the log, and past the page width
(`GROUP_W`, 889 pt) a wider window only adds empty margins.

## Goals
- No log in the Settings and FloeStore windows; the page takes the whole window.
  The grid window keeps its log.
- The window cannot be made wider than the page: largest inner width
  `GROUP_W + 2 * GAP` (921 pt) at the window's pixels per point.
- The height stays free (no largest height); a long tab scrolls.
- First size: width = min(70 % of the monitor, 921 pt), height 70 % as before;
  a size kept from earlier in the session is cut to the largest width too.
- When the window's scale changes while it is open, its smallest and largest
  size are set again in pixels (the smallest size did not follow before).

## Non-goals
The dialog window, the grid window, the add-on retry question.

## Approaches
- A (chosen): only the width has a limit; the height is free and the page scrolls.
- B (rejected): the height follows the open tab. The window would jump at
  every tab click and the tab bar would move under the pointer; labwc lets a
  client size its window but not place it.

## Builder notes
- xdg-shell: a largest size of 0 in one dimension means no limit; winit 0.30
  passes the value through (`set_max_inner_size`).
- The bounds are set from `Win::apply_scale`, which runs on open (force), on
  every resize and on a monitor move; the bounds are remembered so the
  compositor is asked only when they change.
