//! Building the Linux base: create its VM, install Debian's disk, provision it over ssh, and put
//! Aiden's driver in it (`buildAndInstallLinuxBase` in `host.ts`).

use async_trait::async_trait;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use tokio_util::sync::CancellationToken;

use super::lume::{VmStart, failure_kind, start_failure};
use super::setup::SetupMode;
use super::{BotComputerHostService, error, private_dir, setup_cancelled};
use crate::bounded_process::CancelToken;
use crate::cloud_init::{CloudInitSeed, sha512_crypt, write_seed_iso};
use crate::guest_driver::{SessionToolCallerAdapter, SshGuestDriverHostFactory};
use crate::guest_driver_install::{
    GuestDriverInstallContext, GuestDriverPin, LINUX_GUEST_DRIVER_PIN, install_guest_driver, probe_guest_driver_cancel,
};
use crate::lume_cli::{LumeCommand, LumeLinuxVm};
use crate::lume_output::LumeErrorKind;
use crate::provision::generate_guest_password;
use crate::provision::prepare_linux_base_disk;
use crate::provision::{
    BOT_COMPUTER_LINUX_DESKTOP_PACKAGES, LinuxBaseBuild, LinuxBasePhase, LinuxProvisionContext, LinuxProvisionStep,
    build_linux_base_vm,
};
use crate::release::{
    BOT_COMPUTER_LINUX_CPU_COUNT, BOT_COMPUTER_LINUX_DISK_BYTES, BOT_COMPUTER_LINUX_DISK_GB,
    BOT_COMPUTER_LINUX_DISPLAY, BOT_COMPUTER_LINUX_MEMORY_GB,
};
use crate::screen_tunnel::scan_guest_host_key;
use crate::shared::{BotComputerBuildStep, BotComputerSetupState};
use crate::ssh::{
    BOT_COMPUTER_GUEST_USER, GuestCommandOptions, GuestSshTarget, ensure_key_pair, guest_ssh_environment,
    write_known_host,
};
use crate::store::BotComputerGuestDriverRecord;
use crate::types::{
    BOT_COMPUTER_GUEST_PASSWORD_SECRET, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult,
};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM};
use aiden_computer_use::contract::CUA_DRIVER_VERSION;
use aiden_computer_use::driver::CuaDriverHostLike;

static GUEST_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9]{16,128}\z").expect("guest password regex"));
const SSH_OUTPUT_BYTES: usize = 64 * 1024;

type DriverRecord = Arc<Mutex<Option<BotComputerGuestDriverRecord>>>;

/// One base being built (`LinuxBaseBuildDependencies`).
struct BaseBuild<'a> {
    host: &'a BotComputerHostService,
    vm_name: &'static str,
    image: &'a Path,
    seed: PathBuf,
    public_key: String,
    password: String,
    cancel: &'a CancelToken,
    driver: DriverRecord,
}

/// The running base, being provisioned.
struct BaseGuest {
    host: BotComputerHostService,
    vm_name: &'static str,
    target: GuestSshTarget,
    public_key: String,
    password: String,
    cancel: CancelToken,
    driver: DriverRecord,
}

/// The running base, getting Aiden's driver.
struct DriverInstall<'a> {
    host: &'a BotComputerHostService,
    target: &'a GuestSshTarget,
    driver_path: String,
    notice_path: Option<String>,
    cancel: &'a CancelToken,
}

