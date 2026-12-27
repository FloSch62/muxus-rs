//! Sound decoded and played here, where the client hands the file to Chromium's `<audio>`
//! (`AudioViewer` of `FilePreview.tsx`): [`decode`] reads a file into interleaved samples
//! and seeks in it, [`sink`] is where samples go and the clock of what was heard,
//! [`stretch`] changes the speed and keeps the pitch, and [`player`] is the element's
//! state (playing, paused, ended, its time, volume and rate) on a thread of its own. None of
//! it knows the page that shows the player, so that video can use the same sound.

pub mod controls;
pub mod decode;
#[cfg(any(windows, target_os = "macos"))]
pub mod device;
pub mod player;
#[cfg(target_os = "linux")]
pub mod pulse;
pub mod sink;
pub mod stretch;

use sink::{ClockSink, Sink, SoundFormat};

/// The output a sound of `wish` is heard on here: the sound server of Linux, the default
/// device of Windows and macOS. Where there is none, or it cannot be opened, the sound plays
/// against the clock and is not heard, which is what a media element does without a device.
pub fn open_sink(wish: SoundFormat) -> Box<dyn Sink> {
    #[cfg(target_os = "linux")]
    if let Some(sink) = pulse::PulseSink::open(wish) {
        return Box::new(sink);
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(sink) = device::DeviceSink::open() {
        return Box::new(sink);
    }
    Box::new(ClockSink::system(wish))
}
