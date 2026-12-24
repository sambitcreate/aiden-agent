//! rust-only: macOS starts a Finder app with a soft limit of 256 open files. Electron raises it
//! before anything runs (Node's `PlatformInit`), and so does `aiden-desktop`.

use std::process::Command;

#[test]
fn the_app_raises_a_finder_launch_s_open_file_limit() {
    // The self-check runs in `main` and ends before a profile or a window is touched.
    let output = Command::new("/bin/sh")
        .args(["-c", "ulimit -Sn 256; exec \"$0\" --unwind-check", env!("CARGO_BIN_EXE_aiden-desktop")])
        .output()
        .expect("run the self-check");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "{text}{}", String::from_utf8_lossy(&output.stderr));
    let limit = text.lines().find_map(|line| line.strip_prefix("open files: ")).expect("the limit");
    assert!(limit == "unlimited" || limit.parse::<u64>().is_ok_and(|limit| limit > 256), "{limit}");
}
