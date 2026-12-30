//! `--frames`: goes through everything that the keys do, and checks what came of it.

use std::error::Error;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, QualityLevel as Quality, RenderResolution, Screenshot, SkipReason, Tonemapping,
};
use pragma_renderer::d2::PixelFit;

use crate::reference::Place;
use crate::view::{Around, DYNAMIC, Finer, Kind, Look, Shown, Times, View};

/// What happens to the window or to what it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Shows something else.
    Look(Look),
    /// Asks for another size.
    Resize(u32, u32),
    /// The window goes to the task bar.
    Minimize,
    /// And comes back.
    Restore,
    /// The device is lost.
    LoseDevice,
    /// A picture of the window, as it is then.
    Picture,
}

/// The steps with the number of frames that each is shown for.
pub struct Script {
    steps: Vec<Step>,
    /// The step that is shown; none before the first.
    now: Option<usize>,
    each: u32,
    since: Instant,
    /// Frames on the screen in this step, and in all.
    shown: u32,
    all: u32,
    recovered: u32,
    /// The pictures of the window that came.
    pictures: usize,
    was_minimized: bool,
    /// The window's size when the step began.
    size: (u32, u32),
    /// What the scale aims at when it was asked for: the last step then waits until it rests.
    target: Option<Duration>,
    /// The scale and the times of each frame of that step.
    scales: Vec<(f32, Times)>,
}

/// A step that takes longer than this has failed.
const LIMIT: Duration = Duration::from_secs(30);
/// How long the window stays minimized.
const AWAY: Duration = Duration::from_millis(500);
/// How many frames say how long one takes, and that the scale is at rest.
const FIRST: usize = 6;
const REST: usize = 40;

