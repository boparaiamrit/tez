//! The keeper: a small process that starts the daemon and starts it again after a crash.
//!
//! The daemon restarts whatever it runs, but nothing restarted the daemon: when the computer ran out
//! of memory and it crashed, every site stayed down until the next sign-in. `tez start` now starts
//! the keeper, and the keeper starts the daemon.

use crate::util::R;
use crate::{api, daemon, paths};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

/// Seconds before each restart in a row: 10 tries in about 25 minutes, long enough for a memory
/// shortage to pass. Then tez stays stopped until `tez start`, never an endless loop.
const WAITS: [u64; 10] = [5, 10, 20, 40, 80, 160, 300, 300, 300, 300];
const HEALTHY: Duration = Duration::from_secs(600);

/// The exit code of an error the daemon reported itself, such as its port being in use. Windows'
/// Task Manager ends a process with it too, and that is somebody's decision.
const REFUSED: i32 = 1;

/// How one keeper behaves. Tests use short waits.
struct Keeper {
    /// Exists only while a restart is waiting. Whoever deletes it decides: the keeper, to start the
    /// daemon, or `tez stop` and `tez start`, to call the restart off.
    pending: PathBuf,
    log: PathBuf,
    /// The wait before each restart in a row; when they are used up the keeper gives up.
    waits: Vec<Duration>,
    /// A daemon that ran this long was healthy: its crash counts as the first one again.
    healthy: Duration,
}

impl Keeper {
    /// Start the daemon and keep it running. Returns when it was stopped, could not start, or
    /// crashed too often.
    fn keep(&self, mut start: impl FnMut() -> io::Result<Child>, another_runs: impl Fn() -> bool) {
        let mut crashes = 0;
        loop {
            let began = Instant::now();
            let (code, how) = match start().and_then(|mut child| child.wait()) {
                Ok(status) => (status.code(), status.to_string()),
                Err(e) => (Some(REFUSED), e.to_string()),
            };
            if began.elapsed() >= self.healthy { crashes = 0; }
            if code == Some(0) { return; }
            if code == Some(REFUSED) && crashes == 0 { self.note(&format!("tez ended ({how})")); return; }
            let Some(wait) = self.waits.get(crashes) else {
                self.note(&format!("tez crashed again ({how}); it stays stopped until `tez start`"));
                return;
            };
            crashes += 1;
            self.note(&format!("tez crashed ({how}); starting it again in {} s", wait.as_secs()));
            if !self.wait_to_restart(*wait) || another_runs() { return; }
        }
    }

    /// False when the restart was called off. Only a missing file means that: any other error
    /// (memory may still be short) must not leave tez stopped.
    fn wait_to_restart(&self, wait: Duration) -> bool {
        if std::fs::write(&self.pending, std::process::id().to_string()).is_err() { std::thread::sleep(wait); return true; }
        let until = Instant::now() + wait;
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            if matches!(self.pending.try_exists(), Ok(false)) { return false; }
            std::thread::sleep(left.min(Duration::from_millis(250)));
        }
        !matches!(std::fs::remove_file(&self.pending), Err(e) if e.kind() == io::ErrorKind::NotFound)
    }

    /// A line in the daemon's log. Never fails: a full disk must not end the keeper.
    fn note(&self, text: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log) {
            let _ = writeln!(f, "==== tez: {text} at {} UTC ====", crate::util::utc_now());
        }
    }
}

/// Call off a restart that is waiting. True when there was one.
fn cancel(pending: &Path) -> bool { std::fs::remove_file(pending).is_ok() }

fn pending() -> PathBuf { paths::run_dir().join("restart-pending") }

/// `tez stop` and `tez start` take over from a keeper that is waiting to restart the daemon.
pub fn call_off() -> bool { cancel(&pending()) }

