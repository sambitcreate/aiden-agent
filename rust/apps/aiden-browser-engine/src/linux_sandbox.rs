//! Whether Chromium's own OS sandbox can run on this Linux machine (ported from opencode-rune, MIT).
//!
//! Chromium confines its renderer, GPU and utility processes with either unprivileged user, PID
//! and network namespaces, or a root-owned setuid `chrome-sandbox` helper beside the engine. When
//! neither works, starting CEF sandboxed ends in Chromium's `LOG(FATAL) "No usable sandbox!"`, so
//! the engine used to start every Linux browser unsandboxed. [`probe`] tries the real thing in a
//! short-lived child instead, and only a machine that refuses it runs without.
//!
//! [`probe`] forks, so it must run while the process is still single-threaded: first thing in
//! `run()`, before any thread is spawned and before `cef::initialize`. The decision itself
//! ([`decide`]) is plain data in, verdict out, and is tested on every platform.

/// How this engine run is sandboxed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxMode {
    /// Unprivileged user, PID and network namespaces work.
    UserNamespaces,
    /// The root-owned setuid `chrome-sandbox` helper is usable.
    SetuidHelper,
    /// Neither works: Chromium has to run without its OS sandbox.
    Disabled(DisableReason),
}

/// Why Chromium's OS sandbox cannot run here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisableReason {
    /// Chromium refuses to run sandboxed as root.
    RunningAsRoot,
    /// `kernel.unprivileged_userns_clone=0` or `user.max_user_namespaces=0`.
    UserNsSysctlDisabled(ProbeFailure),
    /// `kernel.apparmor_restrict_unprivileged_userns=1` (Ubuntu 23.10 and later).
    AppArmorRestricted(ProbeFailure),
    /// The kernel or a container's seccomp profile refused for another reason.
    NamespacesRefused(ProbeFailure),
    /// The probe itself could not start (`pipe` or `fork` failed with this errno).
    ProbeFailed(i32),
}

/// The step the probe child stopped at, and its errno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeFailure {
    /// The step's name.
    pub stage: &'static str,
    /// `errno` of the refused call.
    pub errno: i32,
}

/// What the namespace probe child reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceProbe {
    /// Every step worked.
    Usable,
    /// One step was refused.
    Refused(ProbeFailure),
    /// The probe never ran.
    NotRun(i32),
}

/// The kernel settings that explain a refused namespace, as `/proc/sys` holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KernelSettings {
    /// `kernel/unprivileged_userns_clone` (Debian and hardened kernels only).
    pub unprivileged_userns_clone: Option<String>,
    /// `user/max_user_namespaces`.
    pub max_user_namespaces: Option<String>,
    /// `kernel/apparmor_restrict_unprivileged_userns`.
    pub apparmor_restrict_unprivileged_userns: Option<String>,
}

/// The setuid helper file as found on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperFile {
    /// A regular file (a symlink is not).
    pub regular: bool,
    /// Its owner.
    pub uid: u32,
    /// Its mode bits.
    pub mode: u32,
    /// This user may execute it.
    pub executable: bool,
    /// Its filesystem ignores setuid bits.
    pub nosuid_mount: bool,
}

impl HelperFile {
    /// Chromium's own rule (`SetuidSandboxHost`): root-owned, setuid and world-executable; and
    /// nobody but root may have written it.
    pub fn usable(self) -> bool {
        self.regular
            && self.uid == 0
            && self.mode & 0o4001 == 0o4001
            && self.mode & 0o022 == 0
            && self.executable
            && !self.nosuid_mount
    }
}

/// The verdict for one machine. `helper` is asked only when namespaces are refused.
pub fn decide(
    euid: u32,
    namespaces: impl FnOnce() -> NamespaceProbe,
    helper: impl FnOnce() -> bool,
    kernel: impl FnOnce() -> KernelSettings,
) -> SandboxMode {
    if euid == 0 {
        return SandboxMode::Disabled(DisableReason::RunningAsRoot);
    }
    match namespaces() {
        NamespaceProbe::Usable => SandboxMode::UserNamespaces,
        _ if helper() => SandboxMode::SetuidHelper,
        NamespaceProbe::NotRun(errno) => SandboxMode::Disabled(DisableReason::ProbeFailed(errno)),
        NamespaceProbe::Refused(failure) => SandboxMode::Disabled(explain(failure, &kernel())),
    }
}

