//! The black fade of the prototype (`site/css/picture.css`), painted into the picture. Old TVs cannot lay one over
//! a picture smoothly, and newer ones need not.
use image::RgbImage;

/// How much of the picture is left, at places from 0 to 1. Even in between, as in CSS.
pub type Stops = &'static [(f32, f32)];

#[derive(Debug, Clone, Copy)]
pub struct Fade {
    /// From left to right.
    pub edge: Stops,
    /// From top to bottom.
    pub floor: Stops,
}

const EDGE: Stops = &[
    (0.0, 0.0),
    (0.12, 0.07),
    (0.28, 0.2),
    (0.41, 0.42),
    (0.58, 0.85),
    (0.69, 1.0),
];

/// Behind the rows on a TV: 1536 wide, `--fade-*` of 400, 560 and 660 pixels.
pub const TV: Fade = Fade {
    edge: EDGE,
    floor: &[
        (400.0 / 864.0, 1.0),
        (560.0 / 864.0, 0.5),
        (660.0 / 864.0, 0.0),
    ],
};
/// As large as the screen, for "Pick for me".
pub const PICK: Fade = Fade {
    edge: &[
        (0.0, 0.08),
        (0.2, 0.14),
        (0.4, 0.3),
        (0.54, 0.5),
        (0.7, 0.88),
        (0.8, 1.0),
    ],
    floor: &[
        (720.0 / 1080.0, 1.0),
        (940.0 / 1080.0, 0.5),
        (1079.0 / 1080.0, 0.0),
    ],
};
pub const DESKTOP: Fade = Fade {
    edge: EDGE,
    floor: &[(0.6, 1.0), (0.82, 0.5), (0.98, 0.0)],
};
/// Only the bottom: on a phone the words are below the picture.
pub const PHONE: Fade = Fade {
    edge: &[(0.0, 1.0)],
    floor: &[(0.711, 1.0), (0.889, 0.5), (0.996, 0.0)],
};

/// Differs per pixel, which hides the bands that a slow fade has on a TV.
const DITHER: [[f32; 4]; 4] = [
    [0.031, 0.531, 0.156, 0.656],
    [0.781, 0.281, 0.906, 0.406],
    [0.219, 0.719, 0.094, 0.594],
    [0.969, 0.469, 0.844, 0.344],
];

fn left_at(stops: Stops, place: f32) -> f32 {
    let mut before: Option<(f32, f32)> = None;
    for &(at, left) in stops {
        if place <= at {
            return match before {
                Some((from, held)) => held + (left - held) * (place - from) / (at - from),
                None => left,
            };
        }
        before = Some((at, left));
    }
    before.map_or(1.0, |(_, left)| left)
}

fn along(stops: Stops, length: u32) -> Vec<f32> {
    (0..length)
        .map(|pixel| left_at(stops, (pixel as f32 + 0.5) / length as f32))
        .collect()
}

impl Fade {
    pub fn paint(&self, picture: &mut RgbImage) {
        let columns = along(self.edge, picture.width());
        let lines = along(self.floor, picture.height());
        for ((line, down), dither) in picture.rows_mut().zip(&lines).zip(DITHER.iter().cycle()) {
            for ((pixel, across), more) in line.zip(&columns).zip(dither.iter().cycle()) {
                let left = down * across;
                if left >= 1.0 {
                    continue;
                }
                for color in &mut pixel.0 {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "below 256: a color times at most 1, plus less than 1"
                    )]
                    let faded = (f32::from(*color) * left + more) as u8;
                    *color = faded;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(fade: Fade, width: u32, height: u32) -> RgbImage {
        let mut picture = RgbImage::from_pixel(width, height, image::Rgb([200, 200, 200]));
        fade.paint(&mut picture);
        picture
    }

    #[test]
    fn the_fade_ends_in_pure_black_and_leaves_the_rest_alone() {
        let tv = painted(TV, 1536, 864);
        assert_eq!(tv.get_pixel(1500, 100).0, [200; 3]);
        assert_eq!(tv.get_pixel(0, 100).0, [0; 3]);
        assert_eq!(tv.get_pixel(1500, 700).0, [0; 3]);
        // 41% from the left, 42% of it is left.
        assert!((83..=85).contains(&tv.get_pixel(630, 100).0[0]));
        // Half way down the floor.
        assert!((99..=101).contains(&tv.get_pixel(1500, 560).0[0]));
    }

    #[test]
    fn each_fade_ends_black_at_the_bottom() {
        for fade in [TV, PICK, DESKTOP] {
            assert_eq!(painted(fade, 960, 540).get_pixel(900, 539).0, [0; 3]);
        }
        let phone = painted(PHONE, 540, 304);
        assert_eq!(
            (phone.get_pixel(0, 0).0, phone.get_pixel(0, 303).0),
            ([200; 3], [0; 3])
        );
    }
}
