use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    process::Stdio,
    ptr::null,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
};
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
    Threading::{GetCurrentProcess, CREATE_NO_WINDOW},
};

const START: u8 = 1;

// The bridge waits on its stdin until the job contains it. If the parent dies before assignment,
// the pipe closes without allowing a CLI process to start.
pub async fn start(child: &mut Child, input: &[u8]) -> io::Result<OwnedHandle> {
    let (job, mut stdin) = start_setup(child).await?;
    stdin.write_all(input).await?;
    Ok(job)
}

/// Attaches `child` to an unnamed Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so dropping the returned handle terminates the tree.
pub(crate) fn attach_kill_on_close_job(
    child: &Child,
    missing_err: &str,
) -> io::Result<OwnedHandle> {
    // SAFETY: null security attributes and a null name are documented inputs (default
    // descriptor, unnamed job); the returned handle is checked for null below.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // The unnamed job handle is not inheritable. Dropping it also covers forced server exit.
    // SAFETY: `raw` is a non-null job handle we just created and nothing else owns or closes it.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is a live job handle, and the pointer/size pair describes `limits`, a
    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION matching the JobObjectExtendedLimitInformation class.
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let handle = child
        .raw_handle()
        .ok_or_else(|| io::Error::other(missing_err))?;
    // SAFETY: `job` is a live job handle; `handle` is the child's process handle, which tokio
    // keeps open while `child` has not been reaped.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// Setup retains this same owned pipe so a login code can reach the contained CLI.
pub async fn start_setup(child: &mut Child) -> io::Result<(OwnedHandle, ChildStdin)> {
    let job = attach_kill_on_close_job(child, "Missing bridge process")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Missing bridge stdin"))?;
    stdin.write_all(&[START]).await?;
    Ok((job, stdin))
}

pub async fn await_launch() -> io::Result<tokio::fs::File> {
    // Read only the launch byte, without stdio's read-ahead. A setup worker can
    // then pass the remaining owned pipe directly to the login process, so early
    // code input is neither lost in a buffer nor kept in a detached reader task.
    let handle = io::stdin().as_handle().try_clone_to_owned()?;
    let mut stdin = tokio::fs::File::from_std(std::fs::File::from(handle));
    if stdin.read_u8().await? != START {
        return Err(io::Error::other(
            "Windows CLI bridge was not started by the runner",
        ));
    }
    let mut contained = 0;
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing, a null job means
    // "any job", and `contained` is a valid local out-parameter.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut contained) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if contained == 0 {
        return Err(io::Error::other(
            "Windows CLI process is outside a Job Object",
        ));
    }
    Ok(stdin)
}

pub async fn native_bridge(
    provider: &str,
    args: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut stdin = await_launch().await?;
    let streaming = provider == "claude"
        && args
            .windows(2)
            .any(|pair| pair[0] == "--input-format" && pair[1] == "stream-json");
    let mut prompt = Vec::new();
    if !streaming {
        stdin.read_to_end(&mut prompt).await?;
    }
    let executable = match provider {
        "opencode" => crate::readiness::windows_opencode(),
        "claude" => crate::readiness::windows_claude(),
        "cursor" => crate::readiness::windows_cursor(),
        "antigravity" => crate::readiness::windows_antigravity(),
        _ => return Err("Unknown native CLI bridge".into()),
    }
    .ok_or("Cannot find the CLI. Install it in Settings.")?;
    let mut command = Command::new(&executable);
    if provider == "cursor"
        && crate::readiness::windows_managed_cursor_root()
            .is_some_and(|root| executable.starts_with(root))
    {
        crate::providers::windows_cursor_script(&mut command, &executable);
    }
    // Cursor and Antigravity already have the prompt among their arguments.
    let reads_prompt = matches!(provider, "opencode" | "claude");
    let mut child = command
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(if streaming {
            Stdio::from(stdin.into_std().await)
        } else if reads_prompt {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    if reads_prompt && !streaming {
        let mut input = child.stdin.take().ok_or("Missing CLI stdin")?;
        input.write_all(&prompt).await?;
    }
    if !child.wait().await?.success() {
        return Err(format!("{provider} exited unsuccessfully").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::runner::{check_launch, Access};

    #[test]
    fn only_own_explicit_full_bots_run_on_the_supported_clis() {
        for provider in ["codex", "claude", "opencode", "cursor", "antigravity"] {
            assert!(check_launch(provider, Access::Full, false, false, false).is_ok());
            for access in [Access::ReadOnly, Access::Workspace] {
                assert!(check_launch(provider, access, false, false, false).is_err());
            }
            assert_eq!(
                check_launch(provider, Access::Full, true, false, false).is_ok(),
                matches!(provider, "codex" | "claude")
            );
            assert!(check_launch(provider, Access::Full, false, true, false).is_err());
            assert!(check_launch(provider, Access::Full, false, false, true).is_err());
            assert!(check_launch(provider, Access::Full, true, true, false).is_err());
            assert!(check_launch(provider, Access::Full, true, false, true).is_err());
        }
    }

    #[tokio::test]
    async fn setup_keeps_code_input_open_and_closing_its_job_stops_the_process() {
        use super::*;
        use tokio::{
            io::{AsyncBufReadExt, BufReader},
            time::{timeout, Duration},
        };
        let powershell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut child = Command::new(powershell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                r"$stream=[Console]::OpenStandardInput(); if($stream.ReadByte() -ne 1){exit 9}; $reader=[IO.StreamReader]::new($stream); [Console]::WriteLine($reader.ReadLine()); $child=Start-Process -FilePath ($PSHOME+'\powershell.exe') -ArgumentList '-NoLogo -NoProfile -NonInteractive -Command Start-Sleep -Seconds 60' -NoNewWindow -PassThru; [Console]::WriteLine($child.Id); while($true){Start-Sleep -Seconds 1}"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW).kill_on_drop(true).spawn().unwrap();
        let (job, mut input) = start_setup(&mut child).await.unwrap();
        input.write_all(b"synthetic-login-code\n").await.unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let echoed = timeout(Duration::from_secs(10), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(echoed, "synthetic-login-code");
        let descendant: u32 = timeout(Duration::from_secs(10), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .parse()
            .unwrap();
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0,
            System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        };
        // SAFETY: OpenProcess takes plain values and returns null on failure, asserted below.
        let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, descendant) };
        assert!(!raw.is_null());
        // SAFETY: `raw` is a non-null process handle just opened here and owned by nobody else.
        let descendant = unsafe { OwnedHandle::from_raw_handle(raw) };
        assert!(child.try_wait().unwrap().is_none());
        drop(job);
        assert!(!timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
        // SAFETY: `descendant` is an open handle with SYNCHRONIZE access, owned until scope end.
        assert_eq!(
            unsafe { WaitForSingleObject(descendant.as_raw_handle(), 5000) },
            WAIT_OBJECT_0
        );
    }
}
