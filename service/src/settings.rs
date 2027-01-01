//! What a profile chose for itself, and what it chose while watching a particular title.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    error::StoreResult,
    keep::Keep,
    title::{TitleId, is_language},
    tmdb::{ENGLISH, Language},
};

/// Seconds between the end of an episode and the start of the next one. The app counts them.
pub const COUNTDOWN_SECONDS: u32 = 10;
const ASK_AFTER_AT_FIRST: u8 = 3;
const ASK_AFTER_MAX: u8 = 10;
const LANGUAGES_MAX: usize = 10;
const FACE_NAME_MAX: usize = 24;
pub const ORIGINAL: &str = "original";
const OFF: &str = "off";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleSize {
    Small,
    #[default]
    Medium,
    Large,
}

/// The picture a profile chose for itself: an animal and a colour, checked by pattern only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Face {
    pub animal: String,
    pub colour: String,
}

impl Face {
    pub fn is_valid(&self) -> bool {
        is_face_name(&self.animal) && is_face_name(&self.colour)
    }
}

fn is_face_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    let last = rest.last().unwrap_or(first);
    bytes.len() <= FACE_NAME_MAX
        && first.is_ascii_lowercase()
        && (last.is_ascii_lowercase() || last.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && !name.contains("--")
}

/// The app always sends all of it, except `face` which is absent when nobody chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Of the app, and of titles, texts and artwork.
    pub language: String,
    pub trailers: bool,
    /// So many episodes start by themselves before the app asks "still watching?". 0 never asks.
    pub ask_after: u8,
    /// Ordered languages, each a code or `original`.
    pub audio: Vec<String>,
    /// Ordered languages, each a code.
    pub subtitles: Vec<String>,
    /// Whether subtitles are shown at all.
    pub subtitles_on: bool,
    pub subtitle_size: SubtitleSize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<Face>,
}

/// The first stored form, before lists and sizes were added.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldSettings {
    language: String,
    trailers: bool,
    ask_after: u8,
    audio: String,
    subtitles: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredSettings {
    Current(Settings),
    Old(OldSettings),
}

impl From<StoredSettings> for Settings {
    fn from(stored: StoredSettings) -> Self {
        match stored {
            StoredSettings::Current(settings) => settings,
            StoredSettings::Old(old) => {
                let subtitles_on = old.subtitles != OFF;
                let subtitles = if subtitles_on {
                    vec![old.subtitles]
                } else {
                    default_subtitles(&old.language)
                };
                Self {
                    language: old.language,
                    trailers: old.trailers,
                    ask_after: old.ask_after,
                    audio: vec![old.audio],
                    subtitles,
                    subtitles_on,
                    subtitle_size: SubtitleSize::Medium,
                    face: None,
                }
            }
        }
    }
}

fn default_subtitles(language: &str) -> Vec<String> {
    if language == ENGLISH {
        vec![ENGLISH.to_owned()]
    } else {
        vec![language.to_owned(), ENGLISH.to_owned()]
    }
}

fn is_known_language(code: &str, languages: &[Language]) -> bool {
    is_language(code) && languages.iter().any(|language| language.code == code)
}

fn has_no_duplicates(list: &[String]) -> bool {
    let mut seen = HashSet::with_capacity(list.len());
    list.iter().all(|item| seen.insert(item.as_str()))
}

impl Settings {
    pub fn at_first(language: &str) -> Self {
        Self {
            language: language.to_owned(),
            trailers: true,
            ask_after: ASK_AFTER_AT_FIRST,
            audio: vec![ORIGINAL.to_owned()],
            subtitles: default_subtitles(language),
            subtitles_on: true,
            subtitle_size: SubtitleSize::Medium,
            face: None,
        }
    }

    pub fn of(keep: &Keep, profile_id: &str, language: &str) -> StoreResult<Self> {
        Ok(keep
            .settings::<StoredSettings>(profile_id)?
            .map_or_else(|| Self::at_first(language), Self::from))
    }

    /// `languages` is TMDB's list.
    pub fn is_valid(&self, languages: &[Language]) -> bool {
        let is_known = |code: &str| is_known_language(code, languages);
        self.ask_after <= ASK_AFTER_MAX
            && is_known(&self.language)
            && (1..=LANGUAGES_MAX).contains(&self.audio.len())
            && has_no_duplicates(&self.audio)
            && self
                .audio
                .iter()
                .all(|code| code == ORIGINAL || is_known(code))
            && self.subtitles.len() <= LANGUAGES_MAX
            && has_no_duplicates(&self.subtitles)
            && self.subtitles.iter().all(|code| is_known(code))
            && self.face.as_ref().is_none_or(Face::is_valid)
    }

    /// Preferred audio languages, with a per-title choice ahead of the profile's own.
    pub fn effective_audio(&self, choice: Option<&TitleChoice>) -> Vec<String> {
        let mut ordered = Vec::with_capacity(self.audio.len() + 1);
        if let Some(audio) = choice.and_then(|choice| choice.audio.as_ref()) {
            ordered.push(audio.clone());
        }
        for code in &self.audio {
            if !ordered.contains(code) {
                ordered.push(code.clone());
            }
        }
        ordered
    }

    /// Whether subtitles are on and in what language order, with a per-title choice first.
    pub fn effective_subtitles(&self, choice: Option<&TitleChoice>) -> (bool, Vec<String>) {
        let enabled = choice
            .and_then(|choice| choice.subtitles_on)
            .unwrap_or(self.subtitles_on);
        let mut ordered = Vec::with_capacity(self.subtitles.len() + 1);
        if let Some(subtitle) = choice.and_then(|choice| choice.subtitle.as_ref()) {
            ordered.push(subtitle.clone());
        }
        for code in &self.subtitles {
            if !ordered.contains(code) {
                ordered.push(code.clone());
            }
        }
        (enabled, ordered)
    }
}

