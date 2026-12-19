//! port-of: renderer/lib/composer-mentions.test.ts

use aiden_composer_core::mentions::{
    ComposerMention, MentionCandidate, MentionTrigger, add_mention, find_mention_trigger, format_mention,
    mention_candidate, message_with_mentions, rank_mention_matches, remove_mention_trigger,
};

fn trigger(start: usize, end: usize, query: &str) -> MentionTrigger {
    MentionTrigger { query: query.to_owned(), start, end }
}

fn find(draft: &str) -> Option<MentionTrigger> {
    find_mention_trigger(draft, draft.len(), false)
}

fn pick(mentions: &[ComposerMention], path: &str, kind: &str) -> Vec<ComposerMention> {
    add_mention(mentions, &mention_candidate(path, kind).expect("pickable"))
}

fn written(path: &str, kind: &str) -> String {
    format_mention(&pick(&[], path, kind)[0])
}

/// ts: an @ at a word boundary starts a mention; one inside a word does not
#[test]
fn an_at_at_a_word_boundary_starts_a_mention_one_inside_a_word_does_not() {
    assert_eq!(find("@"), Some(trigger(0, 1, "")));
    assert_eq!(find("look at @src/ma"), Some(trigger(8, 15, "src/ma")));
    assert_eq!(find("see (@readme"), Some(trigger(5, 12, "readme")));
    assert_eq!(find("mail me@example.com"), None, "an email address is not a mention");
    assert_eq!(find("@ home"), None, "a space ends the query");
    assert_eq!(find("@a\nb"), None, "a new line ends the query");
}

/// ts: the token runs past a caret that sits mid-word, and the full-width ＠ counts
#[test]
fn the_token_runs_past_a_caret_that_sits_mid_word_and_the_full_width_at_counts() {
    // The query is what is before the caret; the token is the whole word, so a pick replaces it all.
    assert_eq!(find_mention_trigger("@composer.tsx later", 5, false), Some(trigger(0, 13, "comp")));
    // Offsets are bytes here, and `＠` takes three.
    assert_eq!(find("x ＠ab"), Some(trigger(2, 7, "ab")));
}

/// ts: removing the trigger leaves the surrounding text and one space
#[test]
fn removing_the_trigger_leaves_the_surrounding_text_and_one_space() {
    let remove = |draft, start, end| remove_mention_trigger(draft, &trigger(start, end, ""));
    assert_eq!(remove("see @comp here", 4, 9), ("see here".to_owned(), 4));
    assert_eq!(remove("@comp", 0, 5), (String::new(), 0));
    assert_eq!(remove("fix(@co)", 4, 7), ("fix()".to_owned(), 4));
}

/// ts: candidates rank name prefixes first, match on the path too, and skip symlinks that are not files
#[test]
fn candidates_rank_name_prefixes_first_match_on_the_path_too_and_skip_symlinks_that_are_not_files() {
    let entries: Vec<MentionCandidate> = [
        ("docs", "directory"),
        ("docs/composer-notes.md", "file"),
        ("renderer/components/composer.tsx", "file"),
        ("renderer/lib/text-match.ts", "file"),
        ("linked", "symlink"),
    ]
    .into_iter()
    .filter_map(|(path, kind)| mention_candidate(path, kind))
    .collect();
    let paths = |query: &str, limit: usize| -> Vec<String> {
        rank_mention_matches(&entries, query, limit).into_iter().map(|(candidate, _)| candidate.path).collect()
    };
    assert_eq!(paths("comp", 50), ["docs/composer-notes.md", "renderer/components/composer.tsx"]);
    assert_eq!(rank_mention_matches(&entries, "comp", 50)[0].1, vec![0..4]);

    // A path-only match finds the file and marks nothing in its name.
    assert_eq!(paths("lib/text", 50), ["renderer/lib/text-match.ts"]);
    assert!(rank_mention_matches(&entries, "lib/text", 50)[0].1.is_empty());

    assert_eq!(
        paths("", 50),
        ["docs", "docs/composer-notes.md", "renderer/components/composer.tsx", "renderer/lib/text-match.ts"]
    );
    assert_eq!(paths("", 2).len(), 2);

    // "docs/" is how the folder is written, so it offers the folder itself, then what is in it.
    assert_eq!(paths("docs/", 50), ["docs", "docs/composer-notes.md"]);
}

/// ts: mentions are written as @path, a folder with a slash, and a path with spaces quoted
#[test]
fn mentions_are_written_as_at_path_a_folder_with_a_slash_and_a_path_with_spaces_quoted() {
    assert_eq!(written("src/app.ts", "file"), "@src/app.ts");
    assert_eq!(written("src", "directory"), "@src/");
    assert_eq!(written("My Notes/a \"b\".md", "file"), r#"@"My Notes/a \"b\".md""#);
}

/// ts: a message lists its mentions first in chip order, then the text
#[test]
fn a_message_lists_its_mentions_first_in_chip_order_then_the_text() {
    let mentions = pick(&pick(&[], "a.ts", "file"), "lib", "directory");
    assert_eq!(message_with_mentions("compare these", &mentions), "@a.ts @lib/ compare these");
    assert_eq!(message_with_mentions("", &mentions), "@a.ts @lib/");
    assert_eq!(message_with_mentions("plain", &[]), "plain");
}

/// ts: adding a path already mentioned keeps one chip in its place
#[test]
fn adding_a_path_already_mentioned_keeps_one_chip_in_its_place() {
    let both = pick(&pick(&[], "a.ts", "file"), "b.ts", "file");
    let paths: Vec<String> = pick(&both, "a.ts", "file").into_iter().map(|mention| mention.path).collect();
    assert_eq!(paths, ["a.ts", "b.ts"]);
}
