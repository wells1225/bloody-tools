use crate::{
    Error, Result,
    child::{Captured, Suspended, kill_on_close_job},
};
use std::cell::Cell;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File};
use std::io;
use std::marker::PhantomData;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::Path;
use std::process::Command;
use std::ptr::{from_ref, null, null_mut};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation, TRUE},
    Security::{
        Authorization::{
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_FILE_OBJECT, SetEntriesInAclW,
            SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_W,
        },
        CONTAINER_INHERIT_ACE, CopySid, CreateWellKnownSid, DACL_SECURITY_INFORMATION, FreeSid,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        OBJECT_INHERIT_ACE, PSID, SECURITY_CAPABILITIES, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES,
        WinCapabilityInternetClientSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
        WRITE_DAC,
    },
    System::{
        SystemServices::SE_GROUP_ENABLED,
        Threading::{
            CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
        },
        WindowsProgramming::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    },
    UI::WindowsAndMessaging::SW_HIDE,
};

type SidBuffer = [u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u32>())];

fn internet_client() -> io::Result<SidBuffer> {
    let mut sid = SidBuffer::default();
    let mut bytes = size_of_val(&sid) as u32;
    if unsafe {
        CreateWellKnownSid(
            WinCapabilityInternetClientSid,
            null_mut(),
            sid.as_mut_ptr().cast(),
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(sid)
}

pub(super) fn supported() -> bool {
    internet_client().is_ok()
}

#[derive(Default)]
pub(crate) struct NextProfile(Cell<Option<ProfileWorker>>);

enum ProfileTask {
    Remove(Profile, mpsc::Sender<io::Result<()>>),
    Prepare,
    Claim(mpsc::Sender<Profile>),
    Stop,
}

struct ProfileWorker {
    tasks: mpsc::Sender<ProfileTask>,
    thread: Option<thread::JoinHandle<io::Result<()>>>,
}

fn worker_stopped<T>(_: T) -> io::Error {
    io::Error::other("profile worker stopped")
}

impl ProfileWorker {
    fn start() -> io::Result<Self> {
        let (tasks, requests) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("brisk-profile".into())
            .spawn(move || Self::run(requests, Duration::from_secs(2), Profile::delete))?;
        Ok(Self {
            tasks,
            thread: Some(thread),
        })
    }

    fn run(
        requests: mpsc::Receiver<ProfileTask>,
        idle: Duration,
        mut delete: impl FnMut(Profile) -> io::Result<()>,
    ) -> io::Result<()> {
        while let Ok(ProfileTask::Remove(current, done)) = requests.recv() {
            if done.send(delete(current)).is_err() {
                break;
            }
            if !matches!(requests.recv(), Ok(ProfileTask::Prepare)) {
                break;
            }
            let Ok(fresh) = Profile::create() else {
                break;
            };
            let Ok(ProfileTask::Claim(reply)) = requests.recv_timeout(idle) else {
                return delete(fresh);
            };
            if reply.send(fresh).is_err() {
                break;
            }
        }
        Ok(())
    }

    fn remove(&self, profile: Profile) -> io::Result<mpsc::Receiver<io::Result<()>>> {
        let (done, removal) = mpsc::channel();
        self.tasks
            .send(ProfileTask::Remove(profile, done))
            .map_err(worker_stopped)?;
        Ok(removal)
    }

    fn stop_and_join(&mut self) -> io::Result<()> {
        if let Some(thread) = self.thread.take() {
            let _ = self.tasks.send(ProfileTask::Stop);
            thread.join().map_err(worker_stopped)??;
        }
        Ok(())
    }
}

impl Drop for ProfileWorker {
    fn drop(&mut self) {
        let _ = self.stop_and_join();
    }
}

impl NextProfile {
    fn take(&self) -> io::Result<(Profile, Option<ProfileWorker>)> {
        if let Some(mut worker) = self.0.take() {
            let (reply, claim) = mpsc::channel();
            if worker.tasks.send(ProfileTask::Claim(reply)).is_ok()
                && let Ok(profile) = claim.recv()
            {
                return Ok((profile, Some(worker)));
            }
            worker.stop_and_join()?;
        }
        Ok((Profile::create()?, None))
    }
}

pub(super) fn capture(
    cmd: Command,
    scratch: &Path,
    bytes: usize,
    deadline: Instant,
    timeout: fn() -> Error,
    next: Option<&NextProfile>,
) -> Result<Captured> {
    let mut internet = internet_client()?;
    let mut capability = SID_AND_ATTRIBUTES {
        Sid: internet.as_mut_ptr().cast(),
        Attributes: SE_GROUP_ENABLED as u32,
    };
    let (out, writer) = io::pipe()?;
    let (profile, worker) = match next {
        Some(slot) => slot.take()?,
        None => (Profile::create()?, None),
    };
    let mut sid = profile.sid;
    let directory = pin_scratch(scratch)?;
    // Windows relocates TEMP/TMP under the explicitly supplied LOCALAPPDATA.
    let label = OsString::from_wide(&profile.name[..profile.name.len() - 1]);
    let temp = scratch.join("Packages").join(label).join(r"AC\Temp");
    let security = SECURITY_CAPABILITIES {
        AppContainerSid: sid.as_mut_ptr().cast(),
        Capabilities: &mut capability,
        CapabilityCount: 1,
        Reserved: 0,
    };
    let child = spawn(&cmd, scratch, &security, writer)?;
    let worker = worker.map_or_else(ProfileWorker::start, Ok)?;
    let removal = worker.remove(profile)?;
    let setup =
        grant_scratch(&directory, sid.as_mut_ptr().cast()).and_then(|()| fs::create_dir_all(temp));
    removal.recv().map_err(worker_stopped)??;
    setup?;
    drop(directory);
    if let Some(slot) = next {
        worker
            .tasks
            .send(ProfileTask::Prepare)
            .map_err(worker_stopped)?;
        slot.0.set(Some(worker));
    } else {
        drop(worker);
    }
    child.resume_and_capture(out, bytes, deadline, timeout)
}

// On Windows 11 a derived SID alone makes CreateProcessW fail with
// ERROR_FILE_NOT_FOUND.
struct Profile {
    name: Vec<u16>,
    sid: SidBuffer,
}

impl Profile {
    fn create() -> io::Result<Self> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let label = format!(
            "brisk.{}.{:032x}",
            std::process::id(),
            u128::from_le_bytes(random)
        );
        let name = wide(OsStr::new(&label))?;
        let mut sid = null_mut();
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr & 0xffff));
        }
        let mut profile = Self {
            name,
            sid: SidBuffer::default(),
        };
        let copied =
            unsafe { CopySid(SECURITY_MAX_SID_SIZE, profile.sid.as_mut_ptr().cast(), sid) };
        let result = if copied == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(profile)
        };
        unsafe { FreeSid(sid) };
        result
    }

    fn delete(mut self) -> io::Result<()> {
        let hr = unsafe { DeleteAppContainerProfile(self.name.as_ptr()) };
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr & 0xffff));
        }
        self.name.clear();
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            if !self.name.is_empty() {
                DeleteAppContainerProfile(self.name.as_ptr());
            }
        }
    }
}

struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn pin_scratch(scratch: &Path) -> io::Result<File> {
    File::options()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(scratch)
}

fn grant_scratch(directory: &File, sid: PSID) -> io::Result<()> {
    let handle = directory.as_raw_handle();
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_DELETE_CHILD | DELETE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            ptstrName: sid.cast(),
            ..Default::default()
        },
    };
    let mut descriptor = null_mut();
    let mut old = null_mut();
    let mut new = null_mut();
    // The old DACL borrows the descriptor. SetEntriesInAclW allocates a separate DACL.
    unsafe {
        check(GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        ))?;
        let _descriptor = Local(descriptor);
        check(SetEntriesInAclW(1, &entry, old, &mut new))?;
        let _acl = Local(new.cast());
        check(SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new,
            null(),
        ))?;
    }
    Ok(())
}

struct Attributes<'a> {
    storage: Vec<usize>,
    values: PhantomData<&'a ()>,
}

impl<'a> Attributes<'a> {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // The sizing call intentionally fails and supplies the required byte count.
        unsafe {
            const COUNT: u32 = 4;
            InitializeProcThreadAttributeList(null_mut(), COUNT, 0, &mut bytes);
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            if bytes == 0
                || InitializeProcThreadAttributeList(
                    storage.as_mut_ptr().cast(),
                    COUNT,
                    0,
                    &mut bytes,
                ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                storage,
                values: PhantomData,
            })
        }
    }

    fn add<T>(&mut self, id: u32, value: &'a T) -> io::Result<()> {
        if unsafe {
            UpdateProcThreadAttribute(
                self.storage.as_mut_ptr().cast(),
                0,
                id as usize,
                from_ref(value).cast(),
                size_of::<T>(),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.storage.as_mut_ptr().cast()) };
    }
}

