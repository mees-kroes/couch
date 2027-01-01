//! When the recap, the intro and the credits of an episode are, from the open data of `IntroDB`,
//! <https://api.introdb.app/open-data>. Its licence is the `ODbL`: docs/sources.md names it.
//! The whole list comes once a day. So nobody outside learns what is watched here, and no film waits for an answer.
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
    sync::Arc,
};

use flate2::read::GzDecoder;

use crate::{
    config::Config,
    daily::DailyFile,
    diary::{Diary, OutwardKind},
    error::StoreResult,
    playback::{PartKind, VideoPart},
    store::Store,
};

const HEADER: &str = "imdb_id,is_movie,season,episode,segment,start_ms,end_ms,";
/// Shorter than this is not worth a button.
const PART_MS_MIN: u64 = 5_000;

/// The IMDb id of the film or series, its season and its episode. Both are 0 for a film.
pub type EpisodeKey = (String, u32, u32);
pub type KnownPart = (EpisodeKey, VideoPart);

/// `None` when somebody turned the list off.
pub struct Intros(Option<DailyFile>);

impl Intros {
    pub fn new(config: &Config) -> Self {
        Self(config.intros_url.as_ref().map(|url| {
            DailyFile::new(
                "intros",
                url.clone(),
                config.state_dir.join("introdb.segments.csv.gz"),
            )
        }))
    }

    pub fn refresh(&self, store: &Store) -> StoreResult<bool> {
        match &self.0 {
            Some(file) => file.refresh(store, read, Store::replace_known_parts),
            None => Ok(false),
        }
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        if let Some(file) = &self.0 {
            file.attach_diary(diary, OutwardKind::Intros);
        }
    }
}

struct Line<'text> {
    key: EpisodeKey,
    segment: &'text str,
    start_ms: u64,
    end_ms: u64,
}

/// One line of the file: `tt0903747,f,1,2,intro,314500,331000,1.000,5,2026-08-23T05:11:33Z`.
fn line_of(line: &str) -> Option<Line<'_>> {
    let mut parts = line.split(',');
    let imdb_id = parts.next().filter(|id| id.starts_with("tt"))?.to_owned();
    let is_movie = parts.next()? == "t";
    let season = parts.next()?.parse::<u32>().ok()?;
    let episode = parts.next()?.parse::<u32>().ok()?;
    let segment = parts.next()?;
    let start_ms = parts.next()?.parse::<u64>().ok()?;
    let end_ms = parts.next()?.parse::<u64>().ok()?;
    let is_right = end_ms >= start_ms.checked_add(PART_MS_MIN)? && is_movie == (episode == 0);
    is_right.then_some(Line {
        key: (imdb_id, season, episode),
        segment,
        start_ms,
        end_ms,
    })
}

/// Nothing at all when the file is damaged or has another form: half a file is no file.
fn read(path: &Path) -> StoreResult<Vec<KnownPart>> {
    let mut lines = BufReader::new(GzDecoder::new(fs::File::open(path)?)).lines();
    let has_header = matches!(lines.next(), Some(Ok(line)) if line.starts_with(HEADER));
    if !has_header {
        return Ok(Vec::new());
    }
    let mut found: BTreeMap<EpisodeKey, Vec<VideoPart>> = BTreeMap::new();
    let mut with_a_scene = HashSet::new();
    for line in lines {
        let Ok(line) = line else {
            return Ok(Vec::new());
        };
        let Some(Line {
            key,
            segment,
            start_ms,
            end_ms,
        }) = line_of(&line)
        else {
            continue;
        };
        let is_movie = key.2 == 0;
        let kind = match segment {
            "outro" => PartKind::Credits,
            // An intro of a film is a mistake: those times lie inside its credits.
            "intro" if !is_movie => PartKind::Intro,
            "recap" if !is_movie => PartKind::Recap,
            "post-credits" => {
                with_a_scene.insert(key);
                continue;
            }
            _ => continue,
        };
        found.entry(key).or_default().push(VideoPart {
            kind,
            start_ms,
            end_ms,
        });
    }
    // Something comes after these credits, so they are not the end: nobody may be taken to the next episode there.
    for key in &with_a_scene {
        if let Some(parts) = found.get_mut(key) {
            parts.retain(|part| part.kind != PartKind::Credits);
        }
    }
    Ok(found
        .into_iter()
        .flat_map(|(key, parts)| parts.into_iter().map(move |part| (key.clone(), part)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn packed(path: &Path, text: &str) {
        let mut out = flate2::write::GzEncoder::new(
            fs::File::create(path).unwrap(),
            flate2::Compression::fast(),
        );
        out.write_all(text.as_bytes()).unwrap();
        out.finish().unwrap();
    }

    #[test]
    fn reads_the_parts_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.gz");
        let header = format!("{HEADER}confidence,submission_count,updated_at\n");
        let lines = [
            "tt1,f,1,2,intro,314500,331000,1.000,5,2026-08-23T05:11:33Z",
            "tt1,f,1,2,outro,2843000,2901000,1.000,1,2026-04-14T12:21:31Z",
            "tt1,f,1,2,recap,0,83979,1.000,1,2026-07-01T18:22:21Z",
            // Too short, back to front, no number, no episode, another kind.
            "tt1,f,1,3,intro,1000,5999,1.000,1,x",
            "tt1,f,1,3,intro,9000,1000,1.000,1,x",
            "tt1,f,1,3,intro,abc,20000,1.000,1,x",
            "tt1,f,1,0,intro,1000,20000,1.000,1,x",
            "tt1,f,1,3,preview,1000,20000,1.000,1,x",
            "broken",
            // Something comes after the credits of this one.
            "tt1,f,1,4,intro,1000,20000,1.000,1,x",
            "tt1,f,1,4,outro,1200000,1260000,1.000,1,x",
            "tt1,f,1,4,post-credits,1260000,1290000,1.000,1,x",
            "tt2,t,0,0,intro,5000,60000,1.000,1,x",
            "tt2,t,0,0,outro,5787000,6050000,1.000,1,x",
        ];
        packed(&path, &format!("{header}{}\n", lines.join("\n")));
        let part = |imdb_id: &str, season, episode, kind, start_ms, end_ms| {
            (
                (imdb_id.to_owned(), season, episode),
                VideoPart {
                    kind,
                    start_ms,
                    end_ms,
                },
            )
        };
        assert_eq!(
            read(&path).unwrap(),
            [
                part("tt1", 1, 2, PartKind::Intro, 314_500, 331_000),
                part("tt1", 1, 2, PartKind::Credits, 2_843_000, 2_901_000),
                part("tt1", 1, 2, PartKind::Recap, 0, 83_979),
                part("tt1", 1, 4, PartKind::Intro, 1_000, 20_000),
                part("tt2", 0, 0, PartKind::Credits, 5_787_000, 6_050_000),
            ]
        );

        let whole = fs::read(&path).unwrap();
        fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, "<html>not gzip</html>").unwrap();
        assert!(read(&path).unwrap().is_empty());
        packed(
            &path,
            "imdb_id,season\ntt1,f,1,2,intro,314500,331000,1,1,x\n",
        );
        assert!(read(&path).unwrap().is_empty(), "another form of file");
    }
}
