//! Runs `giraffepath extract` the way the indexer does.

use std::io::Write;
use std::process::{Child, Command, Stdio};

fn start(mime: &str) -> Child {
    Command::new(env!("CARGO_BIN_EXE_giraffepath"))
        .args(["extract", mime])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn extracts_text_in_the_sandbox() {
    let mut child = start("text/html");
    let html = b"<html><head><title>Trip</title></head><body><p>Blueberries</p></body></html>";
    child.stdin.take().unwrap().write_all(html).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["Document"]["title"], "Trip");
    let text = json["Document"]["text"].as_str().unwrap();
    assert!(text.contains("Blueberries"));
}

#[cfg(target_os = "linux")]
#[test]
fn is_limited_before_reading_the_file() {
    let mut child = start("text/html");
    let read = |name: &str| {
        std::fs::read_to_string(format!("/proc/{}/{name}", child.id())).unwrap_or_default()
    };
    let is_zero = |limits: &str, name: &str| {
        limits
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .is_some_and(|line| line.split_whitespace().take(2).eq(["0", "0"]))
    };
    // It waits for stdin, which is still open. Landlock sets NoNewPrivs.
    let limited = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let limits = read("limits");
        is_zero(&limits, "Max file size")
            && is_zero(&limits, "Max core file size")
            && read("status").contains("NoNewPrivs:\t1")
    });
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(limited);
}
