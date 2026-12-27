//! Chromium's controls of a sound file (the "modern" media controls of Electron 45.8.2), as
//! numbers: where each part is, what the time reads, what a pointer or a key on a part does,
//! and the menu behind the three dots with its list of speeds. Every length is a CSS pixel
//! measured in the client's engine; the view that draws them is `sound_view`.

/// The panel: `<audio controls>` as the client sizes it (`width: 460`), and its padding.
pub const WIDTH: f32 = 460.;
pub const HEIGHT: f32 = 54.;
pub const EDGE: f32 = 10.;
/// A button and the icon in it.
pub const BUTTON: f32 = 32.;
pub const GLYPH: f32 = 20.;
/// The time: its text, the line it stands in, the room before it and before what is left.
pub const TIME: f32 = 14.;
pub const TIME_LINE: f32 = 21.;
pub const TIME_BEFORE: f32 = 5.;
pub const REMAINING_BEFORE: f32 = 4.;
/// A slider: the room around its track (beside, and above and below), the track's height,
/// and its thumb.
pub const SLIDER_EDGE: f32 = 16.;
pub const TRACK: f32 = 4.;
pub const THUMB: f32 = 12.;
/// The glow of a thumb (`0 0 10px`).
pub const THUMB_GLOW: f32 = 10.;
/// The volume: as wide as its button while shut, and open, with its slider.
pub const VOLUME_OPEN: f32 = 100.;
pub const VOLUME_TRACK: f32 = 52.;
/// How long a button's background, a thumb and the volume take to come and go, in
/// milliseconds (`transition`), with the timing `ease`.
pub const BUTTON_FADE: u64 = 250;
pub const SLIDER_FADE: u64 = 300;
/// The ring of what has the keyboard: its line, half inside the part, the line outside it,
/// and how round its outer corners are.
pub const RING: f32 = 2.;
pub const RING_EDGE: f32 = 1.;
pub const RING_ROUND: f32 = 3.;
/// The menu and the list of speeds: both are this wide and end at this corner, measured
/// from the panel's right and bottom; a row of each, and the list's height and scrollbar.
pub const MENU_WIDTH: f32 = 200.;
pub const MENU_RIGHT: f32 = 14.;
pub const MENU_BOTTOM: f32 = 15.;
pub const MENU_ROW: f32 = 46.;
pub const SPEED_ROW: f32 = 48.;
pub const SPEED_HEIGHT: f32 = 250.;
pub const SPEED_SCROLLBAR: f32 = 15.;
/// The text of a row, the line around the row the keyboard is on, and where a row's
/// content starts: the menu's icon box and text, the list's text and check mark.
pub const MENU_TEXT: f32 = 12.;
pub const ROW_LINE: f32 = 1.;
pub const MENU_ICON_AT: f32 = 7.;
pub const MENU_TEXT_AT: f32 = 45.;
pub const SPEED_TEXT_AT: f32 = 58.;
pub const SPEED_BACK_AT: f32 = 20.;
pub const SPEED_MARK_AT: f32 = 136.;
pub const SPEED_MARK: f32 = 18.;
/// While a sound plays its time is told this often, in milliseconds (`timeupdate`).
pub const TOLD_EVERY: u64 = 250;

/// A film's controls (`video::-webkit-media-controls` at its small size): each button is a
/// box of 48 with a circle of 36 behind its icon, in a row over a timeline of 24 whose
/// track is 16 from either edge; the open volume is 116 wide with 112 behind it, 4 from the
/// right. They lie on a shade of 112 at the foot of the picture.
///
/// The engine has them in two sizes (`sizing-small`, `sizing-large`), the large ones on a
/// film at least [`FILM_LARGE_FROM`] wide: boxes of 64 with circles of 44 and icons of 32,
/// 16 from either end of the row, the track 32 from either edge, on a shade of 222.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FilmSize {
    pub button: f32,
    pub circle: f32,
    pub glyph: f32,
    /// The room before the first button of the row and after its last.
    pub before: f32,
    pub after: f32,
    /// The timeline's track from either edge.
    pub edge: f32,
    pub volume_open: f32,
    /// What lies behind the volume ends this far from its right, and is this wide while
    /// the volume is closed.
    pub back_right: f32,
    pub back_closed: f32,
    pub shade: f32,
    /// Where the menu ends, from the right of the picture.
    pub menu_right: f32,
}

