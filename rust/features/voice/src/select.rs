//! The `Select` every Voice & Speech row uses: a trigger and, while it is open, the shared list.

use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, ScrollSpec, Tx, col};

/// Which select of a group is open, and the row the pointer or the keys are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenSelect {
    /// The open select's key (its trigger's).
    key: Option<&'static str>,
    highlighted: Option<usize>,
}

impl OpenSelect {
    #[must_use]
    pub fn is_open(&self, key: &str) -> bool {
        self.key == Some(key)
    }

    /// Opens `key`, closing the group's other select, or closes it when it is open.
    fn toggle(&mut self, key: &'static str) {
        *self = Self { key: (!self.is_open(key)).then_some(key), highlighted: None };
    }

    fn close(&mut self) {
        *self = Self::default();
    }
}

/// What a select shows.
pub(crate) struct SelectProps<'a> {
    /// The trigger's key.
    pub key: &'static str,
    /// The list's key; its rows are `<list>-<value>`.
    pub list: &'a str,
    pub label: &'a str,
    /// The trigger's text.
    pub value: &'a str,
    pub width: Option<f32>,
    pub disabled: bool,
    /// The change is being saved: the trigger says so and keeps focus.
    pub busy: bool,
    /// Value, name and whether it is the chosen one.
    pub options: Vec<(String, String, bool)>,
}

/// The select `props` describe. `choose` hears a value other than the chosen one.
pub(crate) fn select<S: 'static>(
    props: SelectProps<'_>,
    open: OpenSelect,
    slot: impl Fn(&mut S) -> &mut OpenSelect + Copy + 'static,
    choose: impl Fn(&mut S, &str) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let SelectProps { key, list, label, value, width, disabled, busy, options } = props;
    let shown = open.is_open(key) && !disabled;
    let size = (SelectSize::Small, disabled);
    let mut trigger = select_trigger(key, label, value, shown, size, move |s: &mut S| slot(s).toggle(key), p, t);
    if let Some(width) = width {
        trigger = trigger.w(width);
    }
    if busy {
        trigger = trigger.busy(true);
    }
    // A narrower select ends its row, as a compact control does in `.settings-field-horizontal`.
    let mut control = col().child(trigger);
    if width.is_some() {
        control = control.items_end();
    }
    if shown {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|(value, name, checked)| MenuEntry::Option { item: MenuItem::new(value, name), checked: *checked })
            .collect();
        let handlers = MenuHandlers {
            select: std::rc::Rc::new(move |s: &mut S, value: &str, tx: &mut Tx| {
                slot(s).close();
                tx.focus(key, tx.focus_visible());
                choose(s, value);
            }),
            highlight: std::rc::Rc::new(move |s: &mut S, at| slot(s).highlighted = at),
            dismiss: Box::new(move |s: &mut S, _: &mut Tx| slot(s).close()),
        };
        control = control.child(
            menu(list, key, &entries, open.highlighted, handlers, m, p, t)
                .label(label.to_owned())
                .max_h(288.0)
                .scroll(ScrollSpec::default()),
        );
    }
    control
}
