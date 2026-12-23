//! How many megapixels of each format are decoded in a second, with one page at a time and under load.
//!
//! The files are in memory, so the disk does not count. See `docs/dev/benchmarks.md`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Write, stdout};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{available_parallelism, scope};
use std::time::{Duration, Instant};

use lukisan::Error;
use lukisan::gambaran::{GambaranImage, encode_libaom, encode_webp};
use lukisan::libaom::LibaomOptions;
use lukisan::webp::WebpOptions;
use nmanga_image::codec::{self, Image, ImageError, JxlTarget};

const HELP: &str = "\
cargo bench -p nmanga-image -- [OPTIONS] [FOLDER]

FOLDER         Decode the images of this folder instead of drawn ones, needs a full path
--threads 1,4  How many pages at once, one column for each (one, and one for each core)
--seconds 1    How long to measure each number";

/// How many files of each format are used from a folder, as they stay in memory.
const FILES: usize = 16;

struct File {
    megapixels: f64,
    data: Vec<u8>,
}

/// The megapixels per second of `threads` pages at once, started again and again for `time`.
fn measure(files: &[File], threads: usize, time: Duration) -> Result<f64, ImageError> {
    let next = AtomicUsize::new(0);
    scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let start = Instant::now();
                    let mut megapixels = 0.0;
                    while start.elapsed() < time {
                        let file = &files[next.fetch_add(1, Ordering::Relaxed) % files.len()];
                        codec::open_bytes(file.data.clone())?.load()?;
                        megapixels += file.megapixels;
                    }
                    // By its own time, so that waiting for the last page of another one is not counted.
                    Ok(megapixels / start.elapsed().as_secs_f64())
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("a worker panicked"))
            .sum()
    })
}

fn cores() -> usize {
    available_parallelism().map_or(1, |cores| cores.get())
}

/// A page with lines, screentone, a gradient, and the grain of a scan. Without the grain a PNG would
/// repeat itself so much that it is decoded many times faster than a real one.
fn drawn(color: bool) -> Result<Image, ImageError> {
    let (width, height) = (1600, 2400);
    let shade = |x: usize, y: usize| -> usize {
        let (panel_x, panel_y) = (x % 800, y % 600);
        if panel_x < 12 || panel_y < 12 {
            return 255;
        }
        if panel_x < 18 || panel_y < 18 {
            return 17;
        }
        match (x / 800 + y / 600 * 2) % 4 {
            // Something like text.
            0 if panel_y % 24 < 14 && (panel_x * 7 + panel_y / 24 * 31) % 23 < 9 => 17,
            0 => 238,
            // Dots.
            1 if (x % 8).abs_diff(4).pow(2) + (y % 8).abs_diff(4).pow(2) < 7 => 34,
            1 => 238,
            2 => 17 + panel_x * 13 / 800 * 17,
            _ if (x * x / 97 + y * y / 53) % 160 < 9 => 17,
            _ => 238,
        }
    };
    let mut data = format!("P{} {width} {height} 255\n", if color { 6 } else { 5 }).into_bytes();
    let mut grain = 1u64;
    for y in 0..height {
        for x in 0..width {
            // The same grain in every run.
            grain = grain
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let shade = shade(x, y).saturating_sub((grain >> 62) as usize);
            if color {
                data.extend([shade as u8, (shade * 4 / 5) as u8, (shade * 3 / 5) as u8]);
            } else {
                data.push(shade as u8);
            }
        }
    }
    codec::open_bytes(data)
}

fn file(data: Vec<u8>) -> Result<File, ImageError> {
    let (width, height) = codec::open_bytes(data.clone())?.size();
    Ok(File {
        megapixels: f64::from(width) * f64::from(height) / 1e6,
        data,
    })
}

