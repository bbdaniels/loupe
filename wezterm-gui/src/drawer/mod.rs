//! Loupe: the session drawer, a strip on the right of the window, below the
//! tab bar and full height, that lists the live Claude sessions grouped by
//! project (like Chromium's side panel). While it is open the panes give up
//! its width. The pure parts live here so that they can be tested without a
//! window: the geometry (`layout`), the lister's rows (`rows`) and the thread
//! that runs the lister (`poller`). Painting is `termwindow::render::drawer`.

pub mod layout;
pub mod poller;
pub mod rows;