/// `tez keeper`: what `tez start` leaves running in the background.
pub fn run() -> R<()> {
    paths::ensure_dirs()?;
    let keeper = Keeper { pending: pending(), log: daemon::log_path("daemon"), waits: WAITS.map(Duration::from_secs).to_vec(), healthy: HEALTHY };
    keeper.keep(|| daemon::launch("daemon"), api::running);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::Hidden;
    use std::cell::Cell;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    const CRASH: i32 = 9;

    /// A real process that exits with `code`.
    fn exits(code: i32) -> io::Result<Child> {
        let mut cmd = if cfg!(windows) { Command::new(crate::paths::system32("cmd.exe")) } else { Command::new("sh") };
        cmd.args([if cfg!(windows) { "/c" } else { "-c" }, &format!("exit {code}")]);
        cmd.hidden().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    }

    fn keeper(name: &str, waits: usize) -> Keeper {
        let dir = std::env::temp_dir().join(format!("tez-keeper-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Keeper { pending: dir.join("restart-pending"), log: dir.join("daemon.log"), waits: vec![Duration::from_millis(20); waits], healthy: Duration::from_secs(600) }
    }

    /// How often the daemon was started when its runs end with `codes` (then with 0).
    fn starts(k: &Keeper, codes: &[i32]) -> usize {
        let n = Cell::new(0);
        k.keep(|| { let i = n.get(); n.set(i + 1); exits(codes.get(i).copied().unwrap_or(0)) }, || false);
        assert!(!k.pending.exists(), "a finished keeper left its restart waiting");
        clean(k);
        n.get()
    }

    fn clean(k: &Keeper) { let _ = std::fs::remove_dir_all(k.pending.parent().unwrap()); }

    #[test]
    fn a_crashed_daemon_starts_again() {
        assert_eq!(starts(&keeper("crash", 3), &[CRASH, CRASH]), 3);
    }

    #[test]
    fn a_stopped_daemon_stays_stopped() {
        assert_eq!(starts(&keeper("stop", 3), &[0, CRASH]), 1);
    }

    #[test]
    fn a_daemon_that_cannot_start_is_not_retried() {
        // Exit code 1 is an error it reported itself, such as its port being in use.
        assert_eq!(starts(&keeper("refused", 3), &[1, CRASH]), 1);
    }

    #[test]
    fn a_failed_start_after_a_crash_is_tried_again() {
        // Memory is often still short right after the crash, so the first restart can fail.
        assert_eq!(starts(&keeper("still-short", 3), &[CRASH, 1]), 3);
    }

    #[test]
    fn a_program_that_will_not_launch_after_a_crash_is_tried_again() {
        let k = keeper("no-launch", 3);
        let n = Cell::new(0);
        k.keep(|| { n.set(n.get() + 1); match n.get() { 1 => exits(CRASH), 2 => Err(io::Error::other("the paging file is too small")), _ => exits(0) } }, || false);
        clean(&k);
        assert_eq!(n.get(), 3);
    }

    #[test]
    fn it_gives_up_when_the_daemon_keeps_crashing() {
        assert_eq!(starts(&keeper("give-up", 3), &[CRASH; 20]), 4);
    }

    #[test]
    fn a_healthy_run_makes_the_next_crash_the_first_one() {
        let k = Keeper { healthy: Duration::ZERO, ..keeper("healthy", 2) };
        assert_eq!(starts(&k, &[CRASH; 5]), 6);
    }

    #[test]
    fn a_restart_can_be_called_off_while_it_waits() {
        let k = Keeper { waits: vec![Duration::from_secs(30)], ..keeper("cancel", 1) };
        let pending = k.pending.clone();
        let stopper = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until { if cancel(&pending) { return true; } std::thread::sleep(Duration::from_millis(10)); }
            false
        });
        let t = Instant::now();
        assert_eq!(starts(&k, &[CRASH]), 1);
        assert!(stopper.join().unwrap(), "there was no waiting restart to call off");
        assert!(t.elapsed() < Duration::from_secs(5), "the keeper went on waiting for {:?}", t.elapsed());
    }

    #[test]
    fn another_running_tez_is_left_alone() {
        let (k, n) = (keeper("another", 3), Cell::new(0));
        k.keep(|| { n.set(n.get() + 1); exits(CRASH) }, || n.get() == 2);
        clean(&k);
        assert_eq!(n.get(), 2, "one restart, then another tez was running");
    }

    #[test]
    fn a_crash_is_written_in_the_log() {
        let k = keeper("log", 1);
        k.keep(|| exits(CRASH), || false);
        let log = std::fs::read_to_string(&k.log).unwrap();
        clean(&k);
        assert!(log.contains("tez crashed (") && log.contains("starting it again in"), "{log}");
        assert!(log.contains("it stays stopped until `tez start`"), "{log}");
    }

    #[test]
    fn nothing_to_call_off_when_no_restart_waits() {
        let k = keeper("idle", 1);
        let called_off = cancel(&k.pending);
        clean(&k);
        assert!(!called_off);
    }
}
