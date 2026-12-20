//! File and folder names of an exported roll.
//!
//! Every exported photo gets the rank of its roll item: `FSC_001`. A name the
//! user gave follows the rank, with spaces turned into underscores:
//! `FSC_001_Lake_at_Dusk`. The rank does not depend on names, so an unnamed
//! second item stays `FSC_002` when the first and third items have names.

use std::cmp::Ordering;

/// Prefix of exported photos: Film Stills Camera, after the DSC prefix of
/// digital still cameras.
pub const FILE_PREFIX: &str = "FSC";

/// Name of a roll before the user or a folder names it.
pub const UNTITLED_ROLL: &str = "Untitled Roll";

/// `FSC_001`: the default name of the roll item at `rank`, counted from 1.
pub(crate) fn default_name(rank: usize) -> String {
    format!("{FILE_PREFIX}_{rank:03}")
}

/// `FSC_001` or `FSC_001_Lake_at_Dusk`.
pub fn file_stem(rank: usize, name: Option<&str>) -> String {
    let prefix = default_name(rank);
    match name
        .map(|name| file_safe(name, '_'))
        .filter(|name| !name.is_empty())
    {
        Some(name) => format!("{prefix}_{name}"),
        None => prefix,
    }
}

/// The folder of an exported roll: the roll name without characters that
/// file systems refuse.
pub fn folder_name(roll_name: &str) -> String {
    let name = file_safe(roll_name, ' ');
    if name.is_empty() {
        UNTITLED_ROLL.to_owned()
    } else {
        name
    }
}

/// Orders file names as Finder does: case is ignored and digit runs
/// compare by value, so FSC_9 comes before FSC_10. Scans import in this
/// order, so it decides their frame numbers.
pub fn compare_names(left: &str, right: &str) -> Ordering {
    let mut left_chars = left.chars().flat_map(char::to_lowercase).peekable();
    let mut right_chars = right.chars().flat_map(char::to_lowercase).peekable();
    loop {
        match (left_chars.peek().copied(), right_chars.peek().copied()) {
            (None, None) => return left.cmp(right),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let left_number = take_digits(&mut left_chars);
                let right_number = take_digits(&mut right_chars);
                let left_value = left_number.trim_start_matches('0');
                let right_value = right_number.trim_start_matches('0');
                let order = left_value
                    .len()
                    .cmp(&right_value.len())
                    .then_with(|| left_value.cmp(right_value))
                    .then_with(|| left_number.len().cmp(&right_number.len()));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(l), Some(r)) => {
                if l != r {
                    return l.cmp(&r);
                }
                left_chars.next();
                right_chars.next();
            }
        }
    }
}

fn take_digits(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
    let mut digits = String::new();
    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
        digits.push(digit);
    }
    digits
}

/// Drops characters that file systems refuse and replaces each run of white
/// space with `space`.
fn file_safe(name: &str, space: char) -> String {
    let mut out = String::with_capacity(name.len());
    let mut gap = false;
    for character in name.trim().chars() {
        let refused = matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        ) || character.is_control();
        if character.is_whitespace() || refused {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push(space);
        }
        gap = false;
        out.push(character);
    }
    out.trim_start_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_comes_first_and_the_name_follows_with_underscores() {
        assert_eq!(file_stem(1, Some("Lake at Dusk")), "FSC_001_Lake_at_Dusk");
        assert_eq!(file_stem(2, None), "FSC_002");
        assert_eq!(file_stem(23, Some("  ")), "FSC_023");
        assert_eq!(file_stem(1000, None), "FSC_1000");
    }

    #[test]
    fn refused_characters_do_not_reach_the_file_system() {
        assert_eq!(file_stem(3, Some("a/b: c")), "FSC_003_a_b_c");
        assert_eq!(folder_name("Roll 12/2024"), "Roll 12 2024");
        assert_eq!(folder_name(" .. "), UNTITLED_ROLL);
    }

    #[test]
    fn frame_names_sort_by_number() {
        let mut names = [
            "FSC_10.jpg",
            "fsc_9.jpg",
            "FSC_009.jpg",
            "Frame 2",
            "frame 1",
        ];
        names.sort_by(|left, right| compare_names(left, right));
        assert_eq!(
            names,
            [
                "frame 1",
                "Frame 2",
                "fsc_9.jpg",
                "FSC_009.jpg",
                "FSC_10.jpg"
            ]
        );
        assert_eq!(compare_names("Roll", "roll"), Ordering::Less);
        assert_eq!(compare_names("roll", "Roll"), Ordering::Greater);
        assert_eq!(compare_names("scan", "scan"), Ordering::Equal);
        assert_eq!(compare_names("scan", "scan 2"), Ordering::Less);
        assert_eq!(compare_names("scan 2", "scan"), Ordering::Greater);
        assert_eq!(compare_names("a", "B"), Ordering::Less);
        assert_eq!(compare_names("frame 12b", "frame 12a"), Ordering::Greater);
        assert_eq!(compare_names("frame 100", "frame 99"), Ordering::Greater);
        assert_eq!(compare_names("frame 0", "frame 00"), Ordering::Less);
    }
}
