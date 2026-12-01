use core::ffi::CStr;
use rustix::fs::{Access, access};

use crate::io::{write_stderr, write_stdout};

pub struct Config {
  pub image_path: &'static CStr,
  pub namespace: &'static str,
  pub blur: u32,
}

const HELP: &str = concat!(
  "Static wallpapers for Wayland\n\n",
  "Usage: rustbg [OPTIONS] IMAGE\n\n",
  "Arguments:\n",
  "  IMAGE                 Wallpaper image\n\n",
  "Options:\n",
  "  -n, --namespace NAME  Name for compositor layer rules [default: wallpaper]\n",
  "      --blur SIGMA      Gaussian blur in output pixels (0-1024, default 0 = off)\n",
  "  -h, --help            Show help\n",
);

fn invalid(message: &str) -> i32 {
  write_stderr(format_args!(
    "[rustbg] {message}\nUsage: rustbg [OPTIONS] IMAGE\nTry 'rustbg --help' for more information.\n"
  ));
  1
}

pub fn parse(mut args: impl Iterator<Item = &'static CStr>) -> Result<Config, i32> {
  let mut image_path = None;
  let mut namespace = "wallpaper";
  let mut blur = 0;
  let mut positional = false;
  while let Some(raw) = args.next() {
    let arg = raw
      .to_str()
      .map_err(|_| invalid("arguments must be UTF-8"))?;
    if !positional && arg == "--" {
      positional = true;
    } else if !positional && (arg == "--help" || arg.starts_with("-h")) {
      write_stdout(HELP);
      return Err(0);
    } else if !positional && arg.starts_with('-') && arg != "-" {
      let (option, attached) = if let Some(long) = arg.strip_prefix("--") {
        long
          .split_once('=')
          .map_or((long, None), |(k, v)| (k, Some(v)))
      } else if let Some(value) = arg.strip_prefix("-n") {
        ("namespace", (!value.is_empty()).then_some(value))
      } else {
        return Err(invalid("unknown option"));
      };
      if option != "namespace" && option != "blur" {
        return Err(invalid("unknown option"));
      }
      let value = match attached {
        Some(value) => value,
        None => args
          .next()
          .and_then(|arg| arg.to_str().ok())
          .filter(|value| !value.starts_with('-'))
          .ok_or_else(|| invalid("missing option value"))?,
      };
      if option == "blur" {
        blur = value
          .parse()
          .ok()
          .filter(|&n| n <= 1024)
          .ok_or_else(|| invalid("blur must be an integer between 0 and 1024"))?;
      } else {
        // The layer-shell request must fit the 256-byte message buffer.
        if value.is_empty() || value.len() > 227 {
          return Err(invalid("namespace must contain 1-227 bytes"));
        }
        namespace = value;
      }
    } else {
      if image_path.is_some() || arg.is_empty() {
        return Err(invalid("expected one image path"));
      }
      image_path = Some(raw);
    }
  }
  let image_path = image_path.ok_or_else(|| invalid("no image path supplied"))?;
  access(image_path, Access::EXISTS).map_err(|_| invalid("cannot open image file"))?;
  Ok(Config {
    image_path,
    namespace,
    blur,
  })
}