fn spawn(
    cmd: &Command,
    scratch: &Path,
    security: &SECURITY_CAPABILITIES,
    writer: io::PipeWriter,
) -> io::Result<Suspended> {
    let program = wide(cmd.get_program())?;
    let mut line = command_line(cmd)?;
    let env = environment(cmd)?;
    let cwd = wide(scratch.as_os_str())?;
    let stdin = File::open(r"\\.\NUL")?;
    let stderr = File::options().write(true).open(r"\\.\NUL")?;
    let handles: [HANDLE; 3] = [
        stdin.as_raw_handle(),
        writer.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    for handle in handles {
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // Join the job at process creation so a parent crash during profile
    // deletion cannot orphan a suspended child.
    let job = kill_on_close_job()?;
    let jobs = [job.as_raw_handle()];
    let child_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let mut attributes = Attributes::new()?;
    attributes.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, security)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &child_policy)?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE as u16,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..Default::default()
        },
        lpAttributeList: attributes.storage.as_mut_ptr().cast(),
    };
    let mut info = PROCESS_INFORMATION::default();
    let flags = EXTENDED_STARTUPINFO_PRESENT
        | CREATE_SUSPENDED
        | DETACHED_PROCESS
        | CREATE_UNICODE_ENVIRONMENT;
    unsafe {
        if CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            TRUE,
            flags,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            from_ref(&startup).cast(),
            &mut info,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Suspended {
            process: OwnedHandle::from_raw_handle(info.hProcess),
            thread: OwnedHandle::from_raw_handle(info.hThread),
            _job: job,
        })
    }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<_> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    units.push(0);
    Ok(units)
}

fn command_line(cmd: &Command) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = vec![QUOTE];
    line.extend(cmd.get_program().encode_wide());
    line.push(QUOTE);
    for arg in cmd.get_args() {
        line.push(b' ' as u16);
        let quoted = arg.is_empty()
            || arg
                .as_encoded_bytes()
                .iter()
                .any(|c| matches!(c, b' ' | b'\t'));
        if quoted {
            line.push(QUOTE);
        }
        // MSVC only interprets runs of backslashes immediately before a quote.
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            if unit == QUOTE {
                line.extend(std::iter::repeat_n(SLASH, slashes + 1));
            }
            line.push(unit);
            slashes = if unit == SLASH { slashes + 1 } else { 0 };
        }
        if quoted {
            line.extend(std::iter::repeat_n(SLASH, slashes));
            line.push(QUOTE);
        }
    }
    if line.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    line.push(0);
    Ok(line)
}