pub const FILM_SMALL: FilmSize = FilmSize {
    button: 48.,
    circle: 36.,
    glyph: 20.,
    before: 0.,
    after: 0.,
    edge: 16.,
    volume_open: 116.,
    back_right: 4.,
    back_closed: 36.,
    shade: 112.,
    menu_right: 4.,
};

pub const FILM_LARGE: FilmSize = FilmSize {
    button: 64.,
    circle: 44.,
    glyph: 32.,
    before: 16.,
    after: 16.,
    edge: 32.,
    volume_open: 132.,
    back_right: 8.,
    back_closed: 36.,
    shade: 222.,
    menu_right: 20.,
};

pub const FILM_LARGE_FROM: f32 = 1441.;

/// The size of the controls of a film that is `width` wide.
pub fn film_size(width: f32) -> FilmSize {
    if width >= FILM_LARGE_FROM {
        FILM_LARGE
    } else {
        FILM_SMALL
    }
}

pub const FILM_TIMELINE: f32 = 24.;
/// Where a film's menu ends, from the foot of the picture.
pub const FILM_MENU_BOTTOM: f32 = 28.;
/// The controls of a film that plays go this long after the pointer last moved over the
/// picture or the film began to play, in a second; at once when the pointer leaves the
/// film; not while the pointer is on them. They are back at once, or in a quarter of a
/// second where they had not quite gone.
pub const FILM_HIDE_AFTER: u64 = 2500;
pub const FILM_FADE_OUT: u64 = 1000;
pub const FILM_FADE: u64 = 250;

/// The speeds the list offers, and what it calls them.
pub const RATES: [(f64, &str); 8] = [
    (0.25, "0.25"),
    (0.5, "0.5"),
    (0.75, "0.75"),
    (1., "Normal"),
    (1.25, "1.25"),
    (1.5, "1.5"),
    (1.75, "1.75"),
    (2., "2"),
];

/// What can have the keyboard, in the order of the Tab key: the player as a whole (the
/// `<audio>` element) and its controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Player,
    Play,
    Timeline,
    Volume,
    Mute,
    More,
}

impl Part {
    pub const ALL: [Part; 6] = [
        Part::Player,
        Part::Play,
        Part::Timeline,
        Part::Volume,
        Part::Mute,
        Part::More,
    ];
}

/// What a key does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    TogglePlay,
    /// Go on by this share of the sound's length.
    SeekBy(f64),
    /// Go to this share of it.
    SeekTo(f64),
    /// The volume as it is, changed by this much.
    VolumeBy(f32),
    /// The volume the slider shows changed by this much, or set to it; the sound is no
    /// longer muted then.
    SlideBy(f32),
    SlideTo(f32),
    ToggleMute,
    OpenMenu,
}

/// What `key` does while `part` has the keyboard.
pub fn key_act(part: Part, key: &str) -> Option<Act> {
    let press = matches!(key, "space" | "enter");
    Some(match (part, key) {
        (Part::Player | Part::Play, _) if press => Act::TogglePlay,
        (Part::Mute, _) if press => Act::ToggleMute,
        (Part::More, _) if press => Act::OpenMenu,
        (Part::Player, "left") => Act::SeekBy(-0.01),
        (Part::Player, "right") => Act::SeekBy(0.01),
        (Part::Player, "up") => Act::VolumeBy(0.05),
        (Part::Player, "down") => Act::VolumeBy(-0.05),
        (Part::Timeline, "left" | "down") => Act::SeekBy(-0.01),
        (Part::Timeline, "right" | "up") => Act::SeekBy(0.01),
        (Part::Timeline, "pageup") => Act::SeekBy(0.1),
        (Part::Timeline, "pagedown") => Act::SeekBy(-0.1),
        (Part::Player | Part::Timeline, "home") => Act::SeekTo(0.),
        (Part::Player | Part::Timeline, "end") => Act::SeekTo(1.),
        (Part::Volume, "left" | "down") => Act::SlideBy(-0.01),
        (Part::Volume, "right" | "up") => Act::SlideBy(0.01),
        (Part::Volume, "pageup") => Act::SlideBy(0.1),
        (Part::Volume, "pagedown") => Act::SlideBy(-0.1),
        (Part::Volume, "home") => Act::SlideTo(0.),
        (Part::Volume, "end") => Act::SlideTo(1.),
        _ => return None,
    })
}

