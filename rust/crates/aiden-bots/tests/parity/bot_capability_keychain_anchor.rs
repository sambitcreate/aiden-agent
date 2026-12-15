//! port-of: main/services/bot-capability-keychain-anchor.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use aiden_bots::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use aiden_bots::capability::keychain_anchor::{
    BotCapabilityKeychainExists, BotCapabilityKeychainItemOptions, BotCapabilitySecurityCommand,
    BotCapabilitySecurityCommandResult, bot_capability_keychain_account_for_canonical_root,
    bot_capability_security_interactive_write, create_bot_capability_keychain_anchor,
    create_bot_capability_keychain_bootstrap_marker, create_telegram_bot_binding_keychain_anchor,
    create_telegram_bot_binding_keychain_bootstrap_marker,
};
use regex::Regex;

fn test_account() -> String {
    bot_capability_keychain_account_for_canonical_root("/private/aiden-test-profile").unwrap()
}

fn result(exit_code: Option<i32>, stdout: &str) -> BotCapabilitySecurityCommandResult {
    BotCapabilitySecurityCommandResult { exit_code, stdout: stdout.to_owned(), stderr: String::new() }
}

fn default_keychain() -> BotCapabilitySecurityCommandResult {
    BotCapabilitySecurityCommandResult {
        exit_code: Some(0),
        stdout: "    \"/Users/test/Library/Keychains/login.keychain-db\"\n".to_owned(),
        stderr: String::new(),
    }
}

fn keychain_exists() -> BotCapabilityKeychainExists {
    Arc::new(|_: &str| true)
}

fn index_of(args: &[String], needle: &str) -> Option<usize> {
    args.iter().position(|argument| argument == needle)
}

fn hex(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(value.len() * 2);
    for byte in value.bytes() {
        encoded.push(HEX[usize::from(byte >> 4)] as char);
        encoded.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    encoded
}

/// ts: production Keychain writes use bounded interactive hex without argv secrets
#[test]
fn production_keychain_writes_use_bounded_interactive_hex_without_argv_secrets() {
    let value = r#"{"signed":"authority-value"}"#;
    let args = [
        "add-generic-password".to_owned(),
        "-U".to_owned(),
        "-a".to_owned(),
        test_account(),
        "-s".to_owned(),
        "com.aiden.bot-capability.test.v1".to_owned(),
        "-w".to_owned(),
    ];
    let command = bot_capability_security_interactive_write(&args, value).unwrap();
    let pattern = Regex::new(
        r"^add-generic-password -U -a user-data:[a-f0-9]{64} -s com\.aiden\.bot-capability\.test\.v1 -X [a-f0-9]+\n$",
    )
    .unwrap();
    assert!(pattern.is_match(&command));
    assert!(!command.contains(value));
    assert!(command.contains(&hex(value)));
    let invalid = bot_capability_security_interactive_write(
        &["add-generic-password".to_owned(), "-a".to_owned(), "unsafe account".to_owned(), "-w".to_owned()],
        value,
    )
    .unwrap_err();
    assert!(invalid.to_string().contains("write command is invalid"));
}

/// ts: Keychain authority sends its value only through bounded stdin
#[test]
fn keychain_authority_sends_its_value_only_through_bounded_stdin() {
    let stored = Arc::new(Mutex::new(None::<String>));
    let calls = Arc::new(Mutex::new(Vec::<(Vec<String>, Option<String>)>::new()));
    let command: BotCapabilitySecurityCommand = {
        let stored = Arc::clone(&stored);
        let calls = Arc::clone(&calls);
        Arc::new(move |args: &[String], stdin: Option<&str>| {
            calls.lock().unwrap().push((args.to_vec(), stdin.map(str::to_owned)));
            match args.first().map(String::as_str) {
                Some("default-keychain") => Ok(default_keychain()),
                Some("find-generic-password") => {
                    let current = stored.lock().unwrap().clone();
                    Ok(match current {
                        None => {
                            let mut missing = result(Some(44), "");
                            missing.stderr = "item could not be found".to_owned();
                            missing
                        }
                        Some(value) => result(Some(0), &format!("{value}\n")),
                    })
                }
                _ => {
                    assert_eq!(args.last().map(String::as_str), Some("-w"));
                    assert!(stdin.is_some());
                    *stored.lock().unwrap() = stdin.map(str::to_owned);
                    Ok(result(Some(0), ""))
                }
            }
        })
    };
    let anchor = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(test_account())
            .with_command(command)
            .with_keychain_exists(keychain_exists()),
    );
    let value = r#"{"signed":"authority-value"}"#;
    anchor.store(value, None).unwrap();
    assert_eq!(anchor.load().unwrap().as_deref(), Some(value));
    let calls = calls.lock().unwrap();
    assert!(!calls.iter().any(|(args, _)| args.iter().any(|argument| argument == value)));
    let writes: Vec<Option<String>> = calls
        .iter()
        .filter(|(args, _)| args.first().map(String::as_str) == Some("add-generic-password"))
        .map(|(_, stdin)| stdin.clone())
        .collect();
    assert_eq!(writes, vec![Some(value.to_owned())]);
}

