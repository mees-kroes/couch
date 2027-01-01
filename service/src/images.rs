//! Artwork in a few fixed sizes, kept on disk. Only pictures that this service chose itself are fetched.
use std::{
    collections::HashSet,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use image::{
    DynamicImage, ImageFormat, ImageReader, Limits, RgbImage, codecs::jpeg::JpegEncoder, imageops,
};

use crate::{
    aio::{Aio, LogoAnswer},
    config::Config,
    diary::{Diary, OutwardKind},
    error::{PageError, PageResult, SourceError, StoreError, StoreResult},
    fade::{DESKTOP, Fade, PHONE, PICK, TV},
    fetch::{
        Fetcher, Limits as FetchLimits, Request, TestMediaRoutes, is_safe_public_url, locked,
        url_host,
    },
    live_pictures::LivePictures,
    log::note,
    store::{Store, TMDB_DAYS_MAX},
    tmdb::{Tmdb, is_image_file, is_png},
    tv_guides::OfficialLogo,
};

const QUALITY: u8 = 82;
const SIDE_MAX: u32 = 4500;
const DECODED_BYTES_MAX: u64 = 64 * 1024 * 1024;
const CHANNEL_SIDE_MAX: u32 = 2048;
const CHANNEL_DECODED_BYTES_MAX: u64 = 16 * 1024 * 1024;
const LOGO_BYTES_MAX: u64 = 4 * 1024 * 1024;
const OFFICIAL_LOGO_TIMEOUT: Duration = Duration::from_secs(10);
/// Resizing is all processor and memory, so two at a time fits well inside 512 MB.
const PAINTED_AT_ONCE: usize = 2;
const WAITING_MAX: usize = 16;
const PATIENCE: Duration = Duration::from_secs(25);
/// An upright poster in a wide frame shows its upper part, where the faces are.
const TALL_FOCUS: f64 = 0.28;

/// One of the sizes a client can ask for.
#[derive(Debug, Clone, Copy)]
pub struct Size {
    pub name: &'static str,
    /// TMDB's name for the size to start from.
    from: &'static str,
    width: u32,
    height: u32,
    fade: Option<Fade>,
}

const fn size(
    name: &'static str,
    from: &'static str,
    width: u32,
    height: u32,
    fade: Option<Fade>,
) -> Size {
    Size {
        name,
        from,
        width,
        height,
        fade,
    }
}

const LOGO: &str = "logo";
pub const CHANNEL: &str = "channel";
pub const LIVE: &str = "live";

pub const SIZES: [Size; 12] = [
    size("card", "w780", 480, 270, None),
    size("card-large", "w780", 780, 439, None),
    size("poster", "w342", 240, 360, None),
    size("poster-large", "w780", 480, 720, None),
    size("still", "w500", 400, 225, None),
    // Fits inside instead of filling it.
    size(LOGO, "w500", 500, 250, None),
    // Live TV channel logo: fits inside, PNG, fetched only from its own source.
    size(CHANNEL, "", 240, 160, None),
    size("wide", "w1280", 1280, 720, None),
    size("hero-tv", "original", 1536, 864, Some(TV)),
    size("hero-pick", "original", 1920, 1080, Some(PICK)),
    size("hero-desktop", "original", 1920, 1080, Some(DESKTOP)),
    size("hero-phone", "w1280", 1080, 608, Some(PHONE)),
];

impl Size {
    fn named(name: &str) -> Option<Self> {
        SIZES.into_iter().find(|size| size.name == name)
    }

    fn is_fitted(self) -> bool {
        matches!(self.name, LOGO | CHANNEL)
    }

    pub fn content_type(&self) -> &'static str {
        if self.is_fitted() {
            "image/png"
        } else {
            "image/jpeg"
        }
    }
}