#[async_trait]
impl LinuxBaseBuild for BaseBuild<'_> {
    async fn delete_vm(&self) -> Result<(), BotComputerError> {
        self.host.delete_vm(self.vm_name).await
    }

    async fn create(&self) -> Result<(), BotComputerError> {
        let command = LumeCommand::CreateLinux(LumeLinuxVm {
            name: self.vm_name.to_owned(),
            cpu: Some(BOT_COMPUTER_LINUX_CPU_COUNT),
            memory_gb: Some(BOT_COMPUTER_LINUX_MEMORY_GB),
            disk_size_gb: Some(BOT_COMPUTER_LINUX_DISK_GB),
            display: Some(BOT_COMPUTER_LINUX_DISPLAY.to_owned()),
        });
        let result = self.host.lume(command, 120_000, Some(self.cancel)).await?;
        if result.exit_code != Some(0) {
            self.host.log_lume("create (linux)", &result);
            return Err(match failure_kind(&result) {
                kind @ (LumeErrorKind::VmLimit | LumeErrorKind::LowDisk) => start_failure(kind, "The base"),
                _ => error(
                    BotComputerErrorCode::LumeFailed,
                    "Creating the Linux base computer failed. Choose Set up to try again.",
                ),
            });
        }
        let (source, disk) = (self.image.to_owned(), self.host.dirs.vms.join(self.vm_name).join("disk.img"));
        // A copy of gigabytes on a volume that can't clone files.
        let placed =
            tokio::task::spawn_blocking(move || prepare_linux_base_disk(&source, &disk, BOT_COMPUTER_LINUX_DISK_BYTES));
        placed.await.map_err(|failed| error(BotComputerErrorCode::StartFailed, failed.to_string()))??;
        let hash = sha512_crypt(&self.password, None)?;
        write_seed_iso(
            &self.seed,
            &CloudInitSeed {
                password_hash: Some(&hash),
                packages: BOT_COMPUTER_LINUX_DESKTOP_PACKAGES,
                ..CloudInitSeed::new(self.vm_name, self.vm_name, &self.public_key)
            },
        )
    }

    async fn start(&self) -> Result<String, BotComputerError> {
        let start = VmStart {
            vm_name: self.vm_name,
            shared_dir: &self.host.dirs.base_shared,
            owner: "The base",
            mount: Some(&self.seed),
        };
        self.host.run_and_wait(&start, Some(self.cancel)).await.map_err(|failed| failed.error)
    }

    fn provision_context(&self, ip: &str) -> Box<dyn LinuxProvisionContext> {
        Box::new(BaseGuest {
            host: self.host.clone(),
            vm_name: self.vm_name,
            target: GuestSshTarget { host: ip.to_owned(), user: BOT_COMPUTER_GUEST_USER.to_owned() },
            public_key: self.public_key.clone(),
            password: self.password.clone(),
            cancel: self.cancel.clone(),
            driver: Arc::clone(&self.driver),
        })
    }

    async fn stop(&self) -> Result<(), BotComputerError> {
        self.host.stop_vm(self.vm_name, true).await.map(drop)
    }

    async fn remove_seed_iso(&self) -> Result<(), BotComputerError> {
        match std::fs::remove_file(&self.seed) {
            Err(failed) if failed.kind() != std::io::ErrorKind::NotFound => {
                // It holds only the password's hash, and the next build replaces it.
                self.host.log("Deleting the base's first-boot disk did not finish.", Some(&failed.to_string()));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn remove_image(&self) -> Result<(), BotComputerError> {
        self.host.downloader.remove().await;
        Ok(())
    }

    fn on_step(&self, phase: LinuxBasePhase) {
        let step = match phase {
            LinuxBasePhase::Create => BotComputerBuildStep::Create,
            // Shown by the install itself, and only when there is a driver to install.
            LinuxBasePhase::Provision(Some(LinuxProvisionStep::GuestDriver)) => return,
            LinuxBasePhase::Provision(_) => BotComputerBuildStep::Provision,
        };
        self.host.show_setup(BotComputerSetupState::BuildingBase { step });
    }

    fn cancel(&self) -> Option<&CancelToken> {
        Some(self.cancel)
    }
}

#[async_trait]
impl LinuxProvisionContext for BaseGuest {
    async fn scan_host_key(&self) -> Result<String, BotComputerError> {
        let deps = &self.host.deps;
        scan_guest_host_key(
            &self.target.host,
            guest_ssh_environment(&deps.env, &self.host.dirs.home),
            deps.keyscan_command.as_deref(),
            deps.run_process.as_ref(),
            Some(self.cancel.clone()),
        )
        .await
    }

    async fn write_known_host(&self, host_public_key: &str) -> Result<(), BotComputerError> {
        write_known_host(&self.host.ssh_paths, host_public_key)
    }

    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let options = GuestCommandOptions {
            timeout_ms,
            max_output_bytes: SSH_OUTPUT_BYTES,
            cancel: Some(self.cancel.clone()),
            stdin: stdin.map(str::to_owned),
            stdin_file: None,
        };
        self.host.guest_ssh(&self.target, command, options).await
    }

    async fn stop_base(&self) -> Result<(), BotComputerError> {
        self.host.shut_down_base(self.vm_name, &self.cancel).await
    }

    fn public_key(&self) -> &str {
        &self.public_key
    }

    fn password(&self) -> &str {
        &self.password
    }

    fn shared_dir(&self) -> Option<&Path> {
        Some(&self.host.dirs.base_shared)
    }

    async fn install_guest_driver(&self) -> Result<(), BotComputerError> {
        let installed = self.host.install_driver(&self.target, &self.cancel).await?;
        *self.driver.lock().unwrap() = installed;
        Ok(())
    }

    fn cancel(&self) -> Option<&CancelToken> {
        Some(&self.cancel)
    }
}

#[async_trait]
impl GuestDriverInstallContext for DriverInstall<'_> {
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        stdin_file: Option<&str>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        let options = GuestCommandOptions {
            timeout_ms,
            max_output_bytes: SSH_OUTPUT_BYTES,
            cancel: Some(self.cancel.clone()),
            stdin: stdin.map(str::to_owned),
            stdin_file: stdin_file.map(PathBuf::from),
        };
        self.host.guest_ssh(self.target, command, options).await
    }

    fn driver_path(&self) -> &str {
        &self.driver_path
    }

    fn notice_path(&self) -> Option<&str> {
        self.notice_path.as_deref()
    }

    fn pin(&self) -> GuestDriverPin<'_> {
        LINUX_GUEST_DRIVER_PIN
    }

    fn cancel(&self) -> Option<&CancelToken> {
        Some(self.cancel)
    }
}

