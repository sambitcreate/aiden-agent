//! port-of: main/services/notification-preview.test.ts
//!
//! Port of main's `main/services/notification-preview.test.ts` (#1197, 949c8031c2), which this
//! branch's TypeScript does not have yet.

use aiden_shared::notification_preview::{
    NOTIFICATION_BODY_MAX_CHARS, NOTIFICATION_PREVIEW_MAX_SCAN_CHARS, NotificationCategory as Category,
    format_notification, format_notification_body, format_notification_title,
};

fn body(raw: &str) -> String {
    format_notification_body(raw, Category::BotUpdate, true, NOTIFICATION_BODY_MAX_CHARS)
}

/// ts: when previews are disabled, every event category emits only its fixed state phrase
#[test]
fn with_previews_off_every_category_gives_only_its_phrase() {
    for (category, phrase) in [
        (Category::NeedsInput, "Needs your input"),
        (Category::Error, "Stopped with an error"),
        (Category::TimedOut, "Timed out"),
        (Category::ScheduledTask, "New update in chat"),
        (Category::BotUpdate, "New update in chat"),
        (Category::GoalDone, "New update in chat"),
        (Category::GoalPaused, "New update in chat"),
    ] {
        let secret = "Enter the 2FA code 491820 for your bank account immediately";
        let banner = format_notification("Ada", "Aiden", secret, category, false);
        assert_eq!((banner.title.as_str(), banner.body.as_str()), ("Ada", phrase));
    }
}

/// ts: when previews are enabled, strips Markdown syntax, fenced code markers, and links
#[test]
fn with_previews_on_markdown_and_link_addresses_are_gone() {
    let raw = "## **Q3 Summary**\n> Here is the _latest_ [report](https://private.example.com/secret?token=abc).\n```ts\nconst my_var_name = `done`;\n```\n- Check ~~old~~ `new` items";
    assert_eq!(body(raw), "Q3 Summary Here is the latest report. const my_var_name = done; Check old new items");
}

/// ts: strips bidirectional override and control characters from both title and body
#[test]
fn characters_that_turn_the_reading_order_are_gone() {
    let banner = format_notification(
        "\u{202E}gnikoops\u{202C} \u{2066}Ada\u{2069}\u{7}",
        "Aiden",
        "Status:\u{202E}\u{200F} OK\u{0}\nNext line",
        Category::ScheduledTask,
        true,
    );
    assert_eq!(banner.title, "gnikoops Ada");
    assert_eq!(banner.body, "Status: OK Next line");
}

/// ts: scrubs high-confidence credentials when previews are enabled
#[test]
fn credentials_are_hidden_in_title_and_body() {
    let token = "ghp_1234567890abcdef1234567890abcdef1234";
    let key = "sk-proj-abcdefghijklmnopqrstuvwxyz123456";
    let raw = format!("API_KEY={key} and `Bearer {token}`");
    for previews in [true, false] {
        let banner = format_notification(&format!("Deploy {token}"), "Aiden", &raw, Category::ScheduledTask, previews);
        assert!(!banner.title.contains("1234567890"), "{}", banner.title);
        assert!(!banner.body.contains(token) && !banner.body.contains("abcdefghij"), "{}", banner.body);
        assert_eq!(banner.body.contains("[REDACTED"), previews, "{}", banner.body);
    }
}

/// ts: clips long previews cleanly on a word boundary and enforces max length
#[test]
fn a_long_text_is_cut_between_words() {
    let text = format!("{}omega", "alpha ".repeat(30));
    let clipped = format_notification_body(&text, Category::BotUpdate, true, 60);
    assert!(clipped.chars().count() <= 60 && clipped.ends_with("alpha…"), "{clipped}");
}

/// ts: bounds scanning to 8 KB prefix so huge outputs finish immediately
#[test]
fn only_the_start_of_a_huge_text_is_read() {
    assert_eq!(NOTIFICATION_PREVIEW_MAX_SCAN_CHARS, 8192);
    let far = format!("{}abcd", " ".repeat(8190));
    assert_eq!(body(&far), "ab", "two of the four letters are within the part that is read");
    let huge = format!("{}{}", "word ".repeat(50), "z".repeat(200_000));
    assert!(body(&huge).starts_with("word word") && body(&huge).chars().count() <= 120);
}

/// ts: falls back to fixed phrase for empty body and fallback label for empty title
#[test]
fn an_empty_text_gives_the_phrase_and_an_empty_title_the_fallback() {
    let banner = format_notification("   \u{202E}  ", "Scheduled task", "   ``` \n ```  ", Category::Error, true);
    assert_eq!(banner.title, "Scheduled task");
    assert_eq!(banner.body, "Stopped with an error");
    assert_eq!(format_notification_title("", "Your Bot"), "Your Bot");
}

/// rust-only: the marks that main unwraps with a look-ahead; every right side was printed by main's own function
#[test]
fn marks_are_unwrapped_exactly_as_main_does() {
    for (raw, expected) in [
        ("*a* (*b*) x*c*x *d*, 2 * 3 * 4", "a (b) x*c*x d, 2 3 4"),
        ("__init__ my__name__is __b__!", "init my__name__is b!"),
        ("_a _b_ c_ snake_case_name _d_e", "_a b c_ snake_case_name _d_e"),
        ("_a_ _b_ _c_", "a b c"),
        ("'_quoted_' [_x_] {__y__}", "'quoted' [x] {y}"),
        (
            "![alt text](https://a.b/c.png \"t\") and [label](x) and [](y) and [open](a b)",
            "alt text and label and [](y) and [open](a b)",
        ),
        ("``code`` `x ` y", "code x y"),
        ("> > ### Title\n  * item\n+ two\n1. three\n- - -\n***\n_ _ _\n--x", "Title item two 1. three --x"),
        ("a\r\nb\rc\td\u{a0}e", "a b c d e"),
        ("**bold *inner* text** ~~gone~~ **open", "**bold inner text gone open"),
        ("__a__b __c__", "__a__b c"),
    ] {
        assert_eq!(body(raw), expected, "{raw}");
    }
    for (raw, expected) in [
        ("x".repeat(130), format!("{}…", "x".repeat(119))),
        ("c".repeat(120), "c".repeat(120)),
        (format!("{} d", "c".repeat(119)), format!("{}…", "c".repeat(119))),
        (format!("{} {}", "a".repeat(59), "b".repeat(80)), format!("{}…", "a".repeat(59))),
        (format!("{} {}", "a".repeat(58), "b".repeat(80)), format!("{} {}…", "a".repeat(58), "b".repeat(60))),
        ("😀".repeat(121), format!("{}…", "😀".repeat(119))),
    ] {
        assert_eq!(body(&raw), expected);
    }
    assert_eq!(format_notification_title(&"n ".repeat(60), "Aiden"), format!("{}n…", "n ".repeat(39)));
}

/// rust-only: a private key whose end lies behind the part that is read stays hidden, and so does a password in bold
#[test]
fn a_key_that_does_not_end_and_a_bold_password_are_hidden() {
    let key = format!("Here:\n-----BEGIN RSA PRIVATE KEY-----\n{}", "MIIEowIBAAKCAQEAabcdefghijkl\n".repeat(400));
    assert!(!body(&key).contains("MIIE"), "{}", body(&key));
    assert!(!body("**password:** `hunter2swordfish`").contains("hunter2"));
}
