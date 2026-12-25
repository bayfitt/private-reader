use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const BLACK: [f32; 3] = [0.; 3];
const WHITE: [f32; 3] = [1.; 3];
const RED: [f32; 3] = [1., 0., 0.];

pub const MIN_KELVIN: u32 = 800;
pub const MAX_KELVIN: u32 = 6500;
pub const FINE_STEP: f64 = 0.001;
pub const NAMES: [&str; 3] = ["Day", "Night", "Bedtime"];
pub const TRACK_SAMPLES: usize = 9;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Profile {
    pub background: bool,
    pub hue: f64,
    pub whiteness: f64,
    pub position: f64,
    pub start: u16,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            background: true,
            hue: 0.,
            whiteness: 1.,
            position: 1.,
            start: 7 * 60,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    pub bedtime: bool,
    pub selected: usize,
    pub profiles: [Profile; 3],
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: false,
            bedtime: false,
            selected: 0,
            profiles: [
                Profile::default(),
                Profile {
                    background: false,
                    position: position_at(2600),
                    start: 21 * 60,
                    ..Profile::default()
                },
                Profile {
                    background: false,
                    position: 0.,
                    start: 23 * 60,
                    ..Profile::default()
                },
            ],
        }
    }
}

impl Schedule {
    pub fn valid_times(&self) -> bool {
        let times = &self.profiles[..if self.bedtime { 3 } else { 2 }];
        times.iter().enumerate().all(|(i, p)| {
            p.start < 1440 && times[..i].iter().all(|earlier| earlier.start != p.start)
        })
    }

    pub fn active(&self, minute: u16) -> usize {
        if !self.enabled || !self.valid_times() {
            return self.selected.min(2);
        }
        let n = if self.bedtime { 3 } else { 2 };
        (0..n)
            .min_by_key(|i| (minute.min(1439) + 1440 - self.profiles[*i].start) % 1440)
            .unwrap_or_default()
    }

    pub fn from_legacy(theme: u8, kelvin: u32) -> Self {
        let mut schedule = Self::default();
        schedule.profiles[0].background = theme == 0;
        if theme == 2 {
            schedule.profiles[0].position = position_at(kelvin);
        }
        schedule
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct Palette {
    pub paper: [f32; 3],
    pub ink: [f32; 3],
    pub accent: [f32; 3],
    #[serde(default)]
    pub chapter: Option<[f32; 3]>,
    #[serde(default)]
    pub menu_button: Option<[f32; 3]>,
    pub light: bool,
}

impl Profile {
    pub fn color_tracks(self, axes: u8, temperatures: &[u32; TRACK_SAMPLES]) -> [[i32; TRACK_SAMPLES]; 3] {
        let kelvin = kelvin_at(self.position);
        let tint = temperature_tint(kelvin);
        let base = base_color(self.hue, self.whiteness);
        let swatch = |base, kelvin, tint| {
            let color = apply_temperature(base, kelvin, tint);
            let visible = if self.background {
                fit_contrast(color, BLACK, WHITE, 4.65)
            } else {
                color
            };
            let [r, g, b] = visible.map(|channel| (channel * 255.).round() as u8);
            i32::from_be_bytes([255, r, g, b])
        };
        let mut tracks = [[0; TRACK_SAMPLES]; 3];
        for (i, temperature) in temperatures.iter().enumerate() {
            let fraction = i as f64 / (TRACK_SAMPLES - 1) as f64;
            if axes & 1 != 0 {
                tracks[0][i] = swatch(base_color(fraction * 360., self.whiteness), kelvin, tint);
            }
            if axes & 2 != 0 {
                tracks[1][i] = swatch(base_color(self.hue, fraction), kelvin, tint);
            }
            if axes & 4 != 0 {
                let temperature = (*temperature).clamp(MIN_KELVIN, MAX_KELVIN);
                tracks[2][i] = swatch(base, temperature, temperature_tint(temperature));
            }
        }
        tracks
    }

    pub fn palette(self) -> Palette {
        let kelvin = kelvin_at(self.position);
        let tint = temperature_tint(kelvin);
        let color = apply_temperature(base_color(self.hue, self.whiteness), kelvin, tint);
        let (paper, ink, accent) = if self.background {
            // In Color background mode, lift dark paper enough to keep black ink legible.
            (fit_contrast(color, BLACK, WHITE, 4.65), BLACK, BLACK)
        } else {
            let accent = if color == WHITE {
                [1., 0.86, 0.]
            } else {
                color
            };
            (BLACK, color, accent)
        };
        let chapter = if color == RED {
            if self.background {
                [52. / 255., 0., 0.]
            } else {
                [235. / 255., 0., 0.]
            }
        } else {
            let hues = if self.background {
                [258., 336.]
            } else {
                [195., 48.]
            };
            let swatches = hues.map(|hue| apply_temperature(base_color(hue, 0.12), kelvin, tint));
            let brightness = if self.background { 0.44 } else { 0.92 };
            let endpoint = if self.background { BLACK } else { WHITE };
            let base = swatches[0].map(|channel| channel * brightness);
            let primary = fit_contrast(base, paper, endpoint, 4.55);
            let separation = primary
                .into_iter()
                .zip(accent)
                .map(|(a, b)| (a - b).abs())
                .fold(0., f32::max);
            let alternate = (1. - separation / 0.12).max(0.);
            let heading = std::array::from_fn(|i| {
                (swatches[0][i] * (1. - alternate) + swatches[1][i] * alternate) * brightness
            });
            fit_contrast(heading, paper, endpoint, 4.55)
        };
        Palette {
            paper,
            ink,
            accent,
            chapter: Some(chapter),
            menu_button: Some(apply_temperature([1., 0.80, 0.14], kelvin, tint)),
            light: self.background,
        }
    }
}

fn linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb(channel: f64) -> f64 {
    if channel <= 0.0031308 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1. / 2.4) - 0.055
    }
}

