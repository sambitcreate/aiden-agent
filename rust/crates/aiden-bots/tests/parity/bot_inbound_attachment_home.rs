//! port-of: main/services/bot-inbound-attachment-home.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_bots::{
    BotInboundAttachmentHomePorts, BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution,
    resolve_bot_inbound_attachment_home,
};

fn managed() -> BotManagedWorkspaceResolution {
    BotManagedWorkspaceResolution {
        bot_id: "bot-1".to_owned(),
        workspace_id: "8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        home_path: "/private/aiden/bots/home-8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        created_at: 1,
        incarnation: BotManagedWorkspaceIncarnation { device: "2".to_owned(), inode: "3".to_owned() },
    }
}

struct Ports<F, G, H> {
    resolve: F,
    revalidate: G,
    canonicalize: H,
}

impl<F, G, H> BotInboundAttachmentHomePorts for Ports<F, G, H>
where
    F: Fn(&str) -> Result<BotManagedWorkspaceResolution, String>,
    G: Fn(&BotManagedWorkspaceResolution) -> Result<BotManagedWorkspaceResolution, String>,
    H: Fn(&str) -> Result<String, String>,
{
    fn resolve_managed_workspace(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, String> {
        (self.resolve)(bot_id)
    }
    fn revalidate_managed_workspace(
        &self,
        expected: &BotManagedWorkspaceResolution,
    ) -> Result<BotManagedWorkspaceResolution, String> {
        (self.revalidate)(expected)
    }
    fn canonicalize(&self, candidate: &str) -> Result<String, String> {
        (self.canonicalize)(candidate)
    }
}

/// ts: resolves the canonical managed home for Bot-bound inbound attachments
#[test]
fn resolves_the_canonical_managed_home_for_bot_bound_inbound_attachments() {
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let m = managed();
    let ports = Ports {
        resolve: {
            let calls = calls.clone();
            let m = m.clone();
            move |bot_id: &str| {
                calls.borrow_mut().push(format!("resolve:{bot_id}"));
                Ok(m.clone())
            }
        },
        canonicalize: {
            let calls = calls.clone();
            move |candidate: &str| {
                calls.borrow_mut().push(format!("canonical:{candidate}"));
                Ok(candidate.to_owned())
            }
        },
        revalidate: {
            let calls = calls.clone();
            let m = m.clone();
            move |expected: &BotManagedWorkspaceResolution| {
                calls.borrow_mut().push(format!("revalidate:{}", expected.workspace_id));
                Ok(m.clone())
            }
        },
    };
    let lease = resolve_bot_inbound_attachment_home(Some("bot-1"), Some(&m.workspace_id), &ports).unwrap().unwrap();
    assert_eq!(lease.home_path, m.home_path);
    assert_eq!(lease.identity, (m.incarnation.device.clone(), m.incarnation.inode.clone()));
    assert_eq!(
        *calls.borrow(),
        vec![
            "resolve:bot-1".to_owned(),
            format!("revalidate:{}", m.workspace_id),
            format!("canonical:{}", m.home_path),
        ]
    );
    lease.revalidate_before_effect(&ports).unwrap();
    let calls_snapshot = calls.borrow().clone();
    assert_eq!(
        calls_snapshot[calls_snapshot.len() - 2..],
        [format!("revalidate:{}", m.workspace_id), format!("canonical:{}", m.home_path),]
    );
}

/// ts: ordinary inbound attachments retain the existing non-Bot destination path
#[test]
fn ordinary_inbound_attachments_retain_the_existing_non_bot_destination_path() {
    let touched = Rc::new(RefCell::new(false));
    let touched_r = touched.clone();
    let touched_c = touched.clone();
    let touched_v = touched.clone();
    let m = managed();
    let ports = Ports {
        resolve: move |_: &str| {
            *touched_r.borrow_mut() = true;
            Ok(managed())
        },
        canonicalize: move |_: &str| {
            *touched_c.borrow_mut() = true;
            Ok(m.home_path.clone())
        },
        revalidate: move |_: &BotManagedWorkspaceResolution| {
            *touched_v.borrow_mut() = true;
            Ok(managed())
        },
    };
    let lease = resolve_bot_inbound_attachment_home(None, Some("ordinary-workspace"), &ports).unwrap();
    assert_eq!(lease, None);
    assert_eq!(*touched.borrow(), false);
}

/// ts: Bot-bound input fails closed on missing or mismatched identity and workspace
#[test]
fn bot_bound_input_fails_closed_on_missing_or_mismatched_identity_and_workspace() {
    let m = managed();
    let candidates = [
        (Some("bot-1".to_owned()), None, m.clone()),
        (Some("bot-1".to_owned()), Some("wrong-workspace".to_owned()), m.clone()),
        (
            Some("bot-1".to_owned()),
            Some(m.workspace_id.clone()),
            BotManagedWorkspaceResolution { bot_id: "bot-2".to_owned(), ..m.clone() },
        ),
    ];
    for (bot_id, workspace_id, resolved) in candidates {
        let ports = Ports {
            resolve: {
                let resolved = resolved.clone();
                move |_: &str| Ok(resolved.clone())
            },
            canonicalize: |candidate: &str| Ok(candidate.to_owned()),
            revalidate: |expected: &BotManagedWorkspaceResolution| Ok(expected.clone()),
        };
        let error = resolve_bot_inbound_attachment_home(bot_id.as_deref(), workspace_id.as_deref(), &ports)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("missing its managed home") || error.contains("does not match its managed home"),
            "{error}"
        );
    }
}

