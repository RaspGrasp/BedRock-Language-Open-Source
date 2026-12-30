//! Deprecated shim: brc3 → brcx (removed in BedRock 5.0.0)
use std::env;
use std::process::{self, Command};

fn main() {
    eprintln!("warning: `brc3` is deprecated in BedRock 4.0.0 and will be removed in 5.0.0.");
    eprintln!("         Use `brcx` instead. See: https://github.com/RaspGrasp/BedRock-Language-Open-Source");
    eprintln!();

    let mut args = env::args().skip(1);
    // Prefer brcx next to this binary, then PATH
    let exe = env::current_exe().ok();
    let sibling = exe.as_ref().and_then(|p| {
        let dir = p.parent()?;
        let cand = dir.join("brcx");
        if cand.exists() {
            Some(cand)
        } else {
            #[cfg(windows)]
            {
                let cand = dir.join("brcx.exe");
                if cand.exists() {
                    return Some(cand);
                }
            }
            None
        }
    });

    let status = if let Some(path) = sibling {
        Command::new(path).args(args).status()
    } else {
        Command::new("brcx").args(args).status()
    };

    match status {
        Ok(st) => process::exit(st.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("error: failed to launch `brcx`: {e}");
            eprintln!("       install/build brcx and ensure it is on PATH");
            process::exit(127);
        }
    }
}
