//! A job object ends the processes of View 2 with the app, also when the app
//! crashes or one of them hangs in a graphics call. Windows does that when the
//! last handle to the job closes, and only the app holds one.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::core::PCWSTR;

pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> windows::core::Result<Self> {
        // Without security attributes, no other process inherits the handle.
        let job = unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null())?;
            Self(OwnedHandle::from_raw_handle(handle.0))
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
        }
        Ok(job)
    }

    pub fn add(&self, child: &Child) -> windows::core::Result<()> {
        unsafe { AssignProcessToJobObject(self.handle(), HANDLE(child.as_raw_handle())) }
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    use super::*;

    #[test]
    fn closing_the_job_ends_a_process_that_would_stay() {
        let job = Job::new().unwrap();
        // A process that inherited the handle would keep the job open.
        let mut flags = 0;
        unsafe { GetHandleInformation(job.handle(), &mut flags) }.unwrap();
        assert_eq!(flags & HANDLE_FLAG_INHERIT.0, 0);
        // It waits for a key that never comes.
        let mut child = Command::new("cmd")
            .args(["/c", "pause"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .unwrap();
        job.add(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        // This is what Windows does when the app ends.
        drop(job);
        let ended = (0..250).any(|_| {
            thread::sleep(Duration::from_millis(20));
            child.try_wait().unwrap().is_some()
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended, "the process outlived the job");
    }
}