/// ts: rejects path traversal, filesystem roots, and symlink redirection
#[test]
fn rejects_path_traversal_filesystem_roots_and_symlink_redirection() {
    let m = managed();
    for home_path in ["/private/aiden/home/../escape", "/", "relative/home"] {
        let candidate = BotManagedWorkspaceResolution { home_path: home_path.to_owned(), ..m.clone() };
        let ports = Ports {
            resolve: {
                let candidate = candidate.clone();
                move |_: &str| Ok(candidate.clone())
            },
            canonicalize: |candidate: &str| Ok(candidate.to_owned()),
            revalidate: |expected: &BotManagedWorkspaceResolution| Ok(expected.clone()),
        };
        let error =
            resolve_bot_inbound_attachment_home(Some("bot-1"), Some(&m.workspace_id), &ports).unwrap_err().to_string();
        assert!(error.contains("unsafe managed home"), "{error}");
    }
    let ports = Ports {
        resolve: {
            let m = m.clone();
            move |_: &str| Ok(m.clone())
        },
        canonicalize: |_: &str| Ok("/private/redirected-home".to_owned()),
        revalidate: |expected: &BotManagedWorkspaceResolution| Ok(expected.clone()),
    };
    let error =
        resolve_bot_inbound_attachment_home(Some("bot-1"), Some(&m.workspace_id), &ports).unwrap_err().to_string();
    assert!(error.contains("managed home workspace changed"), "{error}");
}

/// ts: re-proves the exact managed-home incarnation around attachment effects
#[test]
fn re_proves_the_exact_managed_home_incarnation_around_attachment_effects() {
    let valid = Rc::new(RefCell::new(true));
    let m = managed();
    let ports = Ports {
        resolve: {
            let m = m.clone();
            move |_: &str| Ok(m.clone())
        },
        canonicalize: |candidate: &str| Ok(candidate.to_owned()),
        revalidate: {
            let valid = valid.clone();
            let m = m.clone();
            move |_: &BotManagedWorkspaceResolution| {
                if *valid.borrow() {
                    Ok(m.clone())
                } else {
                    Ok(BotManagedWorkspaceResolution {
                        incarnation: BotManagedWorkspaceIncarnation { device: "2".to_owned(), inode: "999".to_owned() },
                        ..m.clone()
                    })
                }
            }
        },
    };
    let lease = resolve_bot_inbound_attachment_home(Some("bot-1"), Some(&m.workspace_id), &ports).unwrap().unwrap();
    *valid.borrow_mut() = false;
    let error = lease.revalidate_before_effect(&ports).unwrap_err().to_string();
    assert!(error.contains("managed home workspace changed"), "{error}");
}
