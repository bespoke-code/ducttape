//! File and folder names of an exported roll.
//!
//! Every exported photo gets the rank of its roll item: `FSC_001`. A name the
//! user gave follows the rank, with spaces turned into underscores:
//! `FSC_001_Lake_at_Dusk`. The rank does not depend on names, so an unnamed
//! second item stays `FSC_002` when the first and third items have names.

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
}
