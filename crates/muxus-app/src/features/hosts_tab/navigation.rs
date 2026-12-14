//! Selecting and moving among the hosts tab's hosts from the keyboard, read
//! from the boxes on screen: `rangeOf` and `neighbourKey` of
//! `components/hosts/HostsViewImpl.tsx`.

use std::collections::BTreeSet;

use super::sort::HostsTabView;

/// A box on screen, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl ItemRect {
    pub fn right(&self) -> f32 {
        self.left + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// Every key from `from` to `to` in the order on screen, both included.
pub fn range_of(keys: &[String], from: &str, to: &str) -> BTreeSet<String> {
    let start = keys.iter().position(|key| key == from);
    let Some(end) = keys.iter().position(|key| key == to) else {
        return BTreeSet::new();
    };
    let (low, high) = match start {
        None => (end, end),
        Some(start) => (start.min(end), start.max(end)),
    };
    keys[low..=high].iter().cloned().collect()
}

/// The keys that move among the hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
}

impl NavKey {
    /// GPUI's name for a key, when it moves.
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "home" => Self::Home,
            "end" => Self::End,
            _ => return None,
        })
    }
}

/// The host an arrow key moves to. A table is a column; cards wrap, so up and
/// down go to the card nearest above or below on screen.
pub fn neighbour_key(
    pressed: NavKey,
    current: &str,
    keys: &[String],
    rect_of: impl Fn(&str) -> Option<ItemRect>,
    view: HostsTabView,
) -> Option<String> {
    let index = keys.iter().position(|key| key == current)?;
    let step = |delta: isize| {
        let next = index as isize + delta;
        keys.get(usize::try_from(next).ok()?).cloned()
    };
    match pressed {
        NavKey::Home => return keys.first().cloned(),
        NavKey::End => return keys.last().cloned(),
        NavKey::Left | NavKey::Right if view == HostsTabView::Table => return None,
        NavKey::Left => return Some(step(-1).unwrap_or_else(|| current.to_string())),
        NavKey::Right => return Some(step(1).unwrap_or_else(|| current.to_string())),
        NavKey::Up | NavKey::Down if view == HostsTabView::Table => {
            let delta = if pressed == NavKey::Up { -1 } else { 1 };
            return Some(step(delta).unwrap_or_else(|| current.to_string()));
        }
        NavKey::Up | NavKey::Down => {}
    }
    let from = rect_of(current)?;
    let direction: isize = if pressed == NavKey::Up { -1 } else { 1 };
    let center = from.left + from.width / 2.;
    let mut best: Option<(&String, f32, f32)> = None;
    let mut i = index as isize + direction;
    while i >= 0 && (i as usize) < keys.len() {
        let key = &keys[i as usize];
        i += direction;
        let Some(rect) = rect_of(key) else {
            continue;
        };
        if (rect.top - from.top).abs() < 2. {
            continue;
        }
        // The first row reached is the one to land in; stop once past it.
        if let Some((_, row, _)) = best
            && (rect.top - row).abs() >= 2.
        {
            break;
        }
        let offset = (rect.left + rect.width / 2. - center).abs();
        if best.is_none_or(|(_, _, best_offset)| offset < best_offset) {
            best = Some((key, rect.top, offset));
        }
    }
    Some(best.map_or_else(|| current.to_string(), |(key, _, _)| key.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn a_range_runs_either_way_and_starts_at_the_end_when_its_start_is_gone() {
        let all = keys(&["a", "b", "c", "d"]);
        assert_eq!(
            range_of(&all, "b", "d"),
            keys(&["b", "c", "d"]).into_iter().collect()
        );
        assert_eq!(
            range_of(&all, "d", "b"),
            keys(&["b", "c", "d"]).into_iter().collect()
        );
        assert_eq!(
            range_of(&all, "gone", "c"),
            keys(&["c"]).into_iter().collect()
        );
        assert!(range_of(&all, "a", "gone").is_empty());
    }

    #[test]
    fn a_table_moves_up_and_down_only_and_stops_at_its_ends() {
        let all = keys(&["a", "b", "c"]);
        let none = |_: &str| None;
        let go =
            |pressed, current| neighbour_key(pressed, current, &all, none, HostsTabView::Table);
        assert_eq!(go(NavKey::Down, "a").as_deref(), Some("b"));
        assert_eq!(go(NavKey::Up, "a").as_deref(), Some("a"));
        assert_eq!(go(NavKey::Down, "c").as_deref(), Some("c"));
        assert_eq!(go(NavKey::Left, "b"), None);
        assert_eq!(go(NavKey::Home, "c").as_deref(), Some("a"));
        assert_eq!(go(NavKey::End, "a").as_deref(), Some("c"));
        assert_eq!(go(NavKey::Down, "missing"), None);
    }

    #[test]
    fn cards_go_to_the_nearest_card_on_the_row_above_or_below() {
        // Three cards on the first row, two on the second, one alone in the next section.
        let all = keys(&["a", "b", "c", "d", "e", "f"]);
        let rect = |key: &str| {
            let (left, top) = match key {
                "a" => (0., 0.),
                "b" => (220., 0.),
                "c" => (440., 0.),
                "d" => (0., 60.),
                "e" => (220., 60.),
                "f" => (0., 160.),
                _ => return None,
            };
            Some(ItemRect {
                left,
                top,
                width: 212.,
                height: 52.,
            })
        };
        let go =
            |pressed, current| neighbour_key(pressed, current, &all, rect, HostsTabView::Cards);
        assert_eq!(go(NavKey::Down, "b").as_deref(), Some("e"));
        assert_eq!(go(NavKey::Down, "c").as_deref(), Some("e"));
        assert_eq!(go(NavKey::Down, "e").as_deref(), Some("f"));
        assert_eq!(go(NavKey::Up, "f").as_deref(), Some("d"));
        assert_eq!(go(NavKey::Up, "e").as_deref(), Some("b"));
        assert_eq!(go(NavKey::Up, "a").as_deref(), Some("a"));
        assert_eq!(go(NavKey::Right, "c").as_deref(), Some("d"));
        assert_eq!(go(NavKey::Left, "a").as_deref(), Some("a"));
    }
}