/// What a profile chose while watching one movie or series.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleChoice {
    /// A language code or `original`. Absent follows the profile's own settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    /// Absent follows the profile's own settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles_on: Option<bool>,
    /// A language code. Absent follows the profile's own settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
}

impl TitleChoice {
    pub fn is_empty(&self) -> bool {
        self.audio.is_none() && self.subtitles_on.is_none() && self.subtitle.is_none()
    }

    pub fn is_valid(&self, languages: &[Language]) -> bool {
        self.audio
            .as_deref()
            .is_none_or(|code| code == ORIGINAL || is_known_language(code, languages))
            && self
                .subtitle
                .as_deref()
                .is_none_or(|code| is_known_language(code, languages))
    }

    pub fn of(keep: &Keep, profile_id: &str, title_id: &TitleId) -> StoreResult<Self> {
        Ok(keep
            .title_choice(profile_id, title_id.as_str())?
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn languages() -> Vec<Language> {
        ["nl", "en", "fr"]
            .map(|code| Language {
                code: code.into(),
                english_name: String::new(),
                name: String::new(),
            })
            .into()
    }

    #[test]
    fn only_known_values_are_kept() {
        let languages = languages();
        let good = Settings::at_first("nl");
        assert_eq!(good.audio, ["original"]);
        assert_eq!(good.subtitles, ["nl", "en"]);
        assert!(good.subtitles_on);
        assert_eq!(good.subtitle_size, SubtitleSize::Medium);
        assert!(good.face.is_none());
        assert!(good.is_valid(&languages));
        assert_eq!(Settings::at_first("en").subtitles, ["en"]);

        for bad in [
            Settings {
                language: "xx".into(),
                ..good.clone()
            },
            Settings {
                language: "../en".into(),
                ..good.clone()
            },
            Settings {
                ask_after: 11,
                ..good.clone()
            },
            Settings {
                audio: Vec::new(),
                ..good.clone()
            },
            Settings {
                audio: vec!["off".into()],
                ..good.clone()
            },
            Settings {
                audio: vec!["nl".into(), "nl".into()],
                ..good.clone()
            },
            Settings {
                subtitles: vec!["original".into()],
                ..good.clone()
            },
            Settings {
                subtitles: vec!["off".into()],
                ..good.clone()
            },
            Settings {
                subtitles: vec!["en".into(), "en".into()],
                ..good.clone()
            },
            Settings {
                face: Some(Face {
                    animal: "Fox".into(),
                    colour: "amber".into(),
                }),
                ..good.clone()
            },
            Settings {
                face: Some(Face {
                    animal: "red--panda".into(),
                    colour: "amber".into(),
                }),
                ..good.clone()
            },
            Settings {
                face: Some(Face {
                    animal: "-fox".into(),
                    colour: "amber".into(),
                }),
                ..good.clone()
            },
            Settings {
                face: Some(Face {
                    animal: "fox".into(),
                    colour: String::new(),
                }),
                ..good.clone()
            },
            Settings {
                face: Some(Face {
                    animal: "a".repeat(25),
                    colour: "blue".into(),
                }),
                ..good.clone()
            },
        ] {
            assert!(!bad.is_valid(&languages), "{bad:?}");
        }
        assert!(
            Settings {
                ask_after: 0,
                audio: vec!["nl".into(), "original".into()],
                subtitles: Vec::new(),
                subtitles_on: false,
                subtitle_size: SubtitleSize::Large,
                face: Some(Face {
                    animal: "red-panda".into(),
                    colour: "warm-2".into(),
                }),
                ..good
            }
            .is_valid(&languages)
        );
    }

    #[test]
    fn old_stored_settings_are_read_into_the_new_form() {
        let dir = tempfile::tempdir().unwrap();
        let keep = Keep::open(&dir.path().join("keep.db")).unwrap();
        keep.save_settings(
            "home",
            &json!({
                "language": "nl",
                "trailers": false,
                "ask_after": 2,
                "audio": "nl",
                "subtitles": "off"
            }),
        )
        .unwrap();
        let off = Settings::of(&keep, "home", "en").unwrap();
        assert_eq!(
            off,
            Settings {
                language: "nl".into(),
                trailers: false,
                ask_after: 2,
                audio: vec!["nl".into()],
                subtitles: vec!["nl".into(), "en".into()],
                subtitles_on: false,
                subtitle_size: SubtitleSize::Medium,
                face: None,
            }
        );

        keep.save_settings(
            "home-kids",
            &json!({
                "language": "nl",
                "trailers": true,
                "ask_after": 3,
                "audio": "original",
                "subtitles": "en"
            }),
        )
        .unwrap();
        let shown = Settings::of(&keep, "home-kids", "en").unwrap();
        assert_eq!(shown.audio, ["original"]);
        assert_eq!(shown.subtitles, ["en"]);
        assert!(shown.subtitles_on);
        assert!(shown.face.is_none());
    }

    #[test]
    fn title_choice_overrides_profile_settings() {
        let languages = languages();
        let settings = Settings::at_first("nl");
        let choice = TitleChoice {
            audio: Some("fr".into()),
            subtitles_on: Some(false),
            subtitle: Some("en".into()),
        };
        assert!(choice.is_valid(&languages));
        assert_eq!(settings.effective_audio(Some(&choice)), ["fr", "original"]);
        assert_eq!(
            settings.effective_subtitles(Some(&choice)),
            (false, vec!["en".into(), "nl".into()])
        );
        let bad = TitleChoice {
            subtitle: Some("original".into()),
            ..TitleChoice::default()
        };
        assert!(!bad.is_valid(&languages));
    }
}
