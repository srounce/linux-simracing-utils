//! Programs the core starts and waits for, which end when the run is stopped.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::frontend::Cancelled;
use crate::stop::{Stop, POLL};

/// How long a stopped program gets to clean up and exit before it is killed.
pub const GRACE: Duration = Duration::from_secs(3);

/// The process groups of the programs that are running now.
static GROUPS: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

fn groups() -> std::sync::MutexGuard<'static, Vec<libc::pid_t>> {
    GROUPS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sends `signal` to every program a stoppable run has going. They are in
/// process groups of their own, so a signal from the terminal for the front
/// end does not reach them. For a front end that is about to end itself.
pub fn signal_all(signal: libc::c_int) {
    for group in groups().iter() {
        // SAFETY: a group is listed only while its leader is unreaped.
        unsafe { libc::kill(-group, signal) };
    }
}

/// A program that was started and not yet waited for.
pub struct Running {
    child: Child,
    /// It leads a process group of its own, which signals go to.
    group: bool,
}

impl Running {
    /// Starts `cmd`. With a stop that can be raised it gets a process group
    /// of its own, so that everything it starts can be ended with it.
    pub fn spawn(cmd: &mut Command, stop: &Stop) -> io::Result<Self> {
        let group = stop.can_be_raised();
        if group {
            cmd.process_group(0);
            // Off the terminal's foreground group, a program that sets the
            // terminal's modes would be suspended by SIGTTOU.
            unsafe {
                cmd.pre_exec(|| {
                    libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                    Ok(())
                });
            }
        }
        // Listed under the lock, so `signal_all` never misses a started one.
        let mut groups = groups();
        let child = cmd.spawn()?;
        if group {
            groups.push(child.id() as libc::pid_t);
        }
        Ok(Self { child, group })
    }

    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    fn pid(&self) -> libc::pid_t {
        self.child.id() as libc::pid_t
    }

    /// To the whole group when it has one, else to the program alone.
    pub fn signal(&self, signal: libc::c_int) {
        let target = if self.group { -self.pid() } else { self.pid() };
        // SAFETY: the child is unreaped, or its group is checked by the caller.
        unsafe { libc::kill(target, signal) };
    }

    /// Whether anything in the group is left, the program itself included.
    fn group_alive(&self) -> bool {
        // SAFETY: signal 0 only checks that the group has a member.
        self.group && unsafe { libc::kill(-self.pid(), 0) } == 0
    }

    /// Waits for a program that was told to end, and for what it started.
    /// What is left at `deadline` is killed.
    pub fn end(&mut self, deadline: Instant) -> io::Result<ExitStatus> {
        let mut status = None;
        loop {
            if status.is_none() {
                status = self.child.try_wait()?;
            }
            if status.is_some() && !self.group_alive() {
                break;
            }
            if Instant::now() >= deadline {
                self.signal(libc::SIGKILL);
                break;
            }
            thread::sleep(POLL);
        }
        match status {
            Some(status) => Ok(status),
            None => self.child.wait(),
        }
    }

    /// Waits for the program to exit. A stop ends it first: SIGTERM, then
    /// SIGKILL for what is left after `GRACE`.
    pub fn wait(&mut self, stop: &Stop) -> io::Result<Result<ExitStatus, Cancelled>> {
        if !stop.can_be_raised() {
            return self.child.wait().map(Ok);
        }
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(Ok(status));
            }
            if stop.raised() {
                self.signal(libc::SIGTERM);
                self.end(Instant::now() + GRACE)?;
                return Ok(Err(Cancelled));
            }
            thread::sleep(POLL);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.group {
            let pid = self.pid();
            groups().retain(|group| *group != pid);
        }
    }
}

/// `Command::status` that a stop cuts short.
pub fn status(cmd: &mut Command, stop: &Stop) -> io::Result<Result<ExitStatus, Cancelled>> {
    if stop.raised() {
        return Ok(Err(Cancelled));
    }
    Running::spawn(cmd, stop)?.wait(stop)
}

/// Runs `cmd` for at most `limit`, then kills it. `None` when it was killed.
pub fn status_within(cmd: &mut Command, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(POLL);
    }
    let _ = child.kill();
    child.wait()?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Stdio;

    use super::*;

    fn raise_after(stop: &Stop, time: Duration) {
        let stop = stop.clone();
        thread::spawn(move || {
            thread::sleep(time);
            stop.raise();
        });
    }

    fn alive(pid: libc::pid_t) -> bool {
        // A killed process that nobody has reaped yet still answers signal 0.
        let state = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let zombie = state
            .rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z'));
        unsafe { libc::kill(pid, 0) == 0 && !zombie }
    }

    /// The pid a script wrote to `file`, once it is there.
    fn pid_in(file: &Path) -> libc::pid_t {
        for _ in 0..500 {
            if let Some(pid) = fs::read_to_string(file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{} was never written", file.display());
    }

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]).stdin(Stdio::null());
        cmd
    }

    #[test]
    fn a_program_runs_to_its_end_without_a_stop() {
        for stop in [Stop::never(), Stop::new()] {
            let status = status(&mut sh("exit 3"), &stop).unwrap().unwrap();
            assert_eq!(status.code(), Some(3));
        }
    }

    #[test]
    fn nothing_is_started_once_the_stop_is_raised() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::new();
        stop.raise();
        let mut cmd = sh("touch started");
        cmd.current_dir(dir.path());
        assert_eq!(status(&mut cmd, &stop).unwrap(), Err(Cancelled));
        assert!(!dir.path().join("started").exists());
    }

    #[test]
    fn a_stop_ends_a_long_running_program_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::new();
        raise_after(&stop, Duration::from_millis(300));

        let mut cmd = sh("sleep 60 & echo $! > child.pid; sleep 60");
        cmd.current_dir(dir.path());
        let started = Instant::now();
        assert_eq!(status(&mut cmd, &stop).unwrap(), Err(Cancelled));
        assert!(started.elapsed() < GRACE, "{:?}", started.elapsed());
        assert!(!alive(pid_in(&dir.path().join("child.pid"))));
    }

    #[test]
    fn a_program_that_ignores_sigterm_is_killed_after_the_grace() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::new();
        raise_after(&stop, Duration::from_millis(300));

        // The shell and the sleep it starts both ignore SIGTERM.
        let mut cmd = sh("trap '' TERM; echo $$ > shell.pid; sleep 60 & echo $! > child.pid; wait");
        cmd.current_dir(dir.path());
        let started = Instant::now();
        assert_eq!(status(&mut cmd, &stop).unwrap(), Err(Cancelled));
        let took = started.elapsed();
        assert!(took >= GRACE && took < GRACE + Duration::from_secs(2));

        let child = pid_in(&dir.path().join("child.pid"));
        for _ in 0..100 {
            if !alive(child) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(child));
        assert!(!alive(pid_in(&dir.path().join("shell.pid"))));
    }

    #[test]
    fn a_program_past_its_time_limit_is_killed() {
        let quick = status_within(&mut sh("exit 0"), Duration::from_secs(5)).unwrap();
        assert!(quick.is_some_and(|status| status.success()));
        let slow = status_within(&mut sh("sleep 60"), Duration::from_millis(200)).unwrap();
        assert!(slow.is_none());
    }
}