/// Ready to send.
pub struct Picture {
    pub size: Size,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct Work {
    /// What is being made now, so nothing is made twice at the same time.
    making: HashSet<String>,
    painting: usize,
}

pub struct Images {
    dir: PathBuf,
    bytes_max: u64,
    bytes: Mutex<u64>,
    work: Mutex<Work>,
    changed: Condvar,
    logo_hosts: Vec<String>,
    /// Public-IP-only fetcher with no redirects for external Live TV channel logos.
    logo_fetcher: Fetcher,
    /// In-memory cache and singleflight fetcher for live TV screenshots (`/img/{key}/live/...`).
    pub live_pictures: LivePictures,
}

/// Gives the place free again, also when the work failed.
struct Turn<'images> {
    images: &'images Images,
    /// None for a turn to paint.
    name: Option<String>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut work = locked(&self.images.work);
        match &self.name {
            Some(name) => {
                work.making.remove(name);
            }
            None => work.painting -= 1,
        }
        drop(work);
        self.images.changed.notify_all();
    }
}

impl Images {
    pub fn new(config: &Config) -> StoreResult<Self> {
        let dir = config.state_dir.join("images");
        for size in SIZES {
            fs::create_dir_all(dir.join(size.name))?;
        }
        let images = Self {
            dir,
            bytes_max: config.image_cache_bytes,
            bytes: Mutex::new(0),
            work: Mutex::new(Work::default()),
            changed: Condvar::new(),
            logo_hosts: config.logo_hosts.clone(),
            logo_fetcher: Fetcher::new_public(FetchLimits {
                at_once: 4,
                spacing: Duration::from_millis(20),
                timeout: Duration::from_secs(10),
                tries: 1,
                retry_wait: Duration::from_secs(1),
            }),
            live_pictures: LivePictures::new(),
        };
        images.tidy(SystemTime::now())?;
        Ok(images)
    }

    #[doc(hidden)]
    pub fn set_test_live_picture_routes(&self, routes: TestMediaRoutes) {
        self.live_pictures.set_test_routes(routes);
    }

    pub fn attach_diary(&self, diary: Arc<Diary>) {
        self.logo_fetcher.attach_diary(diary, OutwardKind::Logos);
    }

    /// Whether an external channel logo redirect is allowed: public URL, no credentials,
    /// and host explicitly listed in `COUCH_LOGO_HOSTS`.
    pub fn is_allowed_logo_url(&self, url: &str) -> bool {
        is_safe_public_url(url, &[])
            && url_host(url).is_some_and(|host| self.logo_hosts.contains(&host))
    }

    /// `size` and `file` come from a client. Unknown ones never lead to a request or a file.
    pub fn get(&self, store: &Store, tmdb: &Tmdb, size: &str, file: &str) -> PageResult<Picture> {
        let size = Size::named(size).ok_or(PageError::UnknownImage)?;
        if size.name == CHANNEL {
            return Err(PageError::UnknownImage);
        }
        let is_fit = is_image_file(file) && (size.name != LOGO || is_png(file));
        if !is_fit || !store.is_chosen_image(file)? {
            return Err(PageError::UnknownImage);
        }
        let path = self.dir.join(size.name).join(file);
        if let Ok(bytes) = fs::read(&path) {
            return Ok(Picture { size, bytes });
        }
        let _turn = self.turn(Some(format!("{}/{file}", size.name)))?;
        // Someone else may have made it while this one waited.
        if let Ok(bytes) = fs::read(&path) {
            return Ok(Picture { size, bytes });
        }
        let source = tmdb.image(size.from, file).map_err(|error| match error {
            SourceError::NotFound => PageError::UnknownImage,
            _ => PageError::NotReady,
        })?;
        let made = {
            let _turn = self.turn(None)?;
            made(&source, size).ok_or(PageError::UnknownImage)?
        };
        if let Err(error) = self.keep(&path, &made) {
            // The picture is there all the same. Only the next one to ask waits again.
            note(&format!("images: cannot keep a picture: {error}"));
        }
        Ok(Picture { size, bytes: made })
    }

