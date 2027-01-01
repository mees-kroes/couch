//! How alike two releases of the same film are, judged by their names alone.
//!
//! A subtitle was timed against one release. It fits another one best when that was made by the same people, from the
//! same kind of disc or broadcast, with the same cut. The names are only compared here: they are never kept or shown.

use std::collections::BTreeSet;

/// What `closeness` gives when the words were made for a file with this very name.
pub const SAME_NAME: i8 = 9;

/// A shorter name says too little to call two of them the same.
const NAME_CHARS_MIN: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MadeFrom {
    Disc,
    Web,
    Broadcast,
    Dvd,
}

/// What a release name tells about how the film in it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Release {
    whole: String,
    maker: Option<String>,
    made_from: Option<MadeFrom>,
    cuts: BTreeSet<&'static str>,
}

impl Release {
    pub fn of(name: &str) -> Self {
        let name = without_ending(name.trim());
        let words: Vec<String> = name
            .split(|letter: char| !letter.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect();
        Self {
            whole: words.concat(),
            maker: maker_of(name),
            made_from: made_from(&words),
            cuts: cuts_of(&words),
        }
    }

    /// Of a file and the folder it lies in: what the first does not tell, the next may.
    pub fn of_file<'name>(names: impl IntoIterator<Item = &'name str>) -> Self {
        let mut told = Self::default();
        for name in names {
            let next = Self::of(name);
            if told.whole.is_empty() {
                told.whole = next.whole;
            }
            told.maker = told.maker.or(next.maker);
            told.made_from = told.made_from.or(next.made_from);
            told.cuts.extend(next.cuts);
        }
        told
    }

    /// How well words that were made for `other` will run with this file: more is better, 0 is anybody's guess.
    pub fn closeness(&self, other: &Self) -> i8 {
        if self.whole.len() >= NAME_CHARS_MIN && self.whole == other.whole {
            return SAME_NAME;
        }
        let mut score = 0;
        if self.maker.is_some() && self.maker == other.maker {
            score += 4;
        }
        if let (Some(mine), Some(theirs)) = (self.made_from, other.made_from) {
            score += if mine == theirs { 2 } else { -2 };
        }
        if other.whole.len() >= NAME_CHARS_MIN && self.cuts != other.cuts {
            score -= 3;
        }
        score
    }
}

fn without_ending(name: &str) -> &str {
    const ENDINGS: [&str; 10] = [
        "mkv", "mp4", "avi", "m2ts", "ts", "webm", "srt", "ass", "sub", "vtt",
    ];
    match name.rsplit_once('.') {
        Some((rest, ending))
            if ENDINGS
                .iter()
                .any(|known| ending.eq_ignore_ascii_case(known)) =>
        {
            rest
        }
        _ => name,
    }
}

/// `...x264-GROUP`, `...x264-GROUP[site]`: the word behind the last dash, when nothing but a mark in brackets follows.
fn maker_of(name: &str) -> Option<String> {
    let (_, tail) = name.rsplit_once('-')?;
    let maker = tail.split(['[', '(', '{']).next()?.trim();
    let is_one_word = (2..=24).contains(&maker.len())
        && maker.chars().all(char::is_alphanumeric)
        && !maker.chars().all(|letter| letter.is_ascii_digit());
    let lower = maker.to_lowercase();
    (is_one_word && !matches!(lower.as_str(), "dl" | "rip" | "ray" | "sub" | "subs" | "hd"))
        .then_some(lower)
}

fn made_from(words: &[String]) -> Option<MadeFrom> {
    let has = |wanted: &[&str]| words.iter().any(|word| wanted.contains(&word.as_str()));
    let follows = |first: &str, second: &str| {
        words
            .windows(2)
            .any(|pair| matches!(pair, [left, right] if left == first && right == second))
    };
    if has(&["web", "webrip", "webdl", "hdrip"]) {
        return Some(MadeFrom::Web);
    }
    if has(&["hdtv", "pdtv", "sdtv", "dsr", "tvrip", "satrip"]) {
        return Some(MadeFrom::Broadcast);
    }
    if has(&["bluray", "bdrip", "brrip", "bdremux", "bdmux"]) || follows("blu", "ray") {
        return Some(MadeFrom::Disc);
    }
    has(&["dvdrip", "dvd", "dvdr", "dvd5", "dvd9"]).then_some(MadeFrom::Dvd)
}