fn luminance(color: [f32; 3]) -> f64 {
    color
        .into_iter()
        .zip([0.2126, 0.7152, 0.0722])
        .map(|(channel, weight)| weight * linear(channel as f64))
        .sum()
}

fn contrast(color: [f32; 3], surface: [f32; 3]) -> f64 {
    let a = luminance(color) + 0.05;
    let b = luminance(surface) + 0.05;
    a.max(b) / a.min(b)
}

fn fit_contrast(color: [f32; 3], surface: [f32; 3], endpoint: [f32; 3], minimum: f64) -> [f32; 3] {
    if contrast(color, surface) >= minimum {
        return color;
    }
    let mix = |amount: f32| std::array::from_fn(|i| color[i] + (endpoint[i] - color[i]) * amount);
    let (mut low, mut high) = (0., 1.);
    for _ in 0..16 {
        let middle = (low + high) * 0.5;
        if contrast(mix(middle), surface) < minimum {
            low = middle;
        } else {
            high = middle;
        }
    }
    mix(high)
}

pub fn kelvin_at(position: f64) -> u32 {
    let reciprocal = (1. - position.clamp(0., 1.)) / MIN_KELVIN as f64
        + position.clamp(0., 1.) / MAX_KELVIN as f64;
    (1. / reciprocal).round() as u32
}

pub fn position_at(kelvin: u32) -> f64 {
    let red = 1. / MIN_KELVIN as f64;
    (1. / kelvin.clamp(MIN_KELVIN, MAX_KELVIN) as f64 - red) / (1. / MAX_KELVIN as f64 - red)
}

struct ObserverSample {
    exponent: f64,
    weight: [f64; 3],
}

