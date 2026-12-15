//! Base VM provisioning pipeline, password rotation, kcpassword, and buildBaseVm
//! (`main/services/bot-computers/provision.ts`).

use async_trait::async_trait;
use base64::Engine as _;

use crate::bounded_process::CancelToken;
use crate::ssh::{BOT_COMPUTER_HOST_KEY_ALIAS, quote_remote_arg};
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};

/// Provisioning step identifier (`ProvisionStepId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionStepId {
    InstallKey,
    CaptureHostKey,
    RotatePassword,
    HardenSshd,
    DisableUpdates,
    SuppressPrompts,
    SharedFolder,
    GuestDriver,
    Permissions,
    ShutDown,
}

impl ProvisionStepId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InstallKey => "install_key",
            Self::CaptureHostKey => "capture_host_key",
            Self::RotatePassword => "rotate_password",
            Self::HardenSshd => "harden_sshd",
            Self::DisableUpdates => "disable_updates",
            Self::SuppressPrompts => "suppress_prompts",
            Self::SharedFolder => "shared_folder",
            Self::GuestDriver => "guest_driver",
            Self::Permissions => "permissions",
            Self::ShutDown => "shut_down",
        }
    }
}

/// Ordered provisioning steps (`BASE_PROVISION_STEPS`).
pub const BASE_PROVISION_STEPS: &[ProvisionStepId] = &[
    ProvisionStepId::InstallKey,
    ProvisionStepId::CaptureHostKey,
    ProvisionStepId::RotatePassword,
    ProvisionStepId::HardenSshd,
    ProvisionStepId::DisableUpdates,
    ProvisionStepId::SuppressPrompts,
    ProvisionStepId::SharedFolder,
    ProvisionStepId::GuestDriver,
    ProvisionStepId::Permissions,
    ProvisionStepId::ShutDown,
];

pub const BOT_COMPUTER_DEFAULT_GUEST_PASSWORD: &str = "lume";
pub const BOT_COMPUTER_SHARED_MOUNT: &str = "/Volumes/My Shared Files";
pub const BOT_COMPUTER_SSHD_DROP_IN: &str = "/etc/ssh/sshd_config.d/100-aiden.conf";

const PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
const SUDO: &str = "/usr/bin/sudo -S -p ''";

/// Generate a random 32-character guest password from an unambiguous alphabet (`generateGuestPassword`).
pub fn generate_guest_password(length: usize) -> String {
    let mut out = String::with_capacity(length);
    let mut raw = vec![0u8; length * 2];
    getrandom::fill(&mut raw).expect("the system random source");
    let mut idx = 0;
    while out.len() < length {
        if idx >= raw.len() {
            getrandom::fill(&mut raw).expect("the system random source");
            idx = 0;
        }
        let b = raw[idx];
        idx += 1;
        let limit = (256 / PASSWORD_ALPHABET.len()) * PASSWORD_ALPHABET.len();
        if usize::from(b) < limit {
            out.push(PASSWORD_ALPHABET[usize::from(b) % PASSWORD_ALPHABET.len()] as char);
        }
    }
    out
}

/// Encode `/etc/kcpassword` autologin bytes (`kcpasswordBytes`).
pub fn kcpassword_bytes(password: &str) -> Vec<u8> {
    const KEY: [u8; 11] = [0x7d, 0x89, 0x52, 0x23, 0xd2, 0xbc, 0xdd, 0xea, 0xa3, 0xb9, 0x1f];
    let mut plain = password.as_bytes().to_vec();
    let pad = 12 - (plain.len() % 12);
    plain.resize(plain.len() + pad, 0);
    plain.into_iter().enumerate().map(|(i, b)| b ^ KEY[i % KEY.len()]).collect()
}