    /// Fetches a chosen Live TV channel logo for `household`. External redirects are checked
    /// against `COUCH_LOGO_HOSTS` and fetched only over public IPs (never internal addresses).
    pub fn get_live_logo(
        &self,
        store: &Store,
        aio: &Aio,
        household: &str,
        file: &str,
    ) -> PageResult<Picture> {
        if !is_image_file(file) || !is_png(file) {
            return Err(PageError::UnknownImage);
        }
        let Some((item_id, tag)) = store.live_logo(household, file)? else {
            return Err(PageError::UnknownImage);
        };
        self.channel_logo(file, || {
            let answer = aio
                .live_logo(&Aio::owner(household), &item_id, &tag)
                .map_err(logo_error)?;
            let location = match answer {
                LogoAnswer::Bytes(bytes) => return Ok(bytes),
                LogoAnswer::Redirect(location) => location,
            };
            if !self.is_allowed_logo_url(&location) {
                return Err(PageError::UnknownImage);
            }
            let request = Request::Get {
                url: &location,
                header: ("accept", "image/png,image/jpeg;q=0.9"),
                user_agent: None,
            };
            let reply = self
                .logo_fetcher
                .send_no_pause(&request, LOGO_BYTES_MAX)
                .map_err(logo_error)?;
            Ok(reply.body)
        })
    }

    /// The logo of a channel out of the official list of its country, for whoever asks.
    pub fn get_official_logo(&self, file: &str, logo: &OfficialLogo) -> PageResult<Picture> {
        self.channel_logo(file, || {
            self.live_pictures
                .fetch_logo(logo, LOGO_BYTES_MAX, OFFICIAL_LOGO_TIMEOUT)
                .map_err(logo_error)
        })
    }

    /// `file` must be one this service chose. `fetch` is only called when the logo is not kept yet.
    fn channel_logo(
        &self,
        file: &str,
        fetch: impl FnOnce() -> PageResult<Vec<u8>>,
    ) -> PageResult<Picture> {
        let size = Size::named(CHANNEL).ok_or(PageError::UnknownImage)?;
        let path = self.dir.join(CHANNEL).join(file);
        if let Ok(bytes) = fs::read(&path) {
            return Ok(Picture { size, bytes });
        }
        let _turn = self.turn(Some(format!("{CHANNEL}/{file}")))?;
        if let Ok(bytes) = fs::read(&path) {
            return Ok(Picture { size, bytes });
        }
        let source = fetch()?;
        let made = {
            let _turn = self.turn(None)?;
            made(&source, size).ok_or(PageError::UnknownImage)?
        };
        if let Err(error) = self.keep(&path, &made) {
            note(&format!("images: cannot keep a picture: {error}"));
        }
        Ok(Picture { size, bytes: made })
    }

    fn turn(&self, name: Option<String>) -> PageResult<Turn<'_>> {
        let deadline = Instant::now() + PATIENCE;
        let mut work = locked(&self.work);
        loop {
            let is_free = match &name {
                Some(name) => !work.making.contains(name) && work.making.len() < WAITING_MAX,
                None => work.painting < PAINTED_AT_ONCE,
            };
            if is_free {
                match &name {
                    Some(name) => {
                        work.making.insert(name.clone());
                    }
                    None => work.painting += 1,
                }
                return Ok(Turn { images: self, name });
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(PageError::NotReady);
            }
            work = self
                .changed
                .wait_timeout(work, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn keep(&self, path: &Path, bytes: &[u8]) -> StoreResult<()> {
        let part = path.with_extension("part");
        fs::write(&part, bytes)?;
        fs::rename(&part, path)?;
        let is_full = {
            let mut held = locked(&self.bytes);
            *held += bytes.len() as u64;
            *held > self.bytes_max
        };
        if is_full {
            self.tidy(SystemTime::now())?;
        }
        Ok(())
    }

    /// Deletes what is older than TMDB's data may get, and then the oldest until it is well below the limit.
    pub fn tidy(&self, now: SystemTime) -> StoreResult<()> {
        let days_max = u64::try_from(TMDB_DAYS_MAX).unwrap_or(0);
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        for size in SIZES {
            for entry in fs::read_dir(self.dir.join(size.name))? {
                let entry = entry?;
                let about = entry.metadata()?;
                files.push((about.modified()?, about.len(), entry.path()));
            }
        }
        files.sort();
        let mut total: u64 = files.iter().map(|(_, length, _)| length).sum();
        let is_full = total > self.bytes_max;
        for (made_at, length, path) in files {
            let is_old = now
                .duration_since(made_at)
                .is_ok_and(|age| age.as_secs() > days_max * 86_400);
            let is_too_much = is_full && total > self.bytes_max / 10 * 9;
            if !is_old && !is_too_much {
                continue;
            }
            match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(StoreError::Io(error));
                }
                _ => total -= length,
            }
        }
        *locked(&self.bytes) = total;
        Ok(())
    }
}

