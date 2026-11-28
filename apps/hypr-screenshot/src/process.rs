// SPDX-License-Identifier: MIT
use crate::image::Result;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
/// Own a process group so cancellation cannot target an unrelated application.
pub struct Job {
    child: Child,
    output: File,
    started: Instant,
    done: bool,
}
impl Job {
    pub fn ocr(image: &Path) -> Result<Self> {
        let output = tempfile::tempfile()?;
        let child = Command::new("timeout")
            .args(["--signal=KILL", "20s", "nice", "-n", "10", "tesseract"])
            .arg(image)
            .args(["stdout", "-l", "eng", "--psm", "11"])
            .env("OMP_THREAD_LIMIT", "1")
            .env_remove("LD_PRELOAD")
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Self {
            child,
            output,
            started: Instant::now(),
            done: false,
        })
    }
    pub fn poll(&mut self) -> Result<Option<String>> {
        match self.child.try_wait()? {
            Some(status) => {
                self.done = true;
                if !status.success() {
                    return Err("OCR failed. Check tesseract and tesseract-data-eng.".into());
                }
                self.output.seek(SeekFrom::Start(0))?;
                let mut bytes = Vec::new();
                self.output
                    .by_ref()
                    .take(1024 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() > 1024 * 1024 {
                    return Err("OCR text exceeds the clipboard limit; try a smaller crop.".into());
                }
                Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned()))
            }
            None => {
                if self.started.elapsed() > Duration::from_secs(20) {
                    return Err(
                        "OCR exceeded 20 seconds and was stopped; try a smaller crop.".into(),
                    );
                }
                Ok(None)
            }
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.done {
            // SAFETY: process_group(0) created a group owned by this unreaped child.
            // Its PID cannot be reused until wait; never signal any arbitrary PID.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}
/// Bounded short helper: no shell interpretation or persistent waiter thread.
pub fn run(command: &mut Command, seconds: u64) -> Result<()> {
    let mut child = command
        .env_remove("LD_PRELOAD")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err("Helper command failed".into())
            };
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            return Err("Helper command timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
pub fn copy(path: &Path, kind: &str) -> Result<()> {
    let file = File::open(path)?;
    // run() normally nulls stdin; wl-copy needs an explicit bounded file stream.
    let mut child = Command::new("timeout")
        .args(["--signal=KILL", "3s", "wl-copy", "--type", kind])
        .stdin(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("LD_PRELOAD")
        .spawn()?;
    if child.wait()?.success() {
        Ok(())
    } else {
        Err("Clipboard copy failed".into())
    }
}
pub fn notify(title: &str, message: &str) {
    let _ = run(
        Command::new("notify-send").args(["-a", "Screenshot", title, message]),
        2,
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_helper_timeout() {
        let before = Instant::now();
        assert!(run(Command::new("sleep").arg("5"), 0).is_err());
        assert!(before.elapsed() < Duration::from_secs(2))
    }
    #[test]
    fn helper_failure() {
        assert!(run(&mut Command::new("false"), 1).is_err())
    }
    #[test]
    fn cancelling_ocr_job_kills_and_reaps_its_group() {
        let child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let job = Job {
            child,
            output: tempfile::tempfile().unwrap(),
            started: Instant::now(),
            done: false,
        };
        drop(job);
        // Signal 0 only checks existence; no process is signalled here.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}
