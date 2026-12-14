//! The window sidebar's rail and the panel card beside it: which view is in front
//! (`client/src/state/ui.ts`), the geometry the rail, connector and card share
//! (`components/sidebar/flow-geometry.ts`), and when the forwarding lists are read
//! again (`client/src/forwarding-refresh.ts`).

pub mod geometry;
pub mod outline;
pub mod refresh;
pub mod views;
