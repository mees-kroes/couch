//! IMDb's public ratings file, <https://developer.imdb.com/non-commercial-datasets/>.
use std::{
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
    store::Store,
    title::{Rated, Rating, VOTES_MIN},
};

pub struct Ratings(DailyFile);

impl Ratings {
    pub fn new(config: &Config) -> Self {
        Self(DailyFile::new(
            "ratings",
            config.ratings_url.clone(),
            config.state_dir.join("title.ratings.tsv.gz"),
        ))
    }

    /// True when there are new ratings.
    pub fn refresh(&self, store: &Store) -> StoreResult<bool> {
        self.0.refresh(store, read, Store::replace_ratings)
    }

    pub fn age_hours(&self) -> Option<u64> {
        self.0.age_hours()
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.0.attach_diary(diary, OutwardKind::Ratings);
    }
}

/// Lines of `tt0111161<tab>9.3<tab>2900000`. A line that is anything else is skipped, and so is a title with
/// few votes. Nothing at all when the file is damaged: half a file is no file.
fn read(path: &Path) -> StoreResult<Vec<Rated>> {
    let mut found = Vec::new();
    for line in BufReader::new(GzDecoder::new(fs::File::open(path)?)).lines() {
        let Ok(line) = line else {
            return Ok(Vec::new());
        };
        let mut parts = line.split('\t');
        let (Some(imdb_id), Some(score), Some(votes)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Some(tenths), Ok(votes)) = (tenths(score), votes.parse::<u32>()) else {
            continue;
        };
        if imdb_id.starts_with("tt") && votes >= VOTES_MIN {
            found.push((imdb_id.to_owned(), Rating { tenths, votes }));
        }
    }
    Ok(found)
}

/// `8.4` to 84.
fn tenths(score: &str) -> Option<u32> {
    let (whole, part) = score.split_once('.').unwrap_or((score, "0"));
    if part.len() != 1 {
        return None;
    }
    let tenths = whole.parse::<u32>().ok()?.checked_mul(10)? + part.parse::<u32>().ok()?;
    (10..=100).contains(&tenths).then_some(tenths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_scores_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.gz");
        let mut out = flate2::write::GzEncoder::new(
            fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        out.write_all(b"tconst\taverageRating\tnumVotes\ntt1\t8.4\t5000\ntt2\t9.9\t12\ntt3\t11.0\t5000\nbroken\ntt4\t10\t1000\n")
            .unwrap();
        out.finish().unwrap();
        assert_eq!(
            read(&path).unwrap(),
            [
                (
                    "tt1".to_owned(),
                    Rating {
                        tenths: 84,
                        votes: 5000
                    }
                ),
                (
                    "tt4".to_owned(),
                    Rating {
                        tenths: 100,
                        votes: 1000
                    }
                )
            ]
        );
        let whole = fs::read(&path).unwrap();
        fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, "<html>not gzip</html>").unwrap();
        assert!(read(&path).unwrap().is_empty());
    }
}
