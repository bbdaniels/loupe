# `ToggleLoupeDrawer`

Loupe only. Opens or closes the session drawer, the strip on the right of
the window, below the tab bar, that lists the live Claude sessions grouped by
project. The window keeps its size: the panes give up the strip while the
drawer is open and take it back when it closes.

By default it is bound to `CMD+SHIFT+B`.

```lua
config.keys = {
  {
    key = 'b',
    mods = 'CMD|SHIFT',
    action = wezterm.action.ToggleLoupeDrawer,
  },
}
```

The drawer is open in each new window unless `loupe_drawer_open_at_start` is
`false`. Its width is a third of the window, at least
`loupe_drawer_min_width_pt` points (280 by default), and never so wide that
no column of the panes remains.