/// Another cut is another film to a subtitle. The one from the cinema is what everybody means who says nothing.
fn cuts_of(words: &[String]) -> BTreeSet<&'static str> {
    const CUTS: [(&str, &str); 9] = [
        ("extended", "extended"),
        ("unrated", "unrated"),
        ("uncut", "unrated"),
        ("uncensored", "unrated"),
        ("redux", "redux"),
        ("directors", "director"),
        ("director", "director"),
        ("ultimate", "ultimate"),
        ("dc", "director"),
    ];
    let mut cuts: BTreeSet<&'static str> = CUTS
        .iter()
        .filter(|(word, _)| words.iter().any(|held| held == word))
        .map(|(_, cut)| *cut)
        .collect();
    if words
        .windows(2)
        .any(|pair| matches!(pair, [left, right] if left == "final" && right == "cut"))
    {
        cuts.insert("final");
    }
    cuts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(file: &str, words: &str) -> i8 {
        Release::of(file).closeness(&Release::of(words))
    }

    #[test]
    fn the_same_name_is_the_same_file_whatever_stands_between_the_words() {
        assert_eq!(
            close(
                "The.Lamp.Keeper.S01E02.1080p.WEB.H264-OAK.mkv",
                "The Lamp Keeper S01E02 1080p WEB H264-OAK.srt"
            ),
            SAME_NAME
        );
        // A bare name is no proof of anything.
        assert_eq!(close("Lamp.mkv", "Lamp.srt"), 0);
    }

    #[test]
    fn the_same_makers_and_the_same_kind_of_disc_come_closer() {
        let file = "The.Lamp.Keeper.2019.1080p.BluRay.x264-OAK[site].mkv";
        let same_makers = close(file, "The.Lamp.Keeper.2019.720p.BluRay.x264-OAK");
        let same_kind = close(file, "The.Lamp.Keeper.2019.1080p.Blu-Ray.x265-ELM");
        let nothing_said = close(file, "Dutch");
        let other_kind = close(file, "The.Lamp.Keeper.2019.1080p.AMZN.WEB-DL.DDP5.1-ELM");
        assert_eq!(
            (same_makers, same_kind, nothing_said, other_kind),
            (6, 2, 0, -2)
        );
    }

    #[test]
    fn another_cut_is_another_film() {
        let file = "The.Lamp.Keeper.2019.Extended.1080p.BluRay.x264-OAK";
        assert_eq!(
            close(file, "The.Lamp.Keeper.2019.1080p.BluRay.x264-OAK"),
            3,
            "the same makers, but not the same length"
        );
        assert_eq!(
            close(file, "The.Lamp.Keeper.2019.EXTENDED.BluRay.x265-ELM"),
            2
        );
        assert!(
            close(
                "The.Lamp.Keeper.2019.Directors.Cut.BluRay.x264-OAK",
                "The.Lamp.Keeper.2019.DC.BluRay.x264-OAK"
            ) >= 6
        );
        assert!(
            close(
                "The.Lamp.Keeper.2019.Final.Cut.BluRay-OAK",
                "The.Lamp.Keeper.2019.BluRay-ELM"
            ) < 0
        );
    }

    #[test]
    fn a_web_dl_has_no_makers_called_dl() {
        assert_eq!(Release::of("The.Lamp.Keeper.2019.WEB-DL").maker, None);
        assert_eq!(Release::of("The Lamp Keeper 2019 Blu-Ray").maker, None);
        assert_eq!(Release::of("The.Lamp-Keeper.2019.1080p").maker, None);
        assert_eq!(
            Release::of("The.Lamp.Keeper.2019.WEB-DL.x264-Oak")
                .maker
                .as_deref(),
            Some("oak")
        );
    }

    #[test]
    fn the_folder_tells_what_the_file_does_not() {
        let file = Release::of_file([
            "the lamp keeper.mkv",
            "The.Lamp.Keeper.2019.Extended.1080p.BluRay.x264-OAK",
        ]);
        let words = Release::of("The.Lamp.Keeper.2019.Extended.720p.BluRay.x264-OAK");
        assert_eq!(file.closeness(&words), 6);
    }

    #[test]
    fn odd_names_never_panic() {
        for name in [
            "",
            "-",
            ".",
            "....mkv",
            "é-é",
            "[-]",
            "a-[",
            "-(((",
            "\u{202e}-x",
        ] {
            assert!(Release::of(name).closeness(&Release::of("The.Lamp.Keeper.BluRay-OAK")) <= 0);
        }
    }
}
