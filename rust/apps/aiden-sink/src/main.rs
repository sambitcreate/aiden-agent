//! `aiden-sink`: renders one story offscreen to a PNG. Only `--page` opens a window.
//!
//! ```text
//! aiden-sink --list
//! aiden-sink --page   # the interactive page, in a window (development only)
//! aiden-sink --story KEY [--variant aiden-light-14] --snap OUT.png [--settle] [--crop KEY]
//! aiden-sink --story KEY [--variant ...] --tree   # prints the accessibility tree JSON
//! ```

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use aiden_sink::snap::{self, SCALE};
use aiden_sink::{STORIES, Variant, story};

struct Args {
    list: bool,
    page: bool,
    story: Option<String>,
    variant: Variant,
    snap: Option<PathBuf>,
    settle: bool,
    crop: Option<String>,
    tree: bool,
}

fn parse() -> Result<Args, String> {
    let mut args = Args {
        list: false,
        page: false,
        story: None,
        variant: Variant::DEFAULT,
        snap: None,
        settle: false,
        crop: None,
        tree: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--list" => args.list = true,
            "--page" => args.page = true,
            "--story" => args.story = Some(value("--story")?),
            "--variant" => {
                let name = value("--variant")?;
                args.variant = Variant::parse(&name).ok_or_else(|| format!("unknown variant {name}"))?;
            }
            "--snap" => args.snap = Some(PathBuf::from(value("--snap")?)),
            "--settle" => args.settle = true,
            "--crop" => args.crop = Some(value("--crop")?),
            "--tree" => args.tree = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

const USAGE: &str = "usage: aiden-sink --list | --page | --story KEY [--variant aiden-light-14] (--snap OUT.png [--settle] [--crop KEY] | --tree)";

fn main() -> ExitCode {
    let args = match parse() {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("{message}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.page {
        aiden_sink::page::run();
        return ExitCode::SUCCESS;
    }
    if args.list {
        for s in STORIES {
            println!("{}\t{}{}", s.key, s.title, if s.rune_only { "\t(rune only)" } else { "" });
        }
        return ExitCode::SUCCESS;
    }
    let Some(key) = args.story else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(index) = story(&key) else {
        eprintln!("unknown story {key}; see --list");
        return ExitCode::from(2);
    };
    let mut rt = snap::mount(index, args.variant);
    if args.settle {
        snap::settle(&mut rt);
    }
    if args.tree {
        println!("{}", rt.accessibility_json());
        return ExitCode::SUCCESS;
    }
    let Some(out) = args.snap else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let viewport = aiden_sink::stories::story_viewport(index);
    let Some(image) = snap::render(&mut rt, viewport) else {
        eprintln!("no GPU adapter: nothing rendered");
        return ExitCode::from(1);
    };
    let image = match args.crop.as_deref() {
        Some(crop) => match snap::rect_of(&rt, crop) {
            Some(rect) => image.crop(rect, SCALE),
            None => {
                eprintln!("no element keyed {crop}");
                return ExitCode::from(2);
            }
        },
        None => image,
    };
    match image.write_png(&out) {
        Ok(()) => {
            println!("{}", out.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("could not write {}: {err}", out.display());
            ExitCode::from(1)
        }
    }
}
