//! What is in a .riv file, what it looks like, and what playing it costs.
//! `look <folder of smooth-rive.dll> <file.riv> [card] [stretch] [size] [out.bmp] [name=value ...]`
use smooth_rive::{Act, Theatre};
use std::time::Instant;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn memory() -> usize {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&m) as u32;
    // SAFETY: the extended counters begin with the plain ones, and `size` says which these are.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(), size).ok() };
    m.PrivateUsage >> 20
}

/// Milliseconds of work of all threads together.
fn work() -> f64 {
    let mut t = [windows::Win32::Foundation::FILETIME::default(); 4];
    let [made, gone, kernel, user] = &mut t;
    // SAFETY: four places to write to.
    unsafe { GetProcessTimes(GetCurrentProcess(), made, gone, kernel, user).ok() };
    t[2..].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e4).sum()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let card = args.iter().any(|a| a == "card");
    let size: u32 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(64);
    println!("before: {} MB", memory());
    let t = Instant::now();
    let house = Theatre::open(args[0].as_ref(), card).expect("no player");
    println!("opened in {:?}: {} MB", t.elapsed(), memory());
    let t = Instant::now();
    let act = Act::new(&house, &std::fs::read(&args[1]).expect("no such file"), None, None, args.iter().any(|a| a == "stretch")).expect("not a file the player can read");
    println!("read in {:?}: {} MB, {:?}", t.elapsed(), memory(), act.size());
    for fact in act.describe() {
        println!("  {fact:?}");
    }
    for (name, v) in args.iter().filter_map(|a| a.split_once('=')) {
        let taken = v.parse().is_ok_and(|v| act.number(name, v))
            || v.parse().is_ok_and(|v| act.switch(name, v))
            || v.strip_prefix('#').and_then(|v| u32::from_str_radix(v, 16).ok()).is_some_and(|v| act.color(name, v))
            || act.text(name, v)
            || act.fire(name);
        println!("  {name}={v}: {taken}");
    }
    let mut px = Vec::new();
    let (mut first, mut rest, mut worst) = (0.0, 0.0f64, 0.0f64);
    let (mut moved, mut before) = (0, 0.0);
    for i in 0..120 {
        let t = Instant::now();
        act.step(1.0 / 60.0);
        px = act.pixels(size, size, 1.0).expect("no picture");
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if i == 0 {
            (first, before) = (ms, work())
        } else {
            (rest, worst) = (rest + ms, worst.max(ms))
        }
        moved += act.moving() as u32;
        for e in act.events() {
            println!("  event {e}");
        }
    }
    let seen = px.chunks(4).filter(|p| p[3] > 0).count() * 100 / (size * size) as usize;
    println!("first picture {first:.1} ms, then {:.2} ms, worst {worst:.1}, {:.2} ms of work; moving in {moved} of 120; {seen}% covered; {} MB", rest / 119.0, (work() - before) / 119.0, memory());
    if let Some(out) = args.iter().find(|a| a.ends_with(".bmp")) {
        let mut b = b"BM".to_vec();
        for v in [54 + px.len() as u32, 0, 54, 40, size, (-(size as i32)) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            b.extend(v.to_le_bytes());
        }
        // On grey, so that light and dark both show.
        b.extend(px.chunks(4).flat_map(|p| [0, 1, 2].map(|i| (p[i] as u32 + 128 * (255 - p[3] as u32) / 255).min(255) as u8).into_iter().chain([255])));
        std::fs::write(out, b).expect("cannot write");
    }
    drop((act, house));
    println!("closed: {} MB", memory());
}