fn explain(failure: ProbeFailure, kernel: &KernelSettings) -> DisableReason {
    let is = |value: &Option<String>, expected: &str| value.as_deref().map(str::trim) == Some(expected);
    if is(&kernel.unprivileged_userns_clone, "0") || is(&kernel.max_user_namespaces, "0") {
        DisableReason::UserNsSysctlDisabled(failure)
    } else if is(&kernel.apparmor_restrict_unprivileged_userns, "1") {
        DisableReason::AppArmorRestricted(failure)
    } else {
        DisableReason::NamespacesRefused(failure)
    }
}

impl SandboxMode {
    /// Whether Chromium may start with its sandbox on (`Settings.no_sandbox = 0`).
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::UserNamespaces | Self::SetuidHelper)
    }

    /// One line for the engine log: the verdict, and what to change when the sandbox is off.
    pub fn diagnostic(self) -> String {
        let at = |f: ProbeFailure| format!("{} failed with errno {}", f.stage, f.errno);
        match self {
            Self::UserNamespaces => "browser engine: sandbox: on (user namespaces)".to_owned(),
            Self::SetuidHelper => "browser engine: sandbox: on (setuid chrome-sandbox)".to_owned(),
            Self::Disabled(DisableReason::RunningAsRoot) => {
                "browser engine: sandbox: off (running as root; start Aiden as a normal user)".to_owned()
            }
            Self::Disabled(DisableReason::UserNsSysctlDisabled(f)) => format!(
                "browser engine: sandbox: off (user namespaces are turned off, {}; set kernel.unprivileged_userns_clone=1 and user.max_user_namespaces above 0)",
                at(f)
            ),
            Self::Disabled(DisableReason::AppArmorRestricted(f)) => format!(
                "browser engine: sandbox: off (AppArmor restricts user namespaces, {}; install Aiden's AppArmor profile or a root-owned setuid chrome-sandbox beside the engine)",
                at(f)
            ),
            Self::Disabled(DisableReason::NamespacesRefused(f)) => format!(
                "browser engine: sandbox: off (the system refused user namespaces, {}; allow them in the container or install a root-owned setuid chrome-sandbox beside the engine)",
                at(f)
            ),
            Self::Disabled(DisableReason::ProbeFailed(errno)) => {
                format!(
                    "browser engine: sandbox: off (the sandbox check could not start, errno {errno}; restart Aiden)"
                )
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use probe::{mode, probe};

#[cfg(target_os = "linux")]
mod probe {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use super::{HelperFile, KernelSettings, NamespaceProbe, ProbeFailure, SandboxMode, decide};

    static MODE: OnceLock<SandboxMode> = OnceLock::new();

    /// Check once, while this process still has one thread.
    pub fn probe() -> SandboxMode {
        *MODE.get_or_init(|| {
            // SAFETY: `geteuid` takes no arguments and cannot fail.
            let euid = unsafe { libc::geteuid() };
            decide(euid, namespaces, usable_helper, kernel_settings)
        })
    }

    /// The verdict [`probe`] reached. Never probes: by now there are other threads.
    pub fn mode() -> Option<SandboxMode> {
        MODE.get().copied()
    }

    const OK: u8 = b'K';
    const STAGES: [&str; 7] =
        ["unknown", "user namespace", "setgroups", "uid_map", "gid_map", "pid and network namespaces", "no_new_privs"];

    fn errno() -> i32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EPERM)
    }

    /// Fork a child that performs the calls Chromium's zygote makes, so this process keeps its own
    /// namespaces and privileges. The child writes one [`OK`] byte, or its stage and errno.
    fn namespaces() -> NamespaceProbe {
        // Formatted before the fork: the child may only make raw system calls.
        // SAFETY: neither call takes arguments or can fail.
        let (euid, egid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let (uid_map, gid_map) = (format!("{euid} {euid} 1\n"), format!("{egid} {egid} 1\n"));
        let mut fds = [-1 as libc::c_int; 2];
        // SAFETY: `fds` is a valid array of two descriptors.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return NamespaceProbe::NotRun(errno());
        }
        // SAFETY: called while single-threaded; the child makes only async-signal-safe calls and
        // leaves through `_exit`.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // SAFETY: in the forked child; `fds` are its own copies of the open pipe.
            unsafe {
                libc::close(fds[0]);
                child(fds[1], uid_map.as_bytes(), gid_map.as_bytes())
            }
        }
        let fork_errno = errno();
        // SAFETY: the parent's copy of the write end, closed once.
        unsafe { libc::close(fds[1]) };
        if pid < 0 {
            // SAFETY: the read end, closed once.
            unsafe { libc::close(fds[0]) };
            return NamespaceProbe::NotRun(fork_errno);
        }
        let mut reply = [0u8; 5];
        let mut read = 0usize;
        while read < reply.len() {
            // SAFETY: `fds[0]` is open and the pointer and length describe the rest of `reply`.
            let n = unsafe { libc::read(fds[0], reply[read..].as_mut_ptr().cast(), reply.len() - read) };
            match usize::try_from(n) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(_) if errno() == libc::EINTR => {}
                Err(_) => break,
            }
        }
        // SAFETY: the read end, closed once.
        unsafe { libc::close(fds[0]) };
        let mut status: libc::c_int = 0;
        // SAFETY: `pid` is this process's child and `status` a valid pointer.
        while unsafe { libc::waitpid(pid, &raw mut status, 0) } < 0 && errno() == libc::EINTR {}
        // The byte is written only after every step worked, so it alone is the verdict: the exit
        // status is lost when a parent ignores SIGCHLD.
        if read == 1 && reply[0] == OK {
            return NamespaceProbe::Usable;
        }
        if read == reply.len() {
            let stage = STAGES.get(usize::from(reply[0])).copied().unwrap_or(STAGES[0]);
            let errno = i32::from_ne_bytes([reply[1], reply[2], reply[3], reply[4]]);
            return NamespaceProbe::Refused(ProbeFailure { stage, errno });
        }
        NamespaceProbe::Refused(ProbeFailure { stage: STAGES[0], errno: libc::EPERM })
    }

    /// # Safety
    /// Only in a freshly forked child: `out` must be an open descriptor.
    unsafe fn child(out: libc::c_int, uid_map: &[u8], gid_map: &[u8]) -> ! {
        // SAFETY: raw system calls on a descriptor this child owns; it ends in `_exit`.
        unsafe {
            if libc::unshare(libc::CLONE_NEWUSER) != 0 {
                fail(out, 1, errno());
            }
            match write_file(c"/proc/self/setgroups", b"deny") {
                Err(e) if e != libc::ENOENT => fail(out, 2, e),
                _ => {}
            }
            if let Err(e) = write_file(c"/proc/self/uid_map", uid_map) {
                fail(out, 3, e);
            }
            if let Err(e) = write_file(c"/proc/self/gid_map", gid_map) {
                fail(out, 4, e);
            }
            // Ubuntu's AppArmor transition allows the user namespace and then denies what the new
            // namespace is for, so the nested ones are part of the check.
            if libc::unshare(libc::CLONE_NEWPID | libc::CLONE_NEWNET) != 0 {
                fail(out, 5, errno());
            }
            let zero: libc::c_ulong = 0;
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1 as libc::c_ulong, zero, zero, zero) != 0 {
                fail(out, 6, errno());
            }
            let sent = send(out, &[OK]);
            libc::_exit(i32::from(!sent))
        }
    }

    /// # Safety
    /// Only in the probe child, with its open pipe end.
    unsafe fn fail(out: libc::c_int, stage: u8, errno: i32) -> ! {
        let [a, b, c, d] = errno.to_ne_bytes();
        // SAFETY: as this function's own contract.
        unsafe {
            send(out, &[stage, a, b, c, d]);
            libc::_exit(1)
        }
    }

    /// # Safety
    /// `out` must be an open descriptor.
    unsafe fn send(out: libc::c_int, bytes: &[u8]) -> bool {
        loop {
            // SAFETY: the pointer and length describe `bytes`. A pipe write this small is atomic.
            let n = unsafe { libc::write(out, bytes.as_ptr().cast(), bytes.len()) };
            if n >= 0 {
                return usize::try_from(n) == Ok(bytes.len());
            }
            if errno() != libc::EINTR {
                return false;
            }
        }
    }

    /// # Safety
    /// Only in the probe child (it makes raw calls so that nothing allocates after the fork).
    unsafe fn write_file(path: &CStr, bytes: &[u8]) -> Result<(), i32> {
        // SAFETY: `path` ends in NUL; the descriptor is this function's and closed once.
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            if fd < 0 {
                return Err(errno());
            }
            let n = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
            let error = errno();
            libc::close(fd);
            match usize::try_from(n) {
                Ok(n) if n == bytes.len() => Ok(()),
                Ok(_) => Err(libc::EIO),
                Err(_) => Err(error),
            }
        }
    }

    fn kernel_settings() -> KernelSettings {
        let read = |path: &str| std::fs::read_to_string(Path::new("/proc/sys").join(path)).ok();
        KernelSettings {
            unprivileged_userns_clone: read("kernel/unprivileged_userns_clone"),
            max_user_namespaces: read("user/max_user_namespaces"),
            apparmor_restrict_unprivileged_userns: read("kernel/apparmor_restrict_unprivileged_userns"),
        }
    }

    /// Chromium's lookup (`SetuidSandboxHost::GetSandboxBinaryPath`): `chrome-sandbox` beside the
    /// engine, else a non-empty `CHROME_DEVEL_SANDBOX`.
    fn helper_path() -> Option<PathBuf> {
        std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name("chrome-sandbox"))
            .filter(|p| p.exists())
            .or_else(|| std::env::var_os("CHROME_DEVEL_SANDBOX").filter(|v| !v.is_empty()).map(PathBuf::from))
    }

    fn usable_helper() -> bool {
        let zero: libc::c_ulong = 0;
        // A process that may gain no privileges (Flatpak, Snap, systemd) cannot use a setuid file.
        // SAFETY: `PR_GET_NO_NEW_PRIVS` takes four zero arguments.
        if unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, zero, zero, zero, zero) } != 0 {
            return false;
        }
        helper_path().as_deref().and_then(inspect).is_some_and(HelperFile::usable)
    }

    fn inspect(path: &Path) -> Option<HelperFile> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `c_path` ends in NUL.
        let executable = unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0;
        let mut fs = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: `c_path` ends in NUL and `fs` is a valid place for the result.
        if unsafe { libc::statvfs(c_path.as_ptr(), fs.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: `statvfs` succeeded, so it filled `fs`.
        let flags = unsafe { fs.assume_init() }.f_flag;
        Some(HelperFile {
            regular: meta.is_file(),
            uid: meta.uid(),
            mode: meta.mode(),
            executable,
            nosuid_mount: flags & libc::ST_NOSUID != 0,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The real probe leaves this process as it was, whatever the machine answers.
        #[test]
        fn probing_leaves_this_process_alone() {
            let zero: libc::c_ulong = 0;
            let state = || {
                // SAFETY: `PR_GET_NO_NEW_PRIVS` takes four zero arguments.
                let no_new_privs = unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, zero, zero, zero, zero) };
                (std::fs::read_link("/proc/self/ns/user").ok(), no_new_privs)
            };
            let before = state();
            let verdict = namespaces();
            assert_eq!(state(), before);
            assert!(!matches!(verdict, NamespaceProbe::NotRun(_)), "{verdict:?}");
        }

        #[test]
        fn a_helper_this_user_owns_is_not_usable() {
            let path = std::env::temp_dir().join(format!("aiden-chrome-sandbox-{}", std::process::id()));
            std::fs::write(&path, "").unwrap();
            let found = inspect(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            assert!(!found.usable());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: ProbeFailure = ProbeFailure { stage: "user namespace", errno: 1 };

    fn setting(value: &str) -> Option<String> {
        Some(format!("{value}\n"))
    }

    fn decide_as_user(namespaces: NamespaceProbe, helper: bool, kernel: KernelSettings) -> SandboxMode {
        decide(1000, || namespaces, || helper, || kernel)
    }

    #[test]
    fn working_namespaces_sandbox_without_looking_for_a_helper() {
        let mode = decide(1000, || NamespaceProbe::Usable, || panic!("helper asked"), || panic!("kernel asked"));
        assert_eq!(mode, SandboxMode::UserNamespaces);
        assert!(mode.is_enabled());
    }

    #[test]
    fn root_is_never_probed_and_never_sandboxed() {
        let mode = decide(0, || panic!("probed as root"), || true, KernelSettings::default);
        assert_eq!(mode, SandboxMode::Disabled(DisableReason::RunningAsRoot));
        assert!(!mode.is_enabled());
        assert!(mode.diagnostic().contains("root"));
    }

    #[test]
    fn the_setuid_helper_covers_refused_or_unprobed_namespaces() {
        for probe in [NamespaceProbe::Refused(REFUSED), NamespaceProbe::NotRun(11)] {
            let mode = decide_as_user(probe, true, KernelSettings::default());
            assert_eq!(mode, SandboxMode::SetuidHelper);
            assert!(mode.is_enabled());
        }
    }

    #[test]
    fn a_refusal_names_the_setting_that_caused_it() {
        let restricted = KernelSettings { apparmor_restrict_unprivileged_userns: setting("1"), ..Default::default() };
        let clone_off = KernelSettings { unprivileged_userns_clone: setting("0"), ..restricted.clone() };
        let none_left = KernelSettings { max_user_namespaces: setting("0"), ..Default::default() };
        let allowed = KernelSettings {
            unprivileged_userns_clone: setting("1"),
            max_user_namespaces: setting("63000"),
            apparmor_restrict_unprivileged_userns: setting("0"),
        };
        for (kernel, reason, fix) in [
            // The sysctl wins: lifting AppArmor's rule alone would not help.
            (clone_off, DisableReason::UserNsSysctlDisabled(REFUSED), "kernel.unprivileged_userns_clone=1"),
            (none_left, DisableReason::UserNsSysctlDisabled(REFUSED), "user.max_user_namespaces"),
            (restricted, DisableReason::AppArmorRestricted(REFUSED), "AppArmor profile"),
            (allowed, DisableReason::NamespacesRefused(REFUSED), "container"),
            (KernelSettings::default(), DisableReason::NamespacesRefused(REFUSED), "container"),
        ] {
            let mode = decide_as_user(NamespaceProbe::Refused(REFUSED), false, kernel);
            assert_eq!(mode, SandboxMode::Disabled(reason));
            assert!(!mode.is_enabled());
            let line = mode.diagnostic();
            assert!(line.contains(fix) && line.contains("user namespace failed with errno 1"), "{line}");
            assert!(!line.contains('\n'));
        }
    }

    #[test]
    fn a_probe_that_never_ran_says_so() {
        let mode = decide_as_user(NamespaceProbe::NotRun(24), false, KernelSettings::default());
        assert_eq!(mode, SandboxMode::Disabled(DisableReason::ProbeFailed(24)));
        assert!(mode.diagnostic().contains("errno 24"));
    }

    #[test]
    fn only_a_root_owned_setuid_helper_nobody_else_can_write_is_usable() {
        let good = HelperFile { regular: true, uid: 0, mode: 0o104_755, executable: true, nosuid_mount: false };
        assert!(good.usable());
        for bad in [
            HelperFile { regular: false, ..good },
            HelperFile { uid: 1000, ..good },
            HelperFile { mode: 0o100_755, ..good },
            HelperFile { mode: 0o104_750, ..good },
            HelperFile { mode: 0o104_775, ..good },
            HelperFile { mode: 0o104_757, ..good },
            HelperFile { executable: false, ..good },
            HelperFile { nosuid_mount: true, ..good },
        ] {
            assert!(!bad.usable(), "{bad:?}");
        }
    }
}