impl BotComputerHostService {
    /// Build the base from the verified image; an update then swaps it in. Resolves the driver it got.
    pub(super) async fn build_base(
        &self,
        mode: SetupMode,
        image: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<BotComputerGuestDriverRecord>, BotComputerError> {
        self.show_setup(BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Create });
        private_dir(&self.dirs.home).map_err(|failed| error(BotComputerErrorCode::StartFailed, failed.to_string()))?;
        let public_key = ensure_key_pair(
            &self.ssh_paths,
            guest_ssh_environment(&self.deps.env, &self.dirs.home),
            self.deps.keygen_command.as_deref(),
            self.deps.run_process.as_ref(),
            Some(cancel.clone()),
        )
        .await?;
        self.base_shared_dir()?;
        let vm_name = match mode {
            SetupMode::SetUp => BOT_COMPUTER_BASE_VM,
            SetupMode::Update => BOT_COMPUTER_STAGING_BASE_VM,
        };
        let build = BaseBuild {
            host: self,
            vm_name,
            image,
            seed: self.dirs.images.join(format!("{vm_name}-cidata.iso")),
            public_key,
            password: self.base_password().await?,
            cancel,
            driver: Arc::default(),
        };
        build_linux_base_vm(&build).await?;
        if mode == SetupMode::Update {
            self.delete_vm(BOT_COMPUTER_BASE_VM).await?;
            let failed = "Aiden couldn't swap in the new base.";
            self.clone_vm(BOT_COMPUTER_STAGING_BASE_VM, BOT_COMPUTER_BASE_VM, failed).await?;
            self.delete_vm(BOT_COMPUTER_STAGING_BASE_VM).await?;
        }
        let driver = build.driver.lock().unwrap().take();
        Ok(driver)
    }