fn blackbody_rgb(kelvin: u32) -> [f64; 3] {
    static SAMPLES: OnceLock<Vec<ObserverSample>> = OnceLock::new();
    let samples = SAMPLES.get_or_init(|| {
        // Exact SI definitions for Planck's constant, light speed, and Boltzmann's constant.
        const HC_OVER_K: f64 = (6.626_070_15e-34 * 299_792_458.) / 1.380_649e-23;
        include_str!("../assets/CIE_xyz_1931_2deg.csv")
            .lines()
            .map(|row| {
                let mut columns = row.split(',').map(|value| value.parse::<f64>().unwrap());
                let wavelength_nm = columns.next().unwrap();
                let wavelength_m = wavelength_nm * 1e-9;
                let edge = if wavelength_nm == 360. || wavelength_nm == 830. {
                    0.5
                } else {
                    1.
                };
                let scale = edge * wavelength_m.powi(-5);
                ObserverSample {
                    exponent: HC_OVER_K / wavelength_m,
                    weight: std::array::from_fn(|_| scale * columns.next().unwrap()),
                }
            })
            .collect()
    });
    let mut xyz = [0.; 3];
    for sample in samples {
        // The shared factors 2hc² and Δλ cancel when normalizing by Y.
        let denominator = (sample.exponent / kelvin as f64).exp_m1();
        for (channel, weight) in xyz.iter_mut().zip(sample.weight) {
            *channel += weight / denominator;
        }
    }
    let [x, y, z] = xyz.map(|channel| channel / xyz[1]);
    // CIE XYZ to linear sRGB, using the sRGB D65 matrix.
    [
        12831. / 3959. * x - 329. / 214. * y - 1974. / 3959. * z,
        -851781. / 878810. * x + 1648619. / 878810. * y + 36519. / 878810. * z,
        705. / 12673. * x - 2585. / 12673. * y + 705. / 667. * z,
    ]
}

fn temperature_tint(kelvin: u32) -> [f64; 3] {
    match kelvin {
        MIN_KELVIN => [1., 0., 0.],
        MAX_KELVIN => [1.; 3],
        _ => {
            static REFERENCE: OnceLock<[f64; 3]> = OnceLock::new();
            let reference = REFERENCE.get_or_init(|| blackbody_rgb(MAX_KELVIN));
            let rgb = blackbody_rgb(kelvin);
            std::array::from_fn(|i| (rgb[i] / reference[i]).max(0.))
        }
    }
}

fn base_color(hue: f64, whiteness: f64) -> [f64; 3] {
    let white = whiteness.clamp(0., 1.);
    saturated(hue).map(|channel| channel * (1. - white) + white)
}

fn apply_temperature(base: [f64; 3], kelvin: u32, tint: [f64; 3]) -> [f32; 3] {
    match kelvin {
        MIN_KELVIN => RED,
        MAX_KELVIN => base.map(|channel| channel as f32),
        _ => {
            let weight = (kelvin - MIN_KELVIN) as f64 / (MAX_KELVIN - MIN_KELVIN) as f64;
            let rgb = std::array::from_fn::<_, 3, _>(|i| {
                tint[i] * ((1. - weight) + weight * linear(base[i]))
            });
            let peak = rgb.into_iter().fold(0., f64::max);
            rgb.map(|channel| srgb(channel / peak) as f32)
        }
    }
}

pub fn color(hue: f64, whiteness: f64, kelvin: u32) -> [f32; 3] {
    let kelvin = kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
    apply_temperature(base_color(hue, whiteness), kelvin, temperature_tint(kelvin))
}