/// The image in every format. JPEG has quality 95, JPEG XL distance 1, WebP and AVIF their defaults.
fn encoded(image: &Image) -> Result<Vec<(String, Vec<File>)>, ImageError> {
    let encode = |encoder: fn(GambaranImage) -> Result<Vec<u8>, Error>| {
        let (_, planes, _) = image.plane_handles()?;
        Ok::<_, ImageError>(encoder(GambaranImage::from_raster(&planes[0]))?)
    };
    let jxl = |distance| codec::encode_jxl(image, JxlTarget::Distance(distance), 4, cores());
    [
        ("png", codec::encode_png(image)?),
        ("jpeg", codec::encode_jpeg(image, 95, false)?),
        (
            "webp",
            encode(|image| encode_webp(image, &WebpOptions::default()))?,
        ),
        (
            "avif",
            encode(|image| encode_libaom(image, &LibaomOptions::default()))?,
        ),
        ("jxl", jxl(1.0)?),
        ("jxl lossless", jxl(0.0)?),
    ]
    .into_iter()
    .map(|(name, data)| Ok((name.to_owned(), vec![file(data)?])))
    .collect()
}

/// The images of a folder by extension, with files from all over it. Others are left out.
fn from_folder(folder: &Path) -> std::io::Result<Vec<(String, Vec<File>)>> {
    let mut formats: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if codec::open(&path).is_ok() {
            let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
            let format = extension.to_string_lossy().into_owned();
            formats.entry(format).or_default().push(path);
        }
    }
    let mut rows = Vec::new();
    for (format, mut paths) in formats {
        paths.sort();
        let count = paths.len().min(FILES);
        let mut files = Vec::new();
        for at in 0..count {
            let data = fs::read(&paths[at * paths.len() / count])?;
            files.extend(file(data));
        }
        rows.push((format, files));
    }
    Ok(rows)
}

struct Options {
    folder: Option<PathBuf>,
    threads: Vec<usize>,
    time: Duration,
}

fn options() -> Option<Options> {
    let mut options = Options {
        folder: None,
        threads: vec![1, cores()],
        time: Duration::from_secs(1),
    };
    options.threads.dedup();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            // Cargo adds this one.
            "--bench" => {}
            "--threads" => {
                let threads: Result<Vec<usize>, _> =
                    arguments.next()?.split(',').map(str::parse).collect();
                options.threads = threads.ok().filter(|threads| !threads.contains(&0))?;
            }
            "--seconds" => {
                let seconds = arguments.next()?.parse().ok()?;
                let time = Duration::try_from_secs_f64(seconds).ok()?;
                options.time = Some(time).filter(|time| !time.is_zero())?;
            }
            // Cargo starts this in the folder of the crate, so a relative path is not found.
            folder if Path::new(folder).is_dir() => options.folder = Some(folder.into()),
            _ => return None,
        }
    }
    Some(options)
}

fn table(title: &str, rows: &[(String, Vec<File>)], options: &Options) {
    println!("\n{title}\n");
    print!("{:<14}{:>10}{:>10}", "MPx/s", "MPx", "MB");
    for threads in &options.threads {
        print!("{:>14}", format!("{threads} at once"));
    }
    println!();
    for (name, files) in rows {
        let megapixels: f64 = files.iter().map(|file| file.megapixels).sum();
        let bytes: usize = files.iter().map(|file| file.data.len()).sum();
        let count = files.len() as f64;
        print!(
            "{name:<14}{:>10.1}{:>10.2}",
            megapixels / count,
            bytes as f64 / 1e6 / count
        );
        for &threads in &options.threads {
            let _ = stdout().flush();
            match measure(files, threads, options.time) {
                Ok(speed) => print!("{speed:>14.0}"),
                Err(error) => {
                    print!("  {error}");
                    break;
                }
            }
        }
        println!();
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(options) = options() else {
        eprintln!("{HELP}");
        exit(2);
    };
    if let Some(folder) = &options.folder {
        let rows = from_folder(folder)?;
        if rows.is_empty() {
            return Err(format!("there are no images in {}", folder.display()).into());
        }
        table(&folder.display().to_string(), &rows, &options);
    } else {
        table("A drawn page in gray", &encoded(&drawn(false)?)?, &options);
        table("A drawn page in color", &encoded(&drawn(true)?)?, &options);
    }
    Ok(())
}