fn logo_error(error: SourceError) -> PageError {
    match error {
        SourceError::NotFound => PageError::UnknownImage,
        _ => PageError::NotReady,
    }
}

/// None for anything that is no picture, or too large to be one.
fn made(source: &[u8], size: Size) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(source))
        .with_guessed_format()
        .ok()?;
    if !matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png)) {
        return None;
    }
    let (side_max, alloc_max) = if size.name == CHANNEL {
        (CHANNEL_SIDE_MAX, CHANNEL_DECODED_BYTES_MAX)
    } else {
        (SIDE_MAX, DECODED_BYTES_MAX)
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(side_max);
    limits.max_image_height = Some(side_max);
    limits.max_alloc = Some(alloc_max);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let unpacked = u64::from(picture.width())
        .saturating_mul(u64::from(picture.height()))
        .saturating_mul(u64::from(picture.color().bytes_per_pixel()));
    if picture.width() > side_max || picture.height() > side_max || unpacked > alloc_max {
        return None;
    }
    let mut out = Vec::new();
    if size.is_fitted() {
        let is_large = picture.width() > size.width || picture.height() > size.height;
        let logo = if is_large {
            picture.resize(size.width, size.height, imageops::CatmullRom)
        } else {
            picture
        };
        logo.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .ok()?;
        return Some(out);
    }
    let mut filled = filled(picture, size.width, size.height);
    if let Some(fade) = size.fade {
        fade.paint(&mut filled);
    }
    JpegEncoder::new_with_quality(&mut out, QUALITY)
        .encode_image(&filled)
        .ok()?;
    Some(out)
}