fn saturated(hue: f64) -> [f64; 3] {
    let sector = hue.rem_euclid(360.) / 60.;
    let middle = 1. - (sector.rem_euclid(2.) - 1.).abs();
    match sector as u8 {
        0 => [1., middle, 0.],
        1 => [middle, 1., 0.],
        2 => [0., 1., middle],
        3 => [0., middle, 1.],
        4 => [middle, 0., 1.],
        _ => [1., 0., middle],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_wraps_through_midnight_and_checks_duplicate_times() {
        let mut schedule = Schedule {
            enabled: true,
            bedtime: true,
            ..Schedule::default()
        };
        for (time, want) in [(419, 2), (420, 0), (1259, 0), (1260, 1), (1380, 2), (0, 2)] {
            assert_eq!(schedule.active(time), want);
        }
        schedule.bedtime = false;
        assert_eq!(schedule.active(0), 1);
        schedule.profiles[1].start = schedule.profiles[0].start;
        assert!(!schedule.valid_times());
    }

    #[test]
    fn palette_can_go_from_pure_blue_to_white_and_back_from_warmth() {
        assert_eq!(color(240., 0., 6500), [0., 0., 1.]);
        assert_eq!(color(240., 0.5, 6500), [0.5, 0.5, 1.]);
        assert_eq!(color(240., 1., 6500), [1.; 3]);
        assert_eq!(color(240., 0., 800), [1., 0., 0.]);
        let values = Schedule::default();
        let restored: Schedule =
            serde_json::from_str(&serde_json::to_string(&values).unwrap()).unwrap();
        assert_eq!(values, restored);
        assert!(kelvin_at(FINE_STEP) - 800 < 6500 - kelvin_at(1. - FINE_STEP));
    }

    #[test]
    fn color_controls_repaint_the_other_tracks_and_keep_action_color_temperature_only() {
        let temperatures = [800, 1300, 1900, 2500, 3150, 3800, 4600, 5550, 6500];
        let profile = Profile {
            background: false,
            hue: 25.,
            whiteness: 0.24,
            position: position_at(6200),
            ..Profile::default()
        };
        let varied_hue = Profile { hue: 230., ..profile };
        let varied_white = Profile { whiteness: 0.80, ..profile };
        let warmer = Profile { position: position_at(2300), ..profile };
        let original = profile.color_tracks(7, &temperatures);
        let hue = varied_hue.color_tracks(7, &temperatures);
        let white = varied_white.color_tracks(7, &temperatures);
        let warm = warmer.color_tracks(7, &temperatures);
        assert_eq!(original[0], hue[0]);
        assert_ne!(original[1], hue[1]);
        assert_ne!(original[2], hue[2]);
        assert_ne!(original[0], white[0]);
        assert_eq!(original[1], white[1]);
        assert_ne!(original[2], white[2]);
        assert_ne!(original[0], warm[0]);
        assert_ne!(original[1], warm[1]);
        assert_eq!(original[2], warm[2]);
        assert_eq!(profile.color_tracks(6, &temperatures), [[0; TRACK_SAMPLES], original[1], original[2]]);
        let action = profile.palette().menu_button;
        assert_eq!(action, varied_hue.palette().menu_button);
        assert_eq!(action, varied_white.palette().menu_button);
        assert_ne!(action, warmer.palette().menu_button);
    }

    fn rgb8(color: [f32; 3]) -> [u8; 3] {
        color.map(|channel| (channel * 255.).round() as u8)
    }

    fn channel_delta(a: [f32; 3], b: [f32; 3]) -> u8 {
        rgb8(a)
            .into_iter()
            .zip(rgb8(b))
            .map(|(a, b)| a.abs_diff(b))
            .max()
            .unwrap()
    }

    #[test]
    fn reported_hue_and_temperature_steps_are_continuous() {
        let first = color(205.3, 0.763, 4618);
        let next = color(205.4, 0.763, 4618);
        assert!(channel_delta(first, next) <= 1);
        // One slider position displays as 204.3 degrees while storing 204.336.
        for hue in [204.3, 204.336] {
            assert!(channel_delta(color(hue, 0.48, 6108), color(hue, 0.48, 6068)) <= 4);
        }
        assert_eq!(rgb8(color(0., 1., 1226)), [255, 74, 0]);
        assert_eq!(rgb8(color(0., 1., 2600)), [255, 173, 82]);
        for (a, b) in [
            (799, 800),
            (800, 801),
            (1225, 1226),
            (1226, 1227),
            (6499, 6500),
        ] {
            assert!(channel_delta(color(216.3, 0., a), color(216.3, 0., b)) <= 2);
        }
    }

    #[test]
    fn dark_blue_paper_keeps_black_ink_and_readable_headings() {
        for kelvin in [800, 1226, 4618, 6068, 6108, 6500] {
            for hue in [0., 48., 204.336, 216.3, 240., 270., 360.] {
                let profile = Profile {
                    hue,
                    whiteness: 0.,
                    position: position_at(kelvin),
                    ..Profile::default()
                };
                let palette = profile.palette();
                let quantized = rgb8(palette.paper).map(|channel| f32::from(channel) / 255.);
                assert!(palette.light);
                assert_eq!(palette.ink, BLACK);
                assert!(
                    contrast(quantized, palette.ink) >= 4.5,
                    "{hue} {kelvin}: {palette:?}"
                );
                let heading =
                    rgb8(palette.chapter.unwrap()).map(|channel| f32::from(channel) / 255.);
                assert_ne!(heading, palette.accent);
                assert!(
                    contrast(quantized, heading) >= 4.5,
                    "{hue} {kelvin}: {palette:?}"
                );
                if kelvin == 800 {
                    assert_eq!(palette.paper, RED);
                    assert_eq!(
                        Profile {
                            background: false,
                            ..profile
                        }
                        .palette()
                        .ink,
                        RED
                    );
                }
            }
        }
    }
}