/// Lume SSH result for initial key install / host key capture.
#[derive(Debug, Clone)]
pub struct LumeSshOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Guest driver install & grant hooks during provisioning.
#[async_trait]
pub trait ProvisionGuestDriver: Send + Sync {
    async fn install(&self, password: &str) -> Result<(), BotComputerError>;
    async fn grant(&self, password: &str) -> Result<(), BotComputerError>;
}

/// Context for [`provision_base`] (`ProvisionContext`).
#[async_trait]
pub trait ProvisionContext: Send + Sync {
    async fn lume_ssh(&self, command: &str, timeout_seconds: u32) -> Result<LumeSshOutput, BotComputerError>;
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    async fn stop_base(&self) -> Result<(), BotComputerError>;
    fn public_key(&self) -> &str;
    async fn write_known_host(&self, host_public_key: &str) -> Result<(), BotComputerError>;
    fn new_password(&self) -> String;
    async fn store_password(&self, password: &str) -> Result<(), BotComputerError>;
    fn guest_driver(&self) -> Option<&dyn ProvisionGuestDriver> {
        None
    }
    fn cancel(&self) -> Option<&CancelToken> {
        None
    }
}

fn check_step(step: ProvisionStepId, exit_code: Option<i32>, timed_out: bool) -> Result<(), BotComputerError> {
    if exit_code == Some(0) && !timed_out {
        return Ok(());
    }
    let detail = if timed_out {
        "it timed out".to_owned()
    } else {
        format!("exit {}", exit_code.map_or_else(|| "null".to_owned(), |c| c.to_string()))
    };
    Err(BotComputerError::new(
        BotComputerErrorCode::StartFailed,
        format!("Preparing the base computer failed at \"{}\" ({detail}).", step.as_str()),
    ))
}

