//! port-of: renderer/main/bots/bot-character-card.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_character_card::{LookRadioTabIndex, bot_look_picker};
use aiden_feature_bots::sprite::{BotAvatar, BotAvatarColor, BotAvatarShape, DEFAULT_BOT_AVATAR};
use aiden_rune_test::{Harness, Node};
use rune::{Cx, El, col};
use serde_json::Value;

struct LookHarness {
    avatar: BotAvatar,
    saved: Vec<BotAvatar>,
}

fn view(s: &LookHarness, _: &mut Cx<LookHarness>) -> El {
    let look = Look::fallback(false);
    col().child(bot_look_picker(
        &s.avatar,
        false,
        |st: &mut LookHarness, next: BotAvatar| {
            st.avatar = next.clone();
            st.saved.push(next);
        },
        &look.p,
        &look.t,
    ))
}

fn mount_look() -> Harness<LookHarness> {
    Harness::mount(LookHarness { avatar: DEFAULT_BOT_AVATAR, saved: Vec::new() }, view, (600.0, 400.0), false)
}

fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<Value> {
    fn walk(v: &Value, key: &str) -> Option<Value> {
        if v.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        v.get("children").and_then(Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
}

fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_checked<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

fn nodes_under<S: 'static>(h: &Harness<S>, ancestor: &Node, role: &str) -> Vec<Node> {
    let prefix = format!("{}/", ancestor.info.path);
    h.all_by_role(role)
        .into_iter()
        .filter(|n| n.info.path == ancestor.info.path || n.info.path.starts_with(&prefix))
        .collect()
}

fn radio_tab_index<S: 'static>(h: &Harness<S>, key: &str) -> Option<i32> {
    let node = h.by_key(key)?;
    let [x, y, w, hh] = node.info.rect;
    let picked = h.rt.element_at(x + w / 2.0, y + hh / 2.0)?;
    picked.data::<LookRadioTabIndex>().map(|marker| marker.0)
}

/// ts: picking a colour and a shape changes only the Bot's character
#[test]
fn picking_a_colour_and_a_shape_changes_only_the_bots_character() {
    let mut h = mount_look();

    let colours = h.by_role("radiogroup", "Colour").expect("Colour radiogroup");
    let mint = nodes_under(&h, &colours, "radio").into_iter().find(|r| r.name() == Some("Mint")).expect("Mint radio");
    assert!(h.click(mint.key()));
    h.settle();
    let shapes = h.by_role("radiogroup", "Shape").expect("Shape radiogroup");
    let hex = nodes_under(&h, &shapes, "radio").into_iter().find(|r| r.name() == Some("Hex")).expect("Hex radio");
    assert!(h.click(hex.key()));
    h.settle();

    assert_eq!(h.state().saved.last().cloned(), Some(BotAvatar::new(BotAvatarShape::Hex, BotAvatarColor::Mint)));
    let colours = h.by_role("radiogroup", "Colour").expect("Colour radiogroup");
    let mint_key = nodes_under(&h, &colours, "radio")
        .into_iter()
        .find(|r| r.name() == Some("Mint"))
        .expect("Mint radio")
        .key()
        .to_owned();
    assert!(is_checked(&h, &mint_key));
    let shapes = h.by_role("radiogroup", "Shape").expect("Shape radiogroup");
    let hex_key = nodes_under(&h, &shapes, "radio")
        .into_iter()
        .find(|r| r.name() == Some("Hex"))
        .expect("Hex radio")
        .key()
        .to_owned();
    assert!(is_checked(&h, &hex_key));
}

/// ts: arrow keys move the colour selection like a radio group
#[test]
fn arrow_keys_move_the_colour_selection_like_a_radio_group() {
    let mut h = mount_look();
    let colours = h.by_role("radiogroup", "Colour").expect("Colour radiogroup");
    let radios = nodes_under(&h, &colours, "radio");
    let selected_index = radios.iter().position(|radio| is_checked(&h, radio.key())).expect("selected colour radio");
    let selected = &radios[selected_index];
    assert_eq!(radio_tab_index(&h, selected.key()), Some(0));
    let selected_key = selected.key().to_owned();
    h.focus(&selected_key);
    h.press("ArrowRight");
    h.settle();
    let next = &radios[selected_index + 1];
    assert!(is_checked(&h, next.key()));
    let focused = h.focused().expect("a focused element");
    assert!(
        focused == next.key() || focused.ends_with(&format!("/{}", next.key())),
        "focus moved to the next colour radio: {focused} vs {}",
        next.key()
    );
}
