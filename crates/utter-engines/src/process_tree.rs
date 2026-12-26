//! A child process together with the processes it starts, so stopping it stops them all. On
//! Windows a Job Object holds the child from its first instruction: `claude.cmd`, as npm
//! installs Claude Code, runs `cmd.exe`, which runs `node`, and killing `cmd.exe` alone would
//! leave `node` running. Elsewhere the child is stopped alone.

use std::io;
use std::process::{Child, Command, ExitStatus};

/// A started child; on Windows, with the job that holds it and every process it starts, ended
/// when this value is dropped.
#[derive(Debug)]
pub struct Tree {
    child: Child,
    #[cfg(windows)]
    job: Job,
}

impl Tree {
    /// Starts `command`, on Windows with no console window and inside a job before it runs a
    /// single instruction, so nothing it starts escapes the job.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            command.creation_flags(CREATE_NO_WINDOW.0 | CREATE_SUSPENDED.0);
            let mut child = command.spawn()?;
            let held = Job::kill_on_close().and_then(|job| {
                job.hold(&child)?;
                resume(child.id())?;
                Ok(job)
            });
            match held {
                Ok(job) => Ok(Self { child, job }),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(error)
                }
            }
        }
        #[cfg(not(windows))]
        {
            Ok(Self {
                child: command.spawn()?,
            })
        }
    }

    /// The child, for its pipes.
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// The child's exit status once it has exited.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Stops the child and, on Windows, every process it started, then waits for the child.
    pub fn kill(&mut self) {
        #[cfg(windows)]
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
pub use windows_job::Job;
#[cfg(windows)]
use windows_job::resume;

#[cfg(windows)]
mod windows_job {
    //! The Job Object, and resuming a process started suspended.

    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    /// A Job Object with kill-on-close: every process in it ends when its handle closes, when
    /// this value is dropped or the app's process ends, however it ends.
    #[derive(Debug)]
    pub struct Job(HANDLE);

    // SAFETY: a Job Object handle may be used and closed from any thread.
    unsafe impl Send for Job {}

    impl Job {
        /// An empty job with kill-on-close.
        pub fn kill_on_close() -> io::Result<Self> {
            // SAFETY: plain Win32 calls; the handle is owned by the returned value, and `info`
            // is the structure JobObjectExtendedLimitInformation names, at its own size.
            unsafe {
                let job = Self(CreateJobObjectW(None, None)?);
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                        .map_err(io::Error::other)?,
                )?;
                Ok(job)
            }
        }

        /// A job with kill-on-close holding `child`.
        pub fn holding(child: &Child) -> io::Result<Self> {
            let job = Self::kill_on_close()?;
            job.hold(child)?;
            Ok(job)
        }

        /// Puts `child` in the job; the processes it starts from then on are in it too.
        pub fn hold(&self, child: &Child) -> io::Result<()> {
            // SAFETY: the job handle is open while `self` lives, and `child`'s handle while it
            // is borrowed.
            unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle()))? };
            Ok(())
        }

        /// Ends every process in the job now.
        pub fn terminate(&self) {
            // SAFETY: the job handle is open while `self` lives.
            let _ = unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateJobObjectW and is closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Resumes the threads of process `pid`, started suspended: its first thread, the only one
    /// a suspended process has.
    pub fn resume(pid: u32) -> io::Result<()> {
        let mut entry = THREADENTRY32 {
            dwSize: u32::try_from(size_of::<THREADENTRY32>()).map_err(io::Error::other)?,
            ..THREADENTRY32::default()
        };
        let mut resumed = false;
        // SAFETY: each handle is owned by an OwnedHandle that closes it once; `entry` has its
        // size in `dwSize`, as Thread32First and Thread32Next require.
        unsafe {
            let owned_snapshot =
                OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?.0);
            let snapshot = HANDLE(owned_snapshot.as_raw_handle());
            let mut found = Thread32First(snapshot, &raw mut entry).is_ok();
            while found {
                if entry.th32OwnerProcessID == pid {
                    let thread = OwnedHandle::from_raw_handle(
                        OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID)?.0,
                    );
                    if ResumeThread(HANDLE(thread.as_raw_handle())) == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    resumed = true;
                }
                found = Thread32Next(snapshot, &raw mut entry).is_ok();
            }
        }
        if resumed {
            Ok(())
        } else {
            Err(io::Error::other(
                "its first thread was not found to start it",
            ))
        }
    }
}