    /// The guest account's password: the saved one, unless it was a macOS base's.
    async fn base_password(&self) -> Result<String, BotComputerError> {
        let unsaved = |failed: String| {
            self.log("Saving the base computer's password did not finish.", Some(&failed));
            error(BotComputerErrorCode::StartFailed, "Something went wrong setting up Bot computers.")
        };
        let of_macos = self.read_state().await?.macos_migration.is_some_and(|old| old.pending_secret_cleanup);
        let saved = match of_macos {
            true => None,
            false => self.deps.secrets.get(BOT_COMPUTER_GUEST_PASSWORD_SECRET).await.map_err(unsaved)?,
        };
        let password =
            saved.filter(|password| GUEST_PASSWORD.is_match(password)).unwrap_or_else(generate_guest_password);
        self.deps.secrets.set(BOT_COMPUTER_GUEST_PASSWORD_SECRET, &password).await.map_err(unsaved)?;
        if of_macos {
            self.update_state(|state| {
                if let Some(migration) = &mut state.macos_migration {
                    migration.pending_secret_cleanup = false;
                }
            })
            .await?;
        }
        Ok(password)
    }

    /// Install Aiden's pinned driver in the base and check that it answers. It never fails the base:
    /// without a driver, Bots still act on the screen.
    async fn install_driver(
        &self,
        target: &GuestSshTarget,
        cancel: &CancelToken,
    ) -> Result<Option<BotComputerGuestDriverRecord>, BotComputerError> {
        let Some(executable) = &self.deps.guest_driver_executable else { return Ok(None) };
        self.show_setup(BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::GuestDriver });
        let installed = async {
            let context = DriverInstall {
                host: self,
                target,
                driver_path: executable.resolve(Some(cancel.clone())).await?,
                notice_path: self.deps.guest_driver_notice.as_ref().and_then(|notice| notice()),
                cancel,
            };
            let location = install_guest_driver(&context, None).await.map_err(|failed| failed.message)?;
            let bridge = self.driver_bridge(target, &location).map_err(|failed| failed.message)?;
            let provider = SshGuestDriverHostFactory::fixed(bridge);
            let opened = self.deps.guest_driver_host.create_host_with_bridge(provider, Some(cancel.clone())).await?;
            let probed = probe(opened.as_ref(), cancel).await;
            if let Err(failed) = opened.shutdown().await {
                self.log("Closing the guest driver did not finish.", Some(&failed.message));
            }
            probed?;
            Ok::<_, String>(BotComputerGuestDriverRecord {
                version: CUA_DRIVER_VERSION.to_owned(),
                home: location.home,
                uid: location.uid,
            })
        }
        .await;
        match installed {
            Ok(driver) => Ok(Some(driver)),
            Err(_) if cancel.is_cancelled() => Err(setup_cancelled()),
            Err(failed) => {
                let message = "Installing the Linux guest driver did not finish; Bot computers act on the screen only.";
                self.log(message, Some(&failed));
                Ok(None)
            }
        }
    }
}

/// Whether the driver answers, sees the desktop and is the pinned version.
async fn probe(host: &dyn CuaDriverHostLike, cancel: &CancelToken) -> Result<(), String> {
    let opening = CancellationToken::new();
    let session = {
        let connect = host.create_session(opening.clone());
        tokio::pin!(connect);
        tokio::select! {
            session = &mut connect => session,
            () = cancel.cancelled() => {
                opening.cancel();
                connect.await
            }
        }
    }
    .map_err(|failed| failed.message)?;
    let caller = SessionToolCallerAdapter::new(Arc::clone(&session), Some(cancel.clone()));
    let probe = probe_guest_driver_cancel(&caller, Some(cancel)).await;
    // The answer is what counts; the bridge ends with its host in any case.
    drop(session.close().await);
    let probe = probe?;
    match probe.reason {
        _ if probe.ready => Ok(()),
        reason => Err(format!("The probe did not pass ({reason:?}).")),
    }
}