/// ts: Keychain authority uses compare-before-store and fails closed on command errors
#[test]
fn keychain_authority_uses_compare_before_store_and_fails_closed_on_command_errors() {
    let conflict_command: BotCapabilitySecurityCommand =
        Arc::new(|_: &[String], _: Option<&str>| Ok(result(Some(0), "current\n")));
    let conflict = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(test_account()).with_command(conflict_command),
    );
    let conflict_error = conflict.store("next", None).unwrap_err();
    assert!(conflict_error.to_string().contains("changed outside"));

    let unavailable_command: BotCapabilitySecurityCommand =
        Arc::new(|_: &[String], _: Option<&str>| Ok(result(Some(1), "")));
    let unavailable = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(test_account()).with_command(unavailable_command),
    );
    assert!(unavailable.load().unwrap_err().to_string().contains("unavailable"));
}

/// ts: canonical user-data roots isolate distinct authority and bootstrap marker items
#[test]
fn canonical_user_data_roots_isolate_distinct_authority_and_bootstrap_marker_items() {
    let values = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
    let calls = Arc::new(Mutex::new(Vec::<(Vec<String>, Option<String>)>::new()));
    let command: BotCapabilitySecurityCommand = {
        let values = Arc::clone(&values);
        let calls = Arc::clone(&calls);
        Arc::new(move |args: &[String], stdin: Option<&str>| {
            calls.lock().unwrap().push((args.to_vec(), stdin.map(str::to_owned)));
            let account = index_of(args, "-a")
                .and_then(|index| args.get(index + 1).cloned())
                .or_else(|| args.first().cloned())
                .unwrap();
            let service = index_of(args, "-s")
                .and_then(|index| args.get(index + 1).cloned())
                .or_else(|| args.first().cloned())
                .unwrap();
            let item = format!("{service}/{account}");
            match args.first().map(String::as_str) {
                Some("default-keychain") => Ok(default_keychain()),
                Some("find-generic-password") => {
                    let stored = values.lock().unwrap().get(&item).cloned();
                    Ok(match stored {
                        None => {
                            let mut missing = result(Some(44), "");
                            missing.stderr = "item could not be found".to_owned();
                            missing
                        }
                        Some(value) => result(Some(0), &format!("{value}\n")),
                    })
                }
                _ => {
                    assert!(stdin.is_some());
                    values.lock().unwrap().insert(item, stdin.unwrap_or_default().to_owned());
                    Ok(result(Some(0), ""))
                }
            }
        })
    };
    let production_account =
        bot_capability_keychain_account_for_canonical_root("/Users/test/Library/Application Support/Aiden Agent")
            .unwrap();
    let development_account =
        bot_capability_keychain_account_for_canonical_root("/Users/test/Library/Application Support/Aiden Agent Dev")
            .unwrap();
    assert_ne!(production_account, development_account);
    assert_eq!(
        production_account,
        bot_capability_keychain_account_for_canonical_root(
            "/Users/test/Library/Application Support/../Application Support/Aiden Agent"
        )
        .unwrap()
    );
    let exists = keychain_exists();
    let production = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(production_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let development = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(development_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let production_marker = create_bot_capability_keychain_bootstrap_marker(
        &BotCapabilityKeychainItemOptions::new(production_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let development_marker = create_bot_capability_keychain_bootstrap_marker(
        &BotCapabilityKeychainItemOptions::new(development_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let telegram_bindings = create_telegram_bot_binding_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(production_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let telegram_bootstrap = create_telegram_bot_binding_keychain_bootstrap_marker(
        &BotCapabilityKeychainItemOptions::new(production_account.clone())
            .with_command(Arc::clone(&command))
            .with_keychain_exists(Arc::clone(&exists)),
    );
    let production_proof = "a".repeat(64);
    let development_proof = "b".repeat(64);
    production.store("production-head", None).unwrap();
    development.store("development-head", None).unwrap();
    production_marker
        .store(
            &BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Pending,
                key_proof: production_proof.clone(),
            },
            None,
        )
        .unwrap();
    production_marker
        .store(
            &BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Consumed,
                key_proof: production_proof.clone(),
            },
            Some(&BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Pending,
                key_proof: production_proof.clone(),
            }),
        )
        .unwrap();
    development_marker
        .store(
            &BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Pending,
                key_proof: development_proof.clone(),
            },
            None,
        )
        .unwrap();
    telegram_bindings.store(&format!("7:{}", "c".repeat(64)), None).unwrap();
    telegram_bootstrap.store("consumed", None).unwrap();
    development_marker
        .store(
            &BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Consumed,
                key_proof: development_proof.clone(),
            },
            Some(&BotCapabilityBootstrapMarkerState {
                phase: BootstrapMarkerPhase::Pending,
                key_proof: development_proof.clone(),
            }),
        )
        .unwrap();
    assert_eq!(production.load().unwrap().as_deref(), Some("production-head"));
    assert_eq!(development.load().unwrap().as_deref(), Some("development-head"));
    assert_eq!(
        production_marker.load().unwrap(),
        Some(BotCapabilityBootstrapMarkerState {
            phase: BootstrapMarkerPhase::Consumed,
            key_proof: production_proof.clone()
        })
    );
    assert_eq!(
        development_marker.load().unwrap(),
        Some(BotCapabilityBootstrapMarkerState {
            phase: BootstrapMarkerPhase::Consumed,
            key_proof: development_proof.clone()
        })
    );
    assert_eq!(telegram_bindings.load().unwrap().as_deref(), Some(format!("7:{}", "c".repeat(64)).as_str()));
    assert_eq!(telegram_bootstrap.load().unwrap().as_deref(), Some("consumed"));
    let values = values.lock().unwrap();
    assert_eq!(values.len(), 6);
    let services: BTreeSet<String> =
        values.keys().map(|key| key.split('/').next().unwrap_or_default().to_owned()).collect();
    assert_eq!(services.len(), 4);
    drop(values);
    let secrets = [
        "production-head".to_owned(),
        "development-head".to_owned(),
        format!("pending:{production_proof}"),
        format!("consumed:{production_proof}"),
        format!("pending:{development_proof}"),
        format!("consumed:{development_proof}"),
        format!("7:{}", "c".repeat(64)),
        "consumed".to_owned(),
    ];
    let calls = calls.lock().unwrap();
    assert!(calls.iter().all(|(args, _)| secrets.iter().all(|secret| !args.contains(secret))));
    assert!(
        calls
            .iter()
            .filter(|(args, _)| args.first().map(String::as_str) == Some("add-generic-password"))
            .all(|(args, stdin)| args.last().map(String::as_str) == Some("-w")
                && stdin.as_ref().is_some_and(|stdin| !stdin.is_empty()))
    );
}

/// ts: bootstrap marker rejects corrupt values and non-monotonic transitions
#[test]
fn bootstrap_marker_rejects_corrupt_values_and_non_monotonic_transitions() {
    let stored = Arc::new(Mutex::new(None::<String>));
    let command: BotCapabilitySecurityCommand = {
        let stored = Arc::clone(&stored);
        Arc::new(move |args: &[String], stdin: Option<&str>| match args.first().map(String::as_str) {
            Some("default-keychain") => Ok(default_keychain()),
            Some("find-generic-password") => {
                let current = stored.lock().unwrap().clone();
                Ok(match current {
                    None => {
                        let mut missing = result(Some(44), "");
                        missing.stderr = "item could not be found".to_owned();
                        missing
                    }
                    Some(value) => result(Some(0), &format!("{value}\n")),
                })
            }
            _ => {
                assert!(stdin.is_some());
                *stored.lock().unwrap() = stdin.map(str::to_owned);
                Ok(result(Some(0), ""))
            }
        })
    };
    let marker = create_bot_capability_keychain_bootstrap_marker(
        &BotCapabilityKeychainItemOptions::new(test_account())
            .with_command(command)
            .with_keychain_exists(keychain_exists()),
    );
    let proof = "c".repeat(64);
    let invalid_transition = marker
        .store(&BotCapabilityBootstrapMarkerState { phase: BootstrapMarkerPhase::Consumed, key_proof: proof }, None)
        .unwrap_err();
    assert!(invalid_transition.to_string().contains("transition is invalid"));
    *stored.lock().unwrap() = Some("pending:not-a-proof".to_owned());
    assert!(marker.load().unwrap_err().to_string().contains("marker is invalid"));
}

/// ts: Keychain writes fail closed without prompting when no default keychain exists
#[test]
fn keychain_writes_fail_closed_without_prompting_when_no_default_keychain_exists() {
    #[derive(Clone)]
    struct Scenario {
        name: &'static str,
        default_keychain: BotCapabilitySecurityCommandResult,
        exists: bool,
    }
    let scenarios = [
        Scenario {
            name: "isolated HOME without a keychain search domain",
            default_keychain: BotCapabilitySecurityCommandResult {
                exit_code: Some(1),
                stdout: String::new(),
                stderr: "security: SecKeychainCopyDomainDefault user: A default keychain could not be found."
                    .to_owned(),
            },
            exists: true,
        },
        Scenario { name: "default keychain file missing on disk", default_keychain: default_keychain(), exists: false },
        Scenario {
            name: "unparseable default keychain output",
            default_keychain: result(Some(0), "login.keychain-db\n"),
            exists: true,
        },
    ];
    for scenario in scenarios {
        let calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let checked = Arc::new(Mutex::new(Vec::<String>::new()));
        let command: BotCapabilitySecurityCommand = {
            let calls = Arc::clone(&calls);
            let scenario = scenario.clone();
            Arc::new(move |args: &[String], _: Option<&str>| {
                calls.lock().unwrap().push(args.to_vec());
                match args.first().map(String::as_str) {
                    Some("default-keychain") => Ok(scenario.default_keychain.clone()),
                    Some("find-generic-password") => Ok(result(Some(44), "")),
                    other => panic!("{}: unexpected {other:?}", scenario.name),
                }
            })
        };
        let exists: BotCapabilityKeychainExists = {
            let checked = Arc::clone(&checked);
            let exists = scenario.exists;
            Arc::new(move |file: &str| {
                checked.lock().unwrap().push(file.to_owned());
                exists
            })
        };
        let anchor = create_bot_capability_keychain_anchor(
            &BotCapabilityKeychainItemOptions::new(test_account()).with_command(command).with_keychain_exists(exists),
        );
        let error = anchor.store("next", None).unwrap_err().to_string();
        assert!(error.contains("could not be updated"), "{}", scenario.name);
        let calls = calls.lock().unwrap();
        let resolved = calls.iter().find(|args| args.first().map(String::as_str) == Some("default-keychain"));
        assert_eq!(
            resolved,
            Some(&vec!["default-keychain".to_owned(), "-d".to_owned(), "user".to_owned()]),
            "{}",
            scenario.name
        );
        assert!(
            !calls.iter().any(|args| args.first().map(String::as_str) == Some("add-generic-password")),
            "{}",
            scenario.name
        );
        if scenario.name == "default keychain file missing on disk" {
            assert_eq!(*checked.lock().unwrap(), vec!["/Users/test/Library/Keychains/login.keychain-db".to_owned()]);
        }
    }
}

/// ts: repeated Keychain writes resolve the default keychain once while its file exists
#[test]
fn repeated_keychain_writes_resolve_the_default_keychain_once_while_its_file_exists() {
    let stored = Arc::new(Mutex::new(None::<String>));
    let present = Arc::new(AtomicBool::new(true));
    let verbs = Arc::new(Mutex::new(Vec::<String>::new()));
    let command: BotCapabilitySecurityCommand = {
        let stored = Arc::clone(&stored);
        let verbs = Arc::clone(&verbs);
        Arc::new(move |args: &[String], stdin: Option<&str>| {
            verbs.lock().unwrap().push(args.first().cloned().unwrap_or_default());
            match args.first().map(String::as_str) {
                Some("default-keychain") => Ok(default_keychain()),
                Some("find-generic-password") => {
                    let current = stored.lock().unwrap().clone();
                    Ok(match current {
                        None => {
                            let mut missing = result(Some(44), "");
                            missing.stderr = "item could not be found".to_owned();
                            missing
                        }
                        Some(value) => result(Some(0), &format!("{value}\n")),
                    })
                }
                _ => {
                    *stored.lock().unwrap() = stdin.map(str::to_owned);
                    Ok(result(Some(0), ""))
                }
            }
        })
    };
    let exists: BotCapabilityKeychainExists = {
        let present = Arc::clone(&present);
        Arc::new(move |_: &str| present.load(std::sync::atomic::Ordering::SeqCst))
    };
    let anchor = create_bot_capability_keychain_anchor(
        &BotCapabilityKeychainItemOptions::new(test_account()).with_command(command).with_keychain_exists(exists),
    );
    anchor.store("one", None).unwrap();
    anchor.store("two", Some("one")).unwrap();
    anchor.store("three", Some("two")).unwrap();
    assert_eq!(anchor.load().unwrap().as_deref(), Some("three"));
    assert_eq!(verbs.lock().unwrap().iter().filter(|verb| verb.as_str() == "default-keychain").count(), 1);

    present.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(anchor.store("four", Some("three")).unwrap_err().to_string().contains("could not be updated"));
    assert_eq!(
        verbs.lock().unwrap().iter().filter(|verb| verb.as_str() == "default-keychain").count(),
        2,
        "a vanished keychain file re-resolves instead of prompting"
    );
    assert_eq!(anchor.load().unwrap().as_deref(), Some("three"));
}
