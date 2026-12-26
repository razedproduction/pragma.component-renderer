//! Draws the sample extensions, each alone and all together, and measures what they cost.
//!
//! ```text
//! cargo run --release -p gallery -- --adapter any --out pictures
//! cargo run --release -p gallery -- --adapter any --measure
//! ```
//!
//! Both take `--only NAME` for one scene (`plain`, `toon`, `cloth`, `soft`, `sdf`, `bounce`, `all`, `all_night`; `idle` for
//! all extensions with nothing to do, only with `--measure`) and `--size WIDTHxHEIGHT`, which is 1920x1080.
//! Pictures are written as PPM files. The program fails when a picture does not show its extensions, or when
//! one and four workers do not draw the same.
#![allow(clippy::arithmetic_side_effects)]

use std::path::PathBuf;
use std::process::ExitCode;

use gallery::adapter::Choice;
use gallery::budget::Budget;
use gallery::{Content, Gallery, PICTURES, Res, differing, features, object, pool};
use pragma_renderer::core::Renderer;
use pragma_renderer::pragma_rhi::{Adapter, Backend};

struct Options {
    gpu: Choice,
    size: (u32, u32),
    only: Option<String>,
    out: Option<PathBuf>,
    measure: bool,
}

fn options() -> Res<Options> {
    let mut options = Options {
        gpu: Choice::new("any"),
        size: (1920, 1080),
        only: None,
        out: None,
        measure: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if options.gpu.accept(&arg, &mut args)? {
            continue;
        }
        if arg == "--measure" {
            options.measure = true;
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--out" => options.out = Some(value.into()),
            "--only" => options.only = Some(value),
            "--size" => {
                let (w, h) = value.split_once('x').ok_or("--size is WIDTHxHEIGHT")?;
                options.size = (w.parse()?, h.parse()?);
            }
            _ => return Err(format!("unknown argument `{arg}`").into()),
        }
    }
    Ok(options)
}

/// One picture with four workers, compared with one worker, and its objects.
fn draw(options: &Options, adapter: &Adapter, name: &str) -> Res<Vec<u8>> {
    let content = Content::named(name).ok_or_else(|| format!("no picture `{name}`"))?;
    let mut gallery = Gallery::new(adapter, options.gpu.settings(), options.size, content)?;
    let picture = gallery.picture(&pool(4)?, 3)?;
    let again = gallery.picture(&pool(1)?, 1)?;
    if again != picture {
        return Err(format!("{name}: 1 and 4 workers differ").into());
    }
    if adapter.info().backend != Backend::Null {
        let step = (options.size.1 / 64).max(1);
        let objects = gallery.objects(&pool(4)?, options.size, step)?;
        let mut expected = vec![object::METAL, object::SUZANNE, object::PATTERN];
        if content.toon {
            expected.push(object::BANNER);
        }
        if content.sdf {
            expected.extend([object::FRAME, object::RING]);
        }
        if let Some(lost) = expected.iter().find(|id| !objects.contains(id)) {
            return Err(format!("{name}: object {lost} is not picked anywhere").into());
        }
    }
    gallery.renderer.wait_idle()?;
    Ok(picture)
}

fn measure(options: &Options, adapter: &Adapter, name: &'static str) -> Res<()> {
    let content = Content::named(name).ok_or("no such scene")?;
    let (features, types) = features(content);
    let (mut budget, renderer): (Budget, Renderer) =
        Budget::start(name, adapter, options.gpu.settings(), features)?;
    let mut gallery = Gallery::with(renderer, types, options.size, content)?;
    gallery.compile()?;
    let pool = pool(4)?;
    for _ in 0..Budget::total(adapter) {
        let report = budget.render(&mut gallery.renderer, &pool, &gallery.input)?;
        gallery.input = gallery.input.next(1.0 / 60.0);
        if !report.warnings.is_empty() {
            return Err(format!("{name}: {:?}", report.warnings).into());
        }
    }
    budget.print();
    Ok(())
}

fn run(options: &Options) -> Res<()> {
    let (_instance, adapter) = options.gpu.open()?;
    println!("{}", options.gpu.describe(&adapter));
    let wanted = |name: &&'static str| options.only.as_deref().is_none_or(|only| only == *name);
    if options.measure {
        for name in PICTURES.into_iter().chain(["idle"]).filter(wanted) {
            measure(options, &adapter, name)?;
        }
        return Ok(());
    }
    let null = adapter.info().backend == Backend::Null;
    let mut plain: Option<Vec<u8>> = None;
    for name in PICTURES.into_iter().filter(wanted) {
        let picture = draw(options, &adapter, name)?;
        if let Some(plain) = plain.as_ref().filter(|_| !null) {
            let (count, all) = (differing(plain, &picture), plain.len() / 4);
            println!("{name}: {count} of {all} pixels differ from the plain scene");
            if count < all / 100 {
                return Err(format!("{name} does not show its extension").into());
            }
        }
        if let Some(out) = &options.out {
            std::fs::create_dir_all(out)?;
            let (w, h) = options.size;
            let mut file = format!("P6\n{w} {h}\n255\n").into_bytes();
            file.extend(picture.chunks(4).flat_map(|p| p.iter().take(3)));
            std::fs::write(out.join(format!("{name}.ppm")), file)?;
        }
        plain.get_or_insert(picture);
    }
    Ok(())
}

fn main() -> ExitCode {
    match options().and_then(|options| run(&options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gallery: {error}");
            ExitCode::FAILURE
        }
    }
}
