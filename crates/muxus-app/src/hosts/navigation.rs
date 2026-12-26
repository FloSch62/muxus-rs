//! Selecting a range of hosts and moving between them with the arrow keys in the hosts tab.
//! Port of `client/src/components/hosts/host-navigation.ts`.

use muxus_store::prefs::state::HostsTabView;

use crate::sidebar::tree_navigation::TreeNavKey;

/// Every key from `from` to `to` in the order on screen, both included.
pub fn range_of<'a, S: AsRef<str>>(keys: &'a [S], from: &str, to: &str) -> &'a [S] {
    let position = |key: &str| keys.iter().position(|candidate| candidate.as_ref() == key);
    let Some(end) = position(to) else {
        return &[];
    };
    let start = position(from).unwrap_or(end);
    &keys[start.min(end)..=start.max(end)]
}

/// Where a card is on screen: what the TypeScript reads of an element's bounding rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardBounds {
    pub top: f32,
    pub left: f32,
    pub width: f32,
}

/// The host an arrow key moves to. A table is a column; cards wrap, so up and
/// down go to the card nearest above or below on screen.
///
/// `bounds_of` says where the card of a key is, and nothing for one that is not laid out.
/// None when the key does nothing here, so it is left to whoever else takes it.
pub fn neighbour_key<'a>(
    pressed: TreeNavKey,
    current: &str,
    keys: &'a [String],
    bounds_of: &dyn Fn(&str) -> Option<CardBounds>,
    mode: HostsTabView,
) -> Option<&'a str> {
    let index = keys.iter().position(|key| key == current)?;
    // The one before or after in the list, or the host itself at either end.
    let beside = |forward: bool| -> &'a str {
        let next = if forward {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        next.and_then(|next| keys.get(next)).unwrap_or(&keys[index])
    };
    let up = match pressed {
        TreeNavKey::Home => return keys.first().map(String::as_str),
        TreeNavKey::End => return keys.last().map(String::as_str),
        TreeNavKey::ArrowLeft | TreeNavKey::ArrowRight => {
            if mode == HostsTabView::Table {
                return None;
            }
            return Some(beside(pressed == TreeNavKey::ArrowRight));
        }
        TreeNavKey::ArrowUp => true,
        TreeNavKey::ArrowDown => false,
    };
    if mode == HostsTabView::Table {
        return Some(beside(!up));
    }
    let from = bounds_of(current)?;
    let center = from.left + from.width / 2.0;
    let onward = |at: usize| {
        if up {
            at.checked_sub(1)
        } else {
            Some(at + 1).filter(|next| *next < keys.len())
        }
    };
    struct Nearest<'k> {
        key: &'k str,
        row: f32,
        offset: f32,
    }
    let mut best: Option<Nearest<'a>> = None;
    for at in std::iter::successors(onward(index), |&at| onward(at)) {
        let Some(rect) = bounds_of(&keys[at]) else {
            continue;
        };
        if (rect.top - from.top).abs() < 2.0 {
            continue;
        }
        // The first row reached is the one to land in; stop once past it.
        if let Some(best) = &best
            && (rect.top - best.row).abs() >= 2.0
        {
            break;
        }
        let offset = (rect.left + rect.width / 2.0 - center).abs();
        if best.as_ref().is_none_or(|best| offset < best.offset) {
            best = Some(Nearest {
                key: &keys[at],
                row: rect.top,
                offset,
            });
        }
    }
    Some(best.map_or(&keys[index], |best| best.key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Vec<String> {
        ["a", "b", "c", "d", "e"].map(String::from).to_vec()
    }

    fn nowhere(_: &str) -> Option<CardBounds> {
        None
    }

    // describe: keyboard navigation in the hosts tab

    #[test]
    fn selects_an_inclusive_range_in_display_order_and_handles_removed_endpoints() {
        let keys = keys();
        assert_eq!(range_of(&keys, "d", "b"), ["b", "c", "d"]);
        assert_eq!(range_of(&keys, "missing", "d"), ["d"]);
        assert!(range_of(&keys, "b", "missing").is_empty());
    }

    #[test]
    fn walks_a_table_vertically_without_taking_the_left_and_right_keys() {
        let keys = keys();
        let step = |pressed, key| neighbour_key(pressed, key, &keys, &nowhere, HostsTabView::Table);
        assert_eq!(step(TreeNavKey::ArrowDown, "d"), Some("e"));
        assert_eq!(step(TreeNavKey::ArrowDown, "e"), Some("e"));
        assert_eq!(step(TreeNavKey::ArrowUp, "a"), Some("a"));
        assert_eq!(step(TreeNavKey::ArrowRight, "b"), None);
        assert_eq!(step(TreeNavKey::Home, "e"), Some("a"));
        assert_eq!(step(TreeNavKey::End, "b"), Some("e"));
    }

    #[test]
    fn keeps_to_the_nearest_column_in_the_next_row_of_cards_including_a_partial_row() {
        let keys = keys();
        // Two cards to a row, so the last row holds one.
        let cards = |key: &str| {
            let index = keys.iter().position(|candidate| candidate == key)?;
            Some(CardBounds {
                top: (index / 2) as f32 * 55.0,
                left: (index % 2) as f32 * 105.0,
                width: 100.0,
            })
        };
        let step = |pressed, key| neighbour_key(pressed, key, &keys, &cards, HostsTabView::Cards);
        assert_eq!(step(TreeNavKey::ArrowDown, "b"), Some("d"));
        assert_eq!(step(TreeNavKey::ArrowDown, "d"), Some("e"));
        assert_eq!(step(TreeNavKey::ArrowUp, "e"), Some("c"));
        assert_eq!(step(TreeNavKey::ArrowRight, "b"), Some("c"));
    }

    #[test]
    fn does_nothing_for_a_host_that_is_not_listed_or_a_card_that_is_not_laid_out() {
        let keys = keys();
        assert_eq!(
            neighbour_key(
                TreeNavKey::Home,
                "missing",
                &keys,
                &nowhere,
                HostsTabView::Table
            ),
            None
        );
        assert_eq!(
            neighbour_key(
                TreeNavKey::ArrowDown,
                "b",
                &keys,
                &nowhere,
                HostsTabView::Cards
            ),
            None
        );
    }
}