/// Run every provisioning step in order (`provisionBase`).
pub async fn provision_base(
    context: &dyn ProvisionContext,
    mut on_step: Option<&mut (dyn FnMut(ProvisionStepId) + Send)>,
) -> Result<(), BotComputerError> {
    let mut password = BOT_COMPUTER_DEFAULT_GUEST_PASSWORD.to_owned();
    for &step in BASE_PROVISION_STEPS {
        if context.cancel().is_some_and(CancelToken::is_cancelled) {
            return Err(BotComputerError::new(
                BotComputerErrorCode::Cancelled,
                "Setting up Bot computers was cancelled.",
            ));
        }
        if let Some(cb) = on_step.as_deref_mut() {
            cb(step);
        }
        match step {
            ProvisionStepId::InstallKey => {
                let line = quote_remote_arg(&format!("{} {BOT_COMPUTER_HOST_KEY_ALIAS}", context.public_key()));
                let script = format!(
                    r#"umask 077 && mkdir -p "$HOME/.ssh" && touch "$HOME/.ssh/authorized_keys" && (grep -qxF {line} "$HOME/.ssh/authorized_keys" || printf '%s\n' {line} >> "$HOME/.ssh/authorized_keys") && chmod 700 "$HOME/.ssh" && chmod 600 "$HOME/.ssh/authorized_keys""#
                );
                let res = context.lume_ssh(&script, 60).await?;
                check_step(step, res.exit_code, false)?;
            }
            ProvisionStepId::CaptureHostKey => {
                let res = context.lume_ssh("cat /etc/ssh/ssh_host_ed25519_key.pub", 60).await?;
                check_step(step, res.exit_code, false)?;
                let line = res.stdout.lines().find(|l| l.starts_with("ssh-ed25519 ")).ok_or_else(|| {
                    BotComputerError::new(
                        BotComputerErrorCode::StartFailed,
                        "The base computer did not report its SSH host key.",
                    )
                })?;
                context.write_known_host(line).await?;
            }
            ProvisionStepId::RotatePassword => {
                let next = context.new_password();
                context.store_password(&next).await?;
                let script = [
                    "IFS= read -r old && IFS= read -r new && IFS= read -r kc || exit 64".to_owned(),
                    r#"/usr/bin/dscl . -passwd "/Users/$(/usr/bin/id -un)" "$old" "$new" || exit 65"#.to_owned(),
                    r#"/usr/bin/security set-keychain-password -o "$old" -p "$new" "$HOME/Library/Keychains/login.keychain-db" >/dev/null 2>&1 || true"#.to_owned(),
                    format!(
                        r#"printf '%s\n%s\n' "$new" "$kc" | {SUDO} /bin/sh -c 'IFS= read -r kc && umask 077 && printf "%s" "$kc" | /usr/bin/base64 -D -o /etc/kcpassword.aiden && /usr/sbin/chown root:wheel /etc/kcpassword.aiden && /bin/chmod 600 /etc/kcpassword.aiden && /bin/mv -f /etc/kcpassword.aiden /etc/kcpassword' || exit 66"#
                    ),
                ]
                .join("\n");
                let kc_b64 = base64::engine::general_purpose::STANDARD.encode(kcpassword_bytes(&next));
                let stdin = format!("{password}\n{next}\n{kc_b64}\n");
                let res = context.guest_ssh(&script, Some(&stdin), 60_000).await?;
                check_step(step, res.exit_code, res.timed_out)?;
                password = next;
            }
            ProvisionStepId::HardenSshd => {
                let script = format!(
                    r##"{SUDO} /bin/sh -c 'umask 022 && printf "%s\n" "# Written by Aiden: Bot computers accept key logins only." "PasswordAuthentication no" "KbdInteractiveAuthentication no" > {BOT_COMPUTER_SSHD_DROP_IN} && /usr/sbin/sshd -T 2>/dev/null | /usr/bin/grep -qx "passwordauthentication no"'"##
                );
                let stdin = format!("{password}\n");
                let res = context.guest_ssh(&script, Some(&stdin), 60_000).await?;
                check_step(step, res.exit_code, res.timed_out)?;
            }
            ProvisionStepId::DisableUpdates => {
                let writes = [
                    "AutomaticCheckEnabled",
                    "AutomaticDownload",
                    "AutomaticallyInstallMacOSUpdates",
                    "ConfigDataInstall",
                    "CriticalUpdateInstall",
                ]
                .iter()
                .map(|k| {
                    format!("/usr/bin/defaults write /Library/Preferences/com.apple.SoftwareUpdate {k} -bool false")
                })
                .collect::<Vec<_>>()
                .join(" && ");
                let script = format!(
                    "{SUDO} /bin/sh -c '{writes} && /usr/bin/defaults write /Library/Preferences/com.apple.commerce AutoUpdate -bool false && {{ /usr/sbin/softwareupdate --schedule off >/dev/null 2>&1 || true; }}'"
                );
                let stdin = format!("{password}\n");
                let res = context.guest_ssh(&script, Some(&stdin), 120_000).await?;
                check_step(step, res.exit_code, res.timed_out)?;
            }
            ProvisionStepId::SuppressPrompts => {
                let seen = [
                    "DidSeeCloudSetup",
                    "DidSeePrivacy",
                    "DidSeeSiriSetup",
                    "DidSeeScreenTime",
                    "DidSeeAppearanceSetup",
                    "DidSeeTouchIDSetup",
                    "DidSeeApplePaySetup",
                    "DidSeeActivationLock",
                    "DidSeeAccessibility",
                    "DidSeeTrueTonePrivacy",
                    "DidSeeIntelligence",
                    "DidSeeTermsOfAddress",
                    "SkipFirstLoginOptimization",
                ]
                .join(" ");
                let history = r#""/Library/Application Support/CrashReporter/DiagnosticMessagesHistory.plist""#;
                let script = [
                    "IFS= read -r pw || exit 64".to_owned(),
                    format!(r#"for k in {seen}; do /usr/bin/defaults write com.apple.SetupAssistant "$k" -bool true || exit 65; done"#),
                    r#"/usr/bin/defaults write com.apple.SetupAssistant LastSeenCloudProductVersion "$(/usr/bin/sw_vers -productVersion)" || exit 65"#.to_owned(),
                    r#"/usr/bin/defaults write com.apple.SetupAssistant LastSeenBuddyBuildVersion "$(/usr/bin/sw_vers -buildVersion)" || exit 65"#.to_owned(),
                    r#"/usr/bin/defaults write com.apple.assistant.support "Assistant Enabled" -bool false || exit 65"#.to_owned(),
                    "/usr/bin/defaults write com.apple.CrashReporter DialogType none || exit 65".to_owned(),
                    format!(
                        r#"printf '%s\n' "$pw" | {SUDO} /bin/sh -c '/usr/bin/defaults write {history} AutoSubmit -bool false && /usr/bin/defaults write {history} ThirdPartyDataSubmit -bool false' || exit 66"#
                    ),
                ]
                .join("\n");
                let stdin = format!("{password}\n");
                let res = context.guest_ssh(&script, Some(&stdin), 60_000).await?;
                check_step(step, res.exit_code, res.timed_out)?;
            }
            ProvisionStepId::SharedFolder => {
                let script = format!(
                    r#"s="$HOME/Shared"; if [ -L "$s" ] || [ ! -e "$s" ]; then /bin/ln -sfn {} "$s"; else exit 65; fi"#,
                    quote_remote_arg(BOT_COMPUTER_SHARED_MOUNT)
                );
                let res = context.guest_ssh(&script, None, 30_000).await?;
                check_step(step, res.exit_code, res.timed_out)?;
            }
            ProvisionStepId::GuestDriver => {
                if let Some(driver) = context.guest_driver() {
                    driver.install(&password).await?;
                }
            }
            ProvisionStepId::Permissions => {
                if let Some(driver) = context.guest_driver() {
                    driver.grant(&password).await?;
                }
            }
            ProvisionStepId::ShutDown => {
                context.stop_base().await?;
            }
        }
    }
    Ok(())
}

/// Dependencies for [`build_base_vm`] (`BaseBuildDependencies`).
#[async_trait]
pub trait BaseBuildDependencies: Send + Sync {
    async fn delete_vm(&self) -> Result<(), BotComputerError>;
    async fn create(&self) -> Result<(), BotComputerError>;
    async fn start(&self) -> Result<String, BotComputerError>;
    fn provision_context(&self, ip: &str) -> Box<dyn ProvisionContext>;
    async fn stop(&self) -> Result<(), BotComputerError>;
    async fn remove_ipsw(&self) -> Result<(), BotComputerError>;
    fn on_step(&self, _phase: &str, _detail: Option<ProvisionStepId>) {}
    fn cancel(&self) -> Option<&CancelToken> {
        None
    }
}

/// Create, start, provision, and shut down a base VM (`buildBaseVm`).
/// On failure, the half-made VM is removed and the restore image is kept.
pub async fn build_base_vm(deps: &dyn BaseBuildDependencies) -> Result<(), BotComputerError> {
    let cancelled = || {
        if deps.cancel().is_some_and(CancelToken::is_cancelled) {
            Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Setting up Bot computers was cancelled."))
        } else {
            Ok(())
        }
    };
    let res: Result<(), BotComputerError> = async {
        cancelled()?;
        deps.on_step("create", None);
        deps.delete_vm().await?;
        deps.create().await?;
        cancelled()?;
        deps.on_step("provision", None);
        let ip = deps.start().await?;
        cancelled()?;
        let ctx = deps.provision_context(&ip);
        let mut step_cb = |step: ProvisionStepId| deps.on_step("provision", Some(step));
        provision_base(ctx.as_ref(), Some(&mut step_cb)).await?;
        Ok(())
    }
    .await;
    if let Err(err) = res {
        let _ = deps.stop().await;
        let _ = deps.delete_vm().await;
        return Err(err);
    }
    deps.remove_ipsw().await?;
    Ok(())
}
