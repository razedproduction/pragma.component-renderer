//! `--frames`: goes through everything that the keys do, and checks what came of it.

use std::error::Error;
use std::time::{Duration, Instant};

use pragma_renderer::core::{AntiAliasing, RenderResolution, SkipReason, Tonemapping};
use pragma_renderer::d3::PbrTier;

use crate::reference::Place;
use crate::view::{DYNAMIC, Look, Shown, View};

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
    was_minimized: bool,
    /// The window's size when the step began.
    size: (u32, u32),
}

/// A step that takes longer than this has failed.
const LIMIT: Duration = Duration::from_secs(30);
/// How long the window stays minimized.
const AWAY: Duration = Duration::from_millis(500);

impl Script {
    /// All steps in about so many frames, for a window that begins with this size.
    pub fn new(frames: u32, (width, height): (u32, u32)) -> Self {
        let plain = Look {
            place: Place::Room,
            curve: Tonemapping::AgX,
            brighter: 0.0,
            tier: PbrTier::Medium,
            samples: AntiAliasing::Off,
            resolution: RenderResolution::Native,
        };
        let low = Look {
            place: Place::Street,
            tier: PbrTier::Low,
            ..plain
        };
        let look = |place, curve, brighter| {
            Step::Look(Look {
                place,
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
            was_minimized: false,
            size: (width, height),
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
        let done = match step {
            Some(Step::Minimize) => time > AWAY && self.was_minimized,
            _ => {
                let recovered = step != Some(Step::LoseDevice) || self.recovered == 1;
                // The picture is as large as the window, which has another size than before. That need not
                // be the one that was asked for: the display may be too small.
                let resized = !matches!(step, Some(Step::Resize(..))) || window != self.size;
                let fits = resized && view.size() == window;
                self.shown >= self.each && fits && recovered && view.settled()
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
            "window: {} frames, all steps done, {} device lost",
            self.all, self.recovered,
        );
        Ok(())
    }
}