/// Scales until the frame is full, and cuts off what sticks out.
fn filled(picture: DynamicImage, width: u32, height: u32) -> RgbImage {
    let picture = picture.into_rgb8();
    let (from_width, from_height) = picture.dimensions();
    let frame = f64::from(width) / f64::from(height);
    let is_tall = f64::from(from_width) / f64::from(from_height) < frame;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a part of the picture's own size"
    )]
    let part = |length: f64| (length.round() as u32).max(1);
    let (cut_width, cut_height) = if is_tall {
        (
            from_width,
            part(f64::from(from_width) / frame).min(from_height),
        )
    } else {
        (
            part(f64::from(from_height) * frame).min(from_width),
            from_height,
        )
    };
    let left = (from_width - cut_width) / 2;
    let is_upright = from_height > from_width;
    let focus = if is_upright && width > height {
        TALL_FOCUS
    } else {
        0.5
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a part of the picture's own size"
    )]
    let top = (f64::from(from_height - cut_height) * focus) as u32;
    let cut = imageops::crop_imm(&picture, left, top, cut_width, cut_height);
    imageops::resize(&*cut, width, height, imageops::CatmullRom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let picture = RgbImage::from_fn(width, height, |_, down| {
            if down < height / 2 {
                image::Rgb([250; 3])
            } else {
                image::Rgb([90; 3])
            }
        });
        JpegEncoder::new(&mut out).encode_image(&picture).unwrap();
        out
    }

    #[test]
    fn every_size_is_exact_whatever_comes_in() {
        for size in SIZES.into_iter().filter(|size| !size.is_fitted()) {
            for (width, height) in [(1280, 720), (500, 750), (90, 60), (1, 1)] {
                let picture =
                    image::load_from_memory(&made(&jpeg(width, height), size).unwrap()).unwrap();
                assert_eq!(
                    (picture.width(), picture.height()),
                    (size.width, size.height),
                    "{}",
                    size.name
                );
            }
        }
    }

    #[test]
    fn a_poster_in_a_wide_frame_shows_its_upper_part() {
        let picture = filled(image::load_from_memory(&jpeg(400, 600)).unwrap(), 160, 90);
        assert!(picture.get_pixel(80, 5).0[0] > 200);
    }

    #[test]
    fn what_is_no_picture_is_refused() {
        let size = Size::named("card").unwrap();
        for bad in [
            b"<svg onload=alert(1)>".as_slice(),
            b"",
            &jpeg(100, 100)[..60],
        ] {
            assert!(made(bad, size).is_none());
        }
    }

    #[test]
    fn oversized_pictures_and_logos_are_refused() {
        let png_rgba = |width: u32, height: u32| {
            let mut out = Vec::new();
            let picture = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 255]));
            picture
                .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .unwrap();
            out
        };
        let hero = Size::named("hero-desktop").unwrap();
        let channel = Size::named(CHANNEL).unwrap();
        // > 4500px side is refused.
        assert!(made(&png_rgba(4501, 4), hero).is_none());
        // <= 4500px side, > 64 MB unpacked RGBA (4100 * 4100 * 4 = 67.24 MB) is refused.
        assert!(made(&png_rgba(4100, 4100), hero).is_none());
        // Channel logos refuse > 2048px side and > 16 MB unpacked RGBA (2049 * 4 or 2048 * 2048 * 4+1).
        assert!(made(&png_rgba(2049, 4), channel).is_none());
        // Valid 1280x720 hero and 1000x500 channel logo succeed.
        assert!(made(&png_rgba(1280, 720), hero).is_some());
        assert!(made(&png_rgba(1000, 500), channel).is_some());
    }

    #[test]
    fn old_pictures_go_and_the_folder_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        for size in SIZES {
            fs::create_dir_all(dir.path().join(size.name)).unwrap();
        }
        let images = Images {
            dir: dir.path().to_owned(),
            bytes_max: 1000,
            bytes: Mutex::new(0),
            work: Mutex::new(Work::default()),
            changed: Condvar::new(),
            logo_hosts: Vec::new(),
            logo_fetcher: Fetcher::new_public(FetchLimits {
                at_once: 1,
                spacing: Duration::ZERO,
                timeout: Duration::from_secs(2),
                tries: 1,
                retry_wait: Duration::ZERO,
            }),
            live_pictures: LivePictures::new(),
        };
        for number in 0..12 {
            images
                .keep(
                    &dir.path().join("card").join(format!("picture{number}.jpg")),
                    &[0; 100],
                )
                .unwrap();
        }
        let count = || fs::read_dir(dir.path().join("card")).unwrap().count();
        assert!((8..=10).contains(&count()), "{}", count());
        images
            .tidy(SystemTime::now() + Duration::from_hours(91 * 24))
            .unwrap();
        assert_eq!(count(), 0);
    }

    #[test]
    fn channel_logos_fit_inside_and_only_allow_safe_listed_hosts() {
        let size = Size::named(CHANNEL).unwrap();
        let shrunk = image::load_from_memory(&made(&jpeg(800, 400), size).unwrap()).unwrap();
        assert!(shrunk.width() <= 240 && shrunk.height() <= 160);
        let dir = tempfile::tempdir().unwrap();
        let images = Images {
            dir: dir.path().to_owned(),
            bytes_max: 1000,
            bytes: Mutex::new(0),
            work: Mutex::new(Work::default()),
            changed: Condvar::new(),
            logo_hosts: vec!["logos.example".to_owned()],
            logo_fetcher: Fetcher::new_public(FetchLimits {
                at_once: 1,
                spacing: Duration::ZERO,
                timeout: Duration::from_secs(2),
                tries: 1,
                retry_wait: Duration::ZERO,
            }),
            live_pictures: LivePictures::new(),
        };
        assert!(images.is_allowed_logo_url("https://logos.example/npo1.png"));
        assert!(images.is_allowed_logo_url("https://LOGOS.EXAMPLE/npo1.png"));
        for bad in [
            "https://other.example/npo1.png",
            "https://sub.logos.example/npo1.png",
            "https://user:pass@logos.example/npo1.png",
            "http://127.0.0.1/npo1.png",
            "http://10.0.0.1/npo1.png",
            "http://169.254.169.254/latest",
            "http://[::1]/npo1.png",
            "http://localhost/npo1.png",
            "http://logos.local/npo1.png",
        ] {
            assert!(!images.is_allowed_logo_url(bad), "{bad}");
        }
    }
}