/// A time as the controls write it: whole seconds, with hours only where there are some.
pub fn format_time(seconds: f64) -> String {
    let seconds = if seconds.is_finite() { seconds } else { 0. };
    let sign = if seconds < 0. { "-" } else { "" };
    let whole = seconds.abs() as u64;
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 {
        format!("{sign}{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{sign}{minutes}:{seconds:02}")
    }
}

/// The time and, after it, the sound's length.
pub fn time_texts(position: f64, duration: f64) -> (String, String) {
    (
        format_time(position),
        format!("/ {}", format_time(duration)),
    )
}

/// How far through the sound a time is, from 0 to 1.
pub fn share(position: f64, duration: f64) -> f64 {
    if duration > 0. && position.is_finite() {
        (position / duration).clamp(0., 1.)
    } else {
        0.
    }
}

/// The part of a track `track` wide that is played at `share`: it ends under the middle
/// of the thumb, on a whole pixel, and is nothing at the start and everything at the end.
pub fn played_width(share: f64, track: f32) -> f32 {
    let whole = track.floor();
    if share <= 0. {
        0.
    } else if share >= 1. {
        whole
    } else {
        let half = f64::from(THUMB) / 2.;
        (share * f64::from(whole) + half * (1. - 2. * share)).floor() as f32
    }
}

/// What is loaded of a sound in a track: all of it, the file being here whole.
pub fn loaded_width(track: f32) -> f32 {
    track.floor()
}

/// Where a thumb starts in a track `track` wide at `share`.
pub fn thumb_left(share: f64, track: f32) -> f32 {
    (f64::from(track - THUMB) * share.clamp(0., 1.)) as f32
}

/// The share a pointer `x` from the start of a track `track` wide asks for: the thumb's
/// middle goes under it.
pub fn share_at(x: f32, track: f32) -> f64 {
    let travel = track - THUMB;
    if travel <= 0. {
        return 0.;
    }
    f64::from(((x - THUMB / 2.) / travel).clamp(0., 1.))
}

/// The volume a slider shows: none while the sound is muted.
pub fn shown_volume(volume: f32, muted: bool) -> f32 {
    if muted { 0. } else { volume.clamp(0., 1.) }
}

/// The part of the volume's track that is filled.
pub fn volume_width(volume: f32) -> f32 {
    (f64::from(volume) * f64::from(VOLUME_TRACK) + 1e-4).floor() as f32
}

/// A volume changed by a key's step, on the hundredths the steps are made of.
pub fn stepped_volume(volume: f32, by: f32) -> f32 {
    let stepped = (f64::from(volume) + f64::from(by)).clamp(0., 1.);
    ((stepped * 10_000.).round() / 10_000.) as f32
}

/// The sound has no volume to hear: the button shows the crossed-out speaker.
pub fn silent(volume: f32, muted: bool) -> bool {
    muted || volume <= 0.
}

/// The row of the list of speeds that `rate` has, the list's first row being its header.
pub fn rate_row(rate: f64) -> Option<usize> {
    RATES
        .iter()
        .position(|(listed, _)| (listed - rate).abs() < 1e-6)
        .map(|at| at + 1)
}