impl Script {
    /// All steps in about so many frames, for a window that begins with this size.
    pub fn new(frames: u32, (width, height): (u32, u32), target: Option<Duration>) -> Self {
        let plain = Look {
            kind: Kind::Place(Place::Room),
            fit: Some(PixelFit::Letterbox),
            curve: Tonemapping::AgX,
            brighter: 0.0,
            quality: Quality::Medium,
            samples: AntiAliasing::Off,
            resolution: RenderResolution::Native,
            shadows: false,
            soft_sun: false,
            around: Around::Nothing,
            eye: false,
            finer: Finer::Nothing,
        };
        let shaded = Look {
            shadows: true,
            soft_sun: true,
            ..plain
        };
        let low = Look {
            kind: Kind::Place(Place::Street),
            quality: Quality::Low,
            ..plain
        };
        let day = Look {
            kind: Kind::Place(Place::Noon),
            around: Around::Air,
            eye: true,
            ..shaded
        };
        let look = |place, curve, brighter| {
            Step::Look(Look {
                kind: Kind::Place(place),
                curve,
                brighter,
                ..plain
            })
        };
        let steps = vec![
            look(Place::Chart, Tonemapping::None, 0.0),
            look(Place::Candle, Tonemapping::Reinhard, 1.0),
            Step::Resize(width / 2, height / 2),
            look(Place::Noon, Tonemapping::Aces, -1.0),
            Step::Look(low),
            Step::Look(Look {
                samples: AntiAliasing::Msaa4,
                ..low
            }),
            Step::Resize(width / 2 + 101, height / 2 + 37),
            Step::Look(Look {
                resolution: RenderResolution::Scale(0.5),
                ..low
            }),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Flat,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Flat,
                fit: Some(PixelFit::Cut),
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Flat,
                fit: None,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Level,
                fit: Some(PixelFit::Letterbox),
                ..plain
            }),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Level,
                fit: None,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Both,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Night,
                ..plain
            }),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Night,
                fit: None,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Lit,
                ..plain
            }),
            // Spot lights, then the sun; the maps are drawn anew on another device.
            Step::Look(Look {
                kind: Kind::Place(Place::Street),
                ..shaded
            }),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Place(Place::Street),
                samples: AntiAliasing::Msaa4,
                quality: Quality::Low,
                ..shaded
            }),
            Step::Look(Look {
                kind: Kind::Place(Place::Noon),
                ..shaded
            }),
            // The light of what is around, made anew on another device.
            Step::Look(Look {
                kind: Kind::Place(Place::Noon),
                around: Around::Sky,
                ..shaded
            }),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Place(Place::Noon),
                around: Around::Image,
                samples: AntiAliasing::Msaa4,
                ..shaded
            }),
            // The sky of air with a sun that moves, and an exposure that follows it, also on another device.
            Step::Look(Look {
                kind: Kind::Place(Place::Noon),
                around: Around::Air,
                eye: true,
                ..shaded
            }),
            // Smoothed over time, with a history that a lost device and another size take away.
            Step::Look(Look {
                samples: AntiAliasing::Temporal,
                ..shaded
            }),
            Step::Picture,
            Step::Resize(width / 2, height / 2),
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Place(Place::Noon),
                around: Around::Air,
                eye: true,
                samples: AntiAliasing::Temporal,
                resolution: RenderResolution::Scale(0.5),
                ..shaded
            }),
            Step::Picture,
            Step::Look(Look {
                kind: Kind::Both,
                samples: AntiAliasing::Msaa4,
                ..plain
            }),
            Step::Picture,
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Lit,
                eye: true,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Both,
                around: Around::Image,
                ..plain
            }),
            // A night, also on another device.
            Step::Look(Look {
                around: Around::Night,
                ..day
            }),
            Step::Picture,
            Step::LoseDevice,
            // Two rooms with probes and patterns that another device has to make anew.
            Step::Look(Look {
                kind: Kind::Rooms,
                ..shaded
            }),
            Step::Look(Look {
                kind: Kind::Rooms,
                finer: Finer::Pattern,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Rooms,
                finer: Finer::Probes,
                ..shaded
            }),
            Step::Picture,
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Rooms,
                finer: Finer::High,
                samples: AntiAliasing::Temporal,
                ..shaded
            }),
            Step::Picture,
            Step::LoseDevice,
            // Groups with impostors, and morph targets, which another device has to have again.
            Step::Look(Look {
                kind: Kind::Field,
                ..shaded
            }),
            Step::Picture,
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Field,
                samples: AntiAliasing::Temporal,
                ..plain
            }),
            Step::Look(Look {
                kind: Kind::Faces,
                samples: AntiAliasing::Temporal,
                ..shaded
            }),
            Step::Picture,
            Step::LoseDevice,
            Step::Look(Look {
                kind: Kind::Faces,
                quality: Quality::Low,
                ..plain
            }),
            // The qualities, up and down again, also on another device.
            Step::Look(day.with_quality(Quality::Low)),
            Step::Picture,
            Step::Look(day),
            Step::Picture,
            Step::Look(day.with_quality(Quality::High)),
            Step::Picture,
            Step::Look(day.with_quality(Quality::Ultra)),
            Step::Picture,
            Step::LoseDevice,
            Step::Look(
                Look {
                    kind: Kind::Place(Place::Street),
                    ..day
                }
                .with_quality(Quality::Ultra),
            ),
            Step::Look(day.with_quality(Quality::Low)),
            Step::Minimize,
            Step::Restore,
            Step::Look(Look {
                resolution: DYNAMIC,
                ..plain
            }),
            Step::Resize(width, height),
        ];
        let count = u32::try_from(steps.len()).unwrap_or(u32::MAX);
        Self {
            each: (frames / count).max(4),
            steps,
            now: None,
            since: Instant::now(),
            shown: 0,
            all: 0,
            recovered: 0,
            pictures: 0,
            was_minimized: false,
            size: (width, height),
            target,
            scales: Vec::new(),
        }
    }

    /// Takes in what became of a frame. Gives the next step when the one before was shown long enough and
    /// did what it should.
    pub fn after(
        &mut self,
        shown: Shown,
        view: &View,
        window: (u32, u32),
    ) -> Result<Option<Step>, Box<dyn Error>> {
        match shown {
            Shown::Presented => {
                self.shown += 1;
                self.all += 1;
            }
            Shown::Recovered => self.recovered += 1,
            Shown::Skipped(SkipReason::Minimized) => self.was_minimized = true,
            Shown::Skipped(_) => {}
        }
        let step = self.now.and_then(|now| self.steps.get(now)).copied();
        let time = self.since.elapsed();
        let aims = self
            .target
            .filter(|_| matches!(step, Some(Step::Look(look)) if look.resolution == DYNAMIC));
        if aims.is_some() && shown == Shown::Presented && view.settled() {
            self.scales.push((view.scale(), view.times()));
        }
        let done = match step {
            Some(Step::Minimize) => time > AWAY && self.was_minimized,
            _ => {
                // One new device for each that was lost so far.
                let count = |of: Step| {
                    let so_far = self.steps.iter().take(self.now.map_or(0, |now| now + 1));
                    so_far.filter(|step| **step == of).count()
                };
                let recovered = usize::try_from(self.recovered) == Ok(count(Step::LoseDevice));
                // The picture is as large as the window, which has another size than before. That need not
                // be the one that was asked for: the display may be too small.
                let resized = !matches!(step, Some(Step::Resize(..))) || window != self.size;
                let fits = resized && view.size() == window;
                // The scale last: it says where it rests, once.
                self.shown >= self.each
                    && fits
                    && recovered
                    && self.pictures == count(Step::Picture)
                    && view.settled()
                    && view.has_shadows() == view.look().shadows
                    && aims.is_none_or(|target| self.rests(target))
            }
        };
        if !done {
            if time > LIMIT {
                return Err(format!(
                    "{step:?} did not come to an end: {} frames, last {shown:?}, picture {:?}, window {window:?}, mode settled: {}",
                    self.shown,
                    view.size(),
                    view.settled(),
                )
                .into());
            }
            return Ok(None);
        }
        if let Some(step) = step {
            let (width, height) = view.scene_size();
            let times = view.times();
            println!(
                "{:>3} frames, window {}x{}, scene {width}x{height}, interval {:.1} ms, CPU {:.2} ms: {step:?}",
                self.shown,
                window.0,
                window.1,
                times.interval.as_secs_f64() * 1e3,
                times.cpu.as_secs_f64() * 1e3,
            );
        }
        let next = self.now.map_or(0, |now| now + 1);
        self.now = Some(next);
        self.shown = 0;
        self.size = window;
        self.since = Instant::now();
        Ok(self.steps.get(next).copied())
    }

    /// Takes in a picture of the window: as large as that, and not of one color.
    pub fn picture(&mut self, picture: &Screenshot) -> Result<(), Box<dyn Error>> {
        self.pictures += 1;
        let texels = picture.pixels.as_chunks::<4>().0;
        let size = (picture.width, picture.height);
        if size != self.size || texels.iter().all(|texel| Some(texel) == texels.first()) {
            return Err(format!("a picture of {size:?} with nothing on it").into());
        }
        Ok(())
    }

    /// Whether the scale has found its place: it moves by no more than the one step up that it tries again
    /// and again, and frames are in time or the scale is the least. The limit of a step ends the wait.
    fn rests(&self, target: Duration) -> bool {
        let Some(last) = self.scales.len().checked_sub(REST.max(FIRST)) else {
            return false;
        };
        let median = |of: &[(f32, Times)]| {
            let mut times: Vec<_> = of.iter().map(|(_, times)| times.interval).collect();
            times.sort_unstable();
            times.get(times.len() / 2).copied().unwrap_or_default()
        };
        let last = self.scales.get(last..).unwrap_or_default();
        let scales = last.iter().map(|(scale, _)| *scale);
        let (least, most) = (
            scales.clone().fold(1.0, f32::min),
            scales.fold(0.0, f32::max),
        );
        let (now, limit) = (median(last), target.mul_f32(1.1));
        // One step of 32. In between, or on its way.
        let still = most - least < 0.04;
        if !still || (now > limit && least > 0.5) {
            return false;
        }
        let first = median(self.scales.get(1..FIRST).unwrap_or_default());
        let ms = |time: Duration| time.as_secs_f64() * 1e3;
        println!(
            "scale: {:.2} ms at full size, at rest at {least:.2} to {most:.2} with {:.2} ms; the target is {:.2} ms{}",
            ms(first),
            ms(now),
            ms(target),
            if first > limit {
                ""
            } else {
                ", which this GPU keeps at full size"
            },
        );
        true
    }

    /// Whether all steps are done.
    pub fn is_done(&self) -> bool {
        self.now.is_some_and(|now| now >= self.steps.len())
    }

    /// The result: an error if the window was closed before the end.
    pub fn finish(&self) -> Result<(), Box<dyn Error>> {
        if !self.is_done() {
            return Err("closed before the end".into());
        }
        println!(
            "window: {} frames, all steps done, {} device lost, {} pictures",
            self.all, self.recovered, self.pictures,
        );
        Ok(())
    }
}