fn environment(cmd: &Command) -> io::Result<Vec<u16>> {
    let mut vars: Vec<_> = cmd
        .get_envs()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect();
    vars.sort_unstable_by_key(|(key, _)| key.to_ascii_uppercase());
    let mut block = vec![];
    for (key, value) in vars {
        if key.as_encoded_bytes().contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
        }
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(wide(value)?);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROBE: &str = "BRISK_TEST_PACKAGE_SETUP";

    fn launch_probe(conflict: bool, next: Option<&NextProfile>) -> (Result<Captured>, bool) {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        let scratch = crate::external::isolate(&mut cmd, "brisk-setup-").unwrap();
        cmd.env(PROBE, scratch.path()).args([
            "--exact",
            "sandbox::windows::tests::package_setup_failure_does_not_run_the_tool",
            "--test-threads=1",
        ]);
        if conflict {
            fs::write(scratch.path().join("Packages"), b"occupied").unwrap();
        }
        let result = capture(
            cmd,
            scratch.path(),
            4096,
            Instant::now() + Duration::from_secs(5),
            || Error::new("timeout", "probe timed out"),
            next,
        );
        (result, scratch.path().join("ran").try_exists().unwrap())
    }

    #[test]
    fn package_setup_failure_does_not_run_the_tool() {
        if let Some(scratch) = std::env::var_os(PROBE) {
            assert!(same_file::is_same_file(scratch, ".").unwrap());
            fs::write("ran", b"yes").unwrap();
            return;
        }
        for conflict in [false, true] {
            let (result, ran) = launch_probe(conflict, None);
            if conflict {
                let Err(error) = result else {
                    panic!("setup succeeded")
                };
                assert_eq!(error.code, "conflict", "{}", error.message);
            } else {
                assert!(matches!(result, Ok(Captured::Complete(status, _)) if status.success()));
            }
            assert_eq!(ran, !conflict);
        }
    }

    #[test]
    fn profile_cleanup_errors_block_launch_even_during_a_claim() {
        const WAIT: Duration = Duration::from_secs(5);
        for expired in [false, true] {
            let (tasks, requests) = mpsc::channel();
            let (expiring, expiry) = mpsc::channel();
            let (resume, paused) = mpsc::channel();
            let thread = thread::spawn(move || {
                let idle = if expired { Duration::ZERO } else { WAIT };
                let mut first = true;
                ProfileWorker::run(requests, idle, |profile| {
                    profile.delete()?;
                    if std::mem::take(&mut first) {
                        return Ok(());
                    }
                    if expired {
                        expiring.send(()).unwrap();
                        paused.recv_timeout(WAIT).unwrap();
                    }
                    Err(io::Error::other("forced deletion failure"))
                })
            });
            let worker = ProfileWorker {
                tasks,
                thread: Some(thread),
            };
            let removed = worker.remove(Profile::create().unwrap()).unwrap();
            removed.recv_timeout(WAIT).unwrap().unwrap();
            worker.tasks.send(ProfileTask::Prepare).unwrap();
            if expired {
                expiry.recv_timeout(WAIT).unwrap();
                let (reply, claim) = mpsc::channel();
                worker.tasks.send(ProfileTask::Claim(reply)).unwrap();
                resume.send(()).unwrap();
                assert!(matches!(
                    claim.recv_timeout(WAIT),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ));
            }
            let next = NextProfile(Cell::new(Some(worker)));
            let (result, ran) = launch_probe(false, Some(&next));
            let Err(error) = result else {
                panic!("launch succeeded despite failed cleanup")
            };
            assert_eq!(error.message, "forced deletion failure");
            assert!(!ran);
            let (result, ran) = launch_probe(false, Some(&next));
            assert!(matches!(result, Ok(Captured::Complete(status, _)) if status.success()));
            assert!(ran);
        }
    }

    #[test]
    fn session_recovers_from_setup_and_spawn_errors() {
        let next = NextProfile::default();
        let success = || {
            let (result, ran) = launch_probe(false, Some(&next));
            assert!(matches!(result, Ok(Captured::Complete(status, _)) if status.success()));
            assert!(ran);
        };
        success();
        let (conflict, ran) = launch_probe(true, Some(&next));
        assert_eq!(conflict.err().unwrap().code, "conflict");
        assert!(!ran);
        success();
        let temp = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(temp.path().join("absent.exe"));
        let scratch = crate::external::isolate(&mut cmd, "brisk-missing-").unwrap();
        let missing = capture(
            cmd,
            scratch.path(),
            4096,
            Instant::now() + Duration::from_secs(5),
            || Error::new("timeout", "probe timed out"),
            Some(&next),
        );
        assert_eq!(missing.err().unwrap().code, "not_found");
        success();
    }

    #[test]
    fn quotes_msvc_arguments_without_changing_html_or_backslashes() {
        let mut cmd = Command::new(r"C:\Web Tools\read.exe");
        cmd.args([
            "",
            "text",
            "two words",
            "a\tb",
            r#"a"b"#,
            r#"a\"b"#,
            r"C:\no\space\",
            r"C:\has space\",
            r#"--html=<h1 class="greeting">你好</h1>"#,
        ]);
        assert_eq!(
            String::from_utf16(&command_line(&cmd).unwrap()).unwrap(),
            concat!(
                r#""C:\Web Tools\read.exe" "" text "two words" "#,
                "\"a\tb\" ",
                r#"a\"b a\\\"b C:\no\space\ "C:\has space\\" "#,
                r#""--html=<h1 class=\"greeting\">你好</h1>""#,
                "\0"
            )
        );
    }

    #[test]
    fn passes_only_explicit_variables_in_a_sorted_unicode_block() {
        let mut cmd = Command::new("reader.exe");
        cmd.env_clear();
        assert_eq!(environment(&cmd).unwrap(), [0, 0]);
        cmd.env("WINDIR", r"C:\Windows")
            .env("alpha", "β=2")
            .env("TMP", "")
            .env_remove("BRISK_PRIVATE_MARKER_TEST");
        assert_eq!(
            String::from_utf16(&environment(&cmd).unwrap()).unwrap(),
            "alpha=β=2\0TMP=\0WINDIR=C:\\Windows\0\0"
        );
    }

    #[test]
    fn rejects_embedded_nuls_before_launch() {
        let mut cmd = Command::new("reader.exe");
        cmd.arg("first\0second").env("TMP", "a\0b");
        assert!(command_line(&cmd).is_err());
        assert!(environment(&cmd).is_err());
    }
}