/// How far the list of speeds can scroll, with `lined` a row that has the keyboard's line
/// around it.
pub fn speed_reach(lined: bool) -> f32 {
    let rows = (RATES.len() + 1) as f32 * SPEED_ROW;
    rows + if lined { 2. * ROW_LINE } else { 0. } - SPEED_HEIGHT
}

/// The scroll that shows `row` in the middle of the list, as the list opens on the speed set.
pub fn speed_scroll_around(row: usize) -> f32 {
    let middle = row as f32 * SPEED_ROW + SPEED_ROW / 2.;
    (middle - SPEED_HEIGHT / 2.).clamp(0., speed_reach(false))
}

/// The scroll that shows all of `row`, which has the keyboard's line around it, moved as
/// little as it takes from `scrolled`.
pub fn speed_scroll_showing(row: usize, scrolled: f32) -> f32 {
    let top = row as f32 * SPEED_ROW;
    let bottom = top + SPEED_ROW + 2. * ROW_LINE;
    let scrolled = if top < scrolled {
        top
    } else if bottom > scrolled + SPEED_HEIGHT {
        bottom - SPEED_HEIGHT
    } else {
        scrolled
    };
    scrolled.clamp(0., speed_reach(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_in_whole_seconds_with_hours_only_where_there_are_some() {
        assert_eq!(format_time(0.), "0:00");
        assert_eq!(format_time(4.999), "0:04");
        assert_eq!(format_time(12.), "0:12");
        assert_eq!(format_time(75.4), "1:15");
        assert_eq!(format_time(600.), "10:00");
        assert_eq!(format_time(3599.9), "59:59");
        assert_eq!(format_time(3600.), "1:00:00");
        assert_eq!(format_time(36_000. + 62.), "10:01:02");
        assert_eq!(format_time(-5.2), "-0:05");
        assert_eq!(format_time(f64::NAN), "0:00");
        assert_eq!(format_time(f64::INFINITY), "0:00");
        assert_eq!(
            time_texts(4., 12.008),
            ("0:04".to_string(), "/ 0:12".to_string())
        );
        // A sound that does not say how long it is.
        assert_eq!(time_texts(0., 0.).1, "/ 0:00");
    }

    #[test]
    fn the_played_part_ends_under_the_thumb_and_a_pointer_puts_the_thumb_under_itself() {
        // The client's timeline: 240.72 wide beside a volume that is shut.
        let track = 240.72;
        assert_eq!(loaded_width(track), 240.);
        assert_eq!(played_width(0., track), 0.);
        assert_eq!(played_width(1., track), 240.);
        // A third of the way: 4 of 12 seconds.
        assert_eq!(played_width(4. / 12., track), 82.);
        assert!((thumb_left(4. / 12., track) - 76.24).abs() < 0.01);
        assert_eq!(played_width(0.5, track), 120.);
        assert_eq!(thumb_left(0., track), 0.);
        assert!((thumb_left(1., track) - 228.72).abs() < 0.01);
        // The pointer: the first and the last half thumb are the ends.
        assert_eq!(share_at(-20., track), 0.);
        assert_eq!(share_at(6., track), 0.);
        assert_eq!(share_at(500., track), 1.);
        assert!((share_at(6. + 228.72 / 2., track) - 0.5).abs() < 1e-6);
        assert_eq!(share(4., 12.), 4. / 12.);
        assert_eq!(share(4., 0.), 0.);
        assert_eq!(share(13., 12.), 1.);
    }

    #[test]
    fn the_volume_fills_its_track_in_whole_pixels_and_shows_nothing_while_muted() {
        assert_eq!(volume_width(1.), 52.);
        assert_eq!(volume_width(0.4), 20.);
        assert_eq!(volume_width(0.5), 26.);
        assert_eq!(volume_width(0.), 0.);
        assert_eq!(shown_volume(0.7, true), 0.);
        assert_eq!(shown_volume(0.7, false), 0.7);
        assert!(silent(0.7, true) && silent(0., false) && !silent(0.01, false));
        // The slider under a pointer: 40 pixels of travel between its half thumbs.
        assert_eq!(share_at(26., VOLUME_TRACK), 0.5);
        assert_eq!(share_at(2., VOLUME_TRACK), 0.);
        // Steps of a hundredth stay on hundredths.
        let mut volume = 0.2;
        for _ in 0..5 {
            volume = stepped_volume(volume, 0.01);
        }
        assert_eq!(volume, 0.25);
        assert_eq!(volume_width(volume), 13.);
        assert_eq!(stepped_volume(0.95, 0.1), 1.);
        assert_eq!(stepped_volume(0.03, -0.05), 0.);
    }

    #[test]
    fn each_part_has_the_keys_the_engine_gives_it() {
        for key in ["space", "enter"] {
            assert_eq!(key_act(Part::Player, key), Some(Act::TogglePlay));
            assert_eq!(key_act(Part::Play, key), Some(Act::TogglePlay));
            assert_eq!(key_act(Part::Mute, key), Some(Act::ToggleMute));
            assert_eq!(key_act(Part::More, key), Some(Act::OpenMenu));
            assert_eq!(key_act(Part::Timeline, key), None);
            assert_eq!(key_act(Part::Volume, key), None);
        }
        assert_eq!(key_act(Part::Player, "left"), Some(Act::SeekBy(-0.01)));
        assert_eq!(key_act(Part::Player, "right"), Some(Act::SeekBy(0.01)));
        assert_eq!(key_act(Part::Player, "up"), Some(Act::VolumeBy(0.05)));
        assert_eq!(key_act(Part::Player, "down"), Some(Act::VolumeBy(-0.05)));
        assert_eq!(key_act(Part::Player, "home"), Some(Act::SeekTo(0.)));
        assert_eq!(key_act(Part::Player, "end"), Some(Act::SeekTo(1.)));
        assert_eq!(key_act(Part::Player, "pageup"), None);
        assert_eq!(key_act(Part::Timeline, "down"), Some(Act::SeekBy(-0.01)));
        assert_eq!(key_act(Part::Timeline, "up"), Some(Act::SeekBy(0.01)));
        assert_eq!(key_act(Part::Timeline, "pageup"), Some(Act::SeekBy(0.1)));
        assert_eq!(key_act(Part::Timeline, "pagedown"), Some(Act::SeekBy(-0.1)));
        assert_eq!(key_act(Part::Timeline, "end"), Some(Act::SeekTo(1.)));
        assert_eq!(key_act(Part::Volume, "left"), Some(Act::SlideBy(-0.01)));
        assert_eq!(key_act(Part::Volume, "up"), Some(Act::SlideBy(0.01)));
        assert_eq!(key_act(Part::Volume, "pageup"), Some(Act::SlideBy(0.1)));
        assert_eq!(key_act(Part::Volume, "pagedown"), Some(Act::SlideBy(-0.1)));
        assert_eq!(key_act(Part::Volume, "home"), Some(Act::SlideTo(0.)));
        assert_eq!(key_act(Part::Volume, "end"), Some(Act::SlideTo(1.)));
        assert_eq!(key_act(Part::Play, "left"), None);
        assert_eq!(key_act(Part::Mute, "up"), None);
    }

    #[test]
    fn the_list_of_speeds_opens_around_the_speed_set_and_follows_the_keyboard() {
        assert_eq!(rate_row(1.), Some(4));
        assert_eq!(rate_row(0.25), Some(1));
        assert_eq!(rate_row(2.), Some(8));
        assert_eq!(rate_row(3.), None);
        // Nine rows of 48 in a room of 250.
        assert_eq!(speed_reach(false), 182.);
        assert_eq!(speed_scroll_around(4), 91.);
        assert_eq!(speed_scroll_around(1), 0.);
        assert_eq!(speed_scroll_around(8), 182.);
        // The next row is in view already; the last and the first are scrolled to.
        assert_eq!(speed_scroll_showing(5, 91.), 91.);
        assert_eq!(speed_scroll_showing(8, 91.), 184.);
        assert_eq!(speed_scroll_showing(0, 91.), 0.);
    }
}
